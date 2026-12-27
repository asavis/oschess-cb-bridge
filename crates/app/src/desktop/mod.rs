//! The Tauri app: the tray mark and its menu, the status flyout, the settings
//! and first-run windows, and the commands the windows call. Windows only.

mod alerts;
mod autostart;
mod commands;
mod engine_updates;
mod faults;
mod notices;
mod package;
mod reporting;
mod server;
mod session;
mod store_updates;
mod system;
mod tray;
mod updater;
mod watchdog;
mod windows;

use std::sync::{Arc, OnceLock};

use tauri::{Emitter, Manager, RunEvent};
use tauri_plugin_autostart::MacosLauncher;

use crate::busy::BUSY;
use crate::channel::Channel;
use crate::diagnostics;
use crate::i18n::Strings;
use crate::launch::{self, AUTOSTART_ARG};
use crate::reports::{Kind, Report};
use crate::status::{Asked, IDLE_TICK, Pace, Problem, TICK, View};
use server::Shared;

/// The channel, asked of Windows once.
static CHANNEL: OnceLock<Channel> = OnceLock::new();

/// Where this copy came from: the NSIS installer or the Microsoft Store (#112).
pub(crate) fn channel() -> &'static Channel {
    CHANNEL.get_or_init(package::channel)
}

/// Starts the app again with the argument of a start by Windows and ends this
/// process ([`launch::lacks_argument`]). It never goes on without the
/// argument: a running bridge would open oschess for it.
fn start_with_argument() -> ! {
    let started = std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).args(std::env::args_os().skip(1)).arg(AUTOSTART_ARG).spawn());
    match started {
        Ok(_) => std::process::exit(0),
        Err(e) => cannot_start(format!("the app cannot start again as started by Windows: {e}"), line!()),
    }
}

/// Logs and reports the failure `line` met at the source line `at`, and ends
/// the app.
fn cannot_start(line: String, at: u32) -> ! {
    // The log may not be open yet: the app can fail before the bridge
    // starts.
    if let Ok(dir) = bridge::start::data_dir() {
        bridge::log::open(&dir);
    }
    bridge::log!("{line}");
    // Filed and sent before the exit: nothing sends it after (#342).
    let fingerprint = format!("{}:{at}", diagnostics::source_file(file!()));
    reporting::file_at_exit(Report { opening: None, kind: Kind::Error, message: line, tags: vec![], fingerprint });
    std::process::exit(1);
}

pub fn run() {
    crate::diagnostics::install_runtime_logger();
    log_panics();
    let prefs = bridge::start::data_dir().ok().map(|dir| crate::prefs::load(&dir)).unwrap_or_default();
    let strings = Strings::new(prefs.language(system::display_language()));
    let arguments: Vec<_> = std::env::args_os().collect();
    let activation = channel().is_store().then(package::activation);
    if launch::lacks_argument(&arguments, activation) {
        start_with_argument();
    }
    let by_windows = launch::by_windows(&arguments, activation);
    let context = tauri::generate_context!();
    let mut builder = tauri::Builder::default()
        // First: a second start hands over to this one and exits.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A second start before this one finished starting has nothing to
            // open yet, and one by Windows opens nothing (#408).
            if app.try_state::<Arc<Shared>>().is_some() && !launch::by_argument(&args) {
                commands::open_oschess_now(app);
            }
        }))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![AUTOSTART_ARG])))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init());
    // Only with a real key in tauri.conf.json: the placeholder keeps updates
    // off. The Store's package looks through the Store instead (#153).
    if let Some(updater) = updater::plugin(context.config()).filter(|_| !channel().is_store()) {
        builder = builder.plugin(updater);
    }
    let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        commands::view,
        commands::open_oschess,
        commands::open_settings,
        commands::hide_flyout,
        commands::fit_flyout,
        commands::settings,
        commands::language,
        commands::set_language,
        commands::add_folder,
        commands::remove_database,
        commands::engines,
        commands::choose_engine,
        commands::pick_engine,
        commands::install_stockfish,
        commands::dismiss_stockfish_offer,
        commands::open_stockfish_licence,
        commands::set_autostart,
        commands::set_auto_update,
        commands::set_stockfish_auto_update,
        commands::set_send_reports,
        commands::pairing_code,
        commands::copy_code,
        commands::new_code,
        commands::set_port,
        commands::open_pairing,
        commands::check_updates,
        commands::update_progress,
        commands::flyout_checkpoint,
        commands::window_ready,
        commands::report_ui_error,
    ];
    let app = builder
        // What the event loop runs, for its watchdog (#332). An asynchronous
        // command only starts here; a synchronous one runs inside the mark.
        .invoke_handler(move |invoke| {
            let _busy = BUSY.mark(format!("the command {}", invoke.message.command()));
            handler(invoke)
        })
        // The plugins set up first, so a second start has handed over and
        // exited before this one touches the port.
        .setup(move |app| {
            let _busy = BUSY.mark("the start");
            // First: an end of the session during the start ends the bridge too (#340).
            session::start(app.handle());
            // As Tauri asked a moment ago, while it started: its answer stays
            // until the app ends, and so does this one (#389).
            windows::look_for_webview2();
            let started = Shared::start(strings);
            let shared = Arc::new(started.shared);
            app.manage(shared.clone());
            // Before any window is built: a failure of the first ones is reported too.
            reporting::start(app.handle());
            tray::create(app.handle())?;
            if started.first_run {
                windows::open_first_run(app.handle());
            }
            if started.pair {
                commands::open_pairing_now(app.handle());
            }
            // Before the updater's start, which removes the note of an install.
            let start = launch::Start {
                by_windows,
                after_update: shared.dir().is_ok_and(|dir| crate::updates::after_install(&dir)),
                shows: started.first_run || started.pair,
            };
            if launch::opens_flyout(start) {
                windows::open_flyout(app.handle());
            }
            watch(app.handle().clone(), shared);
            watchdog::start(app.handle());
            updater::start(app.handle());
            engine_updates::start(app.handle());
            Ok(())
        })
        .on_window_event(windows::on_event)
        .build(context);
    match app {
        Ok(app) => app.run(|_, event| {
            // Closing the last window keeps the bridge running in the tray;
            // only «Quit» ends it.
            if let RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        }),
        Err(e) => cannot_start(format!("the app cannot start: {e}"), line!()),
    }
}

/// Writes every panic to the log and reports it (#333), then hands it to
/// the hook before (#332). The tray app has no standard error, where the
/// default hook writes, so a panic in a worker, such as the one building a
/// window, left no trace.
fn log_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info.location().map(|l| (l.file(), l.line()));
        let line = diagnostics::panic_line(thread.name(), location, info.payload_as_str().unwrap_or(""));
        bridge::log!("{line}");
        let at = location.map_or_else(String::new, |(file, line)| format!("{}:{line}", diagnostics::source_file(file)));
        reporting::file(Report { opening: None, kind: Kind::Panic, message: line, tags: vec![], fingerprint: at });
        before(info);
    }));
}

/// Follows the bridge: redraws the tray mark when the state, the taskbar
/// theme or the display scale changes, sends the windows the new view, and
/// tells the user once when a problem appears. It ticks once a second while a
/// window is open or the bridge works, and every five seconds otherwise, woken
/// sooner when a look is asked for. It takes the bridge's snapshot, which
/// looks at every database, only when [`Pace`] says so: an idle bridge takes
/// none (#365).
fn watch(app: tauri::AppHandle, shared: Arc<Shared>) {
    let spawned = std::thread::Builder::new().name("bridge-status".into()).spawn(move || {
        let mut last: Option<View> = None;
        let mut drawn = String::new();
        let mut pace = Pace::default();
        let mut asked = Asked::Nothing;
        loop {
            let shown = app.webview_windows().values().any(|w| w.is_visible().unwrap_or(false));
            let pulse = shared.pulse();
            if shown || asked != Asked::Nothing {
                shared.touch();
            }
            let due = pace.due(std::time::Instant::now(), shown, asked, pulse);
            let view = if due { shared.current_view() } else { last.clone().unwrap_or_else(|| shared.view()) };
            let theme = system::taskbar_theme();
            let scale = app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor());
            let key = tray::update(&app, &shared.strings, &view, theme, scale, &drawn);
            drawn = key;
            if last.as_ref() != Some(&view) {
                if view.problem.is_some() && last.as_ref().is_none_or(|l| l.problem.is_none()) {
                    notify_problem(&app, &shared.strings, &view);
                }
                // The view is stored before it is announced: a window that
                // subscribes and then reads the view either hears this event
                // or reads it, and never misses it between the two (#130).
                shared.set_view(view.clone());
                let _ = app.emit("view", &view);
                last = Some(view);
            }
            asked = shared.wait_asked(if shown || pulse.is_some_and(|p| p.working()) { TICK } else { IDLE_TICK });
        }
    });
    if let Err(e) = spawned {
        bridge::fault!("no status thread: {e}");
    }
}

fn notify_problem(app: &tauri::AppHandle, strings: &Strings, view: &View) {
    let (title, body) = match &view.problem {
        Some(Problem::PortBusy { port }) => (
            strings.fill("toast.portBusy.title", &[("port", &port.to_string())]),
            strings.get("toast.portBusy.body").to_string(),
        ),
        _ => (strings.get("toast.stopped.title").to_string(), strings.get("toast.stopped.body").to_string()),
    };
    notices::notify(app, title, &body);
}

/// The shared state, as the commands receive it.
pub(crate) type SharedState<'a> = tauri::State<'a, Arc<Shared>>;

/// The shared state from anywhere that holds the app.
pub(crate) fn shared(app: &tauri::AppHandle) -> Arc<Shared> {
    app.state::<Arc<Shared>>().inner().clone()
}
