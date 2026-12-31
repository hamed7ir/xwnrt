//! Mouse / touchpad wheel routing for open topbar Start, Menu flyout and charm panes.
//!
//! Windows delivers `WM_MOUSEWHEEL` to the focused window (or the foreground window's chosen target), NOT to the
//! non-activating window under the pointer. Topbar Start and charm panes deliberately avoid stealing activation, so
//! once a pane or the desktop holds focus, mouse and touchpad wheel events stop arriving at Start (the device's
//! `start-input.log` proved touch kept reaching Start while mouse/touchpad wheel went elsewhere).
//!
//! A `WH_MOUSE_LL` hook — installed ONLY while one of those windows is open and visible, and unhooked again when none
//! remain — posts the wheel message straight to the hovered topbar window and swallows the original message so no
//! unfocused window behind it scrolls too. Touch (`WM_POINTER*`) is never touched by this hook.

use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetWindowRect, IsWindow, IsWindowVisible, PeekMessageW, PostMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WindowFromPoint, HHOOK, MSG, MSLLHOOKSTRUCT, PM_REMOVE, WH_MOUSE_LL,
    WM_MOUSEHWHEEL, WM_MOUSEWHEEL, GA_ROOT,
};

/// Timestamp (`GetTickCount64`) of the last touchpad wheel packet (sub-120 raw delta or `WM_MOUSEHWHEEL`), recorded
/// BEFORE `ll_wheel` coalesces queued packets so two `-60` touchpad micro-deltas merging to `-120` are never mistaken
/// for a discrete 120-notch mouse wheel.
static LAST_TOUCHPAD_MS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn is_sub_detent(delta: i32) -> bool {
    delta != 0 && delta % 120 != 0
}

/// Classifies a wheel event as Precision Touchpad (`true`) vs discrete physical mouse wheel (`false`).
pub(crate) fn touchpad_wheel_active(delta: i32, horizontal: bool, now_ms: u64) -> bool {
    if horizontal || is_sub_detent(delta) {
        if now_ms != 0 {
            LAST_TOUCHPAD_MS.store(now_ms, Relaxed);
        }
        return true;
    }
    let last = LAST_TOUCHPAD_MS.load(Relaxed);
    last != 0 && now_ms.saturating_sub(last) <= 350
}

/// Pure wheel delta merge for coalescing queued wheel messages: sums signed deltas and clamps to signed 16-bit range so
/// `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` HIWORD encoding never wraps sign on a large burst.
fn merge_wheel_delta(queued: i32, next: i32) -> i32 {
    (queued + next).clamp(i16::MIN as i32, i16::MAX as i32)
}

thread_local! {
    static HOOK: Cell<isize> = const { Cell::new(0) };
}

type Rect4 = (i32, i32, i32, i32);

fn in_rect(r: Rect4, x: i32, y: i32) -> bool {
    x >= r.0 && x < r.2 && y >= r.1 && y < r.3
}

/// Pure target selection: the candidate window that is BOTH under the cursor AND the root window of whatever
/// `WindowFromPoint` hit at that pixel. A foreign window, context-menu popup or file dialog above our surface keeps
/// its own wheel events. Pure and unit-tested.
fn pick_target(cands: &[HWND], pt: POINT, root_at_point: Option<HWND>, rects: &[(HWND, Rect4)]) -> Option<HWND> {
    let root = root_at_point?;
    rects.iter().find(|(w, r)| *w == root && cands.contains(w) && in_rect(*r, pt.x, pt.y)).map(|(w, _)| *w)
}

unsafe fn window_rect(w: HWND) -> Option<Rect4> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if GetWindowRect(w, &mut r) != 0 { Some((r.left, r.top, r.right, r.bottom)) } else { None }
}

/// Open, visible topbar surface windows that accept mouse/touchpad wheel (`Start`, `Menu`, Settings, Search, Action).
/// The main topbar bar itself is excluded so volume-on-bar wheel keeps its existing behaviour.
unsafe fn candidates() -> Vec<HWND> {
    let mut out: Vec<HWND> = Vec::with_capacity(5);
    let mut handles = vec![crate::xstart::start_hwnd(), crate::fly::menu_hwnd()];
    handles.extend(crate::charms::router_wnds());
    for w in handles {
        if !w.is_null() && IsWindow(w) != 0 && IsWindowVisible(w) != 0 {
            out.push(w);
        }
    }
    out
}

/// Re-evaluates whether the hook should be installed. Cheap to call from flyout/pane open and close.
pub(crate) fn refresh() {
    if cfg!(test) {
        return; // never install global hooks from unit tests
    }
    unsafe {
        let have = HOOK.get() != 0;
        let want = !candidates().is_empty();
        if want && !have {
            let h = SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(ll_wheel),
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null_mut()),
                0,
            );
            HOOK.set(h as isize);
        } else if !want && have {
            UnhookWindowsHookEx(HOOK.get() as HHOOK);
            HOOK.set(0);
        }
    }
}

unsafe extern "system" fn ll_wheel(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let msg = wp as u32;
    if code >= 0 && (msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL) {
        let cands = candidates();
        if cands.is_empty() {
            let h = HOOK.get();
            if h != 0 {
                UnhookWindowsHookEx(h as HHOOK);
                HOOK.set(0);
            }
            return CallNextHookEx(null_mut(), code, wp, lp);
        }
        if !(crate::charms::settings::modal() || crate::charms::switcher_modal()) {
            let ms = &*(lp as *const MSLLHOOKSTRUCT);
            let pt: POINT = ms.pt;
            let under = WindowFromPoint(pt);
            let root = if under.is_null() { None } else { Some(GetAncestor(under, GA_ROOT)) };
            let mut rects = Vec::with_capacity(cands.len());
            for &w in &cands {
                if let Some(r) = window_rect(w) {
                    rects.push((w, r));
                }
            }
            if let Some(target) = pick_target(&cands, pt, root, &rects).filter(|&w| IsWindowEnabled(w) != 0) {
                // Touchpads emit bursts at 120+ Hz while full-screen Start frames on ARM32 take longer than 8 ms: draining
                // already-posted wheel messages of the same type for this target and replacing them with ONE merged message
                // keeps at most one pending wheel message per type in the queue, so input never backs up behind fingers
                // (no runaway coasting after the touchpad stops). Runs on the installing UI thread, like PostMessageW.
                let mut acc_delta = (ms.mouseData >> 16) as i16 as i32;
                let mut sub_detent = msg == WM_MOUSEHWHEEL || is_sub_detent(acc_delta);
                let mut m: MSG = std::mem::zeroed();
                for _ in 0..64 {
                    if PeekMessageW(&mut m, target, msg, msg, PM_REMOVE) == 0 {
                        break;
                    }
                    let d = ((m.wParam as u32) >> 16) as i16 as i32;
                    sub_detent |= is_sub_detent(d);
                    acc_delta = merge_wheel_delta(acc_delta, d);
                }
                if sub_detent {
                    LAST_TOUCHPAD_MS.store(GetTickCount64(), Relaxed);
                }
                let wparam = (((acc_delta as i16 as u16) as u32) << 16) as WPARAM;
                let lparam = ((pt.y as u32 & 0xffff) << 16) | (pt.x as u32 & 0xffff);
                PostMessageW(target, msg, wparam, lparam as LPARAM);
                return 1; // swallow: never also scroll the focused window behind our surface
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_target_only_matches_surface_under_cursor() {
        let a = 0x111usize as HWND;
        let b = 0x222usize as HWND;
        let cands = vec![a, b];
        let rects = [(a, (0, 0, 400, 800)), (b, (400, 0, 724, 800))];
        assert_eq!(pick_target(&cands, POINT { x: 10, y: 10 }, Some(a), &rects), Some(a));
        assert_eq!(pick_target(&cands, POINT { x: 10, y: 10 }, Some(0x999usize as HWND), &rects), None);
        assert_eq!(pick_target(&cands, POINT { x: -5, y: 10 }, Some(a), &rects), None);
        assert_eq!(pick_target(&cands, POINT { x: 10, y: 10 }, None, &rects), None);
        assert_eq!(pick_target(&cands, POINT { x: 450, y: 10 }, Some(b), &rects), Some(b));
    }

    #[test]
    fn merge_wheel_delta_sums_and_clamps_signed_hiword() {
        assert_eq!(merge_wheel_delta(-15, -15), -30);
        assert_eq!(merge_wheel_delta(15, -15), 0);
        assert_eq!(merge_wheel_delta(-32760, -100), i16::MIN as i32);
        assert_eq!(merge_wheel_delta(32760, 100), i16::MAX as i32);
        let packed = (((merge_wheel_delta(-60, -60) as i16 as u16) as u32) << 16) as WPARAM;
        assert_eq!(((packed >> 16) as i16) as i32, -120);
    }
}
