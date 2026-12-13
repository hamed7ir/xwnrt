//! Coloured title bar, caption text, window border and corner preference for WinRust windows.
//! Uses DWM attributes when the running Windows supports them (Windows 10 1809+ / Windows 11);
//! on older builds such as 15035 the calls fail silently and the system draws its default frame.
use windows_sys::Win32::{Foundation::HWND, Graphics::Dwm::DwmSetWindowAttribute};

// DWMWINDOWATTRIBUTE values used here. windows-sys 0.48/0.52 does not expose all of them,
// so we keep the numeric constants to stay buildable across the vendored version.
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;

/// 0x00BBGGRR -> COLORREF for DWM (same byte order).
fn colorref(c: u32) -> u32 {
    c & 0x00FF_FFFF
}

/// Style the non-client area of `hwnd` from the current WinRust theme.
/// Call after CreateWindowExW and again when the style changes (style::msg()).
pub unsafe fn set(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let p = crate::style::pal();
    let square = crate::style::style().square();
    let dark = !crate::style::style().light();

    // Caption: a surface pulled slightly toward the text colour so it differs from the client bg.
    let caption = crate::style::mix(p.bg, p.text, 0.06);
    // Border: the theme accent, so every WinRust window gets a coloured edge.
    let border = p.accent;
    // Text: theme foreground.
    let text = p.text;

    let dark_i = dark as i32;
    let corner = if square { 1 } else { 2 };

    // All calls are best-effort; unsupported attributes are ignored (e.g. 15035).
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_i as *const _ as _, 4);
        DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &colorref(caption) as *const _ as _, 4);
        DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &colorref(text) as *const _ as _, 4);
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &colorref(border) as *const _ as _, 4);
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
    }
}
