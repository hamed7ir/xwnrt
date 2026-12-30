//! "Choose a file" for WinRust's own programs (rust-settings' wallpaper...), through the COM dialog (IFileOpenDialog):
//! that is the WinRust picker when it is turned on (rust-picker's TreatAs of CLSID_FileOpenDialog), else Windows' own
//! dialog. The old GetOpenFileName never reaches the picker: comdlg32 builds that dialog inside itself, without COM.
//! windows-sys has no COM interfaces, so the few calls go through the vtables directly.
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{ffi::c_void, path::PathBuf, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree},
        UI::Shell::Common::COMDLG_FILTERSPEC,
    },
    core::{GUID, HRESULT},
};

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xc0b4e2f3_ba21_4773_8dba_335ec946eb8b);
const IID_IFILE_SAVE_DIALOG: GUID = GUID::from_u128(0x84bccd23_5fde_4cdb_aea4_af64b83d78ab);
const FOS_OVERWRITEPROMPT: u32 = 0x2;
const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const SIGDN_FILESYSPATH: i32 = 0x8005_8000u32 as i32;
const ERROR_CANCELLED_HR: HRESULT = 0x8007_04C7u32 as i32;

/// Parses a pipe-separated (`"Images|*.png;*.jpg|All|*.*|"`) or NUL-separated (`"Images\0*.png\0\0"`)
/// Win32 file filter string into `(name, pattern)` pairs for COM `IFileDialog::SetFileTypes`.
pub fn parse_filter(spec: &str) -> Vec<(String, String)> {
    let sep = if spec.contains('\0') { '\0' } else { '|' };
    let mut parts = spec.split(sep);
    let mut out = Vec::new();
    while let (Some(name), Some(pat)) = (parts.next(), parts.next()) {
        let (n, p) = (name.trim(), pat.trim());
        if !n.is_empty() && !p.is_empty() {
            out.push((n.to_string(), p.to_string()));
        }
    }
    out
}

/// Picks the HWND that should own the file picker: the open pane window when one is showing (so the dialog sits in the
/// pane's topmost band above Start), else the caller's fallback window (e.g. Start's own window handle). Pure.
pub fn choose_owner(pane: isize, fallback: isize) -> isize {
    if pane != 0 { pane } else { fallback }
}

/// What came back.
pub enum Picked {
    File(PathBuf),
    Cancelled,
    /// The COM dialog could not be made or shown: the caller may fall back to the old dialog.
    Failed,
}

type Raw = *mut c_void;

/// Slot `i` of a COM object's vtable as a function of type `F`.
unsafe fn slot<F: Copy>(obj: Raw, i: usize) -> F {
    unsafe {
        let vt = *(obj as *const *const usize);
        std::mem::transmute_copy(&*vt.add(i))
    }
}

unsafe fn release(obj: Raw) {
    if !obj.is_null() {
        unsafe { slot::<unsafe extern "system" fn(Raw) -> u32>(obj, 2)(obj) };
    }
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::{choose_owner, parse_filter};

    #[test]
    fn pane_owner_wins_when_open_else_fallback() {
        assert_eq!(choose_owner(0x1111, 0x2222), 0x1111);
        assert_eq!(choose_owner(0, 0x2222), 0x2222);
    }

    #[test]
    fn parse_filter_handles_pipe_and_nul_specs() {
        assert_eq!(
            parse_filter("Images|*.png;*.jpg|All|*.*|"),
            vec![("Images".into(), "*.png;*.jpg".into()), ("All".into(), "*.*".into())]
        );
        assert_eq!(
            parse_filter("Text (*.txt)\0*.txt\0All files (*.*)\0*.*\0"),
            vec![("Text (*.txt)".into(), "*.txt".into()), ("All files (*.*)".into(), "*.*".into())]
        );
    }
}

/// One existing file: `types` are (name, "*.jpg;*.png") pairs, `title` the window's title ("" = the dialog's own).
pub fn open_file(owner: HWND, title: &str, types: &[(&str, &str)]) -> Picked {
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut d: Raw = null_mut();
        if CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, null_mut(), CLSCTX_INPROC_SERVER, &IID_IFILE_OPEN_DIALOG, &mut d) < 0 || d.is_null() {
            return Picked::Failed;
        }
        // IFileDialog: 4 SetFileTypes, 9 SetOptions, 10 GetOptions, 17 SetTitle, 20 GetResult; IModalWindow: 3 Show
        let names: Vec<(Vec<u16>, Vec<u16>)> = types.iter().map(|(n, s)| (w(n), w(s))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = names.iter().map(|(n, s)| COMDLG_FILTERSPEC { pszName: n.as_ptr(), pszSpec: s.as_ptr() }).collect();
        if !specs.is_empty() {
            slot::<unsafe extern "system" fn(Raw, u32, *const COMDLG_FILTERSPEC) -> HRESULT>(d, 4)(d, specs.len() as u32, specs.as_ptr());
        }
        let mut opts = 0u32;
        slot::<unsafe extern "system" fn(Raw, *mut u32) -> HRESULT>(d, 10)(d, &mut opts);
        slot::<unsafe extern "system" fn(Raw, u32) -> HRESULT>(d, 9)(d, opts | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST);
        let t = w(title);
        if !title.is_empty() {
            slot::<unsafe extern "system" fn(Raw, *const u16) -> HRESULT>(d, 17)(d, t.as_ptr());
        }
        let hr = slot::<unsafe extern "system" fn(Raw, HWND) -> HRESULT>(d, 3)(d, owner);
        let out = if hr == ERROR_CANCELLED_HR {
            Picked::Cancelled
        } else if hr < 0 {
            Picked::Failed
        } else {
            let mut item: Raw = null_mut();
            let got = slot::<unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT>(d, 20)(d, &mut item);
            // IShellItem: 5 GetDisplayName
            let mut p: *mut u16 = null_mut();
            let path = if got >= 0 && !item.is_null() && slot::<unsafe extern "system" fn(Raw, i32, *mut *mut u16) -> HRESULT>(item, 5)(item, SIGDN_FILESYSPATH, &mut p) >= 0 && !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                CoTaskMemFree(p as *const c_void);
                Some(PathBuf::from(s))
            } else {
                None
            };
            release(item);
            path.map_or(Picked::Failed, Picked::File)
        };
        release(d);
        out
    }
}

/// Save a file via COM `IFileSaveDialog` (routed to `rust-picker` via `TreatAs` when active, else Windows' save dialog).
pub fn save_file(owner: HWND, title: &str, default_name: &str, default_ext: &str, types: &[(&str, &str)]) -> Picked {
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut d: Raw = null_mut();
        if CoCreateInstance(&CLSID_FILE_SAVE_DIALOG, null_mut(), CLSCTX_INPROC_SERVER, &IID_IFILE_SAVE_DIALOG, &mut d) < 0 || d.is_null() {
            return Picked::Failed;
        }
        // IFileDialog: 4 SetFileTypes, 9 SetOptions, 10 GetOptions, 15 SetFileName, 17 SetTitle, 20 GetResult, 22 SetDefaultExtension; IModalWindow: 3 Show
        let names: Vec<(Vec<u16>, Vec<u16>)> = types.iter().map(|(n, s)| (w(n), w(s))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = names.iter().map(|(n, s)| COMDLG_FILTERSPEC { pszName: n.as_ptr(), pszSpec: s.as_ptr() }).collect();
        if !specs.is_empty() {
            slot::<unsafe extern "system" fn(Raw, u32, *const COMDLG_FILTERSPEC) -> HRESULT>(d, 4)(d, specs.len() as u32, specs.as_ptr());
        }
        let mut opts = 0u32;
        slot::<unsafe extern "system" fn(Raw, *mut u32) -> HRESULT>(d, 10)(d, &mut opts);
        slot::<unsafe extern "system" fn(Raw, u32) -> HRESULT>(d, 9)(d, opts | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT);
        let dn = w(default_name);
        if !default_name.is_empty() {
            slot::<unsafe extern "system" fn(Raw, *const u16) -> HRESULT>(d, 15)(d, dn.as_ptr());
        }
        let t = w(title);
        if !title.is_empty() {
            slot::<unsafe extern "system" fn(Raw, *const u16) -> HRESULT>(d, 17)(d, t.as_ptr());
        }
        let ext_clean = default_ext.trim().trim_start_matches('.');
        let de = w(ext_clean);
        if !ext_clean.is_empty() && ext_clean != "*" {
            slot::<unsafe extern "system" fn(Raw, *const u16) -> HRESULT>(d, 22)(d, de.as_ptr());
        }
        let hr = slot::<unsafe extern "system" fn(Raw, HWND) -> HRESULT>(d, 3)(d, owner);
        let out = if hr == ERROR_CANCELLED_HR {
            Picked::Cancelled
        } else if hr < 0 {
            Picked::Failed
        } else {
            let mut item: Raw = null_mut();
            let got = slot::<unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT>(d, 20)(d, &mut item);
            let mut p: *mut u16 = null_mut();
            let path = if got >= 0 && !item.is_null() && slot::<unsafe extern "system" fn(Raw, i32, *mut *mut u16) -> HRESULT>(item, 5)(item, SIGDN_FILESYSPATH, &mut p) >= 0 && !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                CoTaskMemFree(p as *const c_void);
                Some(PathBuf::from(s))
            } else {
                None
            };
            release(item);
            path.map_or(Picked::Failed, Picked::File)
        };
        release(d);
        out
    }
}
