//! Shared WinRust material for the disk map. Cells and labels stay solid above it.

use std::{cell::Cell, ptr::null};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::InvalidateRect};

thread_local! { static LOOK: Cell<u8> = const { Cell::new(0) } }

pub(crate) fn look() -> winrust_common::glass::Look {
    match LOOK.get() {
        1 => winrust_common::glass::Look::Own,
        2 => winrust_common::glass::Look::Glass,
        _ => winrust_common::glass::Look::Solid,
    }
}

pub(crate) unsafe fn reglass(hwnd: HWND) {
    use winrust_common::glass::Look;
    let look = unsafe { winrust_common::glass::window_look(hwnd, winrust_common::style::pal().bg, false) };
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
    if look == Look::Glass {
        unsafe { winrust_common::glass::bands(hwnd, [-1; 4]) };
    } else if look == Look::Own {
        unsafe { winrust_common::backdrop::live_capture(hwnd) };
    }
    unsafe { InvalidateRect(hwnd, null(), 0) };
}
