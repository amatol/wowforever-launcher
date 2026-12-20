//! bnetserver REST API (port 8081): login, 30-day launcher token, login tickets, server status.
//!
//! The portal host name is resolved to the configured server address here, and only the embedded CA is trusted,
//! so this works before the hosts file and the system certificate store are set up.

use crate::config::{Server, CA_PEM};
use crate::i18n::{t, tf};
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, String>;

pub struct Api {
    client: reqwest::Client,
    base: String,
}

#[derive(Deserialize)]
pub struct Remembered {
    pub token: String,
    pub expires: u64,
}

#[derive(Deserialize)]
pub struct GameAccount {
    pub name: String,
}

#[derive(Deserialize)]
pub struct LauncherLogin {
    pub login_ticket: String,
    pub email: String,
    #[serde(default)]
    pub game_accounts: Vec<GameAccount>,
}

pub async fn resolve(address: &str, port: u16) -> Result<SocketAddr> {
    tokio::net::lookup_host((address, port))
        .await
        .map_err(|e| format!("{} : {e}", tf("address_not_found", &[&address])))?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| tf("address_not_found", &[&address]))
}

fn basic(ticket: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{ticket}:")))
}

impl Api {
    pub async fn new(server: &Server) -> Result<Self> {
        let addr = resolve(&server.address, server.rest_port).await?;
        let builder = reqwest::Client::builder();
        #[cfg(not(windows))]
        let builder = builder.use_rustls_tls();
        #[cfg(windows)]
        let builder = builder.use_native_tls();
        // A public Let's Encrypt certificate is validated by the OS/rustls roots;
        // the private CA is only needed for the default *.actual.battle.net portal.
        let builder = if server.system_ca {
            builder.tls_built_in_root_certs(true)
        } else {
            let ca = reqwest::Certificate::from_pem(CA_PEM.as_bytes()).map_err(|e| e.to_string())?;
            builder.tls_built_in_root_certs(false).add_root_certificate(ca)
        };
        let client = builder
            .resolve(&server.portal, addr)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client, base: format!("https://{}:{}/bnetserver", server.portal, server.rest_port) })
    }

    async fn post(&self, path: &str, body: Option<serde_json::Value>, ticket: Option<&str>) -> Result<(u16, String)> {
        let mut req = self.client.post(format!("{}{path}", self.base));
        if let Some(t) = ticket {
            req = req.header("Authorization", basic(t));
        }
        req = match body {
            Some(b) => req.json(&b),
            None => req.header("Content-Length", "0"),
        };
        let res = req.send().await.map_err(describe)?;
        let status = res.status().as_u16();
        Ok((status, res.text().await.map_err(describe)?))
    }

    /// Returns a login ticket, or an error message for the user.
    pub async fn login(&self, email: &str, password: &str) -> Result<String> {
        let body = json!({"version": "1.0", "inputs": [
            {"input_id": "account_name", "value": email},
            {"input_id": "password", "value": password},
        ]});
        let (_, text) = self.post("/login/", Some(body), None).await?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| t("unexpected_answer").to_string())?;
        if let Some(t) = v.get("login_ticket").and_then(|t| t.as_str()) {
            return Ok(t.to_string());
        }
        if v.get("authentication_state").and_then(|s| s.as_str()) == Some("AUTHENTICATOR") {
            return Err(t("authenticator").into());
        }
        Err(t("bad_login").into())
    }

    pub async fn remember(&self, ticket: &str) -> Result<Remembered> {
        let (status, text) = self.post("/launcher/remember/", None, Some(ticket)).await?;
        serde_json::from_str(&text).map_err(|_| tf("remember_refused", &[&status]))
    }

    async fn launcher_login_response(&self, path: &str, token: &str) -> Result<LauncherLogin> {
        let (status, text) = self.post(path, None, Some(token)).await?;
        match status {
            200 => serde_json::from_str(&text).map_err(|_| t("unexpected_answer").into()),
            401 => Err("expired".into()),
            403 => Err(t("banned").into()),
            _ => Err(tf("server_error", &[&status])),
        }
    }

    /// Exchanges the launcher token for a fresh login ticket. Err("expired") when the token is no longer valid.
    pub async fn launcher_login(&self, token: &str) -> Result<LauncherLogin> {
        self.launcher_login_response("/launcher/login/", token).await
    }

    /// Like `launcher_login`, and asks bnetserver to hold the realm's encrypted-mode
    /// packet until the key patch reports ready. Falls back to `/launcher/login/` on
    /// older servers that do not implement `/launcher/play/`.
    pub async fn launcher_play(&self, token: &str) -> Result<LauncherLogin> {
        let (status, text) = self.post("/launcher/play/", None, Some(token)).await?;
        if status == 404 {
            return self.launcher_login(token).await;
        }
        match status {
            200 => serde_json::from_str(&text).map_err(|_| t("unexpected_answer").into()),
            401 => Err("expired".into()),
            403 => Err(t("banned").into()),
            _ => Err(tf("server_error", &[&status])),
        }
    }

    /// Tells bnetserver that the game process has the server key in place.
    pub async fn launcher_ready(&self, token: &str) -> Result<()> {
        let (status, _) = self.post("/launcher/ready/", None, Some(token)).await?;
        match status {
            200 | 404 => Ok(()),
            _ => Err(tf("server_error", &[&status])),
        }
    }

    pub async fn forget(&self, token: &str) {
        let _ = self.post("/launcher/forget/", None, Some(token)).await;
    }
}

fn describe(e: reqwest::Error) -> String {
    if e.is_connect() || e.is_timeout() {
        t("unreachable").into()
    } else {
        tf("network_error", &[&e])
    }
}

/// A post of the website blog, as served by `<website>/api/news`.
#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsItem {
    pub title: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub date: String,
    /// Short teaser for the main screen.
    #[serde(default)]
    pub summary: String,
    /// Full post, opened in the launcher window.
    #[serde(default)]
    pub text: String,
}

/// Новости сервера из статического news.json (публичный сертификат). Относительные ссылки делаются абсолютными.
pub async fn news(website: &str) -> Result<Vec<NewsItem>> {
    let base = website.trim_end_matches('/');
    let client = reqwest::Client::builder().timeout(Duration::from_secs(6)).build().map_err(|e| e.to_string())?;
    let res = client.get(format!("{base}/news.json")).send().await.map_err(describe)?;
    if !res.status().is_success() {
        return Err(tf("no_news", &[&res.status().as_u16()]));
    }
    let mut items: Vec<NewsItem> = res.json().await.map_err(|_| t("unexpected_site").to_string())?;
    for item in &mut items {
        for link in [&mut item.url, &mut item.image] {
            if link.starts_with('/') {
                *link = format!("{base}{link}");
            }
        }
    }
    // newest first; ISO dates (YYYY-MM-DD) sort as strings, the file order is kept for equal dates
    items.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(items)
}

#[derive(serde::Deserialize)]
struct LauncherAvatarPayload {
    ok: bool,
    status: String,
    content_type: Option<String>,
    image: Option<String>,
}

fn avatar_data_url(content_type: Option<&str>, image: Option<&str>) -> Option<String> {
    let content_type = content_type?;
    if !matches!(content_type, "image/jpeg" | "image/png" | "image/webp") {
        return None;
    }
    let image = image?;
    if image.is_empty() || image.len() > 800_000 {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(image.as_bytes()).ok()?;
    if decoded.is_empty() || decoded.len() > 512 * 1024 {
        return None;
    }
    let detected = if decoded.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if decoded.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if decoded.len() >= 12 && &decoded[0..4] == b"RIFF" && &decoded[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    if detected != content_type {
        return None;
    }
    Some(format!(
        "data:{detected};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&decoded)
    ))
}

/// Telegram avatar of the linked launcher account: an image data URL, or None when there is no avatar.
/// The launcher token authenticates the request to our website; Telegram itself is never contacted by the launcher.
pub async fn launcher_avatar(website: &str, token: &str) -> Result<Option<String>> {
    let base = website.trim().trim_end_matches('/');
    if base.is_empty() || token.is_empty() {
        return Ok(None);
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    let res = client
        .post(format!("{base}/avatar"))
        .bearer_auth(token)
        .body("")
        .send()
        .await
        .map_err(describe)?;
    if !res.status().is_success() {
        return Ok(None);
    }
    let bytes = res.bytes().await.map_err(describe)?;
    if bytes.len() > 900_000 {
        return Ok(None);
    }
    let Ok(payload) = serde_json::from_slice::<LauncherAvatarPayload>(&bytes) else {
        return Ok(None);
    };
    if !payload.ok || payload.status != "found" {
        return Ok(None);
    }
    Ok(avatar_data_url(payload.content_type.as_deref(), payload.image.as_deref()))
}

/// True when something accepts TCP connections on address:port.
pub async fn port_open(address: &str, port: u16) -> bool {
    let Ok(addr) = resolve(address, port).await else { return false };
    matches!(tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn avatar_payload_is_validated() {
        let jpeg = b"\xff\xd8\xff\xe0test-avatar";
        let encoded = base64::engine::general_purpose::STANDARD.encode(jpeg);
        let url = avatar_data_url(Some("image/jpeg"), Some(&encoded)).expect("valid jpeg avatar");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(url.trim_start_matches("data:image/jpeg;base64,"))
            .unwrap();
        assert_eq!(decoded, jpeg);
    }

    #[test]
    fn avatar_payload_rejects_wrong_type_and_magic() {
        let jpeg = base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xff\xe0test");
        assert!(avatar_data_url(Some("image/png"), Some(&jpeg)).is_none());
        assert!(avatar_data_url(Some("image/jpeg"), Some("not-base64")).is_none());
        let html = base64::engine::general_purpose::STANDARD.encode(b"<html>");
        assert!(avatar_data_url(Some("image/jpeg"), Some(&html)).is_none());
    }
}
