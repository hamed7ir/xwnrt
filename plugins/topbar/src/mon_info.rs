//! Read-only `--mon-info [out.txt]` dump of monitor geometry, DPI and bar placement for support logs. Never starts the bar.
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::*,
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{FindWindowW, GetWindowRect, IsWindowVisible},
    },
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
    unsafe {
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut mi.monitorInfo) != 0 {
            let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            let dev = String::from_utf16_lossy(&mi.szDevice[..n]);
            let r = mi.monitorInfo.rcMonitor;
            let w = mi.monitorInfo.rcWork;
            let (mut dx, mut dy) = (0u32, 0u32);
            let dpi_ok = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0;
            let dpi = if dpi_ok { format!("{dx}x{dy}") } else { "unavailable".into() };
            (*(out as *mut Vec<String>)).push(format!(
                "{dev}: monitor=({}, {})-({}, {}) ({}x{}) work=({}, {})-({}, {}) dpi={} primary={}",
                r.left, r.top, r.right, r.bottom, r.right - r.left, r.bottom - r.top,
                w.left, w.top, w.right, w.bottom, dpi,
                mi.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
            ));
        }
        1
    }
}

pub fn run(out: Option<&str>) {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
        }
    }
    let mut pt: windows_sys::Win32::Foundation::POINT = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
    let mut lines: Vec<String> = vec![format!("winrust 0.9.0 port mon-info; build={} cursor=({},{})", winrust_common::glass::build(), pt.x, pt.y)];
    let mut mons: Vec<String> = Vec::new();
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(add), &mut mons as *mut Vec<String> as LPARAM) };
    lines.push(format!("monitors: {}", mons.len()));
    lines.extend(mons);
    unsafe {
        let bar = FindWindowW(wide("topbar").as_ptr(), null());
        let mut r: RECT = std::mem::zeroed();
        if !bar.is_null() && GetWindowRect(bar, &mut r) != 0 {
            lines.push(format!("topbar hwnd={:?} visible={} rect=({}, {})-({}, {})", bar, IsWindowVisible(bar) != 0, r.left, r.top, r.right, r.bottom));
        } else {
            lines.push("topbar bar window not found".into());
        }
    }
    let (on, e, c) = winrust_common::style::charms();
    lines.push(format!("start model: {} ({:?}); charms on={} edges={} corners={}",
        winrust_common::style::start_menu().label(), winrust_common::style::start_menu(), on, e, c));
    let text = lines.join("\r\n") + "\r\n";
    if let Some(path) = out.filter(|p| !p.is_empty() && !p.starts_with("--")) {
        let _ = std::fs::write(path, &text);
    } else {
        println!("{text}");
    }
}
