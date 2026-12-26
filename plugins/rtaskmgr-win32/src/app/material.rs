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
    let look = unsafe { winrust_common::glass::window_look(h as _, tint, controls != 0) };
    LOOK.set(match look { Look::Solid => 0, Look::Own => 1, Look::Glass => 2 });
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

/// Clear glass needs the native edit's rectangle kept solid. Mica is a backdrop and can sit behind native controls;
/// Acrylic/Windows blur/Aero have already selected Look::Solid when an edit is present.
pub(super) fn bands(app: &App, w: i32, h: i32) -> [i32; 4] {
    if winrust_common::glass::effective() != winrust_common::glass::Glass::Clear {
        return [-1; 4];
    }
    match control_mask(app) {
        0 => [-1; 4],
        1 | 2 => {
            let r = if control_mask(app) == 1 { app.search_rect.get() } else { app.run_rect.get() };
            [r.l.max(0), r.t.max(0), (w - r.r).max(0), (h - r.b).max(0)]
        }
        _ => [0; 4], // two separated native edits cannot be represented by one central solid rectangle
    }
}
