//! Opt-in xwnrt presentation of Explorer's existing HMENU command definitions.
use super::{Entry, ITEMS};
use std::path::PathBuf;
use windows_sys::Win32::{Foundation::{HWND, POINT}, UI::WindowsAndMessaging::*};

/// Independent from the Start/switcher menu switch; the native Explorer menus stay the default.
pub(crate) fn enabled() -> bool {
    std::env::var_os("APPDATA").is_some_and(|dir| {
        std::fs::read_to_string(PathBuf::from(dir).join("topbar-explorer-menus.txt")).is_ok_and(|v| v.trim() == "1")
    })
}

fn icon(data: usize) -> winrust_common::menu::Icon {
    use winrust_common::menu::Icon;
    ITEMS.with_borrow(|items| items.iter().find(|entry| &***entry as *const Entry as usize == data).map_or(Icon::None, |entry| {
        if let Some(icon) = &entry.icon { Icon::Bitmap(icon.bitmap()) }
        else if !entry.bitmap.is_null() { Icon::Bitmap(entry.bitmap) }
        else if !entry.glyph.is_empty() { Icon::Glyph(entry.glyph) }
        else { Icon::None }
    }))
}

/// Synchronous: every owner-drawn Entry and borrowed bitmap stays alive until the popup has closed.
pub(super) unsafe fn track(h: HWND, m: HMENU, pt: POINT) -> i32 {
    let id = winrust_common::menu::track_with_icons(h, m, pt.x, pt.y, icon) as i32;
    PostMessageW(h, WM_NULL, 0, 0);
    DestroyMenu(m);
    ITEMS.with_borrow_mut(|v| v.clear());
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{assets, item};
    use std::ptr;
    use windows_sys::Win32::Graphics::Gdi::*;

    #[test]
    fn icons_prefer_png_assets_then_item_bitmaps_then_glyphs() {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x02\x00\x00\x00\x02\x08\x06\x00\x00\x00\x72\xb6\x0d\x24\x00\x00\x00\x10IDAT\x78\x9c\x63\x60\x40\x06\x9f\x79\x1a\xe6\x00\x00\x05\x9e\x02\x1c\xc8\x02\x8e\x1a\x00\x00\x00\x00IEND\xae\x42\x60\x82";
        use winrust_common::menu::Icon;
        unsafe {
            let dir = std::env::temp_dir().join(format!("winrust-custom-menu-icons-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("app.png");
            std::fs::write(&path, PNG).unwrap();
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).ok().unwrap();
            let menu = CreatePopupMenu();
            item(menu, 7, "\u{E71D}", "App", false);
            let fallback = CreateBitmap(1, 1, 1, 32, [0x80u8, 0x80, 0x80, 0xff].as_ptr().cast());
            let data = ITEMS.with_borrow_mut(|items| {
                let entry = items.last_mut().unwrap();
                entry.bitmap = fallback;
                entry.icon = Some(assets::Icon::new(path));
                &**entry as *const Entry as usize
            });
            let png = ITEMS.with_borrow(|items| items[0].icon.as_ref().unwrap().bitmap());
            assert!(matches!(icon(data), Icon::Bitmap(b) if b == png && b != fallback));
            ITEMS.with_borrow_mut(|items| items[0].icon = None);
            assert!(matches!(icon(data), Icon::Bitmap(b) if b == fallback));
            ITEMS.with_borrow_mut(|items| items[0].bitmap = ptr::null_mut());
            assert!(matches!(icon(data), Icon::Glyph("\u{E71D}")));
            DestroyMenu(menu);
            ITEMS.with_borrow_mut(Vec::clear);
            DeleteObject(fallback);
            windows::Win32::System::Com::CoUninitialize();
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
