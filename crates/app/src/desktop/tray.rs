//! The tray mark: the oschess logo whose own colour is the bridge's state,
//! a tooltip that names the state, and the menu of a right click.

use std::sync::Mutex;
use std::time::Instant;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Rect, Wry};
use windows_sys::Win32::UI::WindowsAndMessaging::KillTimer;

use super::autostart::{self, State};
use super::{commands, reporting, shared, updater, windows};
use crate::busy::BUSY;
use crate::i18n::Strings;
use crate::status::{Asked, Hovers, Theme, View, icon_file, icon_size};
use bridge::sync::lock;

const TRAY: &str = "main";
const AUTOSTART: &str = "autostart";

/// The drawn marks, by file name (`icons/generate.py` draws them).
macro_rules! marks {
    ($($name:literal),* $(,)?) => {
        fn mark(name: &str) -> Option<&'static [u8]> {
            match name {
                $($name => Some(include_bytes!(concat!("../../icons/tray/", $name))),)*
                _ => None,
            }
        }
    };
}

marks!(
    "light-ready-16.png",
    "light-ready-20.png",
    "light-ready-24.png",
    "light-ready-32.png",
    "light-attention-16.png",
    "light-attention-20.png",
    "light-attention-24.png",
    "light-attention-32.png",
    "light-problem-16.png",
    "light-problem-20.png",
    "light-problem-24.png",
    "light-problem-32.png",
    "dark-ready-16.png",
    "dark-ready-20.png",
    "dark-ready-24.png",
    "dark-ready-32.png",
    "dark-attention-16.png",
    "dark-attention-20.png",
    "dark-attention-24.png",
    "dark-attention-32.png",
    "dark-problem-16.png",
    "dark-problem-20.png",
    "dark-problem-24.png",
    "dark-problem-32.png",
);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let shared = shared(app);
    let strings = &shared.strings;
    let view = shared.view();
    let autostart = autostart::state(app) == State::On;
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let tick = CheckMenuItem::with_id(app, AUTOSTART, strings.get("menu.autostart"), true, autostart, None::<&str>)?;
    app.manage(AutostartTick(tick.clone()));
    // The Store's package looks through the Store (#153); a direct build only
    // with a real updater key, and the item stays greyed without one.
    let update = MenuItem::with_id(app, "update", strings.get("menu.update"), updater::enabled(app), None::<&str>)?;
    let (open, settings, code, report, quit) = (
        item("open", strings.get("menu.open"))?,
        item("settings", strings.get("menu.settings"))?,
        item("code", strings.get("menu.code"))?,
        // A report by hand (#333) works when no window of the bridge opens;
        // greyed in a build that sends no reports.
        MenuItem::with_id(app, "report", strings.get("menu.report"), reporting::available(), None::<&str>)?,
        item("quit", strings.get("menu.quit"))?,
    );
    let (first, second) = (PredefinedMenuItem::separator(app)?, PredefinedMenuItem::separator(app)?);
    let items: Vec<&dyn tauri::menu::IsMenuItem<Wry>> =
        vec![&open, &settings, &code, &report, &first, &tick, &update, &second, &quit];
    let menu = Menu::with_items(app, &items)?;
    let mut builder = TrayIconBuilder::with_id(TRAY)
        .tooltip(view.tooltip(strings))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu)
        .on_tray_icon_event(|tray, event| {
            let _busy = BUSY.mark("a click on the tray mark");
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left, button_state: MouseButtonState::Up, rect, ..
                } => windows::toggle_flyout(tray.app_handle(), rect),
                // The tooltip is about to show: it should say what is true now.
                // The library misses most leaves of the pointer, so another
                // enter seldom comes, and a move counts as one.
                TrayIconEvent::Enter { .. } | TrayIconEvent::Move { .. } => {
                    end_leave_timer(tray);
                    if lock(&HOVERS).due(Instant::now()) {
                        super::shared(tray.app_handle()).ask(Asked::Hover);
                    }
                }
                _ => {}
            }
        });
    if let Some(image) = image(&icon_file(super::system::taskbar_theme(), view.tray(), 16)) {
        builder = builder.icon(image);
    }
    builder.build(app)?;
    app.manage(MenuLabels { open, settings, code, report, update, quit });
    Ok(())
}

static HOVERS: Mutex<Hovers> = Mutex::new(Hovers::new());

/// Ends the timer by which tray-icon 0.24 looks for the pointer's leave (#410).
/// It starts at a move over the mark and ends only when its next tick, 15 ms
/// later, finds the pointer gone; else it wakes the event loop 64 times a
/// second for as long as the app runs. Nothing here needs the leave. Fixed in
/// tray-icon 0.27, which comes with tauri 2.13: this goes when tauri is raised.
fn end_leave_timer(tray: &TrayIcon) {
    /// `WM_USER_LEAVE_TIMER_ID` of tray-icon.
    const LEAVE_TIMER: usize = 6007;
    // SAFETY: the window is the tray icon's own and lives as long as it, and
    // the closure runs on the main thread, which owns the window. There may be
    // no such timer, which fails and changes nothing.
    let ended = tray.with_inner_tray_icon(|icon| unsafe { KillTimer(icon.window_handle(), LEAVE_TIMER) });
    if let Err(e) = ended {
        bridge::log!("the tray mark's timer was not ended: {e}");
    }
}

/// Where Windows shows the tray mark, or the arrow it hides behind; `None`
/// when Windows does not say.
pub fn rect(app: &AppHandle) -> Option<Rect> {
    app.tray_by_id(TRAY)?.rect().ok().flatten()
}

struct MenuLabels {
    open: MenuItem<Wry>,
    settings: MenuItem<Wry>,
    code: MenuItem<Wry>,
    report: MenuItem<Wry>,
    update: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

pub fn translate(app: &AppHandle) {
    let shared = shared(app);
    let strings = &shared.strings;
    if let Some(labels) = app.try_state::<MenuLabels>() {
        let _ = labels.open.set_text(strings.get("menu.open"));
        let _ = labels.settings.set_text(strings.get("menu.settings"));
        let _ = labels.code.set_text(strings.get("menu.code"));
        let _ = labels.report.set_text(strings.get("menu.report"));
        let _ = labels.update.set_text(strings.get("menu.update"));
        let _ = labels.quit.set_text(strings.get("menu.quit"));
    }
    if let Some(tick) = app.try_state::<AutostartTick>() {
        let _ = tick.0.set_text(strings.get("menu.autostart"));
    }
    if let Some(tray) = app.tray_by_id(TRAY) {
        let _ = tray.set_tooltip(Some(shared.view().tooltip(strings)));
    }
}

fn image(file: &str) -> Option<Image<'static>> {
    mark(file).and_then(|bytes| Image::from_bytes(bytes).ok())
}

/// Redraws the mark and the tooltip when they differ from `drawn`, and returns
/// what is drawn now.
pub fn update(app: &AppHandle, strings: &Strings, view: &View, theme: Theme, scale: f64, drawn: &str) -> String {
    let file = icon_file(theme, view.tray(), icon_size(scale));
    let tooltip = view.tooltip(strings);
    let key = format!("{file}\n{tooltip}");
    if key == drawn {
        return key;
    }
    let Some(tray) = app.tray_by_id(TRAY) else { return drawn.to_string() };
    if let Some(image) = image(&file) {
        let _ = tray.set_icon(Some(image));
    }
    let _ = tray.set_tooltip(Some(tooltip));
    key
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
    let _busy = BUSY.mark(format!("the menu item {}", event.id().as_ref()));
    match event.id().as_ref() {
        "open" => commands::open_oschess_now(app),
        "settings" => windows::open_settings(app, "databases"),
        "code" => windows::open_settings(app, "code"),
        "report" => reporting::by_hand(app),
        AUTOSTART => {
            let on = autostart::state(app) != State::On;
            // Only Windows' own settings turn a task the user turned off there
            // back on: the settings window says where.
            if let Ok(State::Blocked) = commands::switch_autostart(app, on) {
                windows::open_settings(app, "general");
            }
        }
        "update" => {
            updater::look_now(app);
            windows::open_settings(app, "general");
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

/// The menu's autostart tick, kept so that the settings window can move it.
struct AutostartTick(CheckMenuItem<Wry>);

/// Puts the menu's autostart tick in step with the Run key or the startup task.
pub fn show_autostart(app: &AppHandle, on: bool) {
    if let Some(tick) = app.try_state::<AutostartTick>() {
        let _ = tick.0.set_checked(on);
    }
}
