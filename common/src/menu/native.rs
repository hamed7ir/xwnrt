//! Plain Win32 `HMENU` fallback for a `Menu` when a caller's custom-menu switch is off.
use super::{At, Entry, Icon, Menu, Pick};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use std::{cell::Cell, ptr::{null, null_mut}};

thread_local! { static OWNER_ICON: Cell<Option<fn(usize) -> Icon>> = const { Cell::new(None) }; }

/// An Explorer owner-drawn row keeps its glyph/bitmap in its item data rather than an HMENU bitmap.
pub(super) fn owner_icon(data: usize) -> Icon {
    OWNER_ICON.get().map_or(Icon::None, |f| f(data))
}

#[cfg(test)]
pub(super) fn put_owner_icon(icon: Option<fn(usize) -> Icon>) -> Option<fn(usize) -> Icon> {
    OWNER_ICON.replace(icon)
}

/// `track`, preserving an owner-drawn menu's icons through its program-specific item-data callback.
pub fn track_with_icons(owner: HWND, m: HMENU, x: i32, y: i32, icon: fn(usize) -> Icon) -> u32 {
    struct Restore(Option<fn(usize) -> Icon>);
    impl Drop for Restore {
        fn drop(&mut self) { OWNER_ICON.set(self.0); }
    }
    let _restore = Restore(OWNER_ICON.replace(Some(icon)));
    super::track(owner, m, x, y)
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

unsafe fn build(m: &Menu) -> HMENU {
    unsafe {
        let hm = CreatePopupMenu();
        if hm.is_null() { return null_mut(); }
        for e in &m.entries {
            match e {
                Entry::Sep => { AppendMenuW(hm, MF_SEPARATOR, 0, null()); }
                Entry::Head(_, title, _) => {
                    let w = wide(title);
                    AppendMenuW(hm, MF_STRING | MF_GRAYED, 0, w.as_ptr());
                }
                Entry::Item(it) => {
                    let label = if it.hint.is_empty() { it.label.clone() } else { format!("{}\t{}", it.label, it.hint) };
                    let w = wide(&label);
                    let mut flags = MF_STRING;
                    if it.disabled { flags |= MF_GRAYED; }
                    if it.check != 0 { flags |= MF_CHECKED; }
                    if let Some(sub) = &it.sub {
                        let sh = build(sub);
                        AppendMenuW(hm, flags | MF_POPUP, sh as usize, w.as_ptr());
                    } else {
                        AppendMenuW(hm, flags, it.id as usize, w.as_ptr());
                    }
                }
                _ => {}
            }
        }
        hm
    }
}

pub fn native(owner: HWND, m: &Menu, at: At) -> Pick {
    unsafe {
        let hm = build(m);
        if hm.is_null() { return Pick::None; }
        let mut p = POINT { x: 0, y: 0 };
        match at {
            At::Cursor => { GetCursorPos(&mut p); }
            At::Point(x, y) | At::Keys(x, y) => { p = POINT { x, y }; }
        }
        if owner.is_null() {
            DestroyMenu(hm);
            return Pick::None;
        }
        SetForegroundWindow(owner);
        let id = TrackPopupMenu(hm, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, owner, null());
        DestroyMenu(hm);
        PostMessageW(owner, WM_NULL, 0, 0);
        if id > 0 { Pick::Item(id as u32) } else { Pick::None }
    }
}
