//! Shared WinRust material and native-edit bands for the Task Manager window.

use super::*;
use std::ptr::null;

thread_local! {
    static LOOK: Cell<u8> = const { Cell::new(0) };
    static CONTROLS: Cell<u8> = const { Cell::new(u8::MAX) };
}

pub(crate) fn look() -> winrust_common::glass::Look {
    match LOOK.get() {
        1 => winrust_common::glass::Look::Own,
        2 => winrust_common::glass::Look::Glass,
        _ => winrust_common::glass::Look::Solid,
    }
}

fn control_mask(app: &App) -> u8 {
    let visible = |h: Option<winapi::shared::windef::HWND>| h.is_some_and(|e| unsafe { GetWindowLongW(e, GWL_STYLE) } as u32 & WS_VISIBLE != 0);
    let (mut search, mut run) = (visible(app.search.handle.hwnd()), visible(app.run_input.handle.hwnd()));
    if let Ok(ui) = app.ui.try_borrow() {
        // Target state, not last frame's WS_VISIBLE bits: the native edits are positioned after painting.
        (search, run) = (ui.page_has_search() && !ui.run, ui.run);
    }
    search as u8 | if run { 2 } else { 0 }
}

pub(crate) fn reglass(app: &App) {
    use winrust_common::glass::Look;
    let Some(h) = app.win.handle.hwnd() else { return };
    let controls = control_mask(app);
    CONTROLS.set(controls);
    let tint = app.ui.borrow().th.bg.c();
    let look = unsafe { winrust_common::glass::window_look(h as _, tint, false) };
    if look == Look::Glass {
        unsafe { winrust_common::glass::bands(h as _, [-1; 4]) };
    }
    crate::sys::set_titlebar(h, app.ui.borrow().th);
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
    for edit in [app.search.handle.hwnd(), app.run_input.handle.hwnd()].into_iter().flatten() {
        unsafe { winrust_common::glass::solid_child(edit as _, look == Look::Glass) };
    }
    if look == Look::Own {
        unsafe { winrust_common::backdrop::live_capture(h as _) };
    }
    app.invalidate();
    for h in [app.search.handle.hwnd(), app.run_input.handle.hwnd()].into_iter().flatten() {
        unsafe { InvalidateRect(h, null(), 1) };
    }
}

/// Page navigation and the Run dialog change which native edits are visible.
pub(super) fn sync(app: &App) {
    if CONTROLS.get() != control_mask(app) {
        reglass(app);
    }
}

/// Native edits stay opaque across the see-through materials via `solid_child`.
pub(super) fn bands(_app: &App, _w: i32, _h: i32) -> [i32; 4] {
    [-1; 4]
}
