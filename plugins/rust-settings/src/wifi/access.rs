//! Windows 11's foreground Wi-Fi/location consent request and the shared denial state.

use crate::MAIN;
use std::sync::atomic::{AtomicBool, Ordering::{Relaxed, Release}};
use windows_sys::Win32::{Foundation::{ERROR_ACCESS_DENIED, HWND}, UI::WindowsAndMessaging::PostMessageW};

pub const WM_WIFI_ACCESS: u32 = 0x8000 + 8; // WM_APP + 8: wParam is a common `WifiAccess`
pub static DENIED: AtomicBool = AtomicBool::new(false);
static ASKING: AtomicBool = AtomicBool::new(false);

pub(super) fn merge_denied(prev: bool, err: u32) -> bool {
    prev || err == ERROR_ACCESS_DENIED
}

/// Requests consent after the Network page or its permission row is clicked. Never blocks that UI thread.
pub fn request_access() {
    let _ = super::try_start_scan(&ASKING, || {
        unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED).ok().ok() };
        let status = winrust_common::radios::request_wifi_access();
        if status == winrust_common::radios::WifiAccess::Allowed {
            DENIED.store(false, Release);
        }
        unsafe { PostMessageW(MAIN.load(Relaxed) as HWND, WM_WIFI_ACCESS, status as usize, 0) };
    });
}
