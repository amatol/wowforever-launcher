mod api;
mod casc_reuse;
mod config;
// macOS: only the entropy is used (see macos.rs); the rest is kept for its tests
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod dpapi;
mod game;
mod i18n;
mod launcher_update;
#[cfg(target_os = "macos")]
mod macos;
// macOS: no external memory patch (see macos.rs); kept for its tests
#[cfg_attr(not(windows), allow(dead_code, unused_imports))]
mod patcher;
mod system;
#[cfg(target_os = "linux")]
mod steamos;
mod updater;

use config::{Session, Settings};
use i18n::{t, tf};
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
#[cfg(windows)]
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};

#[cfg(windows)]
pub use system::{admin_remove, admin_setup};

static AUTOPLAY: AtomicBool = AtomicBool::new(false);
static QUIT_GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn set_autoplay(value: bool) {
    AUTOPLAY.store(value, Ordering::SeqCst);
}

struct AppState {
    settings: Mutex<Settings>,
    playing: AtomicBool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    settings: Settings,
    email: Option<String>,
    platform: &'static str,
    version: &'static str,
    locales: &'static [&'static str],
    runners: Vec<(String, String)>,
    game_found: bool,
    game_version: Option<String>,
    playing: bool,
    autoplay: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameEvent {
    kind: &'static str,
    message: String,
}

fn emit(app: &AppHandle, kind: &'static str, message: impl Into<String>) {
    let _ = app.emit("game", GameEvent { kind, message: message.into() });
}

fn runners() -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    {
        let mut r = system::list_protons();
        r.push((t("wine_system").into(), "wine".into()));
        r
    }
    #[cfg(not(target_os = "linux"))]
    Vec::new()
}

#[tauri::command]
fn get_state(state: State<AppState>) -> Snapshot {
    let settings = state.settings.lock().unwrap().clone();
    Snapshot {
        game_found: settings.game_found(),
        game_version: config::installed_version(std::path::Path::new(&settings.game_dir)),
        email: Session::load().filter(|s| !s.is_expired()).map(|s| s.email),
        platform: if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" },
        version: launcher_update::current_version(),
        locales: config::LOCALES,
        runners: runners(),
        playing: state.playing.load(Ordering::SeqCst),
        autoplay: AUTOPLAY.load(Ordering::SeqCst),
        settings,
    }
}

#[tauri::command]
fn save_settings(state: State<AppState>, mut settings: Settings) -> Result<(), String> {
    // The launcher works only with our server; ignore any server fields sent
    // by an old UI or a hand-edited settings.json.
    settings.server = Default::default();
    settings.game_dir = config::default_game_dir();
    settings.save().map_err(|e| e.to_string())?;
    *state.settings.lock().unwrap() = settings;
    Ok(())
}

/// Language of the messages sent by the Rust side (the UI resolves "system language" itself).
#[tauri::command]
fn set_language(language: String) {
    i18n::set(&language);
}

/// Language installed with the client in that folder (to preselect it).
#[tauri::command]
fn detect_locale(game_dir: String) -> Option<String> {
    config::installed_locale(std::path::Path::new(&game_dir))
}

#[tauri::command]
async fn login(state: State<'_, AppState>, email: String, password: String) -> Result<String, String> {
    let server = state.settings.lock().unwrap().server.clone();
    let api = api::Api::new(&server).await?;
    let ticket = api.login(email.trim(), &password).await?;
    let token = api.remember(&ticket).await?;
    let expires = token.expires.max(config::session_expires());
    let check = api.launcher_login(&token.token).await?;
    let email = check.email.to_lowercase();
    Session { email: email.clone(), token: token.token, expires }
        .save()
        .map_err(|e| tf("session_save", &[&e]))?;
    Ok(email)
}

#[tauri::command]
async fn logout(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(s) = Session::load() {
        let server = state.settings.lock().unwrap().server.clone();
        if let Ok(api) = api::Api::new(&server).await {
            api.forget(&s.token).await;
        }
    }
    Session::clear();
    Ok(())
}

/// Validates the saved 30-day token and extends it on every launcher start.
/// Returns the account e-mail, or None when the token is expired/revoked.
#[tauri::command]
async fn refresh_session(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let Some(session) = Session::load() else { return Ok(None) };
    if session.is_expired() {
        Session::clear();
        return Ok(None);
    }
    let server = state.settings.lock().unwrap().server.clone();
    let api = api::Api::new(&server).await?;
    match api.launcher_login(&session.token).await {
        Ok(login) => {
            let email = login.email.to_lowercase();
            Session { email: email.clone(), token: session.token, expires: config::session_expires() }
                .save()
                .map_err(|e| tf("session_save", &[&e]))?;
            Ok(Some(email))
        }
        Err(e) if e == "expired" => {
            Session::clear();
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[derive(Serialize)]
struct Status {
    online: bool,
    login: bool,
}

#[tauri::command]
async fn server_status(state: State<'_, AppState>) -> Result<Status, String> {
    let s = state.settings.lock().unwrap().server.clone();
    let (world, bnet) = tokio::join!(api::port_open(&s.address, s.world_port), api::port_open(&s.address, s.bnet_port));
    Ok(Status { online: world, login: bnet })
}

#[tauri::command]
async fn news(state: State<'_, AppState>) -> Result<Vec<api::NewsItem>, String> {
    let website = state.settings.lock().unwrap().server.website.clone();
    if website.is_empty() {
        return Ok(Vec::new());
    }
    api::news(&website).await
}

#[tauri::command]
async fn launcher_avatar(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let Some(session) = Session::load() else { return Ok(None) };
    if session.is_expired() {
        return Ok(None);
    }
    let website = state.settings.lock().unwrap().server.website.clone();
    api::launcher_avatar(&website, &session.token).await
}

#[tauri::command]
fn prepare_client_config(state: State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings.lock().unwrap().clone();
    if !settings.game_found() {
        return Ok(());
    }
    game::write_wtf(&settings)?;
    Ok(())
}

#[tauri::command]
async fn client_status(state: State<'_, AppState>) -> Result<updater::ClientStatus, String> {
    let settings = state.settings.lock().unwrap().clone();
    updater::client_status(&settings).await
}

#[tauri::command]
async fn update_client(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if state.playing.load(Ordering::SeqCst) {
        return Err("Нельзя обновлять клиент во время игры".into());
    }
    let settings = state.settings.lock().unwrap().clone();
    updater::update_client(&app, &settings).await
}

#[tauri::command]
async fn restore_client(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if state.playing.load(Ordering::SeqCst) {
        return Err("Нельзя восстанавливать клиент во время игры".into());
    }
    let settings = state.settings.lock().unwrap().clone();
    updater::restore_client(&app, &settings).await
}

#[tauri::command]
async fn install_client(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if state.playing.load(Ordering::SeqCst) {
        return Err("Нельзя устанавливать клиент во время игры".into());
    }
    let settings = state.settings.lock().unwrap().clone();
    let root = updater::normalize_install_root(Path::new(&settings.game_dir))?;
    updater::install_client(&app, &settings, &root).await?;
    #[cfg(target_os = "macos")]
    {
        let has_app = std::fs::read_dir(&root).ok().is_some_and(|entries| entries.flatten().any(|entry| {
            entry.path().extension().is_some_and(|ext| ext == "app")
        }));
        if !has_app || !root.join("Data").is_dir() {
            return Err("После установки не найден World of Warcraft.app или Data".into());
        }
        let mut current = state.settings.lock().unwrap();
        current.game_dir = root.to_string_lossy().into_owned();
        current.save().map_err(|error| error.to_string())?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let game_dir = root.join("_forever_");
        if !game_dir.join("Wow.exe").is_file() {
            return Err("После установки не найден _forever_/Wow.exe".into());
        }
        let mut current = state.settings.lock().unwrap();
        current.game_dir = config::default_game_dir();
        current.save().map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn launcher_update_status(
    state: State<'_, AppState>,
) -> Result<launcher_update::LauncherUpdateStatus, String> {
    let settings = state.settings.lock().unwrap().clone();
    launcher_update::status(&settings).await
}

#[tauri::command]
async fn install_launcher_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if state.playing.load(Ordering::SeqCst) {
        return Err("Нельзя обновлять лаунчер во время игры".into());
    }
    let settings = state.settings.lock().unwrap().clone();
    launcher_update::install(&app, &settings).await
}

#[tauri::command]
async fn checks(state: State<'_, AppState>) -> Result<system::Checks, String> {
    let settings = state.settings.lock().unwrap().clone();
    tokio::task::spawn_blocking(move || system::check(&settings)).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn repair(state: State<'_, AppState>) -> Result<system::Checks, String> {
    let settings = state.settings.lock().unwrap().clone();
    tokio::task::spawn_blocking(move || {
        system::repair(&settings)?;
        Ok(system::check(&settings))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn hide_launcher(window: tauri::Window) {
    let _ = window.hide();
}

#[tauri::command]
fn show_launcher(window: tauri::Window) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command]
fn quit_launcher(app: AppHandle) {
    app.exit(0);
}

/// Exits the launcher after `seconds`, unless cancelled by `cancel_quit`.
#[tauri::command]
fn schedule_quit(app: AppHandle, seconds: u64) {
    let generation = QUIT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        if QUIT_GENERATION.load(Ordering::SeqCst) == generation {
            app.exit(0);
        }
    });
}

#[tauri::command]
fn cancel_quit() {
    QUIT_GENERATION.fetch_add(1, Ordering::SeqCst);
}

#[tauri::command]
async fn play(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if state.playing.swap(true, Ordering::SeqCst) {
        return Err(t("already_running").into());
    }
    let settings = state.settings.lock().unwrap().clone();
    let result = start(&app, settings).await;
    if result.is_err() {
        state.playing.store(false, Ordering::SeqCst);
    }
    result
}

async fn start(app: &AppHandle, settings: Settings) -> Result<(), String> {
    if !settings.game_found() {
        return Err(t("game_not_found").into());
    }
    let session = Session::load().ok_or(t("login_first"))?;
    if session.is_expired() {
        Session::clear();
        return Err(t("session_expired").into());
    }
    emit(app, "step", t("step_connecting"));
    let api = api::Api::new(&settings.server).await?;
    let login = match api.launcher_play(&session.token).await {
        Err(e) if e == "expired" => {
            Session::clear();
            return Err(t("session_expired").into());
        }
        other => other?,
    };

    emit(app, "step", t("step_preparing"));
    let s = settings.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        game::write_wtf(&s)?;
        #[cfg(target_os = "linux")]
        if !s.server.system_ca {
            system::install_ca_in_prefix(&s)?;
        }
        let account = login.game_accounts.first().map(|a| a.name.clone()).unwrap_or_else(|| "WoW1".into());
        let portal = format!("{}:{}", s.server.portal, s.server.bnet_port);
        #[cfg(not(target_os = "macos"))]
        game::write_launch_options(&s, &portal, &login.login_ticket, &account)?;
        #[cfg(target_os = "macos")]
        macos::write_launch_options(&portal, &login.login_ticket, &account)?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit(app, "log", format!("Портал: {}", settings.server.portal));
    launch(app, settings, session.token).await
}

/// Tells bnetserver that the in-memory key store now carries the server key, so the
/// world connection waiting on `launcher/play` can send EnterEncryptedMode safely.
fn notify_key_ready(app: &AppHandle, server: config::Server, token: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = match api::Api::new(&server).await {
            Ok(api) => api.launcher_ready(&token).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => emit(&app, "log", "Key ready: server notified"),
            Err(e) => emit(&app, "log", format!("Key ready: server notification failed: {e}")),
        }
    });
}

/// macOS: re-signed copy of the game with keypatch.dylib, followed through the library's log.
#[cfg(target_os = "macos")]
async fn launch(app: &AppHandle, settings: Settings, token: String) -> Result<(), String> {
    let (a, s) = (app.clone(), settings.clone());
    let copy = tokio::task::spawn_blocking(move || macos::prepare_copy(&s, |m| emit(&a, "step", m)))
        .await
        .map_err(|e| e.to_string())??;
    emit(app, "step", t("step_launching"));
    let (child, log) = macos::spawn(&settings, &copy)?;
    let app = app.clone();
    let server = settings.server.clone();
    std::thread::spawn(move || {
        emit(&app, "running", t("running"));
        match macos::watch(child, &log, |kind, m| {
            if kind == "ready" {
                notify_key_ready(&app, server.clone(), token.clone());
            }
            emit(&app, kind, m);
        }) {
            Ok(()) => emit(&app, "closed", t("closed")),
            Err(e) => emit(&app, "error", e),
        }
        app.state::<AppState>().playing.store(false, Ordering::SeqCst);
    });
    Ok(())
}

/// SteamOS: the PE helper owns the game process inside the selected prefix.
#[cfg(target_os = "linux")]
async fn launch(app: &AppHandle, settings: Settings, token: String) -> Result<(), String> {
    emit(app, "step", t("step_launching"));
    let launch = game::spawn(&settings)?;
    emit(app, "log", format!("SteamOS keypatch: {}", launch.log.display()));
    emit(app, "log", format!("Proton: {}", launch.runner_log.display()));
    let app = app.clone();
    let server = settings.server.clone();
    std::thread::spawn(move || {
        if steamos::watch(launch, |kind, message| {
            if kind == "ready" {
                notify_key_ready(&app, server.clone(), token.clone());
            }
            emit(&app, kind, message);
        }) {
            app.state::<AppState>().playing.store(false, Ordering::SeqCst);
        }
    });
    Ok(())
}

#[cfg(windows)]
async fn launch(app: &AppHandle, settings: Settings, token: String) -> Result<(), String> {
    emit(app, "step", t("step_launching"));
    let patcher = patcher::Patcher::new(&settings.server.public_key, settings.server.region_group)?;
    let mut child = game::spawn(&settings)?;
    let app = app.clone();
    let server = settings.server.clone();
    std::thread::spawn(move || {
        // reap the started process (on Linux it is umu-run / gamescope, which may exit early)
        let child_pid = child.id();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        let first = wait_for_client(child_pid);
        match first {
            Some(mem) => {
                emit(&app, "running", t("running"));
                patcher.watch(
                    Box::new(mem),
                    |cur| {
                        let other = patcher::find_client()?;
                        let better = !cur.alive() || other.rss() > (current_rss(cur) * 2).max(50 * 1024);
                        (other_pid(&other) != cur.pid() && better).then(|| Box::new(other) as Box<dyn patcher::Memory>)
                    },
                    |ev| match ev {
                        patcher::Event::Log(m) => emit(&app, "log", m),
                        patcher::Event::Ready => {
                            emit(&app, "ready", t("ready"));
                            notify_key_ready(&app, server.clone(), token.clone());
                        }
                        patcher::Event::Closed => {}
                    },
                );
                emit(&app, "closed", t("closed"));
            }
            None => emit(&app, "error", t("not_started")),
        }
        app.state::<AppState>().playing.store(false, Ordering::SeqCst);
    });
    Ok(())
}

use tauri::Manager;

#[cfg(windows)]
fn other_pid(m: &patcher::ProcessMemory) -> u32 {
    use patcher::Memory;
    m.pid()
}

#[cfg(windows)]
fn current_rss(m: &dyn patcher::Memory) -> u64 {
    patcher::ProcessMemory::open(m.pid()).map(|p| p.rss()).unwrap_or(0)
}

#[cfg(windows)]
fn wait_for_client(child_pid: u32) -> Option<patcher::ProcessMemory> {
    #[cfg(windows)]
    if let Some(m) = patcher::ProcessMemory::open(child_pid) {
        return Some(m);
    }
    let _ = child_pid;
    // The client usually starts within a few seconds; 180 s left the UI showing "playing" long
    // after the player had already closed the game when the process was not found at all.
    for _ in 0..60 {
        if let Some(m) = patcher::find_client() {
            return Some(m);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Linux: the old launcher left `92.42.44.9 trinity.actual.battle.net` in /etc/hosts. With the
    // DNS portal (trinity.actual.mmolabs.ru) that entry only makes old clients fail TLS; remove it
    // once, outside Steam Game Mode (no polkit agent there).
    #[cfg(target_os = "linux")]
    std::thread::spawn(|| {
        if std::env::var_os("SteamGameId").is_none() {
            let _ = system::cleanup_legacy_hosts();
        }
    });
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState { settings: Mutex::new(Settings::load()), playing: AtomicBool::new(false) })
        .invoke_handler(tauri::generate_handler![
            get_state, save_settings, set_language, detect_locale, login, logout, server_status, news, launcher_avatar, prepare_client_config, client_status, update_client, restore_client, install_client, launcher_update_status, install_launcher_update, checks, repair, refresh_session, hide_launcher, show_launcher, quit_launcher, schedule_quit, cancel_quit, play
        ])
        .run(tauri::generate_context!())
        .expect("error while running Дримворлд Навсегда");
}
