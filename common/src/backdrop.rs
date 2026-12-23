//! winrust-rt: a window's WinRust blur, kept ready to copy from.
//! `glass::paint_own` stretches the blurred wallpaper (HALFTONE) on every call: fine for a menu that paints once, too slow
//! for a window that repaints on every timer tick or mouse move (Task Manager, the photo viewer while panning, the search
//! card while it slides in). This keeps one copy per window and copies pieces of it. The copy is made again when the
//! window moves or changes size, or when the glass kind, its strength, the transparency level, the tint (the accent
//! colour too, when the glass takes it) or the wallpaper change, so a window only has to repaint on WM_MOVE / WM_SIZE and
//! on the style message. Under WinRust's live blur (a capture of the screen) a window repaints when a move ends instead
//! (`repaint_on_move`, WM_EXITSIZEMOVE), and while it is dragged its copy stays as it is.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    ptr::null_mut,
    time::{Instant, SystemTime},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, HDC, ReleaseDC, SRCCOPY, SelectObject},
    UI::WindowsAndMessaging::GetClientRect,
};

type Stamp = (Option<PathBuf>, Option<SystemTime>);

#[derive(PartialEq)]
struct Key {
    screen: (i32, i32, i32, i32),
    tint: u32,
    light: bool,
    kind: crate::glass::Glass,
    strength: u8,
    veil: u8,
    stamp: Stamp,
    live: u32, // WinRust's live blur: its capture generation (glass::live_gen), 0 under the other kinds
}

thread_local! {
    static COPIES: RefCell<HashMap<isize, (Key, isize)>> = RefCell::new(HashMap::new());
    static STAMP: RefCell<Option<(Instant, Stamp)>> = const { RefCell::new(None) };
}

/// The wallpaper's stamp, looked at no more than once a second (a registry read and two file checks).
fn stamp() -> Stamp {
    STAMP.with_borrow_mut(|s| {
        if s.as_ref().is_none_or(|(t, _)| t.elapsed().as_millis() > 1000) {
            *s = Some((Instant::now(), crate::wallpaper::stamp()));
        }
        s.as_ref().map(|(_, st)| st.clone()).unwrap_or_default()
    })
}

/// Copies the part `part` (client coordinates) of `hwnd`'s WinRust blur into `dc` at (`x`, `y`): the blurred wallpaper
/// under the window's client area, tinted with `tint` (0x00BBGGRR) the way `glass::paint_own` does. False when there is no
/// picture wallpaper (the caller fills its colour instead).
pub unsafe fn paint(hwnd: HWND, dc: HDC, part: RECT, x: i32, y: i32, tint: u32, light: bool) -> bool {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let mut o = POINT { x: 0, y: 0 };
    ClientToScreen(hwnd, &mut o);
    let screen = RECT { left: o.x, top: o.y, right: o.x + rc.right, bottom: o.y + rc.bottom };
    paint_at(hwnd as isize, screen, dc, part, x, y, tint, light)
}

/// The same for a fixed screen rectangle `screen` instead of where the window is now: a popup that slides into place gives
/// its resting place (and its tallest height), so the copy is made once and not on every frame. `id` names the copy
/// (the window handle).
#[allow(clippy::too_many_arguments)]
pub unsafe fn paint_at(id: isize, screen: RECT, dc: HDC, part: RECT, x: i32, y: i32, tint: u32, light: bool) -> bool {
    let (w, h) = (screen.right - screen.left, screen.bottom - screen.top);
    if w <= 0 || h <= 0 {
        return false;
    }
    let key = Key {
        screen: (screen.left, screen.top, screen.right, screen.bottom),
        tint: crate::glass::tint_color(tint, crate::style::pal().accent), // what paint_own uses: "glass in the accent colour"
        light,
        kind: crate::glass::effective(),
        strength: crate::glass::strength(),
        veil: crate::glass::tint_alpha(light),
        stamp: stamp(),
        live: if crate::glass::effective() == crate::glass::Glass::Live { crate::glass::live_gen() } else { 0 },
    };
    // WinRust's live blur: a new capture (live_capture, live_pin) moves its generation on, which is in the key; while the
    // window is dragged or sized the copy it has stays (it is captured again when the move ends, `live_capture`)
    let keep_old = key.kind == crate::glass::Glass::Live && in_move_size();
    let have = COPIES.with_borrow(|m| m.get(&id).filter(|(k, _)| {
        *k == key || (keep_old && k.screen.2 - k.screen.0 == w && k.screen.3 - k.screen.1 == h)
    }).map(|(_, b)| *b));
    let bmp = match have {
        Some(b) => b,
        None => {
            forget_id(id);
            let sdc = GetDC(null_mut());
            let b = CreateCompatibleBitmap(sdc, w, h);
            let mdc = CreateCompatibleDC(sdc);
            ReleaseDC(null_mut(), sdc);
            if b.is_null() || mdc.is_null() {
                if !b.is_null() {
                    DeleteObject(b as _);
                }
                if !mdc.is_null() {
                    DeleteDC(mdc);
                }
                return false;
            }
            let old = SelectObject(mdc, b as _);
            let ok = crate::glass::paint_own(mdc, screen, tint, light);
            SelectObject(mdc, old);
            DeleteDC(mdc);
            if !ok {
                DeleteObject(b as _);
                return false;
            }
            COPIES.with_borrow_mut(|m| m.insert(id, (key, b as isize)));
            b as isize
        }
    };
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, bmp as _);
    BitBlt(dc, x, y, part.right - part.left, part.bottom - part.top, src, part.left, part.top, SRCCOPY);
    SelectObject(src, old);
    DeleteDC(src);
    true
}

/// Drops `hwnd`'s copy (on WM_DESTROY).
pub unsafe fn forget(hwnd: HWND) {
    forget_id(hwnd as isize);
}

/// Whether a window with its own blur paints it again on every WM_MOVE: yes, except under WinRust's live blur, which
/// captures what is behind: there it is captured and painted once the move ends (WM_EXITSIZEMOVE, `live_capture`), or a
/// drag would stutter on the Tegra.
pub fn repaint_on_move() -> bool {
    crate::glass::effective() != crate::glass::Glass::Live
}

/// WinRust's live blur: a new capture of what is behind `hwnd`'s client area (glass::live_capture: the windows below it,
/// composed). For an app window when it shows, when a move or resize ends and when the glass changes; its kept copy
/// follows (the capture generation is in its key), so only a repaint is left. True when it ran (the live kind is on).
pub unsafe fn live_capture(hwnd: HWND) -> bool {
    if crate::glass::effective() != crate::glass::Glass::Live {
        return false;
    }
    crate::glass::live_capture(hwnd);
    true
}

/// This thread is in a window's move or size loop (a drag of the title bar or an edge).
pub fn in_move_size() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo};
    let mut gi = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..unsafe { std::mem::zeroed() } };
    unsafe { GetGUIThreadInfo(windows_sys::Win32::System::Threading::GetCurrentThreadId(), &mut gi) != 0 && gi.flags & GUI_INMOVESIZE != 0 }
}

unsafe fn forget_id(id: isize) {
    if let Some((_, b)) = COPIES.with_borrow_mut(|m| m.remove(&id)) {
        DeleteObject(b as _);
    }
}
