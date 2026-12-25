use super::*;
use std::{fs, path::Path};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

pub(super) unsafe fn sample_card(dc: HDC, index: usize, area: RECT) {
    let background = if index == 0 { 0x342b26 } else { 0x201b16 };
    let bounds = fit(SIZE { cx: 800, cy: 490 }, area);
    draw::fill(dc, bounds, background);
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    draw::fill(dc, rc(bounds.left, bounds.top, bounds.right, bounds.top + height / 8), 0x745844);
    if index == 0 {
        draw::fill(dc, rc(bounds.left, bounds.top + height / 8, bounds.left + width / 4, bounds.bottom), 0x494035);
    }
    for row in 0..7 {
        let left = bounds.left + width / if index == 0 { 3 } else { 12 };
        let top = bounds.top + height * (3 + row) / 12;
        let right = left + width * (4 + (index as i32 + row) % 5) / 12;
        draw::fill(dc, rc(left, top, right, top + (height / 38).max(1)), if row % 3 == 0 { 0x9fbe6c } else { 0xa5a1a0 });
    }
}

unsafe fn render_window(window: HWND, width: i32, height: i32, path: &Path) {
    let dc = CreateCompatibleDC(null_mut());
    assert!(!dc.is_null());
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut pixels = null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
    assert!(!bitmap.is_null());
    let previous = SelectObject(dc, bitmap);
    let user32: Vec<u16> = "user32.dll".encode_utf16().chain([0]).collect();
    let print: unsafe extern "system" fn(HWND, HDC, u32) -> i32 = std::mem::transmute(
        GetProcAddress(GetModuleHandleW(user32.as_ptr()), c"PrintWindow".as_ptr().cast()).unwrap(),
    );
    assert_ne!(print(window, dc, 1), 0);
    GdiFlush();
    let data = std::slice::from_raw_parts(pixels.cast::<u8>(), (width * height * 4) as usize);
    assert!(data.chunks_exact(4).any(|value| value[..3] != data[..3]));
    let mut file = Vec::new();
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&(54u32 + data.len() as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&54u32.to_le_bytes());
    file.extend_from_slice(std::slice::from_raw_parts(
        (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(), 40));
    file.extend_from_slice(data);
    fs::write(path, file).unwrap();
    SelectObject(dc, previous);
    DeleteObject(bitmap);
    DeleteDC(dc);
}

unsafe fn capture_sample(path: &Path, selected_desk: Option<usize>, count: usize) {
    let width = sc(STRIP_W);
    let height = sc(535);
    let instance = GetModuleHandleW(null());
    draw::register(instance, CLS, Some(proc_));
    let class: Vec<u16> = CLS.encode_utf16().chain([0]).collect();
    let window = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, class.as_ptr(), null(),
        WS_POPUP, -24000, -24000, width, height, null_mut(), null_mut(), instance, null());
    assert!(!window.is_null());
    with(|state| { state.rest = rc(-24000, -24000, -24000 + width, -24000 + height); state.fade = 255; });
    desktops::sample_mode(width, height, selected_desk, count);
    ShowWindow(window, SW_SHOWNOACTIVATE);
    render_window(window, width, height, path);
    desktops::reset(window);
    DestroyWindow(window);
}

#[test]
fn capture_switcher_offscreen() {
    let Ok(folder) = std::env::var("WINRUST_SWITCHER_SHOTS") else { return };
    crate::SCALE.set(1.5);
    let folder = Path::new(&folder);
    unsafe {
        capture_sample(&folder.join("final-d-5desks-all-windows.bmp"), None, 5);
        capture_sample(&folder.join("final-d-3desks-all-windows.bmp"), None, 3);
        capture_sample(&folder.join("final-d-desk4-filtered.bmp"), Some(3), 5);
        let menu = desktops::desktop_menu(0, true, true, false);
        winrust_common::menu::debug_snapshot(&menu, 1.5, None, &folder.join("kit-desktop-context-menu.bmp"));
        let menu_other = desktops::desktop_menu(1, true, false, true);
        winrust_common::menu::debug_snapshot(&menu_other, 1.5, None, &folder.join("kit-desktop-context-menu-other.bmp"));
    }
}
