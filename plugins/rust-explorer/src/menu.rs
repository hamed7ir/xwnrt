//! The folder's own menu. It is still built as an HMENU (`item`, `sep`, `submenu`: glyph, label, check mark), but shown
//! with the shared WinRust menu (winrust_common::menu): the same look as everywhere else, dark or light with the style, on
//! systems without dark Win32 menus too (Windows 10 before 1809, RT 8.1). Where `shell_here` was called, the shell's own
//! items for the folder's background go (New, the apps' "... here" entries).
#![allow(unsafe_op_in_unsafe_fn)]
use std::{cell::RefCell, path::{Path, PathBuf}};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
use winrust_common::menu as wm;

struct Entry {
    label: String,
    glyph: &'static str,
    checked: bool,
    sep: bool,
    sub: bool,
    off: bool, // greyed out: shown, but nothing to do now
}

thread_local! {
    static ITEMS: RefCell<Vec<Box<Entry>>> = const { RefCell::new(Vec::new()) }; // alive while the menu is open
    static SHELL_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

unsafe fn insert(m: HMENU, id: usize, label: &str, glyph: &'static str, checked: bool, sep: bool, sub: HMENU) {
    insert_as(m, id, label, glyph, checked, sep, sub, false);
}

#[allow(clippy::too_many_arguments)]
unsafe fn insert_as(m: HMENU, id: usize, label: &str, glyph: &'static str, checked: bool, sep: bool, sub: HMENU, off: bool) {
    let label: Vec<u16> = label.encode_utf16().chain([0]).collect();
    let mut e = Box::new(Entry { msaa_sig: 0xAA0D_F00D, msaa_len: label.len() as u32 - 1, msaa_text: std::ptr::null(), label, glyph, checked, sep, sub: !sub.is_null(), off });
    e.msaa_text = e.label.as_ptr();
    let mut mi: MENUITEMINFOW = std::mem::zeroed();
    mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
    mi.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA | MIIM_STATE | if sub.is_null() { 0 } else { MIIM_SUBMENU };
    mi.fType = MFT_OWNERDRAW | if sep { MFT_SEPARATOR } else { 0 };
    mi.fState = if checked { MFS_CHECKED } else { 0 } | if off { MFS_DISABLED } else { 0 };
    mi.wID = id as u32;
    mi.hSubMenu = sub;
    mi.dwItemData = &*e as *const Entry as usize;
    InsertMenuItemW(m, GetMenuItemCount(m) as u32, 1, &mi);
    ITEMS.with_borrow_mut(|v| v.push(e));
}

pub unsafe fn item(m: HMENU, id: usize, glyph: &'static str, label: &str, checked: bool) {
    insert(m, id, label, glyph, checked, false, std::ptr::null_mut(), false);
}

/// An item that is there but greyed out, as Windows shows Paste with nothing to paste (#438).
pub unsafe fn item_off(m: HMENU, id: usize, glyph: &'static str, label: &str) {
    insert_as(m, id, label, glyph, false, false, std::ptr::null_mut(), true);
}

pub unsafe fn sep(m: HMENU) {
    insert(m, 0, "", "", false, true, std::ptr::null_mut(), false);
}

pub unsafe fn submenu(m: HMENU, glyph: &'static str, label: &str, sub: HMENU) {
    insert(m, 0, label, glyph, false, false, sub, false);
}

/// The shell's own items for the background of `dir` go here (shown only if the shell has a menu for it).
pub unsafe fn shell_here(m: HMENU, dir: &Path) {
    insert(m, 0, "", "", false, true, std::ptr::null_mut(), true);
    SHELL_DIR.set(Some(dir.to_path_buf()));
}

/// Our HMENU as a shared menu; the shell's rows at the `shell_here` mark.
unsafe fn convert(m: HMENU, shell: &mut Option<wm::Shell>) -> wm::Menu {
    let mut out = wm::Menu::new();
    for pos in 0..GetMenuItemCount(m).max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_ID | MIIM_DATA | MIIM_SUBMENU;
        if GetMenuItemInfoW(m, pos, 1, &mut mi) == 0 {
            continue;
        }
        let found = ITEMS.with_borrow(|v| v.iter().find(|e| &***e as *const Entry as usize == mi.dwItemData).map(|e| (e.label.clone(), e.glyph, e.checked, e.sep, e.shell)));
        let Some((label, glyph, checked, is_sep, is_shell)) = found else { continue };
        if is_shell {
            if let Some(sh) = shell.take() {
                out.sep();
                out.shell(sh);
                out.sep();
            }
        } else if is_sep {
            out.sep();
        } else if !mi.hSubMenu.is_null() {
            let sub = convert(mi.hSubMenu, shell);
            out.submenu(glyph, &label, sub);
        } else {
            out.item(mi.wID, glyph, &label).checked(checked);
        }
    }
    out
}

/// WM_MEASUREITEM / WM_DRAWITEM for our items; false: not ours.
pub unsafe fn message(h: HWND, msg: u32, lp: LPARAM) -> bool {
    if msg == WM_MEASUREITEM {
        let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
        let Some(e) = ours(mi.CtlType, mi.itemData) else { return false };
        if e.sep {
            (mi.itemWidth, mi.itemHeight) = (0, sc(9) as u32);
            return true;
        }
        let dc = GetDC(h);
        let f = font(14, 400, ui_face()) as HFONT;
        let old = SelectObject(dc, f as _);
        let mut size: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, e.label.as_ptr(), e.msaa_len as i32, &mut size);
        SelectObject(dc, old);
        DeleteObject(f as _);
        ReleaseDC(h, dc);
        (mi.itemWidth, mi.itemHeight) = ((size.cx + sc(76)) as u32, sc(34) as u32);
        return true;
    }
    let di = &*(lp as *const DRAWITEMSTRUCT);
    let Some(e) = ours(di.CtlType, di.itemData) else { return false };
    let (dc, r) = (di.hDC, di.rcItem);
    fill(dc, r, pal().bg, 0);
    if e.sep {
        let y = (r.top + r.bottom) / 2;
        fill(dc, RECT { left: r.left + sc(12), top: y, right: r.right - sc(12), bottom: y + 1 }, pal().line, 0);
        return true;
    }
    if di.itemState & ODS_SELECTED != 0 && !e.off {
        fill(dc, RECT { left: r.left + sc(4), top: r.top + sc(1), right: r.right - sc(4), bottom: r.bottom - sc(1) }, pal().hover, sc(8));
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let (f_txt, f_glyph) = (font(14, 400, ui_face()) as HFONT, font(15, 400, winrust_common::style::icon_face()) as HFONT);
    let old = SelectObject(dc, f_glyph as _);
    let ink = if e.off { winrust_common::style::mix(pal().bg, pal().dim, 0.55) } else { pal().text };
    text(dc, e.glyph, RECT { left: r.left + sc(12), right: r.left + sc(36), ..r }, if e.off { ink } else { pal().dim }, DT_CENTER);
    let right = RECT { left: r.right - sc(32), right: r.right - sc(8), ..r };
    if e.checked {
        text(dc, "\u{E73E}", right, pal().accent, DT_CENTER);
    }
    if e.sub {
        text(dc, "\u{E76C}", right, pal().dim, DT_CENTER);
    }
    SelectObject(dc, f_txt as _);
    let label = String::from_utf16_lossy(&e.label[..e.msaa_len as usize]);
    text(dc, &label, RECT { left: r.left + sc(44), right: r.right - sc(30), ..r }, ink, DT_LEFT);
    SelectObject(dc, old);
    DeleteObject(f_txt as _);
    DeleteObject(f_glyph as _);
    if e.sub {
        ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom); // keeps the system from painting its own arrow over ours
    }
}

/// WM_MEASUREITEM / WM_DRAWITEM of the old owner-drawn menu: the shared menu draws itself, so nothing comes here now.
pub unsafe fn message(_h: HWND, _msg: u32, _lp: LPARAM) -> bool {
    false
}
