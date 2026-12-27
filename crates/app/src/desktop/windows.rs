//! The app's three windows: the status flyout by the tray, the settings
//! window and the first-run wizard. Each page is a file in `ui/`, told its
//! language by a `lang` parameter.
//!
//! Every window is built by [`spawn_window`], on a worker thread. On Windows,
//! building a WebView on the thread that runs the event loop deadlocks, and a
//! synchronous command, a menu handler and a tray handler all run there
//! (Tauri's `WebviewWindowBuilder::new`, "Known issues"). A test in
//! `crate::window_rules` keeps it so.
//!
//! Opening a window is followed stage by stage (#332, `crate::opening`): a
//! window that exceeds its creation or page deadline is logged with the
//! stage it stopped at, and the user is told so in a native message. Before,
//! the click did nothing and left nothing in the log. Where no WebView2
//! Runtime was found as the app started, no window is built, and the user is
//! told what to install (#389).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Rect, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    Window, WindowEvent, Wry,
};

use super::{alerts, faults, reporting, shared, tray, watchdog};
use crate::i18n::Strings;
use crate::launch::{self, Area};
use crate::opening::{self, Check, FlyoutClick, LIMIT, Opening, Stage, WebView2AtStart};
use crate::reports::{Kind, Report};
use crate::status::Asked;
use bridge::sync::lock;

/// Translate native titles as well as the documents inside their webviews.
pub fn translate(app: &AppHandle) {
    let shared = shared(app);
    for window in app.webview_windows().values() {
        translate_window(window, &shared.strings);
    }
}

pub fn translate_window(window: &WebviewWindow, strings: &Strings) {
    let title = match window.label() {
        SETTINGS => strings.get("window.settings"),
        label if is_flyout(label) => strings.get("window.flyout"),
        FIRST_RUN => strings.get("window.firstRun"),
        _ => return,
    };
    if let Err(e) = window.set_title(title) {
        bridge::fault!("the {} window's title: {e}", window.label());
    }
}

/// The start of the label of every window of the flyout, which has a number
/// of its own after it ([`FlyoutLife`]).
pub const FLYOUT: &str = "flyout-";

fn flyout_label(flyout: u64) -> String {
    format!("{FLYOUT}{flyout}")
}

fn is_flyout(label: &str) -> bool {
    label.starts_with(FLYOUT)
}

fn flyout_number(label: &str) -> Option<u64> {
    label.strip_prefix(FLYOUT)?.parse().ok()
}
pub const SETTINGS: &str = "settings";
pub const FIRST_RUN: &str = "first-run";

/// The flyout's width, and its height until the page measures itself.
const FLYOUT_WIDTH: f64 = 380.0;
const FLYOUT_HEIGHT: f64 = 480.0;
/// The gap between the flyout and the taskbar or the screen's edge.
const MARGIN: f64 = 12.0;
/// A click on the tray mark takes the focus from the open flyout first; a
/// click this soon after that must not open it again.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// How long a window destroyed to be built again may take to be gone.
const GONE_WAIT: Duration = Duration::from_secs(5);

/// Keep a hidden flyout's renderer at normal priority while it draws. All
/// windows share a WebView2 environment and must use the same options.
/// Explicit arguments replace wry's defaults: compare its `create_environment`
/// switches with these when upgrading wry.
const BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --disable-renderer-backgrounding";

type Builder<'a> = WebviewWindowBuilder<'a, Wry, AppHandle>;

/// A window to build: its label, its page in `ui/` with the page's query, its
/// title in the app's language, and the rest of its look.
struct Spec {
    label: String,
    /// Which flyout it is, when it is one.
    flyout: Option<u64>,
    page: &'static str,
    query: String,
    title: String,
    /// The smallest size a user may give it, on a screen with room for that.
    smallest: Option<(f64, f64)>,
    configure: fn(Builder<'_>) -> Builder<'_>,
}

/// Builds the window of `spec` on a worker thread, unless it exists already,
/// and watches it get ready.
fn spawn_window(app: &AppHandle, spec: Spec) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if app.get_webview_window(&spec.label).is_some() {
            return;
        }
        // Where WebView2 cannot draw it, nothing is built: the window would
        // never load (#389).
        if !webview2_found(&app, &spec) {
            return;
        }
        // A second click while the window is being built builds nothing.
        let Some(attempt) = shared(&app).openings.request(&spec.label, Instant::now()) else { return };
        watch_opening(&app, spec.label.clone(), spec.flyout, attempt);
        if faults::on("build-hangs") {
            std::future::pending::<()>().await;
        }
        match build_window(&app, &spec, attempt) {
            Ok(window) => {
                let state = shared(&app);
                state.openings.built(&spec.label, attempt, Instant::now());
                // The worker has a handle. The event loop processes our marker
                // after the queued native creation, even when WebView2 fails.
                let label = spec.label.clone();
                if let Err(e) = app.run_on_main_thread(move || {
                    state.openings.created(&label, attempt, Instant::now());
                    if let Some(smallest) = spec.smallest
                        && let Err(e) = limit(&window, smallest)
                    {
                        bridge::log!("the {label} window has no smallest size: {e}");
                    }
                }) {
                    bridge::log!("the {} window creation checkpoint: {e}", spec.label);
                }
                if let Some(flyout) = spec.flyout {
                    flyout_built(&app, flyout);
                }
            }
            Err(e) => {
                let line = format!("the {} window: {e}", spec.label);
                bridge::log!("{line}");
                if let Some(opening) = shared(&app).openings.failed(&spec.label, attempt) {
                    failed_to_open(&app, &spec.label, spec.flyout, opening, &line, Instant::now());
                }
            }
        }
    });
}

/// What the WebView2 loader answered as the app started (#389).
static WEBVIEW2: WebView2AtStart = WebView2AtStart::new();

/// Asks the WebView2 loader for the runtime, as Tauri has just asked it while
/// it started, and keeps the answer. Call it as the app starts, before any
/// window is built.
pub fn look_for_webview2() {
    WEBVIEW2.remember(webview2_now);
}

fn webview2_now() -> Result<String, String> {
    if faults::on("no-webview2") {
        return Err("the fault no-webview2".to_string());
    }
    tauri::webview_version().map_err(|e| e.to_string())
}

/// Whether WebView2 can draw `spec`'s window (`opening::webview2_found`),
/// from the loader's answer at the start. Where it cannot, that is logged and
/// reported, and the user is told why in a native message, with the report's
/// code, copied. As in [`failed_to_open`], a flyout no click waits for any
/// more is reported and not shown.
fn webview2_found(app: &AppHandle, spec: &Spec) -> bool {
    let lookup = WEBVIEW2.answer(webview2_now);
    // Every flyout under one name in the report.
    let window = if spec.flyout.is_some() { "flyout" } else { spec.label.as_str() };
    let file = |report: Report| {
        bridge::log!("{}", report.message);
        reporting::file(report)
    };
    let tell = |title: &str, text: &str, code: Option<&str>| {
        // The click is answered here.
        if spec.flyout.is_some_and(|flyout| !flyout_failed(app, flyout)) {
            return;
        }
        if let Some(code) = code {
            reporting::copy(app, code);
        }
        alerts::warn(title, text);
    };
    opening::webview2_found(lookup, window, &shared(app).strings, file, tell)
}

fn build_window(app: &AppHandle, spec: &Spec, attempt: u64) -> Result<WebviewWindow, String> {
    if faults::on("build-fails") {
        return Err("the fault build-fails".to_string());
    }
    let lang = shared(app).strings.lang().code();
    let url = WebviewUrl::App(format!("{}.html?lang={lang}{}", spec.page, spec.query).into());
    let builder = WebviewWindowBuilder::new(app, &spec.label, url)
        .title(spec.title.as_str())
        .additional_browser_args(BROWSER_ARGS);
    let builder = if spec.flyout.is_some() {
        let navigation = shared(app);
        let document = navigation.clone();
        let label = spec.label.clone();
        let document_label = label.clone();
        builder
            .on_navigation(move |url| {
                if url.path() == "/flyout.html" {
                    navigation.openings.observe(&label, Some(attempt), opening::FlyoutStep::Navigation, Instant::now());
                }
                true
            })
            .on_web_resource_request(move |request, response| {
                if request.uri().path() == "/flyout.html" {
                    document.openings.observe(
                        &document_label,
                        Some(attempt),
                        opening::FlyoutStep::Document(response.status().as_u16()),
                        Instant::now(),
                    );
                }
            })
    } else {
        builder
    };
    (spec.configure)(builder).build().map_err(|e| e.to_string())
}

/// Keeps `window` from being made smaller than `smallest`. Set once it is open,
/// as a builder's minimum holds against `prevent_overflow` too and would push
/// the window under the taskbar of a small screen (#412). Called on the event
/// loop: anywhere else its size is known only after the native creation.
fn limit(window: &WebviewWindow, smallest: (f64, f64)) -> tauri::Result<()> {
    let opened = window.inner_size()?.to_logical::<f64>(window.scale_factor()?);
    let (width, height) = opening::smallest_size(smallest, (opened.width, opened.height));
    window.set_min_size(Some(tauri::LogicalSize::new(width, height)))
}

/// Watches native creation and then the page's first draw from a worker thread.
fn watch_opening(app: &AppHandle, label: String, flyout: Option<u64>, attempt: u64) {
    let (watched, name) = (app.clone(), label.clone());
    let spawned = std::thread::Builder::new().name("window-watch".into()).spawn(move || {
        loop {
            let now = Instant::now();
            match shared(&watched).openings.check(&label, attempt, now) {
                Check::Done => return,
                Check::Wait(wait) => std::thread::sleep(wait),
                Check::Overdue(opening) => {
                    let elapsed = opening.elapsed(now).as_secs();
                    let line = format!("the {label} window stopped at \"{}\" after {elapsed} s", opening.stage.name());
                    bridge::log!("{line}");
                    failed_to_open(&watched, &label, flyout, opening, &line, now);
                    return;
                }
            }
        }
    });
    if let Err(e) = spawned {
        bridge::fault!("the {name} window is not watched: {e}");
    }
}

/// Reports that `label`'s window did not open (#333), its log `line` the
/// report's message, and tells the user in a native message how far it got,
/// with the report's code, copied. A flyout no click waits for any more is
/// reported and not shown: nobody is waiting for it.
fn failed_to_open(app: &AppHandle, label: &str, flyout: Option<u64>, opening: Opening, line: &str, now: Instant) {
    let stage = opening.stage;
    // Every flyout under one name in the report.
    let label = if flyout.is_some() { "flyout" } else { label };
    let code = reporting::file(Report {
        kind: Kind::Window,
        opening: Some(opening.timing(now, watchdog::heartbeat_age(now))),
        message: line.to_string(),
        tags: vec![("window", label.to_string()), ("stage", stage.name().to_string())],
        fingerprint: format!("{label} {}", stage.name()),
    });
    let shared = shared(app);
    let strings = &shared.strings;
    // The click is answered here, and the window its page failed in goes.
    let waited = flyout.is_some_and(|flyout| flyout_failed(app, flyout));
    let what = match label {
        SETTINGS => strings.get("failure.window.settings"),
        FIRST_RUN => strings.get("failure.window.firstRun"),
        "flyout" if waited => strings.get("failure.window.flyout"),
        _ => return,
    };
    let why = match stage {
        Stage::Requested => strings.get("failure.stage.requested"),
        Stage::Built => strings.get("failure.stage.built"),
        Stage::Ready => return,
    };
    let mut text = format!("{what}\n\n{why}\n\n{}", strings.get("failure.advice"));
    if let Some(code) = code {
        reporting::copy(app, &code);
        text.push_str("\n\n");
        text.push_str(&strings.fill("failure.code", &[("code", &code)]));
    }
    alerts::warn(strings.get("failure.title"), &text);
}

/// The window of flyout number `flyout`, hidden when built: it shows once its
/// page is ready.
fn flyout_spec(app: &AppHandle, flyout: u64) -> Spec {
    Spec {
        label: flyout_label(flyout),
        flyout: Some(flyout),
        page: "flyout",
        query: String::new(),
        title: shared(app).strings.get("window.flyout").to_string(),
        smallest: None,
        configure: |b| {
            b.inner_size(FLYOUT_WIDTH, FLYOUT_HEIGHT)
                .decorations(false)
                .resizable(false)
                .skip_taskbar(true)
                .always_on_top(true)
                .shadow(true)
                .visible(false)
        },
    }
}

/// Opens the flyout by the tray mark at `rect`, or closes it when it is open.
/// The flyout exists only while someone uses it, as its WebView2 processes
/// hold some 200 MB (#365): a click builds it, and it shows when its page is
/// ready ([`page_ready`]). Which one is wanted is [`FlyoutLife`]'s, decided
/// here on the event loop's thread.
pub fn toggle_flyout(app: &AppHandle, rect: Rect) {
    let shared = shared(app);
    let anchor = physical(app, rect);
    let click = {
        let mut flyout = lock(&shared.flyout);
        if !flyout.life.shown() && flyout.hidden_at.is_some_and(|t| t.elapsed() < REOPEN_GUARD) {
            return;
        }
        flyout.anchor = Some(anchor);
        flyout.life.click()
    };
    match click {
        FlyoutClick::Build(flyout) => {
            shared.ask(Asked::Window);
            spawn_window(app, flyout_spec(app, flyout));
        }
        FlyoutClick::Close(flyout) => destroy_flyout(app, flyout),
        FlyoutClick::Wait => {}
    }
}

/// `rect` in physical pixels: x, y, width, height.
fn physical(app: &AppHandle, rect: Rect) -> (f64, f64, f64, f64) {
    let scale = app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor());
    let at = rect.position.to_physical::<f64>(scale);
    let size = rect.size.to_physical::<f64>(scale);
    (at.x, at.y, size.width, size.height)
}

/// Opens the flyout at a start by hand (#408), as a click on the tray mark
/// does. No click tells where the mark is, so [`show_flyout`] asks.
pub fn open_flyout(app: &AppHandle) {
    let shared = shared(app);
    let click = lock(&shared.flyout).life.click();
    if let FlyoutClick::Build(flyout) = click {
        shared.ask(Asked::Window);
        spawn_window(app, flyout_spec(app, flyout));
    }
}

/// Destroys flyout number `flyout`, if its window is there.
fn destroy_flyout(app: &AppHandle, flyout: u64) {
    if let Some(window) = app.get_webview_window(&flyout_label(flyout))
        && let Err(e) = window.destroy()
    {
        bridge::log!("the flyout could not be destroyed: {e}");
    }
}

/// Puts the flyout by the tray mark and shows it.
fn show_flyout(app: &AppHandle, window: &WebviewWindow) {
    let shared = shared(app);
    let clicked = lock(&shared.flyout).anchor;
    let anchor = clicked.or_else(|| tray::rect(app).map(|rect| physical(app, rect)));
    lock(&shared.flyout).anchor = anchor;
    place(window, anchor);
    if let Err(e) = window.show().and_then(|()| window.set_focus()) {
        bridge::fault!("the flyout cannot be shown: {e}");
    }
}

/// A page has drawn: the flyout someone waits for shows, and any other goes.
pub fn page_ready(app: &AppHandle, window: &WebviewWindow) {
    let Some(flyout) = flyout_number(window.label()) else { return };
    if lock(&shared(app).flyout).life.ready(flyout) {
        show_flyout(app, window);
    } else {
        destroy_flyout(app, flyout);
    }
}

/// Flyout number `flyout` has been built: decided on the event loop's thread,
/// a window nobody wants any more goes.
fn flyout_built(app: &AppHandle, flyout: u64) {
    let handle = app.clone();
    let queued = app.run_on_main_thread(move || {
        if lock(&shared(&handle).flyout).life.unwanted(flyout) {
            destroy_flyout(&handle, flyout);
        }
    });
    if let Err(e) = queued {
        bridge::fault!("the flyout's build is not followed: {e}");
    }
}

/// Flyout number `flyout` failed to open: decided on the event loop's thread,
/// where the clicks are handled, it goes unless it is showing after all.
/// Whether a click waited for it, to be told. Call it off that thread: it
/// waits for the answer.
fn flyout_failed(app: &AppHandle, flyout: u64) -> bool {
    let (answer, answered) = mpsc::channel();
    let handle = app.clone();
    let queued = app.run_on_main_thread(move || {
        let failed = lock(&shared(&handle).flyout).life.failed(flyout);
        if failed.is_some() {
            destroy_flyout(&handle, flyout);
        }
        // The caller gave up waiting only after a long stall, and then knows.
        answer.send(failed == Some(true)).ok();
    });
    if let Err(e) = queued {
        bridge::fault!("the flyout's failure is not handled: {e}");
        return false;
    }
    answered.recv_timeout(LIMIT).unwrap_or(false)
}

/// Sizes the flyout to its page, keeping it by the tray mark.
pub fn fit_flyout(app: &AppHandle, height: f64) {
    let wanted = lock(&shared(app).flyout).life.current();
    let Some(window) = wanted.and_then(|flyout| app.get_webview_window(&flyout_label(flyout))) else { return };
    let height = height.clamp(160.0, 720.0);
    if let Err(e) = window.set_size(tauri::LogicalSize::new(FLYOUT_WIDTH, height)) {
        bridge::fault!("the flyout cannot be sized: {e}");
    }
    let anchor = lock(&shared(app).flyout).anchor;
    place(&window, anchor);
}

/// Closes the flyout: its window goes, and its WebView2 processes with it
/// (#365).
pub fn hide_flyout(app: &AppHandle) {
    let abandoned = lock(&shared(app).flyout).life.abandon();
    if let Some(flyout) = abandoned {
        destroy_flyout(app, flyout);
    }
}

/// Puts the flyout above the tray mark, or below it when the taskbar is at
/// the top, inside the screen's work area; without a mark, by the clock.
fn place(window: &WebviewWindow, anchor: Option<(f64, f64, f64, f64)>) {
    let mark = anchor.map(|(x, y, w, h)| (x + w / 2.0, y + h / 2.0));
    let found = match mark {
        Some((x, y)) => window.monitor_from_point(x, y),
        None => window.primary_monitor(),
    };
    let Ok(Some(monitor)) = found else { return };
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let (left, top) = (f64::from(work.position.x), f64::from(work.position.y));
    let (width, height) = (f64::from(work.size.width), f64::from(work.size.height));
    let (cx, cy) = mark.unwrap_or_else(|| {
        let screen = Area {
            left: f64::from(monitor.position().x),
            top: f64::from(monitor.position().y),
            width: f64::from(monitor.size().width),
            height: f64::from(monitor.size().height),
        };
        launch::clock_corner(screen, Area { left, top, width, height })
    });
    let size = window.outer_size().unwrap_or(PhysicalSize::new(0, 0));
    let (fw, fh) = (f64::from(size.width), f64::from(size.height));
    let margin = MARGIN * scale;
    let fx = (cx - fw / 2.0).clamp(left + margin, (left + width - fw - margin).max(left + margin));
    let fy = if cy > top + height / 2.0 { top + height - fh - margin } else { top + margin };
    if let Err(e) = window.set_position(PhysicalPosition::new(fx.round() as i32, fy.round() as i32)) {
        bridge::fault!("the flyout cannot be placed: {e}");
    }
}

/// Opens the settings window at `section` (`databases`, `general` or `code`),
/// or brings it forward there. A settings window that cannot be brought
/// forward, or whose page never got ready, is destroyed and built again:
/// before, every later click found it again and did nothing again (#332).
pub fn open_settings(app: &AppHandle, section: &str) {
    hide_flyout(app);
    let spec = Spec {
        label: SETTINGS.to_string(),
        flyout: None,
        page: "settings",
        query: format!("&section={section}"),
        title: shared(app).strings.get("window.settings").to_string(),
        smallest: Some((760.0, 520.0)),
        configure: |b| b.inner_size(960.0, 680.0).center().prevent_overflow(),
    };
    // Asked by the windows a user opens only: the flyout, built hidden at the
    // start, must not make the bridge look at every database then (#365).
    shared(app).ask(Asked::Window);
    let Some(window) = app.get_webview_window(SETTINGS) else {
        spawn_window(app, spec);
        return;
    };
    let shown = if shared(app).openings.usable(SETTINGS, Instant::now()) {
        bring_forward(&window)
    } else {
        Err("its page never got ready".to_string())
    };
    match shown {
        Ok(()) => {
            if let Err(e) = window.emit_to(SETTINGS, "section", section) {
                bridge::fault!("the settings window's section: {e}");
            }
        }
        Err(e) => {
            bridge::fault!("the settings window cannot be brought forward, so it is built again: {e}");
            match window.destroy() {
                Ok(()) => build_when_gone(app, spec),
                Err(e) => bridge::fault!("the settings window cannot be destroyed: {e}"),
            }
        }
    }
}

/// Shows `window` on a screen, restored and focused.
fn bring_forward(window: &WebviewWindow) -> Result<(), String> {
    if faults::on("show-fails") {
        return Err("the fault show-fails".to_string());
    }
    let text = |e: tauri::Error| e.to_string();
    window.unminimize().map_err(text)?;
    window.show().map_err(text)?;
    // On no screen, as after the screen it was on went away: to the main one.
    if !on_a_screen(window)? {
        bridge::log!("the settings window was on no screen and is moved to the main one");
        to_primary(window)?;
    }
    window.set_focus().map_err(text)
}

/// Whether `window` can be seen on one of the screens (`opening::on_a_screen`).
fn on_a_screen(window: &WebviewWindow) -> Result<bool, String> {
    let text = |e: tauri::Error| e.to_string();
    let (at, size) = (window.outer_position().map_err(text)?, window.outer_size().map_err(text)?);
    let screens: Vec<opening::Rect> = window
        .available_monitors()
        .map_err(text)?
        .iter()
        .map(|m| (m.position().x, m.position().y, m.size().width, m.size().height))
        .collect();
    Ok(opening::on_a_screen((at.x, at.y, size.width, size.height), &screens))
}

/// Centres `window` in the work area of the primary screen.
fn to_primary(window: &WebviewWindow) -> Result<(), String> {
    let text = |e: tauri::Error| e.to_string();
    let monitor = window.primary_monitor().map_err(text)?.ok_or_else(|| "no screen".to_string())?;
    let work = monitor.work_area();
    let size = window.outer_size().map_err(text)?;
    let centre = |start: i32, room: u32, used: u32| start.saturating_add_unsigned(room.saturating_sub(used) / 2);
    let x = centre(work.position.x, work.size.width, size.width);
    let y = centre(work.position.y, work.size.height, size.height);
    window.set_position(PhysicalPosition::new(x, y)).map_err(text)
}

/// Builds `spec`'s window once the one destroyed before it is gone: the event
/// loop removes a destroyed window a moment later, and [`spawn_window`] builds
/// none while a window of the label is still there.
fn build_when_gone(app: &AppHandle, spec: Spec) {
    let (app, label) = (app.clone(), spec.label.clone());
    let spawned = std::thread::Builder::new().name("window-again".into()).spawn(move || {
        let start = Instant::now();
        while app.get_webview_window(&spec.label).is_some() {
            if start.elapsed() > GONE_WAIT {
                bridge::fault!(
                    "the {} window is still there {} s after it was destroyed",
                    spec.label,
                    GONE_WAIT.as_secs()
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        spawn_window(&app, spec);
    });
    if let Err(e) = spawned {
        bridge::fault!("the {label} window is not built again: {e}");
    }
}

/// Opens the first-run wizard (#201): its steps, then the pairing screen. On a
/// screen with less room it is lower, and the step scrolls: its size cannot be
/// changed, and the buttons at its bottom would be under the taskbar.
pub fn open_first_run(app: &AppHandle) {
    let spec = Spec {
        label: FIRST_RUN.to_string(),
        flyout: None,
        page: "first-run",
        query: String::new(),
        title: shared(app).strings.get("window.firstRun").to_string(),
        smallest: None,
        configure: |b| {
            b.inner_size(760.0, 720.0)
                .resizable(false)
                .maximizable(false)
                .minimizable(false)
                .center()
                .prevent_overflow()
        },
    };
    shared(app).ask(Asked::Window);
    spawn_window(app, spec);
}

/// The flyout closes when it loses the focus, as the system's own flyouts do.
/// A window that is gone ends its opening (#332): one closed before its page
/// was ready is not reported as stopped.
pub fn on_event(window: &Window, event: &WindowEvent) {
    match event {
        WindowEvent::Destroyed => shared(window.app_handle()).openings.closed(window.label()),
        WindowEvent::Focused(false) => {
            let Some(flyout) = flyout_number(window.label()) else { return };
            let shared = shared(window.app_handle());
            let closes = lock(&shared.flyout).life.focus_lost(flyout);
            if closes {
                lock(&shared.flyout).hidden_at = Some(Instant::now());
                destroy_flyout(window.app_handle(), flyout);
            }
        }
        _ => {}
    }
}
