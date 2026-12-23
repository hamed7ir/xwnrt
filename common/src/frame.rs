//! Coloured title bar, caption text, window border and corner preference for WinRust windows.
//! DWM attributes cover newer Windows; the subclass paints the same frame on builds such as 15035.
#![allow(unsafe_op_in_unsafe_fn)]
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    UI::{Shell::{DefSubclassProc, SetWindowSubclass}, WindowsAndMessaging::*},
};

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;
const SUBCLASS_ID: usize = 0x4652;

fn colorref(c: u32) -> u32 { c & 0x00FF_FFFF }

fn fill(dc: HDC, r: RECT, color: u32) {
    unsafe {
        let b = CreateSolidBrush(colorref(color));
        FillRect(dc, &r, b);
        DeleteObject(b);
    }
}

fn legacy_font(px: i32, weight: i32, face: &str) -> HFONT {
    let face: Vec<u16> = face.encode_utf16().chain([0]).collect();
    unsafe { CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) }
}

unsafe fn legacy_paint(hwnd: HWND) {
    if IsIconic(hwnd) != 0 { return; }
    let dc = GetWindowDC(hwnd);
    if dc.is_null() { return; }
    let p = crate::style::pal();
    let caption_color = crate::style::mix(p.bg, p.text, 0.06);
    let mut wr = RECT::default();
    GetWindowRect(hwnd, &mut wr);
    let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
    let border = (GetSystemMetrics(SM_CYSIZEFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER)).max(1);
    let caption = GetSystemMetrics(SM_CYCAPTION).max(20);
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if w > 0 && h > 0 {
        fill(dc, RECT { left: 0, top: 0, right: w, bottom: border }, p.accent);
        fill(dc, RECT { left: 0, top: border, right: border, bottom: h }, p.accent);
        fill(dc, RECT { left: w - border, top: border, right: w, bottom: h }, p.accent);
        fill(dc, RECT { left: border, top: h - border, right: w - border, bottom: h }, p.accent);
        fill(dc, RECT { left: border, top: border, right: w - border, bottom: border + caption }, caption_color);

        let close = style & WS_SYSMENU != 0;
        let maximize = style & WS_MAXIMIZEBOX != 0;
        let minimize = style & WS_MINIMIZEBOX != 0;
        let count = close as i32 + maximize as i32 + minimize as i32;
        let button_w = (caption * 3 / 2).max(28);
        let buttons = count * button_w;
        let icon_size = (caption * 2 / 3).clamp(16, 24);
        let icon_x = border + (caption - icon_size) / 2;
        let icon = GetClassLongPtrW(hwnd, GCLP_HICON);
        if icon != 0 {
            DrawIconEx(dc, icon_x, border + (caption - icon_size) / 2, icon as _, icon_size, icon_size, 0, std::ptr::null_mut(), DI_NORMAL);
        }
        let text_left = border + caption;
        let text_right = (w - border - buttons - 6).max(text_left + 8);
        let mut title = [0u16; 512];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        let font = legacy_font((caption * 3 / 5).max(12), 400, crate::style::ui_face());
        let old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, if GetForegroundWindow() == hwnd { p.text } else { p.dim });
        let mut tr = RECT { left: text_left, top: border, right: text_right, bottom: border + caption };
        if n > 0 { DrawTextW(dc, title.as_ptr(), n, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX); }
        SelectObject(dc, old);
        DeleteObject(font);

        let glyph = legacy_font((caption * 2 / 3).max(12), 400, "Marlett");
        let old = SelectObject(dc, glyph);
        let mut labels = Vec::new();
        if minimize { labels.push("0"); }
        if maximize { labels.push(if IsZoomed(hwnd) != 0 { "2" } else { "1" }); }
        if close { labels.push("r"); }
        for (i, label) in labels.into_iter().enumerate() {
            let left = w - border - buttons + i as i32 * button_w;
            let mut br = RECT { left, top: border, right: left + button_w, bottom: border + caption };
            let wide: Vec<u16> = label.encode_utf16().chain([0]).collect();
            DrawTextW(dc, wide.as_ptr(), 1, &mut br, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        SelectObject(dc, old);
        DeleteObject(glyph);
    }
    ReleaseDC(hwnd, dc);
}

unsafe extern "system" fn legacy_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_NCPAINT => {
            DefSubclassProc(hwnd, msg, wp, lp);
            legacy_paint(hwnd);
            0
        }
        WM_NCACTIVATE | WM_STYLECHANGED | WM_SIZE => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            legacy_paint(hwnd);
            r
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

/// Style the non-client area of `hwnd` from the current WinRust theme.
/// Call after CreateWindowExW and again when the style changes (style::msg()).
pub unsafe fn set(hwnd: HWND) {
    if hwnd.is_null() { return; }
    let p = crate::style::pal();
    let square = crate::style::style().square();
    let dark = !crate::style::style().light();
    let caption = crate::style::mix(p.bg, p.text, 0.06);
    let dark_i = dark as i32;
    let corner = if square { 1 } else { 2 };

    DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_i as *const _ as _, 4);
    let caption_ok = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &colorref(caption) as *const _ as _, 4) >= 0;
    let text_ok = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &colorref(p.text) as *const _ as _, 4) >= 0;
    let border_ok = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &colorref(p.accent) as *const _ as _, 4) >= 0;
    DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);

    // The test switch exercises the 15035 renderer in an off-screen window on a newer build too.
    // Caption attributes can report success without drawing these colors on early Windows 10 builds.
    if crate::glass::build() < 17763 || !caption_ok || !text_ok || !border_ok || std::env::var_os("WINRUST_FRAME_LEGACY").is_some() {
        SetWindowSubclass(hwnd, Some(legacy_proc), SUBCLASS_ID, 0);
        RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_FRAME);
    }
}
