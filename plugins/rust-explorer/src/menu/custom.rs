//! Opt-in xwnrt presentation of Explorer's existing HMENU command definitions.
use super::{Entry, ITEMS};
use std::path::PathBuf;
use windows_sys::Win32::{Foundation::{HWND, POINT}, UI::WindowsAndMessaging::*};

/// Independent from the Start/switcher menu switch; the native Explorer menus stay the default.
pub(crate) fn enabled() -> bool {
    let on = std::env::var_os("APPDATA").is_some_and(|dir| {
        std::fs::read_to_string(PathBuf::from(dir).join("topbar-explorer-menus.txt")).is_ok_and(|v| v.trim() == "1")
    });
    if on {
        static DIAG: std::sync::Once = std::sync::Once::new();
        DIAG.call_once(|| winrust_common::trace::start_shared("menu"));
    }
    on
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

/// Presents an existing Shell HMENU without taking ownership or invoking its command. The caller keeps the COM object,
/// menu and MenuMessagesGuard alive through this call and handles the returned ID exactly as TrackPopupMenuEx did.
pub(crate) unsafe fn track_shell(h: windows::Win32::Foundation::HWND, m: windows::Win32::UI::WindowsAndMessaging::HMENU, cm: &windows::Win32::UI::Shell::IContextMenu, pt: windows::Win32::Foundation::POINT) -> i32 {
    use windows::core::Interface;
    let Some(shell) = winrust_common::menu::Shell::borrowed(m.0 as _, cm.as_raw()) else {
        winrust_common::trace::log("menu", "explorer shell borrow failed");
        return 0;
    };
    winrust_common::menu::track_shell(h.0 as _, shell, pt.x, pt.y) as i32
}

/// Synchronous: every owner-drawn Entry and borrowed bitmap stays alive until the popup has closed.
pub(super) unsafe fn track(h: HWND, m: HMENU, pt: POINT) -> i32 {
    let id = winrust_common::menu::track_with_icons(h, m, pt.x, pt.y, icon) as i32;
    PostMessageW(h, WM_NULL, 0, 0);
    DestroyMenu(m);
    ITEMS.with_borrow_mut(|v| v.clear());
    id
}

pub(super) fn entry_icon(e: &Entry) -> winrust_common::menu::Icon {
    use winrust_common::menu::Icon;
    if let Some(ic) = &e.icon { Icon::Bitmap(ic.bitmap()) }
    else if !e.bitmap.is_null() { Icon::Bitmap(e.bitmap) }
    else if !e.glyph.is_empty() { Icon::Glyph(e.glyph) }
    else { Icon::None }
}

pub(super) fn split_label_hint(e: &Entry) -> (String, String) {
    let s = String::from_utf16_lossy(&e.label[..e.msaa_len as usize]);
    s.split_once('\t').map_or_else(|| (s.clone(), String::new()), |(l, h)| (l.to_string(), h.to_string()))
}

/// Converts a `rust-explorer` owner-drawn `HMENU` subtree into a `winrust_common::menu::Menu`.
pub(crate) unsafe fn convert_hmenu(m: HMENU) -> winrust_common::menu::Menu {
    use winrust_common::menu::{Icon, Menu};
    let mut out = Menu::new();
    for pos in 0..GetMenuItemCount(m).max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING;
        if GetMenuItemInfoW(m, pos, 1, &mut mi) == 0 { continue; }
        if mi.fType & MFT_SEPARATOR != 0 { out.sep(); continue; }
        let found = ITEMS.with_borrow(|items| items.iter().find(|e| &***e as *const Entry as usize == mi.dwItemData).map(|e| {
            let (lbl, hint) = split_label_hint(e);
            (lbl, hint, entry_icon(e), e.checked || (mi.fState & MFS_CHECKED != 0), e.off || (mi.fState & MFS_DISABLED != 0), e.default)
        }));
        let (lbl, hint, ic, checked, off, bold) = match found {
            Some(v) => v,
            None => {
                if mi.cch == 0 { continue; }
                let mut buf = vec![0u16; mi.cch as usize + 1];
                let n = GetMenuStringW(m, pos, buf.as_mut_ptr(), buf.len() as i32, MF_BYPOSITION);
                if n <= 0 { continue; }
                let s = String::from_utf16_lossy(&buf[..n as usize]);
                let (l, h) = s.split_once('\t').map_or_else(|| (s.clone(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
                (l, h, Icon::None, mi.fState & MFS_CHECKED != 0, mi.fState & MFS_DISABLED != 0, mi.fState & MFS_DEFAULT != 0)
            }
        };
        let it = if !mi.hSubMenu.is_null() { out.submenu("", &lbl, convert_hmenu(mi.hSubMenu)) } else { out.item(mi.wID, "", &lbl) };
        it.icon(ic).checked(checked).disabled(off);
        if bold { it.bold(); }
        if !hint.is_empty() { it.hint(&hint); }
    }
    out
}

pub(super) unsafe fn append_converted_into(dst: &mut winrust_common::menu::Menu, hm: HMENU) {
    for pos in 0..GetMenuItemCount(hm).max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA | MIIM_SUBMENU;
        if GetMenuItemInfoW(hm, pos, 1, &mut mi) == 0 || mi.fType & MFT_SEPARATOR != 0 { continue; }
        let Some((lbl, ic)) = ITEMS.with_borrow(|items| items.iter().find(|e| &***e as *const Entry as usize == mi.dwItemData).map(|e| (split_label_hint(e).0, entry_icon(e)))) else { continue };
        if !mi.hSubMenu.is_null() { dst.submenu("", &lbl, convert_hmenu(mi.hSubMenu)).icon(ic); } else { dst.item(mi.wID, "", &lbl).icon(ic); }
    }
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
