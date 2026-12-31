//! winrust-rt: what every charm pane paints with: the screen scale, fonts, fills, text, the slide's easing, and the
//! panel itself in the chosen glass (WinRust's own blur painted under it from a kept copy, Windows' blur drawn per
//! pixel so text stays solid, or the plain colour), like the bar's panels.
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Gdi::*,
        GdiPlus::{
            FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipFillPath,
            GdipSetSmoothingMode, GpBrush, GpGraphics, GpPath, GpSolidFill, SmoothingModeAntiAlias,
        },
    },
    UI::WindowsAndMessaging::*,
};
use winrust_common::{glass, style};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(0.0) };
}

unsafe fn monitor_dpi_scale(mon: HMONITOR) -> f32 {
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut dx, mut dy) = (0u32, 0u32);
    if !mon.is_null() && GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
        return (dx as f32 / 96.0).max(1.0);
    }
    let dc = GetDC(null_mut());
    let s = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.0;
    ReleaseDC(null_mut(), dc);
    s.max(1.0)
}

/// Refreshes the charm scale from the effective DPI of the monitor under the pointer (handles Surface Book 2 mixed DPI).
pub(crate) unsafe fn refresh_scale_for(mon: HMONITOR) -> f32 {
    let s = monitor_dpi_scale(mon);
    SCALE.set(s);
    s
}

/// Logical pixels (96 dpi) to the active charm monitor's pixels.
pub fn sc(v: i32) -> i32 {
    let mut s = SCALE.get();
    if s == 0.0 {
        unsafe {
            let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            s = monitor_dpi_scale(mon);
        }
        SCALE.set(s);
    }
    (v as f32 * s).round() as i32
}

pub fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// A font at `px` logical pixels (the caller deletes it).
pub unsafe fn font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide(face).as_ptr())
}

pub unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let old = SetDCBrushColor(dc, c);
    FillRect(dc, &r, GetStockObject(DC_BRUSH) as HBRUSH);
    SetDCBrushColor(dc, old);
}

/// A rounded box (square in the square styles; fast GDI RoundRect on ARM32 to avoid ~30 GDI+ allocations/frame).
pub unsafe fn round(dc: HDC, r: RECT, c: u32, radius: i32) {
    let radius = if style::style().square() { 0 } else { radius };
    if radius <= 0 {
        return fill(dc, r, c);
    }
    #[cfg(target_arch = "arm")]
    {
        let old_b = SelectObject(dc, GetStockObject(DC_BRUSH));
        let old_p = SelectObject(dc, GetStockObject(NULL_PEN));
        let old_c = SetDCBrushColor(dc, c);
        RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, radius * 2, radius * 2);
        SetDCBrushColor(dc, old_c);
        SelectObject(dc, old_p);
        SelectObject(dc, old_b);
        return;
    }
    #[cfg(not(target_arch = "arm"))]
    {
        let mut g: *mut GpGraphics = null_mut();
        if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
            return fill(dc, r, c);
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let mut path: *mut GpPath = null_mut();
        GdipCreatePath(FillModeAlternate, &mut path);
        let (x, y, w, h, d) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, (radius * 2) as f32);
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        let mut b: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(0xFF00_0000 | (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF), &mut b);
        GdipFillPath(g, b as *mut GpBrush, path);
        GdipDeleteBrush(b as *mut GpBrush);
        GdipDeletePath(path);
        GdipDeleteGraphics(g);
    }
}

/// Text in `r` (DT_* flags; single line, vertically centred unless DT_WORDBREAK is given).
pub unsafe fn text(dc: HDC, s: &str, r: RECT, c: u32, f: HFONT, flags: u32) {
    let old = SelectObject(dc, f as _);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, c);
    let mut r = r;
    // Stack buffer fast path: avoids a Vec heap allocation for every label drawn in every charm pane frame.
    let mut buf = [0u16; 256];
    let flags = if flags & DT_WORDBREAK != 0 { flags } else { flags | DT_SINGLELINE | DT_VCENTER };
    if let Some(n) = utf16_in(s, &mut buf) {
        DrawTextW(dc, buf.as_ptr(), n as i32, &mut r, flags | DT_NOPREFIX);
    } else {
        let w: Vec<u16> = s.encode_utf16().collect();
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut r, flags | DT_NOPREFIX);
    }
    SelectObject(dc, old);
}

/// Encodes `s` as UTF-16 into caller-provided `buf` with no heap allocation; `None` when `buf` is too small.
fn utf16_in(s: &str, buf: &mut [u16]) -> Option<usize> {
    let mut n = 0;
    for unit in s.encode_utf16() {
        *buf.get_mut(n)? = unit;
        n += 1;
    }
    Some(n)
}

/// The slide's ease: fast out, gently in place (cubic).
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// How long a pane takes to slide in or out (ms): short, like the bar's flyouts.
pub const SLIDE_MS: f32 = 190.0;

/// Shared charm-pane logical width (8.1-faithful compact width per the user's amendment).
pub const PANE_W: i32 = 324;

/// The monitor a pane opens on (the one under the pointer) and its work area.
pub unsafe fn monitor() -> (RECT, RECT) {
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST); // pane opens on the monitor the pointer (and its bar) is on
    refresh_scale_for(mon);
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    GetMonitorInfoW(mon, &mut mi);
    (mi.rcMonitor, mi.rcWork)
}

/// Puts the chosen glass on a pane like the bar's panels: Windows' blur drawn per pixel (text solid), else one alpha or
/// WinRust's own blur (true: paint it with `paint`). The pane must not be on screen yet (the live blur takes what is
/// behind its final place `rest` now).
pub unsafe fn glass_on(h: HWND, rest: RECT) -> bool {
    let _part = glass::scope(glass::Part::Panels); // the charms follow the panels' switch, like the bar's own panels
    let own = if glass::per_pixel_now() {
        glass::per_pixel(h, true);
        glass::apply(h, style::pal().bg);
        false
    } else {
        if glass::is_per_pixel(h) { glass::per_pixel(h, false); }
        glass::popup(h, style::pal().bg)
    };
    winrust_common::backdrop::forget(h);
    glass::live_pin(h, rest);
    glass::diag_note(&format!("charms surface hwnd=0x{:x} material={} own={own} per_pixel={}", h as isize, glass::effective().name(), glass::is_per_pixel(h)));
    own
}

/// Paints a pane into `wdc`: its background in the chosen glass (`own`: WinRust's own blur of the place `rest` it rests
/// at), then `body` (DC, width, height), at `fade` (0..255; only per pixel: a layered pane fades by its alpha).
pub unsafe fn paint(h: HWND, wdc: HDC, own: bool, rest: RECT, fade: u8, body: impl FnOnce(HDC, i32, i32)) {
    let _part = glass::scope(glass::Part::Panels);
    let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(h, &mut cr);
    let (w, ht) = (cr.right.max(1), cr.bottom.max(1));
    let mut canvas = if glass::is_per_pixel(h) { glass::Canvas::new(wdc, w, ht) } else { None };
    thread_local! {
        static FRAME: winrust_common::backbuf::BackBuffer = const { winrust_common::backbuf::BackBuffer::new() };
    }
    let dc = canvas.as_ref().map_or_else(|| FRAME.with(|f| f.get(wdc, w, ht)), |c| c.dc);
    if dc.is_null() { return; }
    let saved = SaveDC(dc);
    let p = style::pal();
    let blurred = canvas.is_none() && own && winrust_common::backdrop::paint_at(h as isize, rest, dc, rc(0, 0, w, ht), 0, 0, p.bg, style::style().light());
    if !blurred {
        fill(dc, rc(0, 0, w, ht), p.bg);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot(); // what still shows the background at the end is glass
    }
    body(dc, w, ht);
    if saved != 0 { RestoreDC(dc, saved); }
    match canvas.as_mut() {
        Some(c) => {
            c.matte(glass::panel_glass_alpha());
            glass::present(wdc, c, fade);
        }
        None => {
            BitBlt(wdc, 0, 0, w, ht, dc, 0, 0, SRCCOPY);
        }
    }
}

/// Sets a pane's alpha for its fade: layered panes by their alpha; per pixel the next paint fades (`paint`'s `fade`).
pub unsafe fn set_fade(h: HWND, fade: u8) {
    let _part = glass::scope(glass::Part::Panels);
    if !glass::is_per_pixel(h) {
        // see-through glass keeps its own alpha under the fade
        let peak = glass::panel_alpha() as u32;
        SetLayeredWindowAttributes(h, 0, (fade as u32 * peak / 255) as u8, LWA_ALPHA);
    }
}

/// A new pane window: a layered, topmost tool window (layered for its fade).
pub unsafe fn new_window(cls: &str, activate: bool) -> HWND {
    let c = wide(cls);
    let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | if activate { 0 } else { WS_EX_NOACTIVATE };
    let h = CreateWindowExW(ex, c.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), super::inst(), null());
    SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
    h
}

/// Registers a pane's window class.
pub unsafe fn register(hi: windows_sys::Win32::Foundation::HINSTANCE, cls: &str, proc_: WNDPROC) {
    let c = wide(cls);
    RegisterClassW(&WNDCLASSW { lpfnWndProc: proc_, hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: c.as_ptr(), ..std::mem::zeroed() });
}

/// Brings our own pane to the front with the keyboard focus (Esc, Enter, typing go to it).
pub unsafe fn focus(h: HWND) {
    winrust_common::fg::force(h);
}

/// Keeps a charm pane in the topmost band above Start without owner coupling: detaches any previous owner (so Start's
/// window handle being destroyed/recreated can NEVER destroy the pane) and re-asserts HWND_TOPMOST without activating.
pub unsafe fn keep_above_start(wnd: HWND) {
    if wnd.is_null() || IsWindow(wnd) == 0 {
        return;
    }
    // NEVER make a charm pane owned by Start's window handle (`GWLP_HWNDPARENT`): Windows DESTROYS all owned popups when
    // an owner HWND is destroyed, and `fly` routinely destroys old Start handles as fade-out ghosts. Instead keep the
    // pane unowned (owner = 0 detaches any old owner) and simply re-assert topmost band placement without activation.
    SetWindowLongPtrW(wnd, GWLP_HWNDPARENT, 0);
    SetWindowPos(wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
}

/// Pure smooth-scroll easing (cubic ease-out): returns `(position, still_moving)`. Settles exactly on `to` by `dur_ms`;
/// `dur_ms == 0` or equal endpoints return `(to, false)` immediately.
pub fn smooth_scroll_value(from: i32, to: i32, elapsed_ms: u32, dur_ms: u32) -> (i32, bool) {
    if dur_ms == 0 || from == to || elapsed_ms >= dur_ms {
        return (to, false);
    }
    let t = elapsed_ms as f32 / dur_ms as f32;
    let v = (from as f32 + (to - from) as f32 * (1.0 - (1.0 - t).powi(3))).round() as i32;
    if v == to { (to, false) } else { (v, true) }
}

/// A pane slides from `from` to `to` (x offsets) over SLIDE_MS: (offset now, fade now, still moving).
pub fn slide(t0: std::time::Instant, from: i32, to: i32, opening: bool) -> (i32, u8, bool) {
    let t = (t0.elapsed().as_secs_f32() * 1000.0 / SLIDE_MS).min(1.0);
    let e = if opening { ease_out(t) } else { t * t };
    let x = from + ((to - from) as f32 * e).round() as i32;
    let fade = if opening { e } else { 1.0 - e };
    (x, (fade * 255.0).round() as u8, t < 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_and_slides() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.5) > 0.5, "fast out");
        let (x, fade, moving) = slide(std::time::Instant::now() - std::time::Duration::from_millis(1000), 100, 0, true);
        assert_eq!((x, fade, moving), (0, 255, false));
    }

    #[test]
    fn stack_utf16_encoding_matches_vec_for_all_inputs_and_boundaries() {
        for sample in ["", "Desktop 1", "All apps · all desktops", "a\u{1F600}b", "\u{4E2D}\u{6587}\u{1F680}"] {
            let expected: Vec<u16> = sample.encode_utf16().collect();
            let mut exact = vec![0u16; expected.len().max(1)];
            if expected.is_empty() {
                assert_eq!(utf16_in(sample, &mut []), Some(0));
            } else {
                assert_eq!(utf16_in(sample, &mut exact[..expected.len()]), Some(expected.len()));
                assert_eq!(&exact[..expected.len()], &expected[..]);
                assert_eq!(utf16_in(sample, &mut exact[..expected.len() - 1]), None);
            }
            assert_eq!(utf16_in(sample, &mut []), if expected.is_empty() { Some(0) } else { None });
        }
        let ascii = "x".repeat(300);
        let mut small = [0u16; 256];
        assert_eq!(utf16_in(&ascii, &mut small), None); // falls back to Vec path in text()
        let fits = "x".repeat(256);
        assert_eq!(utf16_in(&fits, &mut small), Some(256));
    }
}

#[cfg(test)]
mod smooth_tests {
    #[test]
    fn smooth_scroll_eases_and_settles_exactly() {
        assert_eq!(super::smooth_scroll_value(0, 200, 0, 180), (0, true));
        let (mid, moving) = super::smooth_scroll_value(0, 200, 90, 180);
        assert!(moving && mid > 0 && mid < 200);
        assert_eq!(super::smooth_scroll_value(0, 200, 180, 180), (200, false));
        assert_eq!(super::smooth_scroll_value(200, 0, 0, 0), (0, false));
        assert_eq!(super::smooth_scroll_value(50, 50, 10, 180), (50, false));
    }
}

/// Geometry for a crisp, centered left-pointing back arrow in a circle: symmetric 45-degree chevron wings meeting at the
/// left tip plus a horizontal shaft from tip to symmetric right tail (ink bounding box centered on `(cx, cy)`).
/// Returns `(chevron_points [wing_top, tip, wing_bottom], shaft_start (tip), shaft_end (tail))`.
pub fn back_arrow_geom(cx: f32, cy: f32, s: f32) -> ([(f32, f32); 3], (f32, f32), (f32, f32)) {
    (
        [(cx - 2.0 * s, cy - 5.0 * s), (cx - 7.0 * s, cy), (cx - 2.0 * s, cy + 5.0 * s)],
        (cx - 7.0 * s, cy),
        (cx + 7.0 * s, cy),
    )
}

#[cfg(test)]
mod back_arrow_geom_tests {
    #[test]
    fn back_arrow_geometry_is_centered_and_symmetric() {
        let (c, s0, s1) = super::back_arrow_geom(100.0, 50.0, 1.5);
        assert!((s0.0 - 89.5).abs() < 1e-4 && (s1.0 - 110.5).abs() < 1e-4);
        assert!(((s0.0 + s1.0) * 0.5 - 100.0).abs() < 1e-4, "arrow ink bbox centered on circle center");
        assert!((s0.1 - 50.0).abs() < 1e-4 && (s1.1 - 50.0).abs() < 1e-4);
        assert!((c[0].0 - c[2].0).abs() < 1e-4 && (c[0].1 + c[2].1 - 100.0).abs() < 1e-4, "wings symmetric about cy");
        assert!((c[0].0 - (c[1].0 + 5.0 * 1.5)).abs() < 1e-4, "45 degree chevron wing");
        assert_eq!(c[1], s0);
    }
}
