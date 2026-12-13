//! Start-menu shortcuts through IShellLinkW: PowerShell's WScript.Shell COM wrapper is blocked in ConstrainedLanguage mode.
use super::wide;
use std::{ffi::c_void, path::Path, ptr::null_mut};
use windows_sys::{core::GUID, Win32::{System::Com::*, UI::Shell::ShellLink}};

const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

#[repr(C)]
struct UnknownVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ShellLinkVtbl {
    unknown: UnknownVtbl,
    get_path: *const c_void,
    get_id_list: *const c_void,
    set_id_list: *const c_void,
    get_description: *const c_void,
    set_description: *const c_void,
    get_working_directory: *const c_void,
    set_working_directory: *const c_void,
    get_arguments: *const c_void,
    set_arguments: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    get_hotkey: *const c_void,
    set_hotkey: *const c_void,
    get_show_cmd: *const c_void,
    set_show_cmd: *const c_void,
    get_icon_location: *const c_void,
    set_icon_location: *const c_void,
    set_relative_path: *const c_void,
    resolve: *const c_void,
    set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
}

#[repr(C)]
struct PersistFileVtbl {
    unknown: UnknownVtbl,
    get_class_id: *const c_void,
    is_dirty: *const c_void,
    load: *const c_void,
    save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    save_completed: *const c_void,
    get_cur_file: *const c_void,
}

#[repr(C)]
struct Object<T> {
    vtbl: *const T,
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn failed(what: &str, hr: i32) -> String {
    format!("{what}: HRESULT 0x{:08x}", hr as u32)
}

pub(crate) fn create(lnk: &Path, target: &Path, args: &str) -> Result<(), String> {
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    unsafe {
        let init = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        if init < 0 {
            return Err(failed("CoInitializeEx", init));
        }
        let _com = Com;
        let mut link: *mut Object<ShellLinkVtbl> = null_mut();
        let hr = CoCreateInstance(&ShellLink, null_mut(), CLSCTX_INPROC_SERVER, &IID_ISHELL_LINK_W, &mut link as *mut *mut Object<ShellLinkVtbl> as *mut *mut c_void);
        if hr < 0 || link.is_null() {
            return Err(failed("IShellLinkW", hr));
        }
        let result = (|| {
            let methods = &*(*link).vtbl;
            let target_w = wide(&target.to_string_lossy());
            let hr = (methods.set_path)(link.cast(), target_w.as_ptr());
            if hr < 0 {
                return Err(failed("IShellLinkW::SetPath", hr));
            }
            let args_w = wide(args);
            let hr = (methods.set_arguments)(link.cast(), args_w.as_ptr());
            if hr < 0 {
                return Err(failed("IShellLinkW::SetArguments", hr));
            }
            let mut file: *mut Object<PersistFileVtbl> = null_mut();
            let hr = (methods.unknown.query)(link.cast(), &IID_IPERSIST_FILE, &mut file as *mut *mut Object<PersistFileVtbl> as *mut *mut c_void);
            if hr < 0 || file.is_null() {
                return Err(failed("IPersistFile", hr));
            }
            let save = {
                let persist = &*(*file).vtbl;
                let hr = (persist.save)(file.cast(), wide(&lnk.to_string_lossy()).as_ptr(), 1);
                (persist.unknown.release)(file.cast());
                hr
            };
            if save < 0 {
                return Err(failed(&format!("IPersistFile::Save {}", lnk.display()), save));
            }
            Ok(())
        })();
        ((*(*link).vtbl).unknown.release)(link.cast());
        result
    }
}
