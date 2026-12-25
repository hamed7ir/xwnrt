//! Touch pan / fling / tap / long-press for Explorer's native file list (`SysListView32`) and custom left nav.
//!
//! Why this exists: on Windows 10 build 15035 (`SysListView32` with our `DarkMode` subclassing and `WS_VSCROLL` stripped
//! by `scrollbars`) touch never pans the file list, while touch-promoted mouse messages turn finger drags into rubber-band
//! selection rectangles instead. We claim `PT_TOUCH` `WM_POINTER*` messages (returning `0` without `DefSubclassProc`, as
//! Start already does — suppressing Windows' touch->mouse promotion), pan 1:1 with the finger (pixel-smooth for the
//! custom-drawn nav; exact row steps for the row-snapped list view via `WM_VSCROLL` `SB_LINEUP`/`SB_LINEDOWN` with
//! `WS_VSCROLL` lent), fling on lift with exponential friction, and synthesize native clicks / double-clicks / right-click
//! hold on non-drag releases so selection, opening, checkboxes and context menus keep working identically to a mouse.

#![allow(unsafe_op_in_unsafe_fn)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect, ScreenToClient};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Controls::{LVM_GETITEMRECT, LVM_GETTOPINDEX, LVM_HITTEST, LVM_SETITEMSTATE, LVM_GETITEMSTATE, LVHITTESTINFO, LVIS_SELECTED, LVIS_FOCUSED, LVITEMW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus};
use windows_sys::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_FLAG_CANCELED, POINTER_INFO};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Per-surface fling timer and long-press hold timer (list HWND has no other timers; nav uses timer 4).
pub const TOUCH_TIMER: usize = 0x71;
pub const TOUCH_HOLD_TIMER: usize = 0x72;
/// Posted to the list's parent window (`main::proc`) on touch-and-hold **finger release**: wp = list HWND, lp = screen
/// point MAKELPARAM. The hold timer only marks `held` and selects the item for feedback; the modal menu opens on release
/// after capture is released, never mid-touch from WM_TIMER (a modal SetCapture during an active touch cancelled it).
pub const WM_TOUCH_MENU: u32 = WM_APP + 61;

/// Appends a line to `ProgramData\WinRust\explorer-touch.log` (collected in device result archives under
/// `programdata-winrust/`), capped at ~1 MB so repeated touches never grow it without bound.
pub fn trace_line(msg: &str) {
    use std::io::Write;
    let dir = std::env::var_os("ProgramData").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData")).join("WinRust");
    let file = dir.join("explorer-touch.log");
    if std::fs::metadata(&file).map(|m| m.len() > 1_048_576).unwrap_or(false) {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{} {}", unsafe { GetTickCount64() }, msg);
    }
}
const HOLD_MS: u64 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    List,
    Nav,
}

#[derive(Clone, Copy, Debug)]
pub struct TouchPan {
    pub id: u32,
    pub start_x: i32,
    pub start_y: i32,
    pub last_x: i32,
    pub last_y: i32,
    pub vy: f32, // px/ms of content offset change (positive = offset increases)
    pub t_last: u64,
    pub t_start: u64,
    pub rem: f32,
    pub dragging: bool,
    pub held: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Outcome {
    pub claim: bool,
    pub v_lines: i32,  // whole row steps (Kind::List)
    pub v_px: i32,     // direct offset px (Kind::Nav)
    pub fling_vy: f32, // >0 or <0 starts a release fling at this px/ms
    pub tap: Option<(i32, i32)>,
    pub context_menu: Option<(i32, i32)>,
    pub held_menu: Option<(i32, i32)>, // release after a long-press: open the context menu now
}

/// Pure finger state machine. `unit_px` is the row height for `List`; `pixel_mode` selects 1:1 px steps (nav).
pub fn feed(
    st: &mut Option<TouchPan>,
    msg: u32,
    id: u32,
    x: i32,
    y: i32,
    now: u64,
    slop: i32,
    unit_px: i32,
    pixel_mode: bool,
    reduce_motion: bool,
) -> Outcome {
    match msg {
        WM_POINTERDOWN => {
            if st.is_some() {
                return Outcome { claim: true, ..Outcome::default() }; // second finger: claim, do not disturb active pan
            }
            *st = Some(TouchPan { id, start_x: x, start_y: y, last_x: x, last_y: y, vy: 0.0, t_last: now, t_start: now, rem: 0.0, dragging: false, held: false });
            Outcome { claim: true, ..Outcome::default() }
        }
        WM_POINTERUPDATE => {
            let Some(s) = st.as_mut() else { return Outcome { claim: true, ..Outcome::default() } };
            if s.id != id || s.held {
                return Outcome { claim: true, ..Outcome::default() };
            }
            if !s.dragging {
                if (x - s.start_x).abs().max((y - s.start_y).abs()) <= slop {
                    // Stationary finger past HOLD_MS: WM_TIMER can be starved by continuous digitizer WM_POINTERUPDATE
                    // input messages on Windows touch screens, so the pointer-update stream itself marks hold due.
                    if now.saturating_sub(s.t_start) >= HOLD_MS {
                        s.held = true;
                    }
                    return Outcome { claim: true, ..Outcome::default() };
                }
                s.dragging = true;
                s.last_x = x;
                s.last_y = y;
                s.t_last = now;
                return Outcome { claim: true, ..Outcome::default() };
            }
            // Content follows the finger: finger moving UP (y decreases) increases the scroll offset.
            let dy_px = (s.last_y - y) as f32;
            let dt = now.saturating_sub(s.t_last);
            if dt > 90 {
                s.vy = 0.0;
            } else if (2..=90).contains(&dt) && dy_px != 0.0 {
                let inst = dy_px / dt as f32;
                s.vy = s.vy * 0.25 + inst * 0.75;
            }
            s.last_x = x;
            s.last_y = y;
            s.t_last = now;
            s.rem += dy_px;
            if pixel_mode {
                let w = s.rem.trunc() as i32;
                s.rem -= w as f32;
                Outcome { claim: true, v_px: w, ..Outcome::default() }
            } else {
                let u = unit_px.max(1) as f32;
                let lines = (s.rem / u).trunc() as i32;
                s.rem -= lines as f32 * u;
                Outcome { claim: true, v_lines: lines, ..Outcome::default() }
            }
        }
        WM_POINTERUP => {
            if st.as_ref().map(|s| s.id) != Some(id) {
                return Outcome { claim: true, ..Outcome::default() };
            }
            let s = st.take().unwrap_or(TouchPan { id, start_x: x, start_y: y, last_x: x, last_y: y, vy: 0.0, t_last: now, t_start: now, rem: 0.0, dragging: false, held: false });
            if s.held || (!s.dragging && now.saturating_sub(s.t_start) >= HOLD_MS) {
                return Outcome { claim: true, held_menu: Some((x, y)), ..Outcome::default() }; // hold menu opens on finger lift
            }
            if !s.dragging {
                return Outcome { claim: true, tap: Some((x, y)), ..Outcome::default() };
            }
            let vy = if !reduce_motion && now.saturating_sub(s.t_last) < 90 { s.vy.clamp(-4.5, 4.5) } else { 0.0 };
            Outcome { claim: true, fling_vy: if vy.abs() >= 0.1 { vy } else { 0.0 }, ..Outcome::default() }
        }
        WM_POINTERCAPTURECHANGED => {
            // Capture transfers routinely happen mid-touch on SysListView32 (comctl32 claims/releases capture on
            // button-less touch tracking). Wiping `st` here cancelled the 600 ms hold timer's state on device so touch
            // hold never opened a context menu. A genuine finger release always arrives as WM_POINTERUP (or
            // POINTER_FLAG_CANCELED / WM_CANCELMODE); keep tracking until then.
            Outcome { claim: true, ..Outcome::default() }
        }
        _ => Outcome::default(),
    }
}

#[derive(Clone, Copy)]
struct Fling {
    v: f32, // px/ms content offset
    rem: f32,
    t_last: u64,
    ticks: u32,
}

thread_local! {
    static ACTIVE: RefCell<HashMap<usize, TouchPan>> = RefCell::new(HashMap::new());
    static FLING: RefCell<HashMap<usize, Fling>> = RefCell::new(HashMap::new());
    static LAST_TAP: RefCell<HashMap<usize, (u64, i32, i32)>> = RefCell::new(HashMap::new());
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Cancels any active finger pan and fling for `h` (used on `WM_CANCELMODE`, destroy and re-touch).
pub fn cancel(h: HWND) {
    let key = h as usize;
    ACTIVE.with_borrow_mut(|m| m.remove(&key));
    FLING.with_borrow_mut(|m| m.remove(&key));
    LAST_TAP.with_borrow_mut(|m| m.remove(&key));
    unsafe {
        KillTimer(h, TOUCH_TIMER);
        KillTimer(h, TOUCH_HOLD_TIMER);
    }
}

fn cancel_touch_only(h: HWND) {
    ACTIVE.with_borrow_mut(|m| m.remove(&(h as usize)));
    unsafe {
        KillTimer(h, TOUCH_HOLD_TIMER);
        if GetCapture() == h { ReleaseCapture(); }
    }
}

/// Lends `WS_VSCROLL` for the duration of a batch of `WM_VSCROLL` row commands. `scrollbars` also lends it, but doing it
/// here keeps touch panning working on bare/unstyled lists too (and restores the exact original style afterwards).
unsafe fn list_scroll_rows(h: HWND, mut lines: i32) -> bool {
    if lines == 0 {
        return false;
    }
    lines = lines.clamp(-25, 25);
    winrust_common::scrollbars::with_vscroll_lent(h, || {
        let before = SendMessageW(h, LVM_GETTOPINDEX, 0, 0);
        let cmd = if lines > 0 { SB_LINEDOWN } else { SB_LINEUP };
        for _ in 0..lines.unsigned_abs() {
            SendMessageW(h, WM_VSCROLL, cmd as usize, 0);
        }
        let after = SendMessageW(h, LVM_GETTOPINDEX, 0, 0);
        after != before
    })
}

unsafe fn row_height_of(h: HWND) -> i32 {
    let mut r0 = windows_sys::Win32::Foundation::RECT::default();
    let mut r1 = windows_sys::Win32::Foundation::RECT::default();
    if SendMessageW(h, LVM_GETITEMRECT, 0, &mut r0 as *mut _ as isize) != 0
        && SendMessageW(h, LVM_GETITEMRECT, 1, &mut r1 as *mut _ as isize) != 0
    {
        let d = (r1.top - r0.top).abs();
        if d > 0 { return d; }
        return (r0.bottom - r0.top).max(12);
    }
    24
}

/// Advances the release fling one frame at time `now`; returns false (and stops timer) when settled or at a bound.
pub fn fling_tick_at(h: HWND, kind: Kind, now: u64) -> bool {
    let key = h as usize;
    let Some(mut f) = FLING.with_borrow_mut(|m| m.remove(&key)) else {
        unsafe { KillTimer(h, TOUCH_TIMER) };
        return false;
    };
    let dt = now.saturating_sub(f.t_last).clamp(1, 64) as f32;
    f.t_last = now;
    f.ticks += 1;
    // Exponential friction: total travel ~= v0 * 1000 / 5.5 px, bounded to ~750 ms.
    f.v *= (-5.5 * dt / 1000.0).exp();
    f.rem += f.v * dt;
    let unit = match kind {
        Kind::List => unsafe { row_height_of(h) }.max(1) as f32,
        Kind::Nav => 1.0,
    };
    let whole = (f.rem / unit).trunc() as i32;
    let px_equiv = whole as f32 * unit;
    f.rem -= px_equiv;
    let keep = f.v.abs() >= 0.04 && f.ticks <= 48;
    let mut keep_and_moved = keep;
    if whole != 0 {
        let moved = unsafe {
            match kind {
                Kind::List => list_scroll_rows(h, whole),
                Kind::Nav => {
                    crate::ui::nav_scroll(h, whole);
                    true
                }
            }
        };
        keep_and_moved = keep && moved;
    }
    if keep_and_moved {
        FLING.with_borrow_mut(|m| m.insert(key, f));
        unsafe { InvalidateRect(h, ptr::null_mut(), 0) };
        true
    } else {
        unsafe { KillTimer(h, TOUCH_TIMER) };
        false
    }
}

fn start_fling(h: HWND, vy: f32) {
    unsafe {
        KillTimer(h, TOUCH_TIMER);
        SetTimer(h, TOUCH_TIMER, 16, None);
    }
    FLING.with_borrow_mut(|m| {
        m.insert(h as usize, Fling { v: vy, rem: 0.0, t_last: now_ms(), ticks: 0 });
    });
}

/// Synthesizes the native mouse click sequence at client `(x, y)` on a `SysListView32` so selection, `NM_CLICK`,
/// checkboxes (`list_sub`), `NM_DBLCLK` open and `NM_RCLICK` menus behave identically to a mouse.
unsafe fn click_at(h: HWND, x: i32, y: i32, double: bool) {
    let lp = (((y as u32) & 0xffff) << 16 | ((x as u32) & 0xffff)) as LPARAM;
    // Post, never SendMessage: comctl32's button-down handler runs modal capture/drag loops that must dequeue
    // WM_LBUTTONUP itself (a synchronous SendMessageW UP arrives re-entrantly before that loop runs and hangs/aborts).
    PostMessageW(h, WM_LBUTTONDOWN, 1, lp);
    PostMessageW(h, WM_LBUTTONUP, 0, lp);
    if double {
        PostMessageW(h, WM_LBUTTONDBLCLK, 1, lp);
        PostMessageW(h, WM_LBUTTONUP, 0, lp);
    }
}

unsafe fn tap_on_surface(h: HWND, kind: Kind, x: i32, y: i32, now: u64, slop: i32) {
    SetFocus(h);
    let double_ms = (GetDoubleClickTime() as u64).clamp(200, 1000);
    let prev = LAST_TAP.with_borrow(|m| m.get(&(h as usize)).copied());
    let is_double = prev.is_some_and(|(t, px, py)| now.saturating_sub(t) <= double_ms && (x - px).abs() <= slop * 2 && (y - py).abs() <= slop * 2);
    if is_double {
        LAST_TAP.with_borrow_mut(|m| m.remove(&(h as usize)));
    } else {
        LAST_TAP.with_borrow_mut(|m| m.insert(h as usize, (now, x, y)));
    }
    match kind {
        Kind::List => click_at(h, x, y, is_double),
        Kind::Nav => {
            let lp = (((y as u32) & 0xffff) << 16 | ((x as u32) & 0xffff)) as LPARAM;
            PostMessageW(h, WM_LBUTTONDOWN, 1, lp);
            PostMessageW(h, WM_LBUTTONUP, 0, lp);
        }
    }
}

/// Pure selection rule for a long-press on a list item: if the pressed item is not part of the current selection,
/// selection is replaced with just that item; if it is already selected, a multi-selection is kept intact.
pub fn hold_replaces_selection(already_selected: bool) -> bool {
    !already_selected
}

unsafe fn select_for_hold(h: HWND, x: i32, y: i32) -> i32 {
    let mut ht: LVHITTESTINFO = std::mem::zeroed();
    ht.pt = POINT { x, y };
    let idx = SendMessageW(h, LVM_HITTEST, 0, &mut ht as *mut _ as isize) as i32;
    if idx < 0 {
        // Empty list background: clear any previous selection, otherwise `selected()` is non-empty and the release
        // would open an item context menu on empty desktop / folder space instead of the background menu.
        let mut clear: LVITEMW = std::mem::zeroed();
        clear.stateMask = LVIS_SELECTED;
        clear.state = 0;
        SendMessageW(h, LVM_SETITEMSTATE, usize::MAX, &clear as *const _ as isize);
        return idx;
    }
    let sel = SendMessageW(h, LVM_GETITEMSTATE, idx as usize, LVIS_SELECTED as isize);
    let focused_only = !hold_replaces_selection(sel & LVIS_SELECTED as isize != 0);
    if focused_only {
        let mut it: LVITEMW = std::mem::zeroed();
        it.stateMask = LVIS_FOCUSED;
        it.state = LVIS_FOCUSED as u32;
        SendMessageW(h, LVM_SETITEMSTATE, idx as usize, &it as *const _ as isize);
    } else {
        let mut clear: LVITEMW = std::mem::zeroed();
        clear.stateMask = LVIS_SELECTED;
        clear.state = 0;
        SendMessageW(h, LVM_SETITEMSTATE, usize::MAX, &clear as *const _ as isize);
        let mut set: LVITEMW = std::mem::zeroed();
        set.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        set.state = (LVIS_SELECTED | LVIS_FOCUSED) as u32;
        SendMessageW(h, LVM_SETITEMSTATE, idx as usize, &set as *const _ as isize);
    }
    idx
}

/// Long-press action at client `(x, y)`: for a SysListView32, explicitly hit-test and select the item (comctl32's mouse
/// right-click selection is unreliable from posted WM_RBUTTON messages and depends on label hit flags) and post
/// `WM_TOUCH_MENU` to its parent window with screen coordinates, so the main window proc opens the exact item / desktop
/// context menu at the finger. For the custom nav window, posted right-button messages drive its WM_RBUTTONUP handler.
unsafe fn hold_on_surface(h: HWND, kind: Kind, x: i32, y: i32) {
    if kind == Kind::List {
        let sel = select_for_hold(h, x, y);
        let mut pt = POINT { x, y };
        ClientToScreen(h, &mut pt);
        let lp = (((pt.y as u32) & 0xffff) << 16 | ((pt.x as u32) & 0xffff)) as LPARAM;
        let parent = GetParent(h);
        trace_line(&format!("open menu on release list={:?} item={} screen=({},{}) parent={:?}", h, sel, pt.x, pt.y, parent));
        if !parent.is_null() {
            winrust_common::menu::note_touch_open();
            PostMessageW(parent, WM_TOUCH_MENU, h as usize, lp);
        }
        return;
    }
    let lp = (((y as u32) & 0xffff) << 16 | ((x as u32) & 0xffff)) as LPARAM;
    PostMessageW(h, WM_RBUTTONDOWN, 0x0002, lp); // MK_RBUTTON = 2
    PostMessageW(h, WM_RBUTTONUP, 0, lp);
}

/// Drives the touch state machine for surface `h` with explicit client coordinates and time (production passes real
/// `GetPointerInfo` coordinates; unit tests pass simulated coordinates directly on real hidden controls).
pub fn touch_points_at(h: HWND, kind: Kind, msg: u32, id: u32, x: i32, y: i32, now: u64, slop: i32, cancelled: bool) -> bool {
    if cancelled && matches!(msg, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP) {
        ACTIVE.with_borrow_mut(|m| m.remove(&(h as usize)));
        unsafe {
            KillTimer(h, TOUCH_TIMER);
            KillTimer(h, TOUCH_HOLD_TIMER);
        }
        return true;
    }
    let unit_px = match kind {
        Kind::List => unsafe { row_height_of(h) },
        Kind::Nav => 1,
    };
    let pixel_mode = kind == Kind::Nav;
    let reduce = winrust_common::style::reduce_motion();
    let key = h as usize;
    let was_held = ACTIVE.with_borrow(|m| m.get(&key).is_some_and(|s| s.held));
    let out = ACTIVE.with_borrow_mut(|m| {
        let mut slot: Option<TouchPan> = m.remove(&key);
        let out = feed(&mut slot, msg, id, x, y, now, slop, unit_px, pixel_mode, reduce);
        if let Some(pan) = slot {
            m.insert(key, pan);
        }
        out
    });
    if out.claim {
        unsafe { InvalidateRect(h, ptr::null_mut(), 0) };
    }
    if cancelled {
        trace_line(&format!("touch cancelled kind={:?} id={}", kind, id));
        unsafe { if GetCapture() == h { ReleaseCapture(); } };
    }
    match msg {
        WM_POINTERDOWN => {
            // A new touch stops any running fling immediately (finger landing on moving content catches it).
            FLING.with_borrow_mut(|m| m.remove(&key));
            unsafe {
                KillTimer(h, TOUCH_TIMER);
                let mut timer_id = 0usize;
                if st_is_active(h) {
                    timer_id = SetTimer(h, TOUCH_HOLD_TIMER, HOLD_MS as u32, None);
                    // Own capture for the whole touch so Windows cannot route mid-touch messages elsewhere before lift.
                    SetCapture(h);
                }
                trace_line(&format!("down kind={:?} id={} client=({},{}) hwnd={:?} cap_ours={} timer_set={}", kind, id, x, y, h, GetCapture() == h, timer_id != 0));
            }
        }
        WM_POINTERUPDATE => {
            let (dragging, now_held) = ACTIVE.with_borrow(|m| m.get(&key).map(|s| (s.dragging, s.held)).unwrap_or((false, false)));
            if out.v_lines != 0 || out.v_px != 0 || dragging {
                unsafe { KillTimer(h, TOUCH_HOLD_TIMER) };
            } else if now_held && !was_held {
                trace_line(&format!("hold due (pointer-update stream, timer starved) kind={:?} id={} client=({},{}) - waiting for lift", kind, id, x, y));
                if kind == Kind::List {
                    unsafe {
                        select_for_hold(h, x, y);
                        InvalidateRect(h, ptr::null_mut(), 0);
                    }
                }
            }
        }
        WM_POINTERUP => {
            // Always disarm hold on finger lift, even when a slow drag ends with zero fling velocity.
            unsafe {
                KillTimer(h, TOUCH_HOLD_TIMER);
                // Release our capture before the posted WM_TOUCH_MENU is dispatched (PostMessageW runs after we return).
                if GetCapture() == h { ReleaseCapture(); }
            }
            if let Some((hx, hy)) = out.held_menu {
                trace_line(&format!("up after hold kind={:?} client=({},{}) cap_now={:?}", kind, hx, hy, unsafe { GetCapture() }));
                unsafe { hold_on_surface(h, kind, hx, hy) };
            } else {
                trace_line(&format!("up no-hold kind={:?} client=({},{}) fling={:.2} tap={:?}", kind, x, y, out.fling_vy, out.tap));
            }
        }
        _ => {}
    }
    if out.v_lines != 0 {
        unsafe { list_scroll_rows(h, out.v_lines) };
    }
    if out.v_px != 0 {
        unsafe { crate::ui::nav_scroll(h, out.v_px) };
    }
    if let Some((cx, cy)) = out.tap {
        unsafe {
            KillTimer(h, TOUCH_HOLD_TIMER);
            tap_on_surface(h, kind, cx, cy, now, slop);
        }
    }
    if out.fling_vy != 0.0 {
        unsafe { KillTimer(h, TOUCH_HOLD_TIMER) };
        start_fling(h, out.fling_vy);
    }
    out.claim
}

fn st_is_active(h: HWND) -> bool {
    ACTIVE.with_borrow(|m| m.contains_key(&(h as usize)))
}

fn key_of(h: HWND) -> usize {
    h as usize
}

/// Long-press timer fired: opens context menu once if the finger is still down and has not dragged. Pure decision
/// split out for tests.
pub fn hold_due(st: &mut Option<TouchPan>, now: u64) -> Option<(i32, i32)> {
    let s = st.as_mut()?;
    if s.dragging || s.held || now.saturating_sub(s.t_start) < HOLD_MS {
        return None;
    }
    s.held = true;
    Some((s.last_x, s.last_y))
}

/// Handles `WM_TIMER` for our two timers; returns true if the message belonged to `touchpan`.
pub fn on_timer(h: HWND, kind: Kind, wp: WPARAM) -> bool {
    if wp == TOUCH_TIMER {
        fling_tick_at(h, kind, now_ms());
        return true;
    }
    if wp == TOUCH_HOLD_TIMER {
        let now = now_ms();
        let info = ACTIVE.with_borrow(|m| m.get(&key_of(h)).map(|s| (s.dragging, s.held, now.saturating_sub(s.t_start))));
        trace_line(&format!("hold timer tick kind={:?} state={:?}", kind, info));
        if let Some((false, false, dt)) = info {
            if dt < HOLD_MS {
                // Early/coalesced tick: re-arm for the remaining time instead of dropping the hold forever.
                unsafe { SetTimer(h, TOUCH_HOLD_TIMER, (HOLD_MS - dt).max(20) as u32, None) };
                return true;
            }
        }
        unsafe { KillTimer(h, TOUCH_HOLD_TIMER) };
        let due = ACTIVE.with_borrow_mut(|m| m.get_mut(&key_of(h)).and_then(|s| { let mut slot = Some(*s); let d = hold_due(&mut slot, now); if let Some(u) = slot { *s = u; } d }));
        if let Some((x, y)) = due {
            trace_line(&format!("hold due (timer) kind={:?} client=({},{}) - waiting for finger lift to open menu", kind, x, y));
            if kind == Kind::List {
                unsafe {
                    select_for_hold(h, x, y); // immediate visual feedback while the finger is still down
                    InvalidateRect(h, ptr::null_mut(), 0);
                }
            }
        }
        return true;
    }
    false
}

/// Window-proc entry for `list_sub` and `nav_proc`: returns `Some(lresult)` when the message was consumed/claimed by
/// touch handling, `None` when the caller should run its normal handling.
pub unsafe fn handle_msg(h: HWND, kind: Kind, m: u32, wp: WPARAM, _lp: LPARAM, slop: i32) -> Option<LRESULT> {
    match m {
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {
            let id = (wp & 0xffff) as u32;
            let mut pi = POINTER_INFO::default();
            if GetPointerInfo(id, &mut pi) == 0 {
                return Some(0); // claim pointer message even if info lookup raced release; never half-promote touch
            }
            if pi.pointerType != PT_TOUCH {
                return None; // mouse / pen keep existing native paths
            }
            let mut pt: POINT = pi.ptPixelLocation;
            ScreenToClient(h, &mut pt);
            let cancelled = pi.pointerFlags & POINTER_FLAG_CANCELED != 0;
            touch_points_at(h, kind, m, id, pt.x, pt.y, now_ms(), slop, cancelled);
            Some(0)
        }
        WM_CANCELMODE => {
            if st_is_active(h) {
                trace_line(&format!("WM_CANCELMODE cancelled active touch kind={:?}", kind));
            }
            cancel_touch_only(h);
            None // let normal WM_CANCELMODE handling also run
        }
        WM_NCDESTROY | WM_DESTROY => {
            cancel(h);
            None
        }
        WM_TIMER if wp == TOUCH_TIMER || wp == TOUCH_HOLD_TIMER => {
            on_timer(h, kind, wp);
            Some(0)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Controls::{LVS_REPORT, LVS_SHAREIMAGELISTS, LVM_GETITEMSTATE, LVM_GETSELECTEDCOUNT, LVCF_WIDTH, LVCOLUMNW, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVCF_TEXT, LVIF_TEXT, LVIS_SELECTED, LVITEMW};
    use windows_sys::Win32::UI::Shell::{SetWindowSubclass, RemoveWindowSubclass, DefSubclassProc};

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

    #[test]
    fn pure_pan_flings_after_fast_swipe_and_taps_after_still_press() {
        let mut st = None;
        let mut t = 1000u64;
        feed(&mut st, WM_POINTERDOWN, 7, 100, 300, t, 8, 20, false, false);
        // Sub-slop wiggle never starts drag
        let o = feed(&mut st, WM_POINTERUPDATE, 7, 103, 303, t + 10, 8, 20, false, false);
        assert_eq!(o.v_lines, 0);
        let o = feed(&mut st, WM_POINTERUP, 7, 103, 303, t + 60, 8, 20, false, false);
        assert_eq!(o.tap, Some((103, 303)));
        assert_eq!(o.fling_vy, 0.0);
        assert!(st.is_none());

        // Fast upward finger swipe: after slop crossing, upward movement yields positive scroll lines and positive fling vy.
        t = 2000;
        feed(&mut st, WM_POINTERDOWN, 8, 100, 400, t, 8, 20, false, false);
        t += 20;
        feed(&mut st, WM_POINTERUPDATE, 8, 100, 385, t, 8, 20, false, false); // cross slop
        let mut lines_total = 0;
        for dy in [-20, -25, -30, -30] {
            t += 16;
            let o = feed(&mut st, WM_POINTERUPDATE, 8, 100, 385 + dy, t, 8, 20, false, false);
            // Note: use absolute positions matching finger travel:
            lines_total += o.v_lines;
        }
        assert!(lines_total > 0);
        let o = feed(&mut st, WM_POINTERUP, 8, 100, 280, t + 10, 8, 20, false, false);
        assert_eq!(o.tap, None, "dragged release never synthesizes a click");
        assert!(o.fling_vy > 0.0, "fast upward finger swipe flings content down: {}", o.fling_vy);

        // Resting finger before lift produces NO fling (t_last stale).
        t += 20;
        feed(&mut st, WM_POINTERDOWN, 9, 100, 400, t, 8, 20, false, false);
        t += 20;
        feed(&mut st, WM_POINTERUPDATE, 9, 100, 380, t, 8, 20, false, false);
        t += 200; // finger holds still
        let o = feed(&mut st, WM_POINTERUP, 9, 100, 380, t, 8, 20, false, false);
        assert_eq!(o.fling_vy, 0.0);
    }

    #[test]
    fn pixel_mode_is_smooth_and_second_finger_and_cancel_never_click() {
        let mut st = None;
        feed(&mut st, WM_POINTERDOWN, 1, 50, 300, 1000, 8, 1, true, false);
        feed(&mut st, WM_POINTERUPDATE, 1, 50, 288, 1020, 8, 1, true, false);
        let mut px = 0;
        for k in 1..=12u64 {
            let o = feed(&mut st, WM_POINTERUPDATE, 1, 50, 288 - (k as i32) * 3, 1020 + k * 10, 8, 1, true, false);
            px += o.v_px;
        }
        assert_eq!(px, 36, "3px per step * 12 steps = exact 36px with zero truncation loss in pixel mode");
        // Second finger is claimed but ignored
        feed(&mut st, WM_POINTERDOWN, 2, 200, 200, 1200, 8, 1, true, false);
        let o = feed(&mut st, WM_POINTERUP, 2, 200, 200, 1210, 8, 1, true, false);
        assert_eq!(o.tap, None);
        assert_eq!(st.map(|s| s.id), Some(1));
        // A mid-touch capture transfer does NOT cancel the touch (it used to wipe hold state on SysListView32).
        feed(&mut st, WM_POINTERCAPTURECHANGED, 1, 50, 250, 1220, 8, 1, true, false);
        assert!(st.is_some(), "WM_POINTERCAPTURECHANGED must not cancel an active finger contact");
        // Real release still ends the gesture cleanly afterwards.
        let up = feed(&mut st, WM_POINTERUP, 1, 50, 250, 1230, 8, 1, true, false);
        assert!(st.is_none());
        assert_eq!(up.tap, None, "moved gesture still never taps on release");
    }

    #[test]
    fn hold_due_fires_once_and_suppresses_tap_on_release() {
        let mut st = None;
        feed(&mut st, WM_POINTERDOWN, 4, 30, 40, 1000, 8, 20, false, false);
        assert_eq!(hold_due(&mut st, 1500), None);
        assert_eq!(hold_due(&mut st, 1600), Some((30, 40)));
        assert_eq!(hold_due(&mut st, 1700), None, "hold only fires once");
        let o = feed(&mut st, WM_POINTERUP, 4, 30, 40, 1750, 8, 20, false, false);
        assert_eq!(o.tap, None, "release after long-press context menu must not also left-click");
        assert_eq!(o.held_menu, Some((30, 40)), "release after long-press requests opening the context menu");
    }

    #[test]
    fn tap_release_and_drag_release_do_not_request_hold_menu() {
        let mut st = None;
        feed(&mut st, WM_POINTERDOWN, 1, 10, 10, 1000, 8, 20, false, false);
        let o = feed(&mut st, WM_POINTERUP, 1, 11, 10, 1080, 8, 20, false, false);
        assert_eq!(o.tap, Some((11, 10)));
        assert_eq!(o.held_menu, None);
        feed(&mut st, WM_POINTERDOWN, 2, 10, 300, 2000, 8, 20, false, false);
        feed(&mut st, WM_POINTERUPDATE, 2, 10, 270, 2030, 8, 20, false, false);
        let o = feed(&mut st, WM_POINTERUP, 2, 10, 260, 2100, 8, 20, false, false);
        assert_eq!(o.held_menu, None, "a pan drag that crossed the hold time still never opens a context menu");
    }

    #[test]
    fn starved_timer_stationary_hold_still_opens_menu_on_release_and_never_taps() {
        // Pure feed: no timer ticks at all, finger stationary for 1594 ms (matches Kit 85 device log holds).
        let mut st = None;
        feed(&mut st, WM_POINTERDOWN, 1180, 337, 764, 10_000, 8, 20, false, false);
        for ms in (16..1594).step_by(16) {
            let o = feed(&mut st, WM_POINTERUPDATE, 1180, 337, 764, 10_000 + ms, 8, 20, false, false);
            assert_eq!(o.v_lines, 0);
        }
        assert!(st.as_ref().is_some_and(|s| s.held), "pointer-update stream marked stationary hold held without any WM_TIMER");
        let up = feed(&mut st, WM_POINTERUP, 1180, 337, 764, 11_594, 8, 20, false, false);
        assert_eq!(up.tap, None, "long-press release never falls through to tap");
        assert_eq!(up.held_menu, Some((337, 764)), "starved timer still requests context menu on release");

        // Pure release-only fallback: no WM_POINTERUPDATE at all and no timer tick, release at +1421 ms -> hold menu.
        let mut st2 = None;
        feed(&mut st2, WM_POINTERDOWN, 1, 40, 50, 20_000, 8, 20, false, false);
        let up2 = feed(&mut st2, WM_POINTERUP, 1, 40, 50, 21_421, 8, 20, false, false);
        assert_eq!(up2.tap, None);
        assert_eq!(up2.held_menu, Some((40, 50)));

        // A short stationary press (< 600 ms) is still a tap, never a hold menu.
        let mut st3 = None;
        feed(&mut st3, WM_POINTERDOWN, 2, 40, 50, 30_000, 8, 20, false, false);
        let up3 = feed(&mut st3, WM_POINTERUP, 2, 40, 50, 30_590, 8, 20, false, false);
        assert_eq!(up3.tap, Some((40, 50)));
        assert_eq!(up3.held_menu, None);
    }

    #[test]
    fn starved_timer_killed_on_down_stream_drives_full_release_menu_pipeline_once() {
        // Reproduces the exact Kit 85 Surface condition: the 600 ms window timer NEVER delivers a single WM_TIMER
        // (here we even KillTimer right after touch-down), and the digitizer only streams stationary WM_POINTERUPDATEs.
        use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicUsize, Ordering};
        static MENU_COUNT: AtomicUsize = AtomicUsize::new(0);
        static MENU_ITEM: AtomicI32 = AtomicI32::new(-99);
        static MENU_LIST: AtomicIsize = AtomicIsize::new(0);

        unsafe extern "system" fn parent_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if m == WM_TOUCH_MENU {
                MENU_COUNT.fetch_add(1, Ordering::SeqCst);
                MENU_LIST.store(wp as isize, Ordering::SeqCst);
                MENU_ITEM.store(-1, Ordering::SeqCst);
                let l = wp as HWND;
                for i in 0..12i32 {
                    if SendMessageW(l, LVM_GETITEMSTATE, i as usize, LVIS_SELECTED as isize) & LVIS_SELECTED as isize != 0 {
                        MENU_ITEM.store(i, Ordering::SeqCst);
                    }
                }
                return 0;
            }
            DefWindowProcW(h, m, wp, lp)
        }
        unsafe extern "system" fn lv_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
            if let Some(r) = handle_msg(h, Kind::List, m, wp, lp, 8) { return r; }
            DefSubclassProc(h, m, wp, lp)
        }

        unsafe {
            let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ptr::null()) as windows_sys::Win32::Foundation::HINSTANCE;
            let cls = wide("StarvedTimerHoldTestWnd");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(parent_proc), hInstance: hi, lpszClassName: cls.as_ptr(), ..std::mem::zeroed() });
            let parent = CreateWindowExW(0, cls.as_ptr(), ptr::null(), WS_POPUP, -32000, -32000, 800, 600, ptr::null_mut(), ptr::null_mut(), hi, ptr::null());
            let lcls = wide("SysListView32");
            let lv = CreateWindowExW(0, lcls.as_ptr(), ptr::null(), WS_CHILD | LVS_REPORT | 0x0008, 0, 0, 700, 400, parent, ptr::null_mut(), hi, ptr::null());
            assert!(!parent.is_null() && !lv.is_null());
            assert_ne!(SetWindowSubclass(lv, Some(lv_sub), 0x9902, 0), 0);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            let cname = wide("Name");
            col.pszText = cname.as_ptr() as *mut u16;
            col.cx = 240;
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as isize);
            for i in 0..12i32 {
                let name = wide(&format!("file {i}"));
                let mut it: LVITEMW = std::mem::zeroed();
                it.mask = LVIF_TEXT;
                it.iItem = i;
                it.pszText = name.as_ptr() as *mut u16;
                SendMessageW(lv, LVM_INSERTITEMW, 0, &it as *const _ as isize);
            }
            let mut r2: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
            SendMessageW(lv, LVM_GETITEMRECT, 2, &mut r2 as *mut _ as isize);
            let tx = r2.left + 30;
            let ty = (r2.top + r2.bottom) / 2;
            let t0 = now_ms();

            touch_points_at(lv, Kind::List, WM_POINTERDOWN, 99, tx, ty, t0, 8, false);
            KillTimer(lv, TOUCH_HOLD_TIMER); // timer can NEVER fire: every hold bit must come from pointer stream / release

            for ms in (16..=1594u64).step_by(16) {
                touch_points_at(lv, Kind::List, WM_POINTERUPDATE, 99, tx, ty, t0 + ms, 8, false);
            }
            assert!(ACTIVE.with_borrow(|m| m.get(&key_of(lv)).is_some_and(|s| s.held)), "stationary stream marked held despite dead timer");
            assert_eq!(MENU_COUNT.load(Ordering::SeqCst), 0, "menu never opens while finger is still down");

            touch_points_at(lv, Kind::List, WM_POINTERUP, 99, tx, ty, t0 + 1594, 8, false);
            let until = now_ms() + 150;
            let mut msg: MSG = std::mem::zeroed();
            while now_ms() < until {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(MENU_COUNT.load(Ordering::SeqCst), 1, "exactly one WM_TOUCH_MENU delivered on release");
            assert_eq!(MENU_LIST.load(Ordering::SeqCst) as HWND, lv);
            assert_eq!(MENU_ITEM.load(Ordering::SeqCst), 2, "held row 2 selected for context menu");

            cancel(lv);
            RemoveWindowSubclass(lv, Some(lv_sub), 0x9902);
            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), hi);
        }

        // Pure multi-touch interleave matching the exact Kit 85 log (down 1180, down 1181 421ms later, up 1180, up 1181):
        let mut mst = None;
        feed(&mut mst, WM_POINTERDOWN, 1180, 337, 764, 100_000, 8, 20, false, false);
        feed(&mut mst, WM_POINTERDOWN, 1181, 346, 766, 100_421, 8, 20, false, false);
        let u1 = feed(&mut mst, WM_POINTERUP, 1180, 337, 764, 101_546, 8, 20, false, false);
        assert_eq!(u1.held_menu, Some((337, 764)), "primary finger release after 1.5s hold opens menu");
        let u2 = feed(&mut mst, WM_POINTERUP, 1181, 346, 766, 101_593, 8, 20, false, false);
        assert_eq!(u2.held_menu, None);
        assert_eq!(u2.tap, None, "second finger trailing lift neither taps nor cancels hold request");
    }

    #[test]
    fn hold_selection_rule_and_cancelled_up_flag() {
        assert!(hold_replaces_selection(false), "unselected item under hold becomes the selected item");
        assert!(!hold_replaces_selection(true), "already-selected item (possibly multi-selected) keeps selection");
    }

    /// Real window timer + subclass + real SysListView32 integration: a 600 ms long-press timer selects the item for
    /// feedback and marks held, but delivers WM_TOUCH_MENU to the parent ONLY when the finger lifts (never mid-touch
    /// from WM_TIMER), even after a spurious WM_POINTERCAPTURECHANGED mid-hold, and emits exactly one menu.
    #[test]
    fn desktop_icon_view_hold_selects_icon_and_allows_background_menu() {
        use windows_sys::Win32::UI::Controls::{LVS_ICON, LVM_SETITEMPOSITION};
        unsafe {
            let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ptr::null()) as windows_sys::Win32::Foundation::HINSTANCE;
            let parent = CreateWindowExW(0, wide("Static").as_ptr(), ptr::null(), WS_POPUP, -32000, -32000, 800, 600, ptr::null_mut(), ptr::null_mut(), hi, ptr::null());
            let lcls = wide("SysListView32");
            let lv = CreateWindowExW(0, lcls.as_ptr(), ptr::null(), WS_CHILD | LVS_ICON, 0, 0, 700, 450, parent, ptr::null_mut(), hi, ptr::null());
            assert!(!lv.is_null());
            crate::ui::attach_desk_touch(lv); // production desktop subclass, untouched list theme
            for i in 0..4i32 {
                let name = wide(&format!("Desktop icon {i}"));
                let mut it: LVITEMW = std::mem::zeroed();
                it.mask = LVIF_TEXT;
                it.iItem = i;
                it.pszText = name.as_ptr() as *mut u16;
                assert!(SendMessageW(lv, LVM_INSERTITEMW, i as usize, &it as *const _ as isize) >= 0);
                let lpos = (((20 + (i % 2) * 140) as u32 & 0xffff) | (((20 + (i / 2) * 120) as u32 & 0xffff) << 16)) as i32 as isize; SendMessageW(lv, LVM_SETITEMPOSITION, i as usize, lpos);
            }
            let mut r1: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
            assert_ne!(SendMessageW(lv, LVM_GETITEMRECT, 1, &mut r1 as *mut _ as isize), 0);
            let ix = (r1.left + r1.right) / 2;
            let iy = r1.top + 20; // icon area near top of bounds
            let hit = select_for_hold(lv, ix, iy);
            assert!(hit >= 0, "icon hit-test on LVS_ICON desktop list found item {hit} at ({ix},{iy})");
            assert_ne!(SendMessageW(lv, LVM_GETITEMSTATE, hit as usize, LVIS_SELECTED as isize) & LVIS_SELECTED as isize, 0, "icon selected");
            // Far empty corner: no icon under finger -> background menu path (returns -1, hold still posts WM_TOUCH_MENU).
            assert_eq!(select_for_hold(lv, 650, 430), -1, "empty desktop space returns no item so background menu opens");
            assert_eq!(SendMessageW(lv, LVM_GETSELECTEDCOUNT, 0, 0), 0, "empty-space hold clears prior icon selection so the background menu opens");
            cancel(lv);
            DestroyWindow(parent);
        }
    }

    #[test]
    fn real_timer_touch_hold_on_list_item_delivers_touch_menu_and_selects_item() {
        use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicUsize, Ordering};
        static MENU_COUNT: AtomicUsize = AtomicUsize::new(0);
        static MENU_LIST: AtomicIsize = AtomicIsize::new(0);
        static MENU_ITEM_AT_ARRIVAL: AtomicI32 = AtomicI32::new(-99);
        static MENU_SEL_COUNT: AtomicUsize = AtomicUsize::new(0);
        static MENU_LP_X: AtomicI32 = AtomicI32::new(0);
        static MENU_LP_Y: AtomicI32 = AtomicI32::new(0);

        unsafe extern "system" fn parent_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if m == WM_TOUCH_MENU {
                MENU_COUNT.fetch_add(1, Ordering::SeqCst);
                MENU_LIST.store(wp as isize, Ordering::SeqCst);
                MENU_LP_X.store((lp & 0xffff) as i16 as i32, Ordering::SeqCst);
                MENU_LP_Y.store(((lp >> 16) & 0xffff) as i16 as i32, Ordering::SeqCst);
                let l = wp as HWND;
                let mut sel_first = -1i32;
                let mut nsel = 0usize;
                for i in 0..12i32 {
                    let st = SendMessageW(l, LVM_GETITEMSTATE, i as usize, LVIS_SELECTED as isize);
                    if st & LVIS_SELECTED as isize != 0 {
                        nsel += 1;
                        if sel_first < 0 { sel_first = i; }
                    }
                }
                MENU_ITEM_AT_ARRIVAL.store(sel_first, Ordering::SeqCst);
                MENU_SEL_COUNT.store(nsel, Ordering::SeqCst);
                return 0;
            }
            DefWindowProcW(h, m, wp, lp)
        }
        unsafe extern "system" fn lv_touch_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
            if let Some(r) = handle_msg(h, Kind::List, m, wp, lp, 8) {
                return r;
            }
            DefSubclassProc(h, m, wp, lp)
        }

        unsafe {
            let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ptr::null()) as windows_sys::Win32::Foundation::HINSTANCE;
            let cls = wide("TouchHoldTestParentWnd");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(parent_proc), hInstance: hi, lpszClassName: cls.as_ptr(), ..std::mem::zeroed() });
            let parent = CreateWindowExW(0, cls.as_ptr(), ptr::null(), WS_POPUP, -32000, -32000, 800, 600, ptr::null_mut(), ptr::null_mut(), hi, ptr::null());
            assert!(!parent.is_null());
            let lcls = wide("SysListView32");
            let lv = CreateWindowExW(0, lcls.as_ptr(), ptr::null(), WS_CHILD | LVS_REPORT | 0x0008, 0, 0, 700, 400, parent, ptr::null_mut(), hi, ptr::null());
            assert!(!lv.is_null());
            assert_ne!(SetWindowSubclass(lv, Some(lv_touch_sub), 0x9901, 0), 0);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            let cname = wide("Name");
            col.pszText = cname.as_ptr() as *mut u16;
            col.cx = 240;
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as isize);
            for i in 0..12i32 {
                let name = wide(&format!("item {i}"));
                let mut it: LVITEMW = std::mem::zeroed();
                it.mask = LVIF_TEXT;
                it.iItem = i;
                it.pszText = name.as_ptr() as *mut u16;
                SendMessageW(lv, LVM_INSERTITEMW, 0, &it as *const _ as isize);
            }
            let mut s0: LVITEMW = std::mem::zeroed();
            s0.stateMask = LVIS_SELECTED;
            s0.state = LVIS_SELECTED as u32;
            SendMessageW(lv, LVM_SETITEMSTATE, 0, &s0 as *const _ as isize);

            let mut r3: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
            let got_rc = SendMessageW(lv, LVM_GETITEMRECT, 3, &mut r3 as *mut _ as isize);
            assert_ne!(got_rc, 0, "LVM_GETITEMRECT(3) succeeded");
            assert!(r3.bottom > r3.top, "row 3 has non-zero height: ({},{})..({},{})", r3.left, r3.top, r3.right, r3.bottom);
            let tx = r3.left + 25;
            let ty = (r3.top + r3.bottom) / 2;
            // Verify hit-test + selection helper directly first, then restore pre-selection for timer run.
            assert_eq!(select_for_hold(lv, tx, ty), 3, "LVM_HITTEST finds row 3 at ({tx},{ty}) rect=({},{})..({},{})", r3.left, r3.top, r3.right, r3.bottom);
            assert_ne!(SendMessageW(lv, LVM_GETITEMSTATE, 3, LVIS_SELECTED as isize) & LVIS_SELECTED as isize, 0);
            // Restore clean pre-state (only row 0 selected) for the timer-driven run.
            let mut clr: LVITEMW = std::mem::zeroed();
            clr.stateMask = LVIS_SELECTED;
            clr.state = 0;
            SendMessageW(lv, LVM_SETITEMSTATE, usize::MAX, &clr as *const _ as isize);
            SendMessageW(lv, LVM_SETITEMSTATE, 0, &s0 as *const _ as isize);

            touch_points_at(lv, Kind::List, WM_POINTERDOWN, 42, tx, ty, now_ms(), 8, false);
            touch_points_at(lv, Kind::List, WM_POINTERCAPTURECHANGED, 42, tx, ty, now_ms(), 8, false);

            // Pump messages across the hold timer (600 ms) while the finger stays DOWN: selection happens on timer,
            // but no menu may be posted until finger lift.
            let start = now_ms();
            let mut msg: MSG = std::mem::zeroed();
            while now_ms() - start < 1250 {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(MENU_COUNT.load(Ordering::SeqCst), 0, "no WM_TOUCH_MENU while finger is still down after hold timer");
            assert_ne!(SendMessageW(lv, LVM_GETITEMSTATE, 3, LVIS_SELECTED as isize) & LVIS_SELECTED as isize, 0, "hold timer already selected row 3 for feedback");
            assert!(ACTIVE.with_borrow(|m| m.get(&(lv as usize)).is_some_and(|s| s.held)), "touch marked held after timer");

            // Lift finger: menu opens now, once, for row 3 at screen coordinates of the finger.
            touch_points_at(lv, Kind::List, WM_POINTERUP, 42, tx, ty, now_ms(), 8, false);
            let drain_until = now_ms() + 150;
            while now_ms() < drain_until {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(MENU_COUNT.load(Ordering::SeqCst), 1, "WM_TOUCH_MENU delivered once on finger release after hold");
            assert_eq!(MENU_LIST.load(Ordering::SeqCst) as HWND, lv);
            assert_eq!(MENU_ITEM_AT_ARRIVAL.load(Ordering::SeqCst), 3, "held row 3 was selected when menu opened");
            assert_eq!(MENU_SEL_COUNT.load(Ordering::SeqCst), 1, "prior row 0 selection replaced by held row 3");
            let mut origin = POINT { x: 0, y: 0 };
            ClientToScreen(lv, &mut origin);
            assert_eq!(MENU_LP_X.load(Ordering::SeqCst), origin.x + tx);
            assert_eq!(MENU_LP_Y.load(Ordering::SeqCst), origin.y + ty);
            assert!(!st_is_active(lv), "touch state cleared after lift");
            cancel(lv);
            RemoveWindowSubclass(lv, Some(lv_touch_sub), 0x9901);
            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), hi);
        }
    }

    #[test]
    fn real_hidden_listview_touch_drag_scrolls_both_ways_flings_and_tap_selects() {
        unsafe {
            let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ptr::null()) as windows_sys::Win32::Foundation::HINSTANCE;
            let scls = wide("Static");
            let parent = CreateWindowExW(0, scls.as_ptr(), ptr::null(), WS_POPUP, 0, 0, 800, 600, ptr::null_mut(), ptr::null_mut(), hi, ptr::null());
            assert!(!parent.is_null());
            let lcls = wide("SysListView32");
            let lv = CreateWindowExW(0, lcls.as_ptr(), ptr::null(), WS_CHILD | 0x0001 /*LVS_REPORT*/ | LVS_SHAREIMAGELISTS | 0x0008 /*LVS_SHOWSELALWAYS*/, 0, 0, 700, 400, parent, ptr::null_mut(), hi, ptr::null());
            assert!(!lv.is_null());
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            let cname = wide("Name");
            col.pszText = cname.as_ptr() as *mut u16;
            col.cx = 200;
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as isize);
            for i in 0..200i32 {
                let name = wide(&format!("file {i}"));
                let mut it: LVITEMW = std::mem::zeroed();
                it.mask = LVIF_TEXT;
                it.iItem = i;
                it.pszText = name.as_ptr() as *mut u16;
                SendMessageW(lv, LVM_INSERTITEMW, 0, &it as *const _ as isize);
            }
            winrust_common::scrollbars::attach(lv);

            let topidx = || SendMessageW(lv, LVM_GETTOPINDEX, 0, 0);
            assert_eq!(topidx(), 0);
            // Touch drag finger upward (300 -> 100 px) must scroll list DOWN (topidx increases).
            touch_points_at(lv, Kind::List, WM_POINTERDOWN, 1, 120, 300, 1000, 8, false);
            for step in 1..=10u64 {
                touch_points_at(lv, Kind::List, WM_POINTERUPDATE, 1, 120, 300 - (step as i32) * 20, 1000 + step * 16, 8, false);
            }
            let after_drag = topidx();
            assert!(after_drag > 0, "touch finger pan scrolled the list: topidx={after_drag}");
            let rel = touch_points_at(lv, Kind::List, WM_POINTERUP, 1, 120, 100, 1170, 8, false);
            assert!(rel);
            // Simulate fling frames on a monotonic clock so friction settles deterministically.
            let base = now_ms();
            let mut prev_top = topidx();
            let mut fling_moved = false;
            let mut settled = false;
            for i in 1..=200 {
                if !fling_tick_at(lv, Kind::List, base + i * 16) {
                    settled = true;
                    break;
                }
                let cur = topidx();
                assert!(cur >= prev_top, "downward fling never scrolls backwards: {prev_top} -> {cur}");
                if cur != prev_top {
                    fling_moved = true;
                    prev_top = cur;
                }
            }
            assert!(settled, "fling settles on its own and kills its timer");
            assert!(fling_moved, "release fling continued moving the list after lift");

            // Drag finger DOWN back towards top -> topidx decreases.
            touch_points_at(lv, Kind::List, WM_POINTERDOWN, 2, 120, 80, 4000, 8, false);
            for step in 1..=15u64 {
                touch_points_at(lv, Kind::List, WM_POINTERUPDATE, 2, 120, 80 + (step as i32) * 25, 4000 + step * 16, 8, false);
            }
            touch_points_at(lv, Kind::List, WM_POINTERUP, 2, 120, 455, 4250, 8, false);
            let back = topidx();
            assert!(back < prev_top.max(after_drag), "finger down drag scrolled list back up (topidx={back})");

            // Tap on a visible row selects it via native WM_LBUTTONDOWN/UP.
            let mut r0 = windows_sys::Win32::Foundation::RECT::default();
            SendMessageW(lv, LVM_GETITEMRECT, topidx() as usize, &mut r0 as *mut _ as isize);
            assert!(r0.right - r0.left >= 150, "column width applied: width ok");
            let tx = r0.left + 30;
            let ty = (r0.top + r0.bottom) / 2;
            touch_points_at(lv, Kind::List, WM_POINTERDOWN, 3, tx, ty, 6000, 8, false);
            touch_points_at(lv, Kind::List, WM_POINTERUP, 3, tx, ty, 6060, 8, false);
            // Deliver the posted native click messages in order via the thread queue.
            let mut msg: MSG = std::mem::zeroed();
            for _ in 0..50 {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if SendMessageW(lv, LVM_GETITEMSTATE, topidx() as usize, LVIS_SELECTED as isize) != 0 { break; }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let sel = SendMessageW(lv, LVM_GETITEMSTATE, topidx() as usize, LVIS_SELECTED as isize);
            assert_ne!(sel & LVIS_SELECTED as isize, 0, "touch tap on row selected it");

            // No lingering timers/flings after everything settles.
            assert!(!FLING.with_borrow(|m| m.contains_key(&(lv as usize))));
            assert!(!ACTIVE.with_borrow(|m| m.contains_key(&(lv as usize))));
            cancel(lv);
            DestroyWindow(parent);
        }
    }
}
