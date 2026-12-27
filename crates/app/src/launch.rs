//! Who started the app (#408). Someone who starts it from the Start menu
//! expects to see it, and its mark is often hidden behind the arrow of the
//! notification area: such a start opens the flyout. A start by Windows at
//! sign-in, or after an update, is nobody's wish and stays silent.

use std::ffi::OsStr;

/// The argument Windows starts the app with: from the Run key in the direct
/// channel, and again after an install in the Store channel. The Store's
/// startup task passes none, so there [`Activation`] tells, and the app adds it
/// ([`lacks_argument`]).
pub const AUTOSTART_ARG: &str = "--autostart";

/// How Windows activated the Store's package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// The startup task the package declares: «Start with Windows».
    StartupTask,
    /// Anything else, such as the Start menu.
    Other,
    /// Windows did not say.
    Unknown,
}

/// Whether `arguments` say that Windows made the start.
pub fn by_argument(arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> bool {
    arguments.into_iter().any(|a| a.as_ref() == AUTOSTART_ARG)
}

/// Whether Windows made the start, by its `arguments` and, in the Store
/// channel, by the package's `activation`; the direct channel has none. A
/// start that cannot be told apart counts as Windows' own, as a window nobody
/// asked for is worse than none.
pub fn by_windows(arguments: impl IntoIterator<Item = impl AsRef<OsStr>>, activation: Option<Activation>) -> bool {
    by_argument(arguments) || matches!(activation, Some(Activation::StartupTask | Activation::Unknown))
}

/// Whether Windows made the start and its `arguments` do not say so. The app
/// then starts itself again with [`AUTOSTART_ARG`]: Windows runs the startup
/// task some seconds after the sign-in, when a person may have started the
/// bridge already. The arguments are all a running bridge learns of a second
/// start, and for one by hand it opens oschess.
pub fn lacks_argument(
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>> + Clone,
    activation: Option<Activation>,
) -> bool {
    !by_argument(arguments.clone()) && by_windows(arguments, activation)
}

/// What is known of a start.
#[derive(Clone, Copy, Debug)]
pub struct Start {
    /// Not a person's start ([`by_windows`]).
    pub by_windows: bool,
    /// An installer that the app ran, or the Store, started it again.
    pub after_update: bool,
    /// The start opens something of its own: the first-run wizard or the
    /// pairing page.
    pub shows: bool,
}

/// Whether the start opens the flyout: a person started the app, and nothing
/// else of it appears.
pub fn opens_flyout(start: Start) -> bool {
    !(start.by_windows || start.after_update || start.shows)
}

/// A rectangle of the screen, in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// The corner of the work area where the clock is, which stands in for the
/// tray mark when Windows does not say where that is: at the right, or at the
/// left beside a taskbar there; at the bottom, or under a taskbar at the top.
pub fn clock_corner(monitor: Area, work: Area) -> (f64, f64) {
    let x = if work.left > monitor.left { work.left } else { work.left + work.width };
    let y = if work.top > monitor.top { work.top } else { work.top + work.height };
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: [&str; 1] = ["oschess-bridge.exe"];
    const RUN_KEY: [&str; 2] = ["oschess-bridge.exe", "--autostart"];

    #[test]
    fn a_start_by_hand_is_told_from_one_by_windows() {
        assert!(!by_windows(PLAIN, None), "by hand in the direct channel");
        assert!(!by_windows(PLAIN, Some(Activation::Other)), "by hand in the Store channel");
        assert!(by_windows(RUN_KEY, None), "the Run value of the direct channel");
        assert!(by_windows(RUN_KEY, Some(Activation::Other)), "again after a Store install");
        assert!(by_windows(PLAIN, Some(Activation::StartupTask)), "the Store's startup task");
        assert!(by_windows(PLAIN, Some(Activation::Unknown)), "Windows does not say");
    }

    /// The running bridge tells a second start by its arguments alone, so a
    /// start by Windows has the argument, once, whatever ran first.
    #[test]
    fn a_start_by_windows_reaches_a_running_bridge_with_its_argument() {
        for activation in [Activation::StartupTask, Activation::Unknown] {
            assert!(lacks_argument(PLAIN, Some(activation)));
            assert!(!lacks_argument(RUN_KEY, Some(activation)), "{activation:?}: started again only once");
        }
        assert!(!lacks_argument(PLAIN, None) && !by_argument(PLAIN), "by hand in the direct channel");
        assert!(!lacks_argument(PLAIN, Some(Activation::Other)), "by hand in the Store channel");
        assert!(!lacks_argument(RUN_KEY, None) && by_argument(RUN_KEY), "the Run value");
    }

    #[test]
    fn only_a_start_by_hand_with_nothing_else_to_show_opens_the_flyout() {
        let by_hand = Start { by_windows: false, after_update: false, shows: false };
        assert!(opens_flyout(by_hand));
        assert!(!opens_flyout(Start { by_windows: true, ..by_hand }));
        assert!(!opens_flyout(Start { after_update: true, ..by_hand }), "the installer started it");
        assert!(!opens_flyout(Start { shows: true, ..by_hand }), "the wizard or the pairing page opens");
    }

    #[test]
    fn the_clocks_corner_is_beside_the_taskbar() {
        let monitor = Area { left: 0.0, top: 0.0, width: 1920.0, height: 1080.0 };
        let bottom = Area { height: 1040.0, ..monitor };
        assert_eq!(clock_corner(monitor, bottom), (1920.0, 1040.0));
        let top = Area { top: 40.0, height: 1040.0, ..monitor };
        assert_eq!(clock_corner(monitor, top), (1920.0, 40.0));
        let left = Area { left: 60.0, width: 1860.0, ..monitor };
        assert_eq!(clock_corner(monitor, left), (60.0, 1080.0));
        let right = Area { width: 1860.0, ..monitor };
        assert_eq!(clock_corner(monitor, right), (1860.0, 1080.0));
    }
}
