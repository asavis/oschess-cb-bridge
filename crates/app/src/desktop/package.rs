//! The package identity Windows gives the app when the Microsoft Store
//! installed it (#112); none for the NSIS installation.

use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;

use windows::ApplicationModel::Activation::ActivationKind;
use windows::ApplicationModel::AppInstance;

use crate::channel::Channel;
use crate::launch::Activation;

/// The channel this process runs in. A process without a package identity
/// answers `APPMODEL_ERROR_NO_PACKAGE`; a packaged one asks for room for its
/// family name.
pub fn channel() -> Channel {
    let mut len = 0u32;
    // SAFETY: a valid length pointer and no buffer, which only asks the length.
    let answer = unsafe { GetCurrentPackageFamilyName(&mut len, std::ptr::null_mut()) };
    if answer == ERROR_INSUFFICIENT_BUFFER { Channel::Store } else { Channel::Direct }
}

/// How Windows activated this package (#408). Windows answers only the first
/// call of a process, so the start asks once.
pub fn activation() -> Activation {
    match AppInstance::GetActivatedEventArgs().and_then(|args| args.Kind()) {
        Ok(ActivationKind::StartupTask) => Activation::StartupTask,
        Ok(_) => Activation::Other,
        Err(e) => {
            bridge::log!("Windows does not say how the bridge was started: {e}");
            Activation::Unknown
        }
    }
}
