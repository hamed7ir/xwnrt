#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::cell::Cell;

thread_local! { static DPI: Cell<i32> = const { Cell::new(0) }; }

pub(super) fn enable(dpi: i32) { DPI.set(dpi); }
pub(super) fn enabled() -> bool { DPI.get() != 0 }
pub(super) fn height() -> i32 { (44 * DPI.get() + 48) / 96 }

pub(super) unsafe fn init(hwnd: HWND) {
    winrust_common::client_frame::init(hwnd, DPI.get());
}

pub(super) unsafe fn body(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    rect.bottom = (rect.bottom - height()).max(0);
    rect
}

pub(super) unsafe fn paint(hwnd: HWND, dc: HDC, width: i32, window_height: i32, font: isize) {
    winrust_common::client_frame::paint(hwnd, dc, width, window_height, font);
}
