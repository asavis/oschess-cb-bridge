//! The commands the windows call. Each window's capability file allows only
//! the ones it needs.
//!
//! A synchronous command runs on the event loop's thread, and while one waits
//! there, on the disk or on Windows, the whole tray is dead (#332). So only
//! the commands that read the app's memory or move a window are synchronous;
//! every other one is `async`, and `window_rules` keeps the list.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bridge::engines::{self, Roots};
use bridge::stockfish;
use bridge::{config, engine, folders, token};
use serde::Serialize;
use tauri::{AppHandle, Emitter, WebviewWindow};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use super::autostart::{self, State};
use super::server::{self, Pairing};
use super::{SharedState, channel, engine_updates, reporting, shared, tray, updater, windows};
use crate::choices::{self, Choices, EnginesView, InstallProgress};
use crate::diagnostics::{self, Admit};
use crate::i18n::Lang;
use crate::prefs;
use crate::reports::Report;
use crate::settings::{self, Extra, Failure};
use crate::status::View;
use crate::stockfish_updates::Known;

/// What the settings window shows beside the databases.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    version: &'static str,
    port: u16,
    extras: Vec<Extra>,
    autostart: bool,
    /// Windows' own settings turned starting with Windows off, and only they
    /// turn it on again.
    autostart_blocked: bool,
    auto_update: bool,
    /// Whether new Stockfish releases replace the build the bridge installed (#322).
    stockfish_auto_update: bool,
    /// Whether this build looks for updates at all.
    updates: bool,
    /// Whether the Microsoft Store installed this copy and updates it (#112).
    store: bool,
    /// Whether failure reports go to oschess (#333).
    send_reports: bool,
    /// Whether this build sends reports at all: one without a DSN does not.
    reports: bool,
}

/// A command's answer; a failure goes to the window as a dictionary key and
/// its values ([`Failure`]).
type Answer<T> = Result<T, Failure>;

fn text<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[tauri::command]
pub fn view(shared: SharedState<'_>) -> Result<View, String> {
    if super::faults::on("view-blocks") {
        std::thread::sleep(Duration::from_secs(20));
    }
    if super::faults::on("view-fails") {
        return Err("the fault view-fails".to_string());
    }
    Ok(shared.view())
}

#[tauri::command]
pub async fn open_oschess(app: AppHandle) {
    open_oschess_now(&app);
}

/// Opens the oschess Library's ChessBase section with the pairing link, as
/// the first-run window does (#76): a browser the bridge has not paired yet
/// (another browser, another profile, or after «New code») pairs with nothing
/// to copy, and a paired one reconnects as before. The page reads the link's
/// fragment before anything renders and never sends it to a server.
pub fn open_oschess_now(app: &AppHandle) {
    windows::hide_flyout(app);
    let url = shared(app).pairing().map(|p| p.link).unwrap_or_else(|_| shared(app).section_url());
    let _ = app.opener().open_url(url, None::<&str>);
}

/// Asynchronous, like every command that may open a window: a synchronous
/// command runs on the event loop's thread.
#[tauri::command]
pub async fn open_settings(app: AppHandle, section: Option<String>) {
    windows::open_settings(&app, section.as_deref().unwrap_or("databases"));
}

#[tauri::command]
pub fn hide_flyout(app: AppHandle) {
    windows::hide_flyout(&app);
}

#[tauri::command]
pub fn fit_flyout(app: AppHandle, height: f64) {
    windows::fit_flyout(&app, height);
}

#[tauri::command]
pub async fn settings(app: AppHandle) -> Answer<SettingsView> {
    settings_view(&app)
}

/// Reading after subscribing also catches a change during window creation.
#[tauri::command]
pub fn language(app: AppHandle, window: WebviewWindow) -> &'static str {
    let shared = shared(&app);
    windows::translate_window(&window, &shared.strings);
    shared.strings.lang().code()
}

#[tauri::command]
pub async fn set_language(app: AppHandle, language: String) -> Answer<()> {
    let lang = Lang::from_code(&language).ok_or_else(|| Failure::new("settings.language.invalid"))?;
    let shared = shared(&app);
    let dir = shared.dir()?;
    prefs::update(&dir, |prefs| prefs.language = Some(lang))?;
    shared.strings.set_lang(lang);
    tray::translate(&app);
    windows::translate(&app);
    let _ = app.emit("language", lang.code());
    Ok(())
}

fn settings_view(app: &AppHandle) -> Answer<SettingsView> {
    let shared = shared(app);
    let dir = shared.dir()?;
    let config = config::load_or_create(&shared.config_path()?)?;
    let autostart = autostart::state(app);
    let prefs = prefs::load(&dir);
    Ok(SettingsView {
        version: crate::status::shown_version(env!("CARGO_PKG_VERSION")),
        port: config.port,
        extras: settings::extras(&config),
        autostart: autostart == State::On,
        autostart_blocked: autostart == State::Blocked,
        auto_update: prefs.auto_update,
        stockfish_auto_update: prefs.stockfish_auto_update,
        updates: updater::enabled(app),
        store: channel().is_store(),
        send_reports: prefs.send_reports,
        reports: reporting::available(),
    })
}

/// Asks for a folder, over the window that asked, and adds it; `None` when
/// the user cancelled.
#[tauri::command]
pub async fn add_folder(app: AppHandle, window: WebviewWindow) -> Answer<Option<SettingsView>> {
    let dialog = app.dialog().file().set_title(shared(&app).strings.get("settings.folders.add")).set_parent(&window);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder()).await.map_err(text)?;
    let Some(folder) = picked else { return Ok(None) };
    let folder = folder.into_path().map_err(text)?;
    change_config(&app, |c| settings::with_database(c, folder.clone()))?;
    settings_view(&app).map(Some)
}

#[tauri::command]
pub async fn remove_database(app: AppHandle, path: String) -> Answer<SettingsView> {
    change_config(&app, |c| settings::without_database(c, Path::new(&path)))?;
    settings_view(&app)
}

/// Writes the settings `change` makes to `bridge.toml`, under the lock every
/// change of it takes (`config::update`).
fn change_config(app: &AppHandle, change: impl FnOnce(&config::Config) -> config::Config) -> Result<(), String> {
    config::update(&shared(app).config_path()?, change).map(drop).map_err(String::from)
}

/// The engines on this computer and the chosen one. Reading the engine
/// folders touches the disk, so it runs off the event loop.
#[tauri::command]
pub async fn engines(app: AppHandle) -> Answer<EnginesView> {
    tauri::async_runtime::spawn_blocking(move || engines_view(&app)).await.map_err(text)?
}

fn engines_view(app: &AppHandle) -> Answer<EnginesView> {
    let shared = shared(app);
    let config = config::load_or_create(&shared.config_path()?)?;
    let data = shared.dir()?;
    let newest = KNOWN.newest(stockfish::machine_arch());
    Ok(EnginesView::new(&data, config.engine.as_deref(), found_engines(&data), env!("CARGO_PKG_VERSION"), &newest))
}

/// The engines on this computer and those the bridge installed in its data
/// folder `data`.
pub(super) fn found_engines(data: &Path) -> Vec<engines::Found> {
    engines::find(&Roots { bridge_data: Some(data.to_path_buf()), ..Roots::system() })
}

/// The engine choices and Stockfish installations, in the order
/// [`Choices`] keeps.
pub(super) static CHOICES: Choices = Choices::new();

/// The newest Stockfish release this run knows of (#322).
pub(super) static KNOWN: Known = Known::new();

/// Whether Stockfish is being installed now (#61): an update waits for it.
pub(super) fn installing() -> bool {
    CHOICES.installing()
}

/// Installs the newest official Stockfish a week old, as GitHub's API names
/// it, else the build pinned in this release, then chooses it unless another engine was
/// chosen meanwhile ([`Choices::install`]). The
/// progress goes to the window that asked, the settings or the first-run
/// wizard, as `stockfish-progress` events. A failed installation answers why,
/// in English, inside the message that Stockfish was not installed.
#[tauri::command]
pub async fn install_stockfish(app: AppHandle, window: WebviewWindow) -> Answer<EnginesView> {
    let failed = |message: String| Failure::with("settings.engine.installFailed", message);
    let data = shared(&app).dir().map_err(failed)?;
    let config_path = shared(&app).config_path().map_err(failed)?;
    let label = window.label().to_string();
    let arch = stockfish::machine_arch();
    let known_before = KNOWN.newest(arch);
    let installed = tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let install = || {
            let build = KNOWN.look_up(&stockfish::System, arch, SystemTime::now()).unwrap_or_else(|e| {
                bridge::log!("Stockfish lookup: {e}");
                KNOWN.newest(arch)
            });
            stockfish::install(&data, &build, &stockfish::System, &mut |progress| {
                let _ = window.emit_to(label.as_str(), "stockfish-progress", InstallProgress::from(progress));
            })
            .map_err(String::from)
        };
        CHOICES.install(&config_path, install, |exe| engine::probe(exe).map(drop)).map(drop)
    })
    .await
    .map_err(text)
    .and_then(|installed| installed);
    // A newer release learned of changes what every open window shows.
    if KNOWN.newest(arch) != known_before {
        let _ = app.emit("engines-changed", ());
    }
    installed.map_err(failed)?;
    tauri::async_runtime::spawn_blocking(move || engines_view(&app)).await.map_err(text)?
}

/// Opens the licence of the Stockfish `version` the bridge installed. Only a
/// version is taken from the window; the path is the bridge's own.
#[tauri::command]
pub async fn open_stockfish_licence(app: AppHandle, version: String) -> Answer<()> {
    let licence =
        stockfish::licence(&shared(&app).dir()?, &version).ok_or_else(|| "not a Stockfish version".to_string())?;
    if !licence.is_file() {
        return Err(format!("{} is missing", licence.display()).into());
    }
    // The program that shows it runs outside the Store package (#289).
    let shown = folders::outside(&licence);
    Ok(app.opener().open_path(shown.to_string_lossy(), None::<&str>).map_err(text)?)
}

/// Puts off the Stockfish offer until the next bridge version.
#[tauri::command]
pub async fn dismiss_stockfish_offer(app: AppHandle) -> Answer<EnginesView> {
    choices::dismiss_offer(&shared(&app).dir()?, env!("CARGO_PKG_VERSION"))?;
    tauri::async_runtime::spawn_blocking(move || engines_view(&app)).await.map_err(text)?
}

/// Chooses the engine at `path` once it answers as a UCI engine. A file that
/// does not is refused with its own message. The bridge follows
/// `bridge.toml`, so the running engine stops and the new one serves the next
/// analysis.
#[tauri::command]
pub async fn choose_engine(app: AppHandle, path: String) -> Answer<EnginesView> {
    let program = PathBuf::from(path);
    let config_path = shared(&app).config_path()?;
    tauri::async_runtime::spawn_blocking(move || -> Answer<()> {
        let probe = |p: &Path| engine::probe(p).map(drop).map_err(|_| Failure::new("settings.engine.refused"));
        CHOICES.choose(&config_path, program, probe)
    })
    .await
    .map_err(text)??;
    tauri::async_runtime::spawn_blocking(move || engines_view(&app)).await.map_err(text)?
}

/// Asks for an engine's executable, over the window that asked; `None` when
/// the user cancelled. The page then chooses it with [`choose_engine`],
/// showing that it is being checked (#73): a slow engine start must not look
/// like a hung window.
#[tauri::command]
pub async fn pick_engine(app: AppHandle, window: WebviewWindow) -> Answer<Option<String>> {
    let strings = &shared(&app).strings;
    let dialog = app
        .dialog()
        .file()
        .set_title(strings.get("settings.engine.pick"))
        .add_filter(strings.get("settings.engine.filter"), &["exe"])
        .set_parent(&window);
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file()).await.map_err(text)?;
    let Some(file) = picked else { return Ok(None) };
    let path = file.into_path().map_err(text)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Asynchronous: in the Store channel it waits on Windows' startup task.
#[tauri::command]
pub async fn set_autostart(app: AppHandle, on: bool) -> Answer<SettingsView> {
    switch_autostart(&app, on)?;
    settings_view(&app)
}

/// Turns starting with Windows on or off, moves the menu's tick with it, and
/// answers where it stands.
pub fn switch_autostart(app: &AppHandle, on: bool) -> Result<State, String> {
    let result = autostart::set(app, on);
    tray::show_autostart(app, autostart::state(app) == State::On);
    result
}

#[tauri::command]
pub async fn set_auto_update(app: AppHandle, on: bool) -> Answer<SettingsView> {
    let dir = shared(&app).dir()?;
    prefs::update(&dir, |prefs| prefs.auto_update = on)?;
    settings_view(&app)
}

/// Turned on, it looks for a newer Stockfish at once.
#[tauri::command]
pub async fn set_stockfish_auto_update(app: AppHandle, on: bool) -> Answer<SettingsView> {
    let dir = shared(&app).dir()?;
    prefs::update(&dir, |prefs| prefs.stockfish_auto_update = on)?;
    if on {
        engine_updates::look_now(&app);
    }
    settings_view(&app)
}

/// Turns the failure reports on or off (#333). A report sent by hand from the
/// tray menu goes either way.
#[tauri::command]
pub async fn set_send_reports(app: AppHandle, on: bool) -> Answer<SettingsView> {
    let dir = shared(&app).dir()?;
    prefs::update(&dir, |prefs| prefs.send_reports = on)?;
    if !on {
        reporting::turned_off(&app);
    }
    settings_view(&app)
}

/// Starts a check or returns the existing job; its result stays available.
#[tauri::command]
pub fn check_updates(app: AppHandle) -> crate::updates::Progress {
    updater::look_now(&app)
}

#[tauri::command]
pub fn update_progress() -> crate::updates::Progress {
    updater::progress()
}

#[tauri::command]
pub async fn pairing_code(shared: SharedState<'_>) -> Answer<Pairing> {
    Ok(shared.pairing()?)
}

#[tauri::command]
pub async fn copy_code(app: AppHandle) -> Answer<()> {
    let code = shared(&app).pairing()?.code;
    Ok(app.clipboard().write_text(code).map_err(text)?)
}

/// Makes a new pairing code and restarts the bridge with it: the running
/// server keeps accepting the old one. The restarted bridge opens the pairing
/// link, which pairs the default browser again.
#[tauri::command]
pub async fn new_code(app: AppHandle) -> Answer<()> {
    let dir = shared(&app).dir()?;
    token::replace(&dir).map_err(text)?;
    server::pair_on_next_start(&dir)?;
    restart_soon(app);
    Ok(())
}

/// Saves a new port and restarts the bridge on it, which then opens the
/// pairing link. An invalid port is refused with its own message.
#[tauri::command]
pub async fn set_port(app: AppHandle, port: String) -> Answer<()> {
    let port = settings::parse_port(&port).ok_or(Failure::new("settings.port.error"))?;
    change_config(&app, |c| config::Config { port, ..c.clone() })?;
    // A paired browser looks for the old port; the pairing link carries the new one.
    server::pair_on_next_start(&shared(&app).dir()?)?;
    restart_soon(app);
    Ok(())
}

/// Restarts the app once the command's answer has reached the window.
fn restart_soon(app: AppHandle) {
    let spawned = std::thread::Builder::new().name("restart".into()).spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        app.restart();
    });
    if let Err(e) = spawned {
        bridge::fault!("the app does not restart: no thread: {e}");
    }
}

#[tauri::command]
pub async fn open_pairing(app: AppHandle) -> Answer<()> {
    open_pairing_now(&app);
    Ok(())
}

/// Opens oschess with the pairing link, which connects the browser.
pub fn open_pairing_now(app: &AppHandle) {
    if let Ok(pairing) = shared(app).pairing() {
        let _ = app.opener().open_url(pairing.link, None::<&str>);
    }
}

/// The label comes from the calling webview. Each flyout has its own.
#[tauri::command]
pub fn flyout_checkpoint(state: SharedState<'_>, window: WebviewWindow, step: crate::opening::PageStep) {
    state.openings.observe(window.label(), None, crate::opening::FlyoutStep::Page(step), std::time::Instant::now());
}

/// A window's page has drawn what it shows first (#332): its opening is done.
#[tauri::command]
pub fn window_ready(app: AppHandle, window: WebviewWindow) {
    if super::faults::on("page-not-ready") {
        return;
    }
    shared(&app).openings.ready(window.label());
    windows::page_ready(&app, &window);
}

/// An error in a window's script, which reached no log before (#332), and is
/// reported (#333). A run logs at most `diagnostics::PAGE_ERRORS` of each
/// window.
#[tauri::command]
pub async fn report_ui_error(
    app: AppHandle,
    window: WebviewWindow,
    message: String,
    source: Option<String>,
    line: Option<u32>,
) {
    let label = window.label();
    let admitted = shared(&app).page_errors.admit(label);
    if admitted != Admit::No {
        let logged = diagnostics::page_error_line(label, &message, source.as_deref(), line);
        bridge::log!("{logged}");
        reporting::file(Report::script(label, &logged));
    }
    if admitted == Admit::Last {
        bridge::log!("the {label} page reports too many errors; this run logs no more of them");
    }
}
