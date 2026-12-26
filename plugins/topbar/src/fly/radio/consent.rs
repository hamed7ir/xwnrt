//! Wi-Fi location consent: requested only by opening or refreshing the panel, answered off the UI thread.

use super::*;

pub(in crate::fly) const WIFI_ACCESS_READY: u32 = WM_APP + 6;
static ASKING: AtomicBool = AtomicBool::new(false);

/// Starts the foreground consent request for this user action. The window gets `WIFI_ACCESS_READY` with `WifiAccess`.
pub(in crate::fly) fn request_wifi_access() {
    let hwnd = FH.get() as isize; // a plain handle value keeps the worker closure Send
    if hwnd == 0 {
        return;
    }
    crate::shared::spawn_one(&ASKING, move || {
        unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED).ok().ok() };
        let status = winrust_common::radios::request_wifi_access();
        unsafe { PostMessageW(hwnd as HWND, WIFI_ACCESS_READY, status as usize, 0) };
    });
}
