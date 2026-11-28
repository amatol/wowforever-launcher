//! Settings (game folder, language, Linux runner...), server definition and the saved login session.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Public half of the Ed25519 key built into stock TrinityCore (used by the forever branch too).
pub const STOCK_PUBLIC_KEY: &str = "02596F0D0C061A8B30745988FD72C59E29EC367FB0F341F28E0F08D037BAFC69";
/// Public certificate of the server's private CA (never the key).
pub const CA_PEM: &str = include_str!(concat!(env!("OUT_DIR"), "/forever_root_ca.crt"));

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Server {
    pub name: String,
    /// Host name the client and the certificate use.
    pub portal: String,
    /// Where that host name really is (IP or DNS name of the server).
    pub address: String,
    pub bnet_port: u16,
    pub rest_port: u16,
    pub world_port: u16,
    pub public_key: String,
    pub region_group: u32,
    pub website: String,
    /// Trust the platform root store (Let's Encrypt) instead of the private CA.
    pub system_ca: bool,
}

/// A build-time setting (FOREVER_SERVER_ADDRESS...), set by GitHub Actions from the repository variables.
fn built_in(value: Option<&'static str>, default: &str) -> String {
    value.filter(|v| !v.trim().is_empty()).unwrap_or(default).trim().to_string()
}

/// Your server, from the FOREVER_SERVER_NAME / FOREVER_SERVER_ADDRESS / FOREVER_WEBSITE variables at build time.
/// These values are fixed; the launcher works only with our server.
impl Default for Server {
    fn default() -> Self {
        Self {
            name: built_in(option_env!("FOREVER_SERVER_NAME"), "Дримворлд Навсегда"),
            portal: "trinity.actual.mmolabs.ru".into(),
            address: built_in(option_env!("FOREVER_SERVER_ADDRESS"), "92.42.44.9"),
            bnet_port: 1119,
            rest_port: 8081,
            world_port: 8085,
            public_key: STOCK_PUBLIC_KEY.into(),
            region_group: 8,
            website: built_in(option_env!("FOREVER_WEBSITE"), "https://forever.mmolabs.ru/launcher"),
            system_ca: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LinuxSettings {
    /// Proton folder (run through umu-run) or "wine".
    pub runner: String,
    pub prefix: String,
    pub gamescope: bool,
    pub gamescope_args: String,
    pub keyboard: String,
}

impl Default for LinuxSettings {
    fn default() -> Self {
        Self {
            runner: String::new(),
            prefix: default_prefix().to_string_lossy().into_owned(),
            gamescope: false,
            gamescope_args: "-f".into(),
            keyboard: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub server: Server,
    /// Папка `_forever_` (содержит Wow.exe).
    pub game_dir: String,
    /// textLocale / audioLocale, e.g. frFR.
    pub locale: String,
    /// Launcher language: fr, en, es, pt, or empty for the system language.
    pub language: String,
    pub linux: LinuxSettings,
}

/// Login kept between launches: the 30-day launcher token of the bnetserver, never the password.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub email: String,
    pub token: String,
    pub expires: u64,
}

pub const SESSION_DAYS: u64 = 30;
pub const DAY_SECONDS: u64 = 24 * 60 * 60;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// New expiry after a successful `launcher/login`: bnetserver extends the
/// token by 30 days on every successful exchange.
pub fn session_expires() -> u64 {
    now() + SESSION_DAYS * DAY_SECONDS
}

pub const LOCALES: &[&str] = &["frFR", "enUS", "enGB", "deDE", "esES", "esMX", "itIT", "ptBR", "ruRU", "koKR", "zhCN", "zhTW"];

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(home).join("forever-launcher-app")
}

/// XDG data folder (hidden on SteamOS): Proton prefix and other large state.
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| home().join(".local/share"))
        .join("forever-launcher-app")
}

/// Wine/Proton prefix. It must persist between launches; only its location changed
/// from the visible ~/Games/forever-wow to the standard hidden XDG data folder.
pub fn default_prefix() -> PathBuf {
    data_dir().join("prefix")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn legacy_prefix() -> PathBuf {
    home().join("Games/forever-wow")
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

impl Settings {
    pub fn load() -> Self {
        let mut s: Settings = read_json(&config_dir().join("settings.json")).unwrap_or_default();
        // The launcher is intentionally bound to our server only. Ignore any
        // server/portal values left in an old settings.json.
        s.server = Server::default();
        // The game folder is not configurable: it is always _forever_ next to
        // the launcher EXE (or the launcher's own folder if it is inside it).
        s.game_dir = default_game_dir();
        if s.locale.is_empty() {
            s.locale = installed_locale(Path::new(&s.game_dir)).unwrap_or_else(|| "enUS".into());
        }
        #[cfg(target_os = "linux")]
        {
            // Move only the setting to the hidden XDG location. The old
            // ~/Games/forever-wow folder is deliberately left untouched.
            if s.linux.prefix.trim().is_empty()
                || Path::new(s.linux.prefix.trim_end_matches('/')) == legacy_prefix()
            {
                s.linux.prefix = default_prefix().to_string_lossy().into_owned();
            }
            // empty, or "wine" saved on a PC that has no wine (SteamOS): pick a Proton from Steam
            if s.linux.runner.is_empty() || (s.linux.runner == "wine" && !crate::system::which("wine")) {
                s.linux.runner = crate::system::default_runner();
            }
            if s.linux.keyboard.is_empty() {
                s.linux.keyboard = crate::system::keyboard_layout();
            }
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_private(&config_dir().join("settings.json"), &serde_json::to_vec_pretty(self).unwrap())
    }

    /// Wow.exe (Windows, Linux/Wine).
    pub fn exe(&self) -> PathBuf {
        game_binary(Path::new(&self.game_dir))
    }

    pub fn game_found(&self) -> bool {
        !self.game_dir.is_empty() && self.exe().exists()
    }
}

impl Session {
    pub fn is_expired(&self) -> bool {
        self.expires <= now()
    }

    pub fn load() -> Option<Self> {
        read_json::<Session>(&config_dir().join("session.json")).filter(|s| !s.token.is_empty())
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_private(&config_dir().join("session.json"), &serde_json::to_vec(self).unwrap())
    }

    pub fn clear() {
        let _ = std::fs::remove_file(config_dir().join("session.json"));
    }
}

/// Language the client was installed with, from the Tags column of .build.info next to the game folder.
pub fn installed_locale(game_dir: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    let info = std::fs::read_to_string(game_dir.join(".build.info"))
        .or_else(|_| std::fs::read_to_string(game_dir.parent().unwrap_or(game_dir).join(".build.info")))
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let info = std::fs::read_to_string(game_dir.parent()?.join(".build.info")).ok()?;
    let line = info.lines().find(|l| l.contains("wowf"))?;
    LOCALES.iter().find(|l| line.contains(&format!("{l} text"))).map(|l| l.to_string())
}

/// Full client version (e.g. 1.60.1.70450), from the Version column of .build.info next to the game folder.
pub fn installed_version(game_dir: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    let info = std::fs::read_to_string(game_dir.join(".build.info"))
        .or_else(|_| std::fs::read_to_string(game_dir.parent().unwrap_or(game_dir).join(".build.info")))
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let info = std::fs::read_to_string(game_dir.parent()?.join(".build.info")).ok()?;
    let mut lines = info.lines();
    let header: Vec<&str> = lines.next()?.split('|').map(|c| c.split('!').next().unwrap_or("")).collect();
    let version = header.iter().position(|c| *c == "Version")?;
    let product = header.iter().position(|c| *c == "Product")?;
    lines
        .map(|l| l.split('|').collect::<Vec<_>>())
        .find(|row| row.get(product) == Some(&"wowf"))
        .and_then(|row| row.get(version).map(|v| v.to_string()))
        .filter(|v| !v.is_empty())
}

#[cfg(not(target_os = "macos"))]
fn game_binary(dir: &Path) -> PathBuf {
    dir.join("Wow.exe")
}

/// Re-signed copy of the game app that the launcher starts on macOS (see macos.rs), next to the original.
#[cfg(target_os = "macos")]
pub const MAC_COPY_NAME: &str = "World of Warcraft Forever.app";

/// The first .app in the folder (the Classic beta app name is not fixed), other than the launcher's copy.
#[cfg(target_os = "macos")]
fn game_binary(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir)
        .ok()
        .and_then(|d| {
            let mut apps: Vec<PathBuf> = d
                .flatten()
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    !name.starts_with('.') && name != MAC_COPY_NAME
                })
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "app"))
                .collect();
            apps.sort();
            apps.into_iter().next()
        })
        .unwrap_or_else(|| dir.join("World of Warcraft.app"))
}

/// Папка `_forever_` рядом с EXE лаунчера. Если лаунчер уже лежит внутри
/// `_forever_`, используем её саму.
pub fn default_game_dir() -> String {
    #[cfg(target_os = "macos")]
    {
        return home()
            .join("Applications/World of Warcraft/_forever_")
            .to_string_lossy()
            .into_owned();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let base = launcher_path()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(home);
        let inside = base
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.eq_ignore_ascii_case("_forever_"))
            .unwrap_or(false);
        let game = if inside { base } else { base.join("_forever_") };
        game.to_string_lossy().into_owned()
    }
}

/// The launcher file the player started. Linux AppImage: the .AppImage itself (`$APPIMAGE`), not the binary
/// inside its temporary mount.
pub fn launcher_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = appimage_path() {
        return Some(appimage);
    }
    std::env::current_exe().ok()
}

#[cfg(target_os = "linux")]
pub fn appimage_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file())
}

#[allow(dead_code)]
fn detect_game_dir() -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    for root in ["C:\\Program Files (x86)", "C:\\Program Files", "D:\\", "D:\\Games", "E:\\", "E:\\Games"] {
        candidates.push(Path::new(root).join("World of Warcraft").join("_forever_"));
    }
    #[cfg(target_os = "macos")]
    for root in ["/Applications/World of Warcraft", &home().join("Applications/World of Warcraft").to_string_lossy()] {
        candidates.push(Path::new(root).join("_forever_"));
    }
    #[cfg(target_os = "linux")]
    {
        // a Lutris entry that already points at WowB.exe
        if let Ok(dir) = std::fs::read_dir(home().join(".local/share/lutris/games")) {
            for entry in dir.flatten() {
                if let Ok(text) = std::fs::read_to_string(entry.path()) {
                    for line in text.lines() {
                        if let Some(exe) = line.trim().strip_prefix("exe:") {
                            let exe = exe.trim().trim_matches(|c| c == '\'' || c == '"');
                            if exe.to_ascii_lowercase().ends_with("wow.exe") {
                                if let Some(parent) = Path::new(exe).parent() {
                                    candidates.push(parent.to_path_buf());
                                }
                            }
                        }
                    }
                }
            }
        }
        for p in ["Games/battlenet/drive_c/Program Files (x86)/World of Warcraft/_forever_",
                  "Games/World of Warcraft/_forever_"] {
            candidates.push(home().join(p));
        }
    }
    candidates.into_iter().find(|p| game_binary(p).exists()).map(|p| p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proton_prefix_is_hidden_and_not_in_games() {
        let prefix = default_prefix();
        assert!(prefix.ends_with("forever-launcher-app/prefix"));
        assert!(!prefix.to_string_lossy().contains("/Games/"));
        assert!(!prefix.to_string_lossy().contains("\\Games\\"));
    }

    #[test]
    fn legacy_prefix_is_recognized_only_for_migration() {
        assert_eq!(legacy_prefix(), home().join("Games/forever-wow"));
    }
}
