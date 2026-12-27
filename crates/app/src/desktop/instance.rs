//! Whether a bridge already runs.

use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

use super::system::wide;

/// Whether the bridge of the app `identifier` runs: the window through which
/// tauri-plugin-single-instance hears of a second start is there. Its class
/// and name are the plugin's own, so `Cargo.toml` pins the plugin's version.
pub fn running(identifier: &str) -> bool {
    let class = wide(&format!("{identifier}-sic"));
    let name = wide(&format!("{identifier}-siw"));
    // SAFETY: both strings end in a zero and outlive the call.
    !unsafe { FindWindowW(class.as_ptr(), name.as_ptr()) }.is_null()
}
