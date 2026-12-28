//! The shared WinRust material selected for the Settings window.

use super::*;
use std::cell::Cell;

thread_local! {
    static LOOK: Cell<u8> = const { Cell::new(0) }; // 0 solid, 1 own, 2 Windows/per-pixel
    static CONTROLS: Cell<u8> = const { Cell::new(u8::MAX) };
}

pub(crate) fn look() -> winrust_common::glass::Look {
    match LOOK.get() {
        1 => winrust_common::glass::Look::Own,
        2 => winrust_common::glass::Look::Glass,
        _ => winrust_common::glass::Look::Solid,
    }
}

/// Reapply after creation, a WinRust style broadcast, or Windows' transparency setting changing.
/// Native edits stay opaque across the see-through materials via `solid_child`.
pub(crate) unsafe fn reglass(hwnd: HWND) {
    use winrust_common::glass::{self, Look};
    let edits = [sidebar::NAV_SEARCH, APP_SEARCH].map(|id| unsafe { GetDlgItem(hwnd, id) });
    let controls = edits.iter().any(|h| !h.is_null());
    CONTROLS.set(controls as u8);
    if glass::build() >= 22000 {
        use windows_sys::Win32::Graphics::Dwm::{DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DwmSetWindowAttribute};
        // Match Explorer's working custom frame before applying the client backdrop.
        let policy = DWMNCRP_DISABLED;
        let hr = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY as u32, (&policy as *const i32).cast(), 4) };
        glass::diag_note(&format!("settings custom frame hwnd=0x{:x} nc_policy={policy} hr=0x{:08x}", hwnd as isize, hr as u32));
    }
    let look = unsafe { glass::window_look(hwnd, theme().bg, controls) };
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
    for edit in edits {
        unsafe { glass::solid_child(edit, look == Look::Glass) };
    }
    unsafe { sync_frame(hwnd) };
    if look == Look::Own {
        unsafe { winrust_common::backdrop::live_capture(hwnd) };
    }
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

/// Extend the top DWM band over the canvas after the custom caption has been laid out.
pub(crate) unsafe fn sync_frame(hwnd: HWND) {
    if look() != winrust_common::glass::Look::Glass { return; }
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) } != 0 && client.bottom > 0 {
        unsafe { winrust_common::glass::bands(hwnd, [0, client.bottom, 0, 0]) };
    }
}

/// Search edits come and go with the page. Reconcile the material before a frame without reapplying it on every paint.
pub(crate) unsafe fn sync_controls(hwnd: HWND) {
    let controls = [sidebar::NAV_SEARCH, APP_SEARCH].into_iter().any(|id| unsafe { !GetDlgItem(hwnd, id).is_null() });
    if CONTROLS.get() != controls as u8 {
        unsafe { reglass(hwnd) };
    }
}
