//! The shared WinRust material selected for the Settings window.

use super::*;
use std::cell::Cell;

thread_local! {
    static LOOK: Cell<u8> = const { Cell::new(0) }; // 0 solid, 1 own, 2 Windows/per-pixel
    static BANDS: Cell<[i32; 4]> = const { Cell::new([-1; 4]) };
    static CONTROLS: Cell<u8> = const { Cell::new(u8::MAX) };
}

pub(crate) fn look() -> winrust_common::glass::Look {
    match LOOK.get() {
        1 => winrust_common::glass::Look::Own,
        2 => winrust_common::glass::Look::Glass,
        _ => winrust_common::glass::Look::Solid,
    }
}

/// Reapply after creation, a WinRust style broadcast, or Windows' transparency setting changing. Acrylic, Windows blur
/// and Aero stay solid while a native search edit exists; Mica and Clear retain their own explicitly selected material.
pub(crate) unsafe fn reglass(hwnd: HWND) {
    use winrust_common::glass::{self, Glass, Look};
    let controls = [sidebar::NAV_SEARCH, APP_SEARCH].into_iter().any(|id| unsafe { !GetDlgItem(hwnd, id).is_null() });
    CONTROLS.set(controls as u8);
    let kind = glass::effective();
    let look = unsafe { glass::window_look(hwnd, theme().bg, controls) };
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
    if look == Look::Glass {
        // Mica is a backdrop behind native controls. Clear cannot protect arbitrary edit rectangles with one set of
        // bands, so keep that window solid rather than letting desktop pixels bleed through the edit.
        let m = if controls && kind == Glass::Clear { [0; 4] } else { [-1; 4] };
        BANDS.set(m);
        unsafe { glass::bands(hwnd, m) };
    }
    if look == Look::Own {
        unsafe { winrust_common::backdrop::live_capture(hwnd) };
    }
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

pub(crate) fn canvas_bands() -> [i32; 4] {
    BANDS.get()
}

/// Search edits come and go with the page. Reconcile the material before a frame without reapplying it on every paint.
pub(crate) unsafe fn sync_controls(hwnd: HWND) {
    let controls = [sidebar::NAV_SEARCH, APP_SEARCH].into_iter().any(|id| unsafe { !GetDlgItem(hwnd, id).is_null() });
    if CONTROLS.get() != controls as u8 {
        unsafe { reglass(hwnd) };
    }
}
