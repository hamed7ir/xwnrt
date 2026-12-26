//! Shared WinRust material for the photo window. The image and controls are painted solid above it.

use crate::BG;
use std::cell::Cell;
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::InvalidateRect};
use std::ptr::null;

thread_local! { static LOOK: Cell<u8> = const { Cell::new(0) } }

pub(crate) fn look() -> winrust_common::glass::Look {
    match LOOK.get() {
        1 => winrust_common::glass::Look::Own,
        2 => winrust_common::glass::Look::Glass,
        _ => winrust_common::glass::Look::Solid,
    }
}

pub(crate) const fn bg_colour() -> u32 {
    BG[2] as u32 | (BG[1] as u32) << 8 | (BG[0] as u32) << 16
}

pub(crate) unsafe fn reglass(hwnd: HWND) {
    use winrust_common::glass::Look;
    let look = unsafe { winrust_common::glass::window_look(hwnd, bg_colour(), false) };
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
    if look == Look::Glass {
        unsafe { winrust_common::glass::bands(hwnd, [-1; 4]) };
    } else if look == Look::Own {
        unsafe { winrust_common::backdrop::live_capture(hwnd) };
    }
    unsafe { InvalidateRect(hwnd, null(), 0) };
}
