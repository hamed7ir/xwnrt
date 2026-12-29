//! The Windows shell's context menu for files, folders or a folder's background (IContextMenu, IContextMenu2/3), so the
//! menu shows what Explorer shows: Open with, Send to, New, and the entries installed apps add (7-Zip, Notepad++...).
//! windows-sys has no COM interfaces, so the few calls needed go through the vtables directly.
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{ffi::c_void, path::Path, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT},
            Shell::{Common::ITEMIDLIST, *},
            WindowsAndMessaging::*,
        },
    },
    core::{GUID, HRESULT},
};

const IID_ICONTEXTMENU: GUID = GUID::from_u128(0x000214e4_0000_0000_c000_000000000046);
const IID_ICONTEXTMENU2: GUID = GUID::from_u128(0x000214f4_0000_0000_c000_000000000046);
const IID_ICONTEXTMENU3: GUID = GUID::from_u128(0xbcfce0a0_ec17_11d0_8d10_00a0c90f2719);
const IID_ISHELLFOLDER: GUID = GUID::from_u128(0x000214e6_0000_0000_c000_000000000046);

/// The shell's command ids go from FIRST to LAST in its HMENU (ours never mix with them: rows know where they came from).
pub(super) const FIRST: u32 = 1;
const CMIC_MASK_UNICODE: u32 = 0x4000; // not in windows-sys
const CMIC_MASK_ASYNCOK: u32 = 0x0010_0000;
const LAST: u32 = 0x7FFF;

type Raw = *mut c_void;

#[repr(C)]
struct UnkVt {
    query_interface: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT,
    add_ref: unsafe extern "system" fn(Raw) -> u32,
    release: unsafe extern "system" fn(Raw) -> u32,
}

#[repr(C)]
struct FolderVt {
    unk: UnkVt,
    parse_display_name: usize,
    enum_objects: usize,
    bind_to_object: unsafe extern "system" fn(Raw, *const ITEMIDLIST, Raw, *const GUID, *mut Raw) -> HRESULT,
    bind_to_storage: usize,
    compare_ids: usize,
    create_view_object: unsafe extern "system" fn(Raw, HWND, *const GUID, *mut Raw) -> HRESULT,
    get_attributes_of: usize,
    get_ui_object_of: unsafe extern "system" fn(Raw, HWND, u32, *const *const ITEMIDLIST, *const GUID, *mut u32, *mut Raw) -> HRESULT,
    get_display_name_of: usize,
    set_name_of: usize,
}

#[repr(C)]
struct CmVt {
    unk: UnkVt,
    query_context_menu: unsafe extern "system" fn(Raw, HMENU, u32, u32, u32, u32) -> HRESULT,
    invoke_command: unsafe extern "system" fn(Raw, *const CMINVOKECOMMANDINFO) -> HRESULT,
    get_command_string: unsafe extern "system" fn(Raw, usize, u32, *mut u32, *mut u8, u32) -> HRESULT,
}

#[repr(C)]
struct Cm2Vt {
    cm: CmVt,
    handle_menu_msg: unsafe extern "system" fn(Raw, u32, WPARAM, LPARAM) -> HRESULT,
}

#[repr(C)]
struct Cm3Vt {
    cm2: Cm2Vt,
    handle_menu_msg2: unsafe extern "system" fn(Raw, u32, WPARAM, LPARAM, *mut LRESULT) -> HRESULT,
}

#[repr(C)]
struct ViewVt {
    unk: UnkVt,
    get_window: usize,
    context_sensitive_help: usize,
    translate_accelerator: usize,
    enable_modeless: usize,
    ui_activate: usize,
    refresh: usize,
    create_view_window: usize,
    destroy_view_window: usize,
    get_current_info: usize,
    add_property_sheet_pages: usize,
    save_view_state: usize,
    select_item: usize,
    get_item_object: unsafe extern "system" fn(Raw, i32, *const GUID, *mut Raw) -> HRESULT,
}

/// One owned COM reference.
struct Com(Raw);

impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.vt::<UnkVt>().release)(self.0) };
        }
    }
}

impl Com {
    /// The object's vtable seen as `T` (the caller knows which interface this pointer is).
    unsafe fn vt<T>(&self) -> &T {
        unsafe { &**(self.0 as *const *const T) }
    }
    fn query(&self, iid: &GUID) -> Option<Com> {
        let mut p = null_mut();
        let hr = unsafe { (self.vt::<UnkVt>().query_interface)(self.0, iid, &mut p) };
        (hr >= 0 && !p.is_null()).then_some(Com(p))
    }
}

/// An absolute item id list from the shell (freed on drop).
struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0 as *const c_void) };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn wide_to_acp(w: &[u16]) -> Vec<u8> {
    use windows_sys::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
    if w.is_empty() {
        return Vec::new();
    }
    unsafe {
        let len = WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, null_mut(), 0, std::ptr::null(), null_mut());
        if len <= 0 {
            return Vec::new();
        }
        let mut out = vec![0u8; len as usize];
        let written = WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, out.as_mut_ptr(), len, std::ptr::null(), null_mut());
        if written <= 0 {
            Vec::new()
        } else {
            out.truncate(written as usize);
            out
        }
    }
}

fn parse(p: &Path) -> Option<Pidl> {
    let clean = crate::launch::clean_dos_path(p);
    let mut pidl = null_mut();
    let hr = unsafe { SHParseDisplayName(wide(&clean.to_string_lossy()).as_ptr(), null_mut(), &mut pidl, 0, null_mut()) };
    (hr >= 0 && !pidl.is_null()).then_some(Pidl(pidl))
}

/// The shell menu's HMENU (filled by QueryContextMenu) and the handlers behind it. Dropping it destroys the menu and
/// releases the handlers.
pub struct Shell {
    menu: HMENU,
    cm: Com,
    cm2: Option<Com>,
    cm3: Option<Com>,
    dir: Vec<u16>, // the folder, for commands of a background menu ("" for items)
    owns_menu: bool,
    pub(super) host_ids: bool, // a borrowed Explorer HMENU also contains its caller's custom commands
}

impl Drop for Shell {
    fn drop(&mut self) {
        if self.owns_menu {
            unsafe { DestroyMenu(self.menu) };
        }
    }
}

impl Shell {
    /// The menu Explorer shows for `paths` (all in one folder). None: the shell gave none (a path that no longer exists...).
    /// Shift held down adds the extended verbs ("Copy as path", "Open PowerShell window here"...), as in Explorer.
    pub fn items<P: AsRef<Path>>(owner: HWND, paths: &[P]) -> Option<Shell> {
        paths.first()?;
        unsafe {
            CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32); // shell menus want an STA; already one: S_FALSE
            let abs: Vec<Pidl> = paths.iter().map(|p| parse(p.as_ref())).collect::<Option<_>>()?;
            let mut folder = null_mut();
            let mut last = null_mut();
            if SHBindToParent(abs[0].0, &IID_ISHELLFOLDER, &mut folder, &mut last) < 0 || folder.is_null() {
                return None;
            }
            let folder = Com(folder);
            let kids: Vec<*const ITEMIDLIST> = abs.iter().map(|p| ILFindLastID(p.0) as *const ITEMIDLIST).collect();
            let mut cm = null_mut();
            let hr = (folder.vt::<FolderVt>().get_ui_object_of)(folder.0, owner, kids.len() as u32, kids.as_ptr(), &IID_ICONTEXTMENU, null_mut(), &mut cm);
            if hr < 0 || cm.is_null() {
                return None;
            }
            let dir = paths[0]
                .as_ref()
                .parent()
                .map(crate::launch::clean_dos_path)
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| wide(&d.to_string_lossy()))
                .unwrap_or_default();
            Self::query(Com(cm), dir, false)
        }
    }

    /// The menu of `dir`'s empty space: New, the apps' "... here" entries, Properties.
    pub fn background(owner: HWND, dir: &Path) -> Option<Shell> {
        unsafe {
            CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
            let clean = crate::launch::clean_dos_path(dir);
            let pidl = parse(&clean)?;
            let mut desk = null_mut();
            if SHGetDesktopFolder(&mut desk) < 0 || desk.is_null() {
                return None;
            }
            let desk = Com(desk);
            // the desktop's own pidl is empty: its folder is the desktop folder itself
            let folder = if (*pidl.0).mkid.cb == 0 {
                desk
            } else {
                let mut f = null_mut();
                if (desk.vt::<FolderVt>().bind_to_object)(desk.0, pidl.0, null_mut(), &IID_ISHELLFOLDER, &mut f) < 0 || f.is_null() {
                    return None;
                }
                Com(f)
            };
            let mut cm = null_mut();
            if (folder.vt::<FolderVt>().create_view_object)(folder.0, owner, &IID_ICONTEXTMENU, &mut cm) < 0 || cm.is_null() {
                return None;
            }
            Self::query(Com(cm), wide(&clean.to_string_lossy()), true)
        }
    }

    /// The background menu of an already active shell view. Unlike `background`, this asks the view itself,
    /// which matters on Explorer's desktop: its menu is not the menu of the user's physical Desktop directory.
    ///
    /// # Safety
    /// `view` must be a valid `IShellView` pointer on this COM apartment's thread.
    pub unsafe fn background_view(_owner: HWND, view: Raw, dir: &Path) -> Option<Shell> {
        if view.is_null() {
            return None;
        }
        CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        let clean = crate::launch::clean_dos_path(dir);
        let mut cm = null_mut();
        let hr = ((**(view as *const *const ViewVt)).get_item_object)(view, SVGIO_BACKGROUND, &IID_ICONTEXTMENU, &mut cm);
        (hr >= 0 && !cm.is_null()).then(|| Self::query(Com(cm), wide(&clean.to_string_lossy()), true)).flatten()
    }

    /// Borrows an already populated HMENU and its IContextMenu, adding COM references but leaving menu ownership with
    /// the caller. This lets a host keep its existing command dispatch and Shell extensions instead of rebuilding the menu.
    ///
    /// # Safety
    /// `cm` must be a valid IContextMenu pointer in this COM apartment and `menu` must stay alive while this value is used.
    pub unsafe fn borrowed(menu: HMENU, cm: *mut c_void) -> Option<Shell> {
        if menu.is_null() || cm.is_null() {
            return None;
        }
        let cm = Com(cm);
        unsafe { (cm.vt::<UnkVt>().add_ref)(cm.0) };
        Some(Shell {
            menu,
            cm2: cm.query(&IID_ICONTEXTMENU2),
            cm3: cm.query(&IID_ICONTEXTMENU3),
            cm,
            dir: Vec::new(), // invocation stays with the host, which knows the menu target's directory
            owns_menu: false,
            host_ids: true,
        })
    }

    unsafe fn query(cm: Com, dir: Vec<u16>, bg: bool) -> Option<Shell> {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            let flags = CMF_NORMAL | if bg { CMF_EXPLORE } else { 0 } | if shift { CMF_EXTENDEDVERBS } else { 0 };
            let s = Shell { menu, cm2: cm.query(&IID_ICONTEXTMENU2), cm3: cm.query(&IID_ICONTEXTMENU3), cm, dir, owns_menu: true, host_ids: false };
            let hr = (s.cm.vt::<CmVt>().query_context_menu)(s.cm.0, menu, 0, FIRST, LAST, flags);
            (hr >= 0).then_some(s)
        }
    }

    pub(super) fn hmenu(&self) -> HMENU {
        self.menu
    }

    /// True when `id` is one of the shell's commands.
    pub(super) fn owns(id: u32) -> bool {
        (FIRST..=LAST).contains(&id)
    }

    /// Hands a menu message (WM_INITMENUPOPUP, WM_MEASUREITEM, WM_DRAWITEM...) to the handlers; None: nobody took it.
    pub(super) fn msg(&self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            if let Some(c3) = &self.cm3 {
                let mut r: LRESULT = 0;
                return ((c3.vt::<Cm3Vt>().handle_menu_msg2)(c3.0, m, wp, lp, &mut r) >= 0).then_some(r);
            }
            let c2 = self.cm2.as_ref()?;
            ((c2.vt::<Cm2Vt>().handle_menu_msg)(c2.0, m, wp, lp) >= 0).then_some(0)
        }
    }

    /// The language-neutral name of command `id` ("open", "delete", "rename"...), empty when it has none.
    pub(super) fn verb(&self, id: u32) -> String {
        if !Self::owns(id) {
            return String::new();
        }
        let mut b = [0u16; 128];
        unsafe {
            let hr = (self.cm.vt::<CmVt>().get_command_string)(self.cm.0, (id - FIRST) as usize, GCS_VERBW, null_mut(), b.as_mut_ptr() as *mut u8, b.len() as u32);
            if hr < 0 {
                return String::new();
            }
        }
        let n = b.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf16_lossy(&b[..n])
    }

    /// Runs command `id` as if it was picked in Explorer at `pt` (screen): dialogs it opens are placed there.
    pub(super) fn invoke(&self, owner: HWND, id: u32, pt: POINT) -> bool {
        if !Self::owns(id) {
            return false;
        }
        unsafe {
            let off = (id - FIRST) as usize;
            let mut mask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE | CMIC_MASK_ASYNCOK;
            if GetKeyState(VK_SHIFT as i32) < 0 {
                mask |= CMIC_MASK_SHIFT_DOWN;
            }
            if GetKeyState(VK_CONTROL as i32) < 0 {
                mask |= CMIC_MASK_CONTROL_DOWN;
            }
            let dir_a = wide_to_acp(&self.dir);
            let ci = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: mask,
                hwnd: owner,
                lpVerb: off as *const u8, // MAKEINTRESOURCEA: the command's offset
                lpVerbW: off as *const u16,
                lpDirectory: if dir_a.is_empty() { std::ptr::null() } else { dir_a.as_ptr() },
                lpDirectoryW: if self.dir.is_empty() { std::ptr::null() } else { self.dir.as_ptr() },
                nShow: SW_SHOWNORMAL,
                ptInvoke: pt,
                ..Default::default()
            };
            (self.cm.vt::<CmVt>().invoke_command)(self.cm.0, &ci as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO) >= 0
        }
    }
}
