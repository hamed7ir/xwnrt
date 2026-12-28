//! winrust-rt: our own scrollbars where Windows has no dark ones. Windows 10 before 1809 (build 17763; his 15035) and
//! Windows RT 8.1 have no dark themed scrollbar (`SetWindowTheme(.., "DarkMode_Explorer")` came with 1809), so lists
//! showed white bars next to dark rows. Below that build a window's own scrollbars are hidden and ours take their place,
//! drawn in its border (non-client) area: a thin track in the window's background colour with a rounded thumb (hover
//! and drag shades). The vertical one is always there (a stable client width: the file list fits its columns to it),
//! the horizontal one while the window can scroll sideways. Thumb dragging, page clicks on the track and the wheel work
//! on both; they follow every scroll (keys, touch panning) because they are painted again after each.
//!
//! [`install`], once per UI thread, puts them on every window that thread creates and that can show scrollbars (lists,
//! trees, list boxes, multiline and rich edits, anything made with WS_VSCROLL / WS_HSCROLL), so no window has to
//! remember it; [`attach`] does one window that exists already.
//!
//! The window's own WS_VSCROLL / WS_HSCROLL bits are taken off after every message it handles. A list that still had
//! WS_VSCROLL kept room for Windows' 17 px bar (no longer shown) and then wanted a horizontal bar for that: the white
//! bottom bar in his ui kit 9 photo. While it handles the wheel the bits are lent back: comctl32 scrolls on the wheel
//! only with them (the ui session's server test, 12-06).
// Written for WinRust RT (MIT OR Apache-2.0); grown from the main session's rust-explorer darkscroll.rs (12-06).
#![allow(unsafe_op_in_unsafe_fn)] // a Win32 painting module: every helper is one unsafe block anyway

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::null_mut,
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, FillRect, GetDC, GetDeviceCaps, GetWindowDC, HBRUSH, HDC, HGDIOBJ, LOGPIXELSX, MapWindowPoints, PS_SOLID, ReleaseDC, RoundRect, SRCCOPY, ScreenToClient, SelectObject, SetViewportOrgEx},
    System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::GetCurrentThreadId,
    },
    UI::{
        Controls::{LVM_GETBKCOLOR, LVM_GETHEADER, LVM_GETITEMRECT, LVM_SCROLL},
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const ID: usize = 0x5752_5342; // 'WRSB', the id rust-explorer's darkscroll had
const LVM_GETVIEW: u32 = 0x108F;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_SETITEMCOUNT: u32 = 0x102F;
const LVM_SETCOLUMNWIDTH: u32 = 0x101E;
const TVM_GETBKCOLOR: u32 = 0x111F;
const LVM_GETEXTENDEDLISTVIEWSTYLE: u32 = 0x1037;
const LVS_EX_TRANSPARENTBKGND: u32 = 0x0040_0000;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Kind {
    #[default]
    Other,
    List,
    Tree,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    V,
    H,
}

#[derive(Default)]
struct Win {
    kind: Kind,
    /// created: its own WM_CREATE is done (until then its bits stay: some controls read them while they are made)
    created: bool,
    hover: Option<Axis>,
    /// dragging a thumb: its axis and the pointer's offset inside it (along the axis)
    drag: Option<(Axis, i32)>,
    /// the bottom strip is reserved: the window can scroll sideways
    h_strip: bool,
    /// the window has asked for that bar at some time (its style bit was seen): only then does its scroll range count.
    /// A tree that never needed to scroll sideways still reports Windows' default range 0..100 (the server test)
    had_v: bool,
    had_h: bool,
}

thread_local! {
    static WINS: RefCell<HashMap<isize, Win>> = RefCell::new(HashMap::new());
    static HOOK: Cell<isize> = const { Cell::new(0) };
    /// > 0 while the WS_VSCROLL / WS_HSCROLL bits must stay as they are (we change them, or lend them to the window)
    static HOLD: Cell<u32> = const { Cell::new(0) };
}

/// Our scrollbars are wanted: Windows before 10 1809 has no dark ones. WINRUST_SCROLLBARS=own / =system decides by
/// hand (own: the tests on newer Windows).
pub fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("WINRUST_SCROLLBARS").as_deref() {
        Ok("own") => true,
        Ok("system") => false,
        _ => {
            let b = build();
            b != 0 && b < 17763
        }
    })
}

fn build() -> u32 {
    #[repr(C)]
    struct Ver {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    let mut v = Ver { size: size_of::<Ver>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    unsafe {
        let nt: Vec<u16> = "ntdll.dll".encode_utf16().chain([0]).collect();
        let m = GetModuleHandleW(nt.as_ptr());
        if let Some(f) = (!m.is_null()).then(|| GetProcAddress(m, b"RtlGetVersion\0".as_ptr())).flatten() {
            let f: unsafe extern "system" fn(*mut Ver) -> i32 = std::mem::transmute(f);
            f(&mut v);
        }
    }
    v.build
}

/// Logical px at the screen's DPI.
fn px(v: i32) -> i32 {
    static DPI: OnceLock<i32> = OnceLock::new();
    let d = *DPI.get_or_init(|| unsafe {
        let dc = GetDC(null_mut());
        let d = GetDeviceCaps(dc, LOGPIXELSX as _);
        ReleaseDC(null_mut(), dc);
        if d > 0 { d } else { 96 }
    });
    (v * d + 48) / 96
}

/// A thumb is thin at rest and wider under the pointer or while dragged.
fn thin() -> i32 {
    px(6)
}
fn thick() -> i32 {
    px(11)
}

/// The strips are as wide as Windows' own bars: a control sizes its content as if those were there (a details list
/// takes SM_CXVSCROLL off its window width once it scrolls: a 10 px strip left it 7 px short, wanting a horizontal bar
/// for them, the white bottom bar of his ui kit 9 photo). The thumb inside stays thin.
fn strip_w() -> i32 {
    px(10).max(unsafe { GetSystemMetrics(SM_CXVSCROLL) })
}
fn strip_h() -> i32 {
    px(10).max(unsafe { GetSystemMetrics(SM_CYHSCROLL) })
}

/// Our scrollbars on every window this thread creates from now on that can show scrollbars. Once per UI thread, before
/// its windows are made; nothing where Windows has dark scrollbars of its own.
pub fn install() {
    if !wanted() || HOOK.get() != 0 {
        return;
    }
    let h = unsafe { SetWindowsHookExW(WH_CBT, Some(cbt), null_mut(), GetCurrentThreadId()) };
    HOOK.set(h as isize);
}

unsafe extern "system" fn cbt(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 && l != 0 {
        let cs = (*(l as *const CBT_CREATEWNDW)).lpcs;
        if !cs.is_null() {
            let h = w as HWND;
            if let Some(kind) = candidate(h, (*cs).style as u32) {
                hook_up(h, kind, false, (*cs).style as u32);
            }
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

unsafe fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = GetClassNameW(h, b.as_mut_ptr(), 64).max(0) as usize;
    String::from_utf16_lossy(&b[..n]).to_ascii_lowercase()
}

/// What a window of this class and style is to us, when it can show scrollbars.
unsafe fn candidate(h: HWND, style: u32) -> Option<Kind> {
    let class = class_of(h);
    if style & WS_CHILD == 0 && class != "combolbox" {
        return None; // top-level windows keep their frames as they are
    }
    match class.as_str() {
        "syslistview32" => Some(Kind::List),
        "systreeview32" => Some(Kind::Tree),
        "listbox" | "combolbox" => Some(Kind::Other),
        // edits keep their scroll ranges only while they really have the bits (the server test: none at all without
        // them), and lending the bits for every message would let Windows paint its white bar on each update: they keep
        // Windows' bars (WinRust has no multiline edit)
        "edit" | "richedit20w" | "richedit20a" | "richedit50w" | "scrollbar" => None,
        _ => (style & (WS_VSCROLL | WS_HSCROLL) != 0).then_some(Kind::Other),
    }
}

unsafe fn hook_up(h: HWND, kind: Kind, created: bool, style: u32) {
    let fresh = WINS.with_borrow_mut(|m| {
        if m.contains_key(&(h as isize)) {
            return false;
        }
        m.insert(h as isize, Win { kind, created, had_v: style & WS_VSCROLL != 0, had_h: style & WS_HSCROLL != 0, ..Default::default() });
        true
    });
    if fresh {
        SetWindowSubclass(h, Some(proc_), ID, 0);
    }
}

/// Remembers which bars the window asks for now (its bits), before they come off.
unsafe fn note_bits(h: HWND) {
    let st = GetWindowLongW(h, GWL_STYLE) as u32;
    if st & (WS_VSCROLL | WS_HSCROLL) != 0 {
        with_win(h, |w| {
            w.had_v |= st & WS_VSCROLL != 0;
            w.had_h |= st & WS_HSCROLL != 0;
        });
    }
}

/// Our scrollbars on one window that exists already (a list, a tree...); again is harmless.
pub unsafe fn attach(h: HWND) {
    if !wanted() || h.is_null() {
        return;
    }
    attach_force(h);
}

/// Attaches WinRust's custom dark scrollbar to `h` unconditionally (even on Win10 1809+ / Win11),
/// replacing native `WS_VSCROLL` so `WS_EX_LAYERED` lists never flash white scrollbars or arrow buttons.
pub unsafe fn attach_force(h: HWND) {
    if h.is_null() || active(h) {
        return;
    }
    let kind = match class_of(h).as_str() {
        "syslistview32" => Kind::List,
        "systreeview32" => Kind::Tree,
        _ => Kind::Other,
    };
    hook_up(h, kind, true, GetWindowLongW(h, GWL_STYLE) as u32);
    SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

/// Whether `h` has our scrollbars.
pub fn active(h: HWND) -> bool {
    WINS.with_borrow(|m| m.contains_key(&(h as isize)))
}

fn with_win<R>(h: HWND, f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WINS.with_borrow_mut(|m| m.get_mut(&(h as isize)).map(f))
}

fn kind(h: HWND) -> Kind {
    with_win(h, |w| w.kind).unwrap_or_default()
}

fn h_strip(h: HWND) -> bool {
    with_win(h, |w| w.h_strip).unwrap_or(false)
}

/// The window's client area in window coordinates (what the frame starts from).
unsafe fn client_in_window(h: HWND) -> RECT {
    let (mut c, mut w) = (std::mem::zeroed::<RECT>(), std::mem::zeroed::<RECT>());
    GetClientRect(h, &mut c);
    MapWindowPoints(h, null_mut(), &mut c as *mut RECT as *mut POINT, 2);
    GetWindowRect(h, &mut w);
    RECT { left: c.left - w.left, top: c.top - w.top, right: c.right - w.left, bottom: c.bottom - w.top }
}

/// A details list's column header (inside its client area): the vertical track starts below it.
unsafe fn header_h(h: HWND) -> i32 {
    if kind(h) != Kind::List {
        return 0;
    }
    let hdr = SendMessageW(h, LVM_GETHEADER, 0, 0) as HWND;
    if hdr.is_null() || IsWindowVisible(hdr) == 0 {
        return 0;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(hdr, &mut r);
    r.bottom - r.top
}

/// A track (window coordinates): right of the client area (below a header), or below it.
unsafe fn track(h: HWND, axis: Axis) -> RECT {
    let c = client_in_window(h);
    match axis {
        Axis::V => RECT { left: c.right, top: c.top + header_h(h), right: c.right + strip_w(), bottom: c.bottom },
        Axis::H => RECT { left: c.left, top: c.bottom, right: c.right, bottom: c.bottom + strip_h() },
    }
}

/// (pos, page, min, max) of a scroll direction; None when there is nothing to scroll that way.
unsafe fn info(h: HWND, axis: Axis) -> Option<(i32, i32, i32, i32)> {
    note_bits(h);
    if !with_win(h, |w| if axis == Axis::V { w.had_v } else { w.had_h }).unwrap_or(true) {
        return None; // never asked for that bar: a stale default range, nothing to scroll
    }
    let mut si = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..std::mem::zeroed() };
    if GetScrollInfo(h, if axis == Axis::V { SB_VERT } else { SB_HORZ }, &mut si) == 0 {
        return None;
    }
    let range = si.nMax as i64 - si.nMin as i64 + 1;
    (range > 1 && (si.nPage as i64) < range).then_some((si.nPos, si.nPage as i32, si.nMin, si.nMax))
}

/// Where the thumb runs along its track (start, end), when there is anything to scroll (64-bit sums: icon views count
/// in pixels).
unsafe fn thumb(h: HWND, axis: Axis, t: &RECT) -> Option<(i32, i32)> {
    let (pos, page, min, max) = info(h, axis)?;
    let (a0, a1) = if axis == Axis::V { (t.top, t.bottom) } else { (t.left, t.right) };
    let len = (a1 - a0) as i64;
    if len <= 0 {
        return None;
    }
    let range = max as i64 - min as i64 + 1;
    let th = (len * page.max(1) as i64 / range).max(px(28) as i64).min(len);
    let free = (range - page as i64).max(1);
    let at = a0 as i64 + (len - th) * (pos as i64 - min as i64).clamp(0, free) / free;
    Some((at as i32, (at + th) as i32))
}

/// The window's background: a list's or tree's own colour, else the WinRust style's.
unsafe fn background(h: HWND) -> u32 {
    let c = match kind(h) {
        Kind::List => SendMessageW(h, LVM_GETBKCOLOR, 0, 0) as u32,
        Kind::Tree => SendMessageW(h, TVM_GETBKCOLOR, 0, 0) as u32,
        Kind::Other => u32::MAX,
    };
    if c == u32::MAX { crate::style::pal().bg } else { c & 0x00FF_FFFF } // CLR_NONE / the system colour: ours
}

/// A list that lets its parent paint its background (LVS_EX_TRANSPARENTBKGND: the file window's WinRust blur, the
/// desktop's wallpaper): its strips show the same.
unsafe fn see_through(h: HWND) -> bool {
    kind(h) == Kind::List && SendMessageW(h, LVM_GETEXTENDEDLISTVIEWSTYLE, 0, 0) as u32 & LVS_EX_TRANSPARENTBKGND != 0
}

/// `r` (window coordinates of `h`) filled with what the parent paints there in its WM_ERASEBKGND, as the list's own
/// background is; the brush when there is no parent.
unsafe fn strip_fill(h: HWND, dc: HDC, r: RECT, brush: HBRUSH, see: bool) {
    let parent = GetParent(h);
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    if !see || parent.is_null() || w <= 0 || ht <= 0 {
        FillRect(dc, &r, brush);
        return;
    }
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut wr);
    let mut p = POINT { x: wr.left + r.left, y: wr.top + r.top };
    ScreenToClient(parent, &mut p);
    let mdc = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, w, ht);
    let old = SelectObject(mdc, bmp as HGDIOBJ);
    FillRect(mdc, &RECT { left: 0, top: 0, right: w, bottom: ht }, brush);
    SetViewportOrgEx(mdc, -p.x, -p.y, null_mut());
    SendMessageW(parent, WM_ERASEBKGND, mdc as usize, 0);
    SetViewportOrgEx(mdc, 0, 0, null_mut());
    BitBlt(dc, r.left, r.top, w, ht, mdc, 0, 0, SRCCOPY);
    SelectObject(mdc, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mdc);
}

unsafe fn paint_into(h: HWND, dc: HDC) {
    let c = client_in_window(h);
    let (sw, sh) = (strip_w(), strip_h());
    let bg = background(h);
    let hs = h_strip(h);
    let brush = CreateSolidBrush(bg);
    let see = see_through(h);
    // the whole right strip, beside a header too, so no white corner is left; the bottom one with the corner square
    strip_fill(h, dc, RECT { left: c.right, top: c.top, right: c.right + sw, bottom: c.bottom }, brush, see);
    if hs {
        strip_fill(h, dc, RECT { left: c.left, top: c.bottom, right: c.right + sw, bottom: c.bottom + sh }, brush, see);
    }
    DeleteObject(brush as HGDIOBJ);
    let (r, g, b) = ((bg & 0xFF) as i32, ((bg >> 8) & 0xFF) as i32, ((bg >> 16) & 0xFF) as i32);
    let dark = r * 299 + g * 587 + b * 114 < 128_000;
    let (hover, drag) = with_win(h, |w| (w.hover, w.drag.map(|d| d.0))).unwrap_or((None, None));
    for axis in [Axis::V, Axis::H] {
        if axis == Axis::H && !hs {
            continue;
        }
        let t = track(h, axis);
        let Some((s, e)) = thumb(h, axis, &t) else { continue };
        // across the strip: centred, thin at rest, wider under the pointer or while dragged
        let lit = drag == Some(axis) || hover == Some(axis);
        let k = if lit { thick() } else { thin() };
        let th = if axis == Axis::V {
            let x = (t.left + t.right - k) / 2;
            RECT { left: x, top: s, right: x + k, bottom: e }
        } else {
            let y = (t.top + t.bottom - k) / 2;
            RECT { left: s, top: y, right: e, bottom: y + k }
        };
        let grey: u32 = match (dark, drag == Some(axis), hover == Some(axis)) {
            (true, true, _) => 0x9A,
            (true, false, true) => 0x80,
            (true, false, false) => 0x5C,
            (false, true, _) => 0x80,
            (false, false, true) => 0x9C,
            (false, false, false) => 0xC0,
        };
        let col = grey | grey << 8 | grey << 16;
        let (br, pen) = (CreateSolidBrush(col), CreatePen(PS_SOLID, 1, col));
        let (ob, op) = (SelectObject(dc, br as HGDIOBJ), SelectObject(dc, pen as HGDIOBJ));
        let rad = (th.right - th.left).min(th.bottom - th.top);
        RoundRect(dc, th.left, th.top, th.right, th.bottom, rad, rad);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(br as HGDIOBJ);
        DeleteObject(pen as HGDIOBJ);
    }
}

unsafe fn paint(h: HWND) {
    let dc = GetWindowDC(h);
    if dc.is_null() {
        return;
    }
    paint_into(h, dc);
    ReleaseDC(h, dc);
}

/// Our bars of `h` painted into `dc` at window coordinates (pictures of a window in tests).
pub unsafe fn paint_to(h: HWND, dc: HDC) {
    if active(h) {
        paint_into(h, dc);
    }
}

/// Sets or clears style bits without the window taking them off again at once.
unsafe fn set_bits(h: HWND, bits: u32, on: bool) {
    let st = GetWindowLongW(h, GWL_STYLE) as u32;
    let new = if on { st | bits } else { st & !bits };
    if new != st {
        HOLD.set(HOLD.get() + 1);
        SetWindowLongW(h, GWL_STYLE, new as i32);
        HOLD.set(HOLD.get() - 1);
    }
}

/// Windows' own bars off (SetWindowLong alone: no frame change, our strips stay where they are).
unsafe fn strip(h: HWND) {
    if HOLD.get() == 0 {
        note_bits(h);
        set_bits(h, WS_VSCROLL | WS_HSCROLL, false);
    }
}

fn recalc_msg() -> u32 {
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| {
        let n: Vec<u16> = "WinRustScrollbarsRecalc".encode_utf16().chain([0]).collect();
        unsafe { RegisterWindowMessageW(n.as_ptr()) }
    })
}

/// The bottom strip comes and goes with the sideways scroll range: a frame recalculation when it no longer matches.
unsafe fn check_h(h: HWND) {
    if info(h, Axis::H).is_some() != h_strip(h) {
        PostMessageW(h, recalc_msg(), 0, 0);
    }
}

fn lparam_pt(l: LPARAM) -> (i32, i32) {
    ((l & 0xFFFF) as i16 as i32, ((l >> 16) & 0xFFFF) as i16 as i32)
}

/// A screen point in window coordinates.
unsafe fn to_window(h: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut w: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut w);
    (x - w.left, y - w.top)
}

fn wparam(code: i32, pos: i32) -> WPARAM {
    (code as u16 as usize) | ((pos as u16 as usize) << 16)
}

fn dragging(h: HWND) -> Option<(Axis, i32)> {
    let d = with_win(h, |w| w.drag).flatten()?;
    (unsafe { GetCapture() } == h).then_some(d)
}

/// Scrolls `h` so that the position along `axis` becomes `target`.
unsafe fn scroll_to(h: HWND, axis: Axis, target: i32) {
    let Some((pos, ..)) = info(h, axis) else { return };
    let delta = target - pos;
    if delta == 0 {
        return;
    }
    let msg = if axis == Axis::V { WM_VSCROLL } else { WM_HSCROLL };
    match kind(h) {
        Kind::List => {
            let (dx, dy) = if axis == Axis::H {
                (delta, 0) // pixels in every view
            } else if SendMessageW(h, LVM_GETVIEW, 0, 0) == 1 {
                // LV_VIEW_DETAILS: one unit is one row, as tall as row 0
                let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 }; // left = LVIR_BOUNDS
                if SendMessageW(h, LVM_GETITEMRECT, 0, &mut r as *mut RECT as isize) == 0 {
                    return;
                }
                (0, delta * (r.bottom - r.top).max(1))
            } else {
                (0, delta) // icon views scroll in pixels
            };
            SendMessageW(h, LVM_SCROLL, dx as isize as usize, dy as isize);
        }
        Kind::Tree => {
            // a tree takes a thumb position only from its own tracking: line by line
            let code = if delta > 0 { SB_LINEDOWN } else { SB_LINEUP };
            for _ in 0..delta.unsigned_abs().min(100_000) {
                SendMessageW(h, msg, code as usize, 0);
            }
        }
        Kind::Other => {
            SendMessageW(h, msg, wparam(SB_THUMBTRACK, target), 0);
            SendMessageW(h, msg, wparam(SB_THUMBPOSITION, target), 0);
        }
    }
}

/// Lends `WS_VSCROLL` to a window for the duration of `f` without `scrollbars`'s after-message `strip` taking it off
/// between row commands. Keeps `HOLD` elevated so style changes in the batch do not re-trigger strip churn. Restores the
/// un-lent state afterwards so our custom-drawn bars stay responsible for painting the scrollbar.
pub unsafe fn with_vscroll_lent<R>(h: HWND, f: impl FnOnce() -> R) -> R {
    let prev_hold = HOLD.get();
    HOLD.set(prev_hold + 1);
    set_bits(h, WS_VSCROLL, true);
    let r = f();
    HOLD.set(prev_hold + 1);
    set_bits(h, WS_VSCROLL, false);
    HOLD.set(prev_hold);
    r
}

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize) -> LRESULT {
    // our own taking off and lending of the bits: an edit or a tree keeps a copy of its style from these and would stop
    // keeping its scroll ranges (the server test: a multiline edit had none left); a list goes on as before
    if (m == WM_STYLECHANGING || m == WM_STYLECHANGED) && w as i32 == GWL_STYLE && HOLD.get() > 0 && kind(h) != Kind::List {
        return 0;
    }
    let r = handle(h, m, w, l);
    if m != WM_NCDESTROY && m != WM_STYLECHANGING && m != WM_STYLECHANGED && with_win(h, |x| x.created).unwrap_or(false) {
        strip(h);
    }
    r
}

unsafe fn handle(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == recalc_msg() {
        SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        return 0;
    }
    match m {
        WM_CREATE => {
            let r = DefSubclassProc(h, m, w, l);
            with_win(h, |x| x.created = true);
            r
        }
        WM_NCCALCSIZE => {
            // Windows' bars off, ours reserved. While the window is being made its bits come back after the frame
            // maths: a control may read them in its WM_CREATE
            let created = with_win(h, |x| x.created).unwrap_or(true);
            let bits = GetWindowLongW(h, GWL_STYLE) as u32 & (WS_VSCROLL | WS_HSCROLL);
            if created {
                strip(h);
            } else if bits != 0 {
                set_bits(h, bits, false);
            }
            let need_h = info(h, Axis::H).is_some();
            let r = DefSubclassProc(h, m, w, l);
            if !created && bits != 0 {
                set_bits(h, bits, true);
            }
            let rc = if w != 0 { &mut (*(l as *mut NCCALCSIZE_PARAMS)).rgrc[0] } else { &mut *(l as *mut RECT) };
            rc.right = (rc.right - strip_w()).max(rc.left);
            if need_h {
                rc.bottom = (rc.bottom - strip_h()).max(rc.top);
            }
            with_win(h, |x| x.h_strip = need_h);
            r
        }
        WM_NCPAINT => {
            let r = DefSubclassProc(h, m, w, l);
            paint(h);
            r
        }
        WM_NCHITTEST => {
            let (x, y) = lparam_pt(l);
            let (wx, wy) = to_window(h, x, y);
            let c = client_in_window(h);
            let (sw, sh) = (strip_w(), strip_h());
            if wx >= c.right && wx < c.right + sw && wy >= c.top && wy < c.bottom {
                return HTVSCROLL as LRESULT;
            }
            if h_strip(h) && wy >= c.bottom && wy < c.bottom + sh {
                if wx >= c.left && wx < c.right {
                    return HTHSCROLL as LRESULT;
                }
                if wx >= c.right && wx < c.right + sw {
                    return HTNOWHERE as LRESULT; // the corner square
                }
            }
            DefSubclassProc(h, m, w, l)
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if w as u32 == HTVSCROLL || w as u32 == HTHSCROLL => {
            let axis = if w as u32 == HTVSCROLL { Axis::V } else { Axis::H };
            let (x, y) = lparam_pt(l);
            let (wx, wy) = to_window(h, x, y);
            let at = if axis == Axis::V { wy } else { wx };
            if let Some((s, e)) = thumb(h, axis, &track(h, axis)) {
                if at >= s && at < e {
                    with_win(h, |x| x.drag = Some((axis, at - s)));
                    SetCapture(h);
                } else {
                    // SB_PAGEUP / SB_PAGEDOWN are SB_PAGELEFT / SB_PAGERIGHT too
                    let code = if at < s { SB_PAGEUP } else { SB_PAGEDOWN };
                    SendMessageW(h, if axis == Axis::V { WM_VSCROLL } else { WM_HSCROLL }, code as usize, 0);
                }
            }
            paint(h);
            0
        }
        WM_NCMOUSEMOVE => {
            let now = match w as u32 {
                HTVSCROLL => Some(Axis::V),
                HTHSCROLL => Some(Axis::H),
                _ => None,
            };
            let changed = with_win(h, |x| {
                let was = x.hover;
                x.hover = now;
                was != now
            })
            .unwrap_or(false);
            if changed {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
                paint(h);
            }
            DefSubclassProc(h, m, w, l)
        }
        WM_NCMOUSELEAVE => {
            with_win(h, |x| x.hover = None);
            paint(h);
            DefSubclassProc(h, m, w, l)
        }
        WM_MOUSEMOVE if dragging(h).is_some() => {
            let (axis, off) = dragging(h).unwrap_or((Axis::V, 0));
            let (cx, cy) = lparam_pt(l);
            let mut p = POINT { x: cx, y: cy };
            MapWindowPoints(h, null_mut(), &mut p, 1);
            let (wx, wy) = to_window(h, p.x, p.y);
            let at = if axis == Axis::V { wy } else { wx };
            let t = track(h, axis);
            if let (Some((s, e)), Some((_, page, min, max))) = (thumb(h, axis, &t), info(h, axis)) {
                let (a0, a1, tl) = if axis == Axis::V { (t.top, t.bottom, e - s) } else { (t.left, t.right, e - s) };
                let span = ((a1 - a0) - tl).max(1) as i64;
                let free = (max as i64 - min as i64 + 1 - page as i64).max(0);
                let now = ((at - off - a0) as i64).clamp(0, span);
                scroll_to(h, axis, (min as i64 + (now * free + span / 2) / span) as i32);
            }
            paint(h);
            0
        }
        WM_LBUTTONUP if dragging(h).is_some() => {
            ReleaseCapture();
            0
        }
        WM_CAPTURECHANGED => {
            if let Some((axis, _)) = with_win(h, |x| x.drag.take()).flatten() {
                if kind(h) == Kind::Other {
                    let msg = if axis == Axis::V { WM_VSCROLL } else { WM_HSCROLL };
                    if let Some((pos, ..)) = info(h, axis) {
                        SendMessageW(h, msg, wparam(SB_THUMBPOSITION, pos), 0);
                    }
                    SendMessageW(h, msg, SB_ENDSCROLL as usize, 0);
                }
                paint(h);
            }
            DefSubclassProc(h, m, w, l)
        }
        // comctl32 scrolls on the wheel only while the window has the bits: lent for this message, as it would have them
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_GESTURE => {
            let mut lend = 0;
            if info(h, Axis::V).is_some() {
                lend |= WS_VSCROLL;
            }
            if info(h, Axis::H).is_some() {
                lend |= WS_HSCROLL;
            }
            HOLD.set(HOLD.get() + 1);
            if lend != 0 {
                set_bits(h, lend, true);
            }
            let r = DefSubclassProc(h, m, w, l);
            HOLD.set(HOLD.get() - 1);
            strip(h);
            paint(h);
            r
        }
        WM_NCDESTROY => {
            WINS.with_borrow_mut(|map| map.remove(&(h as isize)));
            DefSubclassProc(h, m, w, l)
        }
        // WM_VSCROLL / WM_HSCROLL also lend the style bits so programmatic smooth scrollers (touch pan/fling or animated
        // wheel) can drive a list that was created without WS_VSCROLL; comctl32 ignores WM_VSCROLL without the style bit.
        WM_VSCROLL | WM_HSCROLL => {
            let mut lend = 0;
            if m == WM_VSCROLL {
                if info(h, Axis::V).is_some() { lend |= WS_VSCROLL; }
            } else if info(h, Axis::H).is_some() { lend |= WS_HSCROLL; }
            HOLD.set(HOLD.get() + 1);
            if lend != 0 {
                set_bits(h, lend, true);
            }
            let r = DefSubclassProc(h, m, w, l);
            HOLD.set(HOLD.get() - 1);
            check_h(h);
            paint(h);
            r
        }
        WM_PAINT | WM_KEYDOWN | WM_CHAR | WM_SIZE | WM_NOTIFY | WM_SETTEXT | LVM_SCROLL | LVM_ENSUREVISIBLE | LVM_SETITEMCOUNT | LVM_SETCOLUMNWIDTH => {
            let r = DefSubclassProc(h, m, w, l);
            check_h(h);
            paint(h);
            r
        }
        _ => DefSubclassProc(h, m, w, l),
    }
}
