//! winrust_picker.dll: WinRust's stand-in for Windows' Open / Save dialog inside other programs.
//!
//! The installer points CLSID_FileOpenDialog / CLSID_FileSaveDialog at our two classes with TreatAs keys (machine-wide:
//! on his tablets every program runs elevated, and elevated programs never read per-user COM classes). A program that
//! creates the dialog gets one of our objects:
//! - every setting it makes (file types, folder, name, options, its own controls...) is recorded, and also passed on to a
//!   real Windows dialog made straight from comdlg32 (not through the registry, so no loop back to us);
//! - Show() starts rust-picker.exe next to this DLL, hands it the request and waits like a modal dialog; the program's
//!   events (OnFileOk, folder / selection / type changes, its controls) run here, on its own thread, while the picker
//!   waits for the answer (WM_COPYDATA both ways, see ../proto.rs);
//! - when the picker is missing, cannot start, or the program is listed in %ProgramData%\WinRust\picker-skip.txt, the
//!   real dialog is shown instead, already set up: a program never ends up without a dialog.
//! Every COM method catches panics (the workspace keeps panic = "unwind"): a bug here returns an error code instead of
//! closing the program that asked for a file.
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(non_snake_case, clippy::missing_safety_doc)]

#[path = "../../proto.rs"]
mod proto;

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer},
        System::{
            Com::*,
            DataExchange::COPYDATASTRUCT,
            LibraryLoader::*,
            Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl},
            SystemInformation::GetLocalTime,
            Threading::*,
        },
        UI::{
            Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled},
            Shell::{Common::*, PropertiesSystem::*, *},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

/// Our classes (the TreatAs targets of the two Windows dialog classes).
pub const CLSID_WINRUST_OPEN: GUID = GUID::from_u128(0x6e2a1d3c_5b84_4f2e_9c71_0a3d8e5f4b21);
pub const CLSID_WINRUST_SAVE: GUID = GUID::from_u128(0x6e2a1d3c_5b84_4f2e_9c71_0a3d8e5f4b22);

// ---------------------------------------------------------------- small helpers

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_pcwstr(p: &PCWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string().unwrap_or_default() } }
}

/// A CoTaskMemAlloc'd copy (what GetFileName / GetEditBoxText hand out: the caller frees it).
fn co_str(s: &str) -> PWSTR {
    let v = w(s);
    unsafe {
        let p = CoTaskMemAlloc(v.len() * 2) as *mut u16;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(v.as_ptr(), p, v.len());
        }
        PWSTR(p)
    }
}

/// A file system path of a shell item (None for virtual places: This PC, Libraries...).
fn item_path(i: &IShellItem) -> Option<String> {
    unsafe {
        let p = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

/// A shell item for a path. A file that does not exist yet (the answer of a Save) cannot be parsed, so it gets a
/// simple item id list, as Windows' own dialog hands out.
fn path_item(p: &str) -> Result<IShellItem> {
    unsafe {
        let h = HSTRING::from(p);
        if let Ok(i) = SHCreateItemFromParsingName(&h, None) {
            return Ok(i);
        }
        let pidl = SHSimpleIDListFromPath(&h);
        if pidl.is_null() {
            return Err(E_FAIL.into());
        }
        let r = SHCreateItemFromIDList(pidl);
        CoTaskMemFree(Some(pidl as *const c_void));
        r
    }
}

/// Runs a COM method body; a panic becomes E_UNEXPECTED (and a log line), never an abort of the host program.
fn guard<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("panic in {what}"));
            Err(E_UNEXPECTED.into())
        }
    }
}

fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_default()).join("WinRust")
}

/// One line in %ProgramData%\WinRust\picker-proxy.log (kept under ~256 KB).
fn log(s: &str) {
    use std::io::Write;
    let p = data_dir().join("picker-proxy.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(&p, p.with_extension("old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let st = unsafe { GetLocalTime() };
        let _ = writeln!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02} [{}] {s}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, exe_name());
    }
}

fn exe_name() -> String {
    std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default()
}

static MODULE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// This DLL's module handle.
fn module() -> HMODULE {
    HMODULE(*MODULE.get_or_init(|| unsafe {
        let mut h = HMODULE::default();
        let _ = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(module as *const () as *const u16), &mut h);
        h.0 as usize
    }) as *mut c_void)
}

/// rust-picker.exe next to this DLL.
fn picker_exe() -> Option<PathBuf> {
    let mut b = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(Some(module()), &mut b) } as usize;
    let dll = PathBuf::from(String::from_utf16_lossy(&b[..n]));
    Some(dll.parent()?.join("rust-picker.exe")).filter(|p| p.is_file())
}

/// Programs that keep Windows' dialog: %ProgramData%\WinRust\picker-skip.txt, one exe name per line.
fn skipped() -> bool {
    let me = exe_name().to_lowercase();
    std::fs::read_to_string(data_dir().join("picker-skip.txt")).is_ok_and(|t| t.lines().any(|l| l.trim().to_lowercase() == me))
}

/// True when hosted inside an AppContainer (UWP / WinRT sandbox).
fn is_app_container() -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut is_ac = 0u32;
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenIsAppContainer,
            Some(&mut is_ac as *mut u32 as *mut c_void),
            std::mem::size_of::<u32>() as u32,
            &mut ret,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        ok && is_ac != 0
    }
}

/// Windows UWP/WinRT picker hosts & shell brokers expect internal COM interfaces and brokered
/// StorageFile capabilities that only `comdlg32.dll`'s genuine class provides.
fn is_uwp_or_broker_host() -> bool {
    matches!(
        exe_name().to_ascii_lowercase().as_str(),
        "pickerhost.exe"
            | "runtimebroker.exe"
            | "applicationframehost.exe"
            | "wwahost.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchapp.exe"
            | "searchui.exe"
            | "searchhost.exe"
            | "lockapp.exe"
            | "dllhost.exe"
            | "explorer.exe"
    )
}

fn passthrough_real_com() -> bool {
    is_app_container() || is_uwp_or_broker_host() || skipped()
}

type Dgco = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

/// Forwards directly to `comdlg32.dll`'s own `DllGetClassObject` (bypassing our TreatAs wrapper).
unsafe fn real_class_object(save: bool, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let Ok(m) = LoadLibraryW(w!("comdlg32.dll")) else {
        return E_FAIL;
    };
    let Some(p) = GetProcAddress(m, s!("DllGetClassObject")) else {
        return E_FAIL;
    };
    let f: Dgco = std::mem::transmute(p);
    let clsid = if save { FileSaveDialog } else { FileOpenDialog };
    f(&clsid, riid, ppv)
}

/// Windows' own dialog, made by comdlg32 itself (the registry would hand out ours again).
fn real_dialog(save: bool) -> Option<IFileDialog> {
    unsafe {
        let m = LoadLibraryW(w!("comdlg32.dll")).ok()?;
        let p = GetProcAddress(m, s!("DllGetClassObject"))?;
        let f: Dgco = std::mem::transmute(p);
        let mut cf = null_mut();
        let clsid = if save { FileSaveDialog } else { FileOpenDialog };
        if f(&clsid, &IClassFactory::IID, &mut cf).is_err() || cf.is_null() {
            return None;
        }
        let cf = IClassFactory::from_raw(cf);
        cf.CreateInstance::<_, IFileDialog>(None).ok()
    }
}

// ---------------------------------------------------------------- what the program asked for

#[derive(Clone, Default)]
struct Control {
    id: u32,
    kind: u32, // proto::CTL_*
    label: String,
    state: u32, // CDCS_ENABLED | CDCS_VISIBLE
    checked: bool,
    text: String,
    items: Vec<(u32, String, u32)>, // id, label, state
    selected: Option<u32>,
    prominent: bool,
    group: String,
    group_id: u32, // the visual group it is in (0: none)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    Ok,
    Cancel,
    Windows,
    Closed(i32), // the program called Close(hr) during an event
}

#[derive(Default)]
struct State {
    options: u32,
    title: String,
    ok: String,
    cancel: String,
    name_label: String,
    filters: Vec<(String, String)>,
    filter_index: u32, // 1-based, 0 = not set
    folder: Option<String>,
    default_folder: Option<String>,
    name: String,
    default_ext: String,
    places: Vec<(String, i32)>,
    client: String,
    sinks: Vec<(u32, IFileDialogEvents)>,
    controls: Vec<Control>,
    group: String,
    group_id: u32,
    save_as: Option<String>,
    // while and after ours is shown
    ours_shown: bool,
    used_real: bool,
    results: Vec<String>,
    cur_folder: Option<String>,
    cur_sel: Vec<String>,
    picker: isize,
}

struct Core {
    save: bool,
    real: Option<IFileDialog>,
    st: RefCell<State>,
}

impl Core {
    fn new(save: bool) -> Core {
        let real = real_dialog(save);
        if real.is_none() {
            log("comdlg32 gave no dialog: no fallback this time");
        }
        Core { save, real, st: RefCell::new(State::default()) }
    }
    fn cust(&self) -> Option<IFileDialogCustomize> {
        self.real.as_ref().and_then(|r| r.cast().ok())
    }
    fn ctl<R>(&self, id: u32, f: impl FnOnce(&mut Control) -> R) -> Option<R> {
        self.st.borrow_mut().controls.iter_mut().find(|c| c.id == id).map(f)
    }
    fn add_ctl(&self, id: u32, kind: u32, label: &str) {
        let mut st = self.st.borrow_mut();
        let (group, group_id) = (st.group.clone(), st.group_id);
        // the group's label goes on its first control only
        let first = group_id != 0 && !st.controls.iter().any(|c| c.group_id == group_id);
        st.controls.push(Control { id, kind, label: label.into(), state: proto::CDCS_ENABLED | proto::CDCS_VISIBLE, group: if first { group } else { String::new() }, group_id, ..Default::default() });
    }
    /// After a Show of ours (or during its events) the answers are ours; after Windows' dialog, its own.
    fn real_answers(&self) -> bool {
        let st = self.st.borrow();
        st.used_real || !st.ours_shown
    }
}

// ---------------------------------------------------------------- the two COM classes

#[implement(IFileOpenDialog, IFileDialog2, IFileDialogCustomize, IOleWindow, IObjectWithSite)]
struct OpenDialog {
    core: Core,
}

#[implement(IFileSaveDialog, IFileDialog2, IFileDialogCustomize, IOleWindow, IObjectWithSite)]
struct SaveDialog {
    core: Core,
}

/// The parts both classes share (IModalWindow, IFileDialog, IFileDialog2, IFileDialogCustomize, IOleWindow,
/// IObjectWithSite), forwarding to the real dialog and recording what ours needs.
macro_rules! dialog_common {
    ($imp:ident, $me:expr) => {
        impl IModalWindow_Impl for $imp {
            fn Show(&self, owner: HWND) -> Result<()> {
                guard("Show", || {
                    let me: IFileDialog = $me(self);
                    show(&self.core, me, owner).ok()
                })
            }
        }

        impl IFileDialog_Impl for $imp {
            fn SetFileTypes(&self, n: u32, specs: *const COMDLG_FILTERSPEC) -> Result<()> {
                guard("SetFileTypes", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetFileTypes(std::slice::from_raw_parts(specs, n as usize))? };
                    }
                    let v = (0..n as usize).map(|i| unsafe { let s = &*specs.add(i); (from_pcwstr(&s.pszName), from_pcwstr(&s.pszSpec)) }).collect();
                    self.core.st.borrow_mut().filters = v;
                    Ok(())
                })
            }
            fn SetFileTypeIndex(&self, i: u32) -> Result<()> {
                guard("SetFileTypeIndex", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetFileTypeIndex(i)? };
                    }
                    self.core.st.borrow_mut().filter_index = i;
                    Ok(())
                })
            }
            fn GetFileTypeIndex(&self) -> Result<u32> {
                guard("GetFileTypeIndex", || {
                    if self.core.real_answers() {
                        if let Some(r) = &self.core.real {
                            return unsafe { r.GetFileTypeIndex() };
                        }
                    }
                    Ok(self.core.st.borrow().filter_index.max(1))
                })
            }
            fn Advise(&self, sink: Ref<IFileDialogEvents>) -> Result<u32> {
                guard("Advise", || {
                    let sink = sink.ok()?.clone();
                    let cookie = match &self.core.real {
                        Some(r) => unsafe { r.Advise(&sink)? },
                        None => self.core.st.borrow().sinks.iter().map(|s| s.0).max().unwrap_or(0) + 1,
                    };
                    self.core.st.borrow_mut().sinks.push((cookie, sink));
                    Ok(cookie)
                })
            }
            fn Unadvise(&self, cookie: u32) -> Result<()> {
                guard("Unadvise", || {
                    if let Some(r) = &self.core.real {
                        let _ = unsafe { r.Unadvise(cookie) };
                    }
                    self.core.st.borrow_mut().sinks.retain(|s| s.0 != cookie);
                    Ok(())
                })
            }
            fn SetOptions(&self, fos: FILEOPENDIALOGOPTIONS) -> Result<()> {
                guard("SetOptions", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetOptions(fos)? };
                    }
                    self.core.st.borrow_mut().options = fos.0;
                    Ok(())
                })
            }
            fn GetOptions(&self) -> Result<FILEOPENDIALOGOPTIONS> {
                guard("GetOptions", || match &self.core.real {
                    Some(r) => unsafe { r.GetOptions() },
                    None => Ok(FILEOPENDIALOGOPTIONS(self.core.st.borrow().options)),
                })
            }
            fn SetDefaultFolder(&self, psi: Ref<IShellItem>) -> Result<()> {
                guard("SetDefaultFolder", || {
                    let i = psi.ok()?;
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetDefaultFolder(i)? };
                    }
                    self.core.st.borrow_mut().default_folder = item_path(i);
                    Ok(())
                })
            }
            fn SetFolder(&self, psi: Ref<IShellItem>) -> Result<()> {
                guard("SetFolder", || {
                    let i = psi.ok()?;
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetFolder(i)? };
                    }
                    let p = item_path(i);
                    let mut st = self.core.st.borrow_mut();
                    st.folder = p.clone();
                    if st.ours_shown && !st.used_real {
                        st.cur_folder = p; // during an event: the picker is told with the state
                    }
                    Ok(())
                })
            }
            fn GetFolder(&self) -> Result<IShellItem> {
                guard("GetFolder", || {
                    if self.core.real_answers() {
                        if let Some(r) = &self.core.real {
                            return unsafe { r.GetFolder() };
                        }
                    }
                    let st = self.core.st.borrow();
                    let p = st.cur_folder.clone().or(st.folder.clone()).or(st.default_folder.clone()).ok_or(Error::from(E_FAIL))?;
                    drop(st);
                    path_item(&p)
                })
            }
            fn GetCurrentSelection(&self) -> Result<IShellItem> {
                guard("GetCurrentSelection", || {
                    if self.core.real_answers() {
                        if let Some(r) = &self.core.real {
                            return unsafe { r.GetCurrentSelection() };
                        }
                    }
                    let p = self.core.st.borrow().cur_sel.first().cloned().ok_or(Error::from(E_FAIL))?;
                    path_item(&p)
                })
            }
            fn SetFileName(&self, name: &PCWSTR) -> Result<()> {
                guard("SetFileName", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetFileName(*name)? };
                    }
                    self.core.st.borrow_mut().name = from_pcwstr(name);
                    Ok(())
                })
            }
            fn GetFileName(&self) -> Result<PWSTR> {
                guard("GetFileName", || {
                    if self.core.real_answers() {
                        if let Some(r) = &self.core.real {
                            return unsafe { r.GetFileName() };
                        }
                    }
                    Ok(co_str(&self.core.st.borrow().name))
                })
            }
            fn SetTitle(&self, t: &PCWSTR) -> Result<()> {
                guard("SetTitle", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetTitle(*t)? };
                    }
                    self.core.st.borrow_mut().title = from_pcwstr(t);
                    Ok(())
                })
            }
            fn SetOkButtonLabel(&self, t: &PCWSTR) -> Result<()> {
                guard("SetOkButtonLabel", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetOkButtonLabel(*t)? };
                    }
                    self.core.st.borrow_mut().ok = from_pcwstr(t);
                    Ok(())
                })
            }
            fn SetFileNameLabel(&self, t: &PCWSTR) -> Result<()> {
                guard("SetFileNameLabel", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetFileNameLabel(*t)? };
                    }
                    self.core.st.borrow_mut().name_label = from_pcwstr(t);
                    Ok(())
                })
            }
            fn GetResult(&self) -> Result<IShellItem> {
                guard("GetResult", || {
                    if self.core.real_answers() {
                        if let Some(r) = &self.core.real {
                            return unsafe { r.GetResult() };
                        }
                    }
                    let p = self.core.st.borrow().results.first().cloned().ok_or(Error::from(E_UNEXPECTED))?;
                    path_item(&p)
                })
            }
            fn AddPlace(&self, psi: Ref<IShellItem>, fdap: FDAP) -> Result<()> {
                guard("AddPlace", || {
                    let i = psi.ok()?;
                    if let Some(r) = &self.core.real {
                        unsafe { r.AddPlace(i, fdap)? };
                    }
                    if let Some(p) = item_path(i) {
                        self.core.st.borrow_mut().places.push((p, fdap.0));
                    }
                    Ok(())
                })
            }
            fn SetDefaultExtension(&self, ext: &PCWSTR) -> Result<()> {
                guard("SetDefaultExtension", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetDefaultExtension(*ext)? };
                    }
                    self.core.st.borrow_mut().default_ext = from_pcwstr(ext);
                    Ok(())
                })
            }
            fn Close(&self, hr: HRESULT) -> Result<()> {
                guard("Close", || {
                    let (ours, picker) = { let st = self.core.st.borrow(); (st.ours_shown && !st.used_real, st.picker) };
                    if ours && picker != 0 {
                        // the program ends the dialog from one of its events: the picker closes, Show returns hr
                        SESSION.with(|s| if let Some(s) = s.borrow().as_ref() { s.outcome.set(Some(Outcome::Closed(hr.0))) });
                        send(HWND(picker as *mut c_void), proto::MSG_STATE, &proto::line(&["close"]));
                        return Ok(());
                    }
                    match &self.core.real {
                        Some(r) => unsafe { r.Close(hr) },
                        None => Ok(()),
                    }
                })
            }
            fn SetClientGuid(&self, g: *const GUID) -> Result<()> {
                guard("SetClientGuid", || {
                    if let Some(r) = &self.core.real {
                        unsafe { r.SetClientGuid(g)? };
                    }
                    if !g.is_null() {
                        self.core.st.borrow_mut().client = format!("{:?}", unsafe { *g });
                    }
                    Ok(())
                })
            }
            fn ClearClientData(&self) -> Result<()> {
                guard("ClearClientData", || match &self.core.real {
                    Some(r) => unsafe { r.ClearClientData() },
                    None => Ok(()),
                })
            }
            fn SetFilter(&self, filter: Ref<IShellItemFilter>) -> Result<()> {
                guard("SetFilter", || match (&self.core.real, filter.as_ref()) {
                    (Some(r), Some(f)) => unsafe { r.SetFilter(f) },
                    _ => Ok(()),
                })
            }
        }

        impl IFileDialog2_Impl for $imp {
            fn SetCancelButtonLabel(&self, t: &PCWSTR) -> Result<()> {
                guard("SetCancelButtonLabel", || {
                    if let Some(r) = self.core.real.as_ref().and_then(|r| r.cast::<IFileDialog2>().ok()) {
                        unsafe { r.SetCancelButtonLabel(*t)? };
                    }
                    self.core.st.borrow_mut().cancel = from_pcwstr(t);
                    Ok(())
                })
            }
            fn SetNavigationRoot(&self, psi: Ref<IShellItem>) -> Result<()> {
                guard("SetNavigationRoot", || {
                    if let (Some(r), Some(i)) = (self.core.real.as_ref().and_then(|r| r.cast::<IFileDialog2>().ok()), psi.as_ref()) {
                        unsafe { r.SetNavigationRoot(i)? };
                    }
                    Ok(())
                })
            }
        }

        impl IFileDialogCustomize_Impl for $imp {
            fn EnableOpenDropDown(&self, id: u32) -> Result<()> {
                guard("EnableOpenDropDown", || {
                    if let Some(c) = self.core.cust() { unsafe { c.EnableOpenDropDown(id)? }; }
                    self.core.add_ctl(id, proto::CTL_OPEN_DROPDOWN, "");
                    Ok(())
                })
            }
            fn AddMenu(&self, id: u32, label: &PCWSTR) -> Result<()> {
                guard("AddMenu", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddMenu(id, *label)? }; }
                    self.core.add_ctl(id, proto::CTL_MENU, &from_pcwstr(label));
                    Ok(())
                })
            }
            fn AddPushButton(&self, id: u32, label: &PCWSTR) -> Result<()> {
                guard("AddPushButton", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddPushButton(id, *label)? }; }
                    self.core.add_ctl(id, proto::CTL_PUSH, &from_pcwstr(label));
                    Ok(())
                })
            }
            fn AddComboBox(&self, id: u32) -> Result<()> {
                guard("AddComboBox", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddComboBox(id)? }; }
                    self.core.add_ctl(id, proto::CTL_COMBO, "");
                    Ok(())
                })
            }
            fn AddRadioButtonList(&self, id: u32) -> Result<()> {
                guard("AddRadioButtonList", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddRadioButtonList(id)? }; }
                    self.core.add_ctl(id, proto::CTL_RADIO, "");
                    Ok(())
                })
            }
            fn AddCheckButton(&self, id: u32, label: &PCWSTR, checked: BOOL) -> Result<()> {
                guard("AddCheckButton", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddCheckButton(id, *label, checked.as_bool())? }; }
                    self.core.add_ctl(id, proto::CTL_CHECK, &from_pcwstr(label));
                    self.core.ctl(id, |c| c.checked = checked.as_bool());
                    Ok(())
                })
            }
            fn AddEditBox(&self, id: u32, text: &PCWSTR) -> Result<()> {
                guard("AddEditBox", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddEditBox(id, *text)? }; }
                    self.core.add_ctl(id, proto::CTL_EDIT, "");
                    self.core.ctl(id, |c| c.text = from_pcwstr(text));
                    Ok(())
                })
            }
            fn AddSeparator(&self, id: u32) -> Result<()> {
                guard("AddSeparator", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddSeparator(id)? }; }
                    self.core.add_ctl(id, proto::CTL_SEP, "");
                    Ok(())
                })
            }
            fn AddText(&self, id: u32, text: &PCWSTR) -> Result<()> {
                guard("AddText", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddText(id, *text)? }; }
                    self.core.add_ctl(id, proto::CTL_TEXT, &from_pcwstr(text));
                    Ok(())
                })
            }
            fn SetControlLabel(&self, id: u32, label: &PCWSTR) -> Result<()> {
                guard("SetControlLabel", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetControlLabel(id, *label)? }; }
                    self.core.ctl(id, |c| c.label = from_pcwstr(label));
                    Ok(())
                })
            }
            fn GetControlState(&self, id: u32) -> Result<CDCONTROLSTATEF> {
                guard("GetControlState", || {
                    if let Some(s) = self.core.ctl(id, |c| c.state) { return Ok(CDCONTROLSTATEF(s as i32)); }
                    match self.core.cust() { Some(c) => unsafe { c.GetControlState(id) }, None => Err(E_INVALIDARG.into()) }
                })
            }
            fn SetControlState(&self, id: u32, s: CDCONTROLSTATEF) -> Result<()> {
                guard("SetControlState", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetControlState(id, s)? }; }
                    self.core.ctl(id, |c| c.state = s.0 as u32);
                    Ok(())
                })
            }
            fn GetEditBoxText(&self, id: u32) -> Result<*mut u16> {
                guard("GetEditBoxText", || {
                    if self.core.real_answers() {
                        if let Some(c) = self.core.cust() { return unsafe { c.GetEditBoxText(id) }; }
                    }
                    let t = self.core.ctl(id, |c| c.text.clone()).ok_or(Error::from(E_INVALIDARG))?;
                    Ok(co_str(&t).0)
                })
            }
            fn SetEditBoxText(&self, id: u32, text: &PCWSTR) -> Result<()> {
                guard("SetEditBoxText", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetEditBoxText(id, *text)? }; }
                    self.core.ctl(id, |c| c.text = from_pcwstr(text));
                    Ok(())
                })
            }
            fn GetCheckButtonState(&self, id: u32) -> Result<BOOL> {
                guard("GetCheckButtonState", || {
                    if self.core.real_answers() {
                        if let Some(c) = self.core.cust() { return unsafe { c.GetCheckButtonState(id) }.map(BOOL::from); }
                    }
                    self.core.ctl(id, |c| BOOL::from(c.checked)).ok_or(Error::from(E_INVALIDARG))
                })
            }
            fn SetCheckButtonState(&self, id: u32, checked: BOOL) -> Result<()> {
                guard("SetCheckButtonState", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetCheckButtonState(id, checked.as_bool())? }; }
                    self.core.ctl(id, |c| c.checked = checked.as_bool());
                    Ok(())
                })
            }
            fn AddControlItem(&self, id: u32, item: u32, label: &PCWSTR) -> Result<()> {
                guard("AddControlItem", || {
                    if let Some(c) = self.core.cust() { unsafe { c.AddControlItem(id, item, *label)? }; }
                    self.core.ctl(id, |c| c.items.push((item, from_pcwstr(label), proto::CDCS_ENABLED | proto::CDCS_VISIBLE)));
                    Ok(())
                })
            }
            fn RemoveControlItem(&self, id: u32, item: u32) -> Result<()> {
                guard("RemoveControlItem", || {
                    if let Some(c) = self.core.cust() { unsafe { c.RemoveControlItem(id, item)? }; }
                    self.core.ctl(id, |c| { c.items.retain(|i| i.0 != item); if c.selected == Some(item) { c.selected = None; } });
                    Ok(())
                })
            }
            fn RemoveAllControlItems(&self, id: u32) -> Result<()> {
                guard("RemoveAllControlItems", || {
                    if let Some(c) = self.core.cust() { unsafe { c.RemoveAllControlItems(id)? }; }
                    self.core.ctl(id, |c| { c.items.clear(); c.selected = None; });
                    Ok(())
                })
            }
            fn GetControlItemState(&self, id: u32, item: u32) -> Result<CDCONTROLSTATEF> {
                guard("GetControlItemState", || {
                    self.core.ctl(id, |c| c.items.iter().find(|i| i.0 == item).map(|i| CDCONTROLSTATEF(i.2 as i32))).flatten().ok_or(Error::from(E_INVALIDARG))
                })
            }
            fn SetControlItemState(&self, id: u32, item: u32, s: CDCONTROLSTATEF) -> Result<()> {
                guard("SetControlItemState", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetControlItemState(id, item, s)? }; }
                    self.core.ctl(id, |c| if let Some(i) = c.items.iter_mut().find(|i| i.0 == item) { i.2 = s.0 as u32 });
                    Ok(())
                })
            }
            fn GetSelectedControlItem(&self, id: u32) -> Result<u32> {
                guard("GetSelectedControlItem", || {
                    if self.core.real_answers() {
                        if let Some(c) = self.core.cust() { return unsafe { c.GetSelectedControlItem(id) }; }
                    }
                    self.core.ctl(id, |c| c.selected).flatten().ok_or(Error::from(E_FAIL))
                })
            }
            fn SetSelectedControlItem(&self, id: u32, item: u32) -> Result<()> {
                guard("SetSelectedControlItem", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetSelectedControlItem(id, item)? }; }
                    self.core.ctl(id, |c| c.selected = Some(item));
                    Ok(())
                })
            }
            fn StartVisualGroup(&self, id: u32, label: &PCWSTR) -> Result<()> {
                guard("StartVisualGroup", || {
                    if let Some(c) = self.core.cust() { unsafe { c.StartVisualGroup(id, *label)? }; }
                    let mut st = self.core.st.borrow_mut();
                    st.group = from_pcwstr(label);
                    st.group_id = id;
                    Ok(())
                })
            }
            fn EndVisualGroup(&self) -> Result<()> {
                guard("EndVisualGroup", || {
                    if let Some(c) = self.core.cust() { unsafe { c.EndVisualGroup()? }; }
                    let mut st = self.core.st.borrow_mut();
                    st.group.clear();
                    st.group_id = 0;
                    Ok(())
                })
            }
            fn MakeProminent(&self, id: u32) -> Result<()> {
                guard("MakeProminent", || {
                    if let Some(c) = self.core.cust() { unsafe { c.MakeProminent(id)? }; }
                    // a control, or a visual group (Notepad makes its "Encoding:" group prominent): all of its controls
                    let mut st = self.core.st.borrow_mut();
                    for c in st.controls.iter_mut().filter(|c| c.id == id || c.group_id == id) {
                        c.prominent = true;
                    }
                    Ok(())
                })
            }
            fn SetControlItemText(&self, id: u32, item: u32, label: &PCWSTR) -> Result<()> {
                guard("SetControlItemText", || {
                    if let Some(c) = self.core.cust() { unsafe { c.SetControlItemText(id, item, *label)? }; }
                    self.core.ctl(id, |c| if let Some(i) = c.items.iter_mut().find(|i| i.0 == item) { i.1 = from_pcwstr(label) });
                    Ok(())
                })
            }
        }

        impl IOleWindow_Impl for $imp {
            fn GetWindow(&self) -> Result<HWND> {
                guard("GetWindow", || {
                    let picker = self.core.st.borrow().picker;
                    if picker != 0 {
                        return Ok(HWND(picker as *mut c_void));
                    }
                    match self.core.real.as_ref().and_then(|r| r.cast::<IOleWindow>().ok()) {
                        Some(o) => unsafe { o.GetWindow() },
                        None => Err(E_FAIL.into()),
                    }
                })
            }
            fn ContextSensitiveHelp(&self, _enter: BOOL) -> Result<()> {
                Err(E_NOTIMPL.into())
            }
        }

        impl IObjectWithSite_Impl for $imp {
            fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
                guard("SetSite", || match self.core.real.as_ref().and_then(|r| r.cast::<IObjectWithSite>().ok()) {
                    Some(o) => unsafe { o.SetSite(site.as_ref()) },
                    None => Ok(()),
                })
            }
            fn GetSite(&self, riid: *const GUID, ppv: *mut *mut c_void) -> Result<()> {
                guard("GetSite", || match self.core.real.as_ref().and_then(|r| r.cast::<IObjectWithSite>().ok()) {
                    Some(o) => unsafe { (Interface::vtable(&o).GetSite)(o.as_raw(), riid, ppv).ok() },
                    None => Err(E_FAIL.into()),
                })
            }
        }
    };
}

dialog_common!(OpenDialog_Impl, |s: &OpenDialog_Impl| -> IFileDialog { (*s.to_interface::<IFileOpenDialog>()).clone() });
dialog_common!(SaveDialog_Impl, |s: &SaveDialog_Impl| -> IFileDialog { (*s.to_interface::<IFileSaveDialog>()).clone() });

/// A shell item array of paths (GetResults / GetSelectedItems).
fn item_array(paths: &[String]) -> Result<IShellItemArray> {
    unsafe {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        for p in paths {
            let mut pidl = null_mut();
            if SHParseDisplayName(&HSTRING::from(p.as_str()), None, &mut pidl, 0, None).is_ok() {
                pidls.push(pidl);
            } else {
                let s = SHSimpleIDListFromPath(&HSTRING::from(p.as_str()));
                if !s.is_null() {
                    pidls.push(s);
                }
            }
        }
        let list: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const ITEMIDLIST).collect();
        let r = SHCreateShellItemArrayFromIDLists(&list);
        for p in pidls {
            CoTaskMemFree(Some(p as *const c_void));
        }
        r
    }
}

impl IFileOpenDialog_Impl for OpenDialog_Impl {
    fn GetResults(&self) -> Result<IShellItemArray> {
        guard("GetResults", || {
            if self.core.real_answers() {
                if let Some(r) = self.core.real.as_ref().and_then(|r| r.cast::<IFileOpenDialog>().ok()) {
                    return unsafe { r.GetResults() };
                }
            }
            let v = self.core.st.borrow().results.clone();
            if v.is_empty() { Err(E_UNEXPECTED.into()) } else { item_array(&v) }
        })
    }
    fn GetSelectedItems(&self) -> Result<IShellItemArray> {
        guard("GetSelectedItems", || {
            if self.core.real_answers() {
                if let Some(r) = self.core.real.as_ref().and_then(|r| r.cast::<IFileOpenDialog>().ok()) {
                    return unsafe { r.GetSelectedItems() };
                }
            }
            let v = self.core.st.borrow().cur_sel.clone();
            if v.is_empty() { Err(E_FAIL.into()) } else { item_array(&v) }
        })
    }
}

impl IFileSaveDialog_Impl for SaveDialog_Impl {
    fn SetSaveAsItem(&self, psi: Ref<IShellItem>) -> Result<()> {
        guard("SetSaveAsItem", || {
            let i = psi.ok()?;
            if let Some(r) = self.core.real.as_ref().and_then(|r| r.cast::<IFileSaveDialog>().ok()) {
                unsafe { r.SetSaveAsItem(i)? };
            }
            self.core.st.borrow_mut().save_as = item_path(i);
            Ok(())
        })
    }
    fn SetProperties(&self, store: Ref<IPropertyStore>) -> Result<()> {
        guard("SetProperties", || match (self.core.real.as_ref().and_then(|r| r.cast::<IFileSaveDialog>().ok()), store.as_ref()) {
            (Some(r), Some(s)) => unsafe { r.SetProperties(s) },
            _ => Ok(()),
        })
    }
    fn SetCollectedProperties(&self, list: Ref<IPropertyDescriptionList>, append: BOOL) -> Result<()> {
        guard("SetCollectedProperties", || match self.core.real.as_ref().and_then(|r| r.cast::<IFileSaveDialog>().ok()) {
            Some(r) => unsafe { r.SetCollectedProperties(list.as_ref(), append.as_bool()) },
            None => Ok(()),
        })
    }
    fn GetProperties(&self) -> Result<IPropertyStore> {
        guard("GetProperties", || match self.core.real.as_ref().and_then(|r| r.cast::<IFileSaveDialog>().ok()) {
            Some(r) if self.core.real_answers() => unsafe { r.GetProperties() },
            _ => Err(E_UNEXPECTED.into()),
        })
    }
    fn ApplyProperties(&self, psi: Ref<IShellItem>, store: Ref<IPropertyStore>, hwnd: HWND, sink: Ref<IFileOperationProgressSink>) -> Result<()> {
        guard("ApplyProperties", || match (self.core.real.as_ref().and_then(|r| r.cast::<IFileSaveDialog>().ok()), psi.as_ref(), store.as_ref()) {
            (Some(r), Some(i), Some(s)) => unsafe { r.ApplyProperties(i, s, hwnd, sink.as_ref()) },
            _ => Err(E_UNEXPECTED.into()),
        })
    }
}

// ---------------------------------------------------------------- Show: the picker, or Windows' dialog

/// What one Show of ours needs while the picker runs (the hidden window's procedure reaches it through SESSION).
struct Session {
    core: *const Core,
    me: IFileDialog,
    owner: HWND,
    request: String,
    picker: Cell<isize>,
    outcome: Cell<Option<Outcome>>,
    owner_reenabled: Cell<bool>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn send(to: HWND, kind: usize, text: &str) -> isize {
    let v: Vec<u16> = text.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: kind, cbData: (v.len() * 2) as u32, lpData: v.as_ptr() as *mut c_void };
    unsafe { SendMessageW(to, WM_COPYDATA, None, Some(LPARAM(&cds as *const COPYDATASTRUCT as isize))).0 }
}

/// The request for the picker: everything the program set.
fn request(core: &Core, owner: HWND) -> String {
    let st = core.st.borrow();
    let mut s = String::new();
    s += &proto::line(&["kind", if core.save { "save" } else { "open" }]);
    // the real dialog knows the effective options (its defaults included); without it, Windows' defaults by hand
    let defaults = if core.save { FOS_OVERWRITEPROMPT.0 | FOS_NOREADONLYRETURN.0 | FOS_PATHMUSTEXIST.0 | FOS_NOCHANGEDIR.0 } else { FOS_PATHMUSTEXIST.0 | FOS_FILEMUSTEXIST.0 | FOS_NOCHANGEDIR.0 };
    let opts = match &core.real {
        Some(r) => unsafe { r.GetOptions() }.map(|o| o.0).unwrap_or(st.options | defaults),
        None => st.options | defaults,
    };
    s += &proto::line(&["options", &format!("0x{opts:x}")]);
    for (k, v) in [("title", &st.title), ("ok", &st.ok), ("cancel", &st.cancel), ("namelabel", &st.name_label), ("name", &st.name), ("defext", &st.default_ext), ("client", &st.client)] {
        if !v.is_empty() {
            s += &proto::line(&[k, v]);
        }
    }
    let folder = st.save_as.as_ref().and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_string_lossy().into_owned())).or(st.folder.clone());
    if let Some(f) = &folder {
        s += &proto::line(&["folder", f]);
    }
    if let Some(f) = &st.default_folder {
        s += &proto::line(&["defaultfolder", f]);
    }
    if let Some(p) = &st.save_as {
        if st.name.is_empty() {
            if let Some(n) = std::path::Path::new(p).file_name() {
                s += &proto::line(&["name", &n.to_string_lossy()]);
            }
        }
    }
    for (name, spec) in &st.filters {
        s += &proto::line(&["filter", name, spec]);
    }
    s += &proto::line(&["filterindex", &st.filter_index.max(1).to_string()]);
    for (p, where_) in &st.places {
        s += &proto::line(&["place", p, if *where_ == FDAP_TOP.0 { "top" } else { "bottom" }]);
    }
    s += &proto::line(&["app", &exe_name()]);
    s += &proto::line(&["owner", &(owner.0 as isize).to_string()]);
    s += &proto::line(&["apppid", &unsafe { GetCurrentProcessId() }.to_string()]);
    s += &controls_text(&st.controls);
    s
}

fn controls_text(cs: &[Control]) -> String {
    let mut s = String::new();
    for c in cs {
        s += &proto::line(&["ctl", &c.id.to_string(), &c.kind.to_string(), &c.label, &c.state.to_string(), if c.prominent { "1" } else { "0" }, &c.group, if c.checked { "1" } else { "0" }, &c.text]);
        for (id, label, state) in &c.items {
            s += &proto::line(&["item", &c.id.to_string(), &id.to_string(), label, &state.to_string()]);
        }
        if let Some(sel) = c.selected {
            s += &proto::line(&["sel", &c.id.to_string(), &sel.to_string()]);
        }
    }
    s
}

/// The state the program may have changed during an event, for the picker.
fn state_text(core: &Core) -> String {
    let st = core.st.borrow();
    let mut s = proto::line(&["name", &st.name]);
    s += &proto::line(&["filterindex", &st.filter_index.max(1).to_string()]);
    if let Some(f) = &st.cur_folder {
        s += &proto::line(&["folder", f]);
    }
    s += &proto::line(&["controls"]); // the controls follow in full
    s += &controls_text(&st.controls);
    s
}

/// Takes the picker's state lines (name, file type, folder, selection, the program's controls) into ours.
fn apply_state(core: &Core, lines: &[Vec<String>]) {
    let mut st = core.st.borrow_mut();
    let mut sel_reset = false;
    for l in lines {
        match proto::f(l, 0) {
            "name" => st.name = proto::f(l, 1).to_string(),
            "filterindex" => st.filter_index = proto::n(l, 1).max(1),
            "folder" => st.cur_folder = Some(proto::f(l, 1).to_string()).filter(|s| !s.is_empty()),
            "selection" => {
                if !sel_reset {
                    st.cur_sel.clear();
                    sel_reset = true;
                }
                if !proto::f(l, 1).is_empty() {
                    st.cur_sel.push(proto::f(l, 1).to_string());
                }
            }
            "noselection" => st.cur_sel.clear(),
            "check" => {
                let (id, on) = (proto::n(l, 1), proto::n(l, 2) != 0);
                if let Some(c) = st.controls.iter_mut().find(|c| c.id == id) {
                    c.checked = on;
                }
            }
            "sel" => {
                let (id, item) = (proto::n(l, 1), proto::n(l, 2));
                if let Some(c) = st.controls.iter_mut().find(|c| c.id == id) {
                    c.selected = Some(item);
                }
            }
            "edittext" => {
                let id = proto::n(l, 1);
                let t = proto::f(l, 2).to_string();
                if let Some(c) = st.controls.iter_mut().find(|c| c.id == id) {
                    c.text = t;
                }
            }
            _ => {}
        }
    }
}

/// Calls each advised IFileDialogEvents sink; `call` returns the sink's HRESULT. The first refusal wins.
fn each_sink(core: &Core, mut call: impl FnMut(&IFileDialogEvents) -> HRESULT) -> HRESULT {
    let sinks: Vec<IFileDialogEvents> = core.st.borrow().sinks.iter().map(|s| s.1.clone()).collect();
    for s in sinks {
        let hr = call(&s);
        if hr != S_OK {
            return hr;
        }
    }
    S_OK
}

fn each_control_sink(core: &Core, mut call: impl FnMut(&IFileDialogControlEvents)) {
    let sinks: Vec<IFileDialogEvents> = core.st.borrow().sinks.iter().map(|s| s.1.clone()).collect();
    for s in sinks {
        if let Ok(c) = s.cast::<IFileDialogControlEvents>() {
            call(&c);
        }
    }
}

/// One event from the picker, run on the program's thread; the reply goes back as the LRESULT.
fn on_event(sess: &Session, lines: &[Vec<String>]) -> isize {
    let core = unsafe { &*sess.core };
    let Some(first) = lines.first() else { return 1 };
    apply_state(core, &lines[1..]);
    let me = &sess.me;
    let raw = me.as_raw();
    let reply = match proto::f(first, 0) {
        "fileok" => {
            core.st.borrow_mut().results = first[1..].to_vec();
            let hr = each_sink(core, |s| unsafe { (Interface::vtable(s).OnFileOk)(s.as_raw(), raw) });
            if hr == S_OK { 1 } else { 0 }
        }
        "folderchanging" => {
            let Ok(item) = path_item(proto::f(first, 1)) else { return 1 };
            let hr = each_sink(core, |s| unsafe { (Interface::vtable(s).OnFolderChanging)(s.as_raw(), raw, item.as_raw()) });
            if hr.is_ok() { 1 } else { 0 }
        }
        "folder" => {
            let _ = each_sink(core, |s| unsafe { (Interface::vtable(s).OnFolderChange)(s.as_raw(), raw) });
            1
        }
        "selchange" => {
            let _ = each_sink(core, |s| unsafe { (Interface::vtable(s).OnSelectionChange)(s.as_raw(), raw) });
            1
        }
        "typechange" => {
            let _ = each_sink(core, |s| unsafe { (Interface::vtable(s).OnTypeChange)(s.as_raw(), raw) });
            1
        }
        "overwrite" => {
            let Ok(item) = path_item(proto::f(first, 1)) else { return 1 };
            let mut answer = FDEOR_DEFAULT;
            let _ = each_sink(core, |s| {
                let mut r = FDEOR_DEFAULT;
                let hr = unsafe { (Interface::vtable(s).OnOverwrite)(s.as_raw(), raw, item.as_raw(), &mut r) };
                if hr.is_ok() && r != FDEOR_DEFAULT {
                    answer = r;
                }
                S_OK
            });
            answer.0 as isize + 1
        }
        "item" => {
            let (ctl, item) = (proto::n(first, 1), proto::n(first, 2));
            if let Ok(c) = me.cast::<IFileDialogCustomize>() {
                each_control_sink(core, |s| unsafe { let _ = s.OnItemSelected(&c, ctl, item); });
            }
            1
        }
        "button" => {
            let ctl = proto::n(first, 1);
            if let Ok(c) = me.cast::<IFileDialogCustomize>() {
                each_control_sink(core, |s| unsafe { let _ = s.OnButtonClicked(&c, ctl); });
            }
            1
        }
        "checktoggle" => {
            let (ctl, on) = (proto::n(first, 1), proto::n(first, 2) != 0);
            if let Ok(c) = me.cast::<IFileDialogCustomize>() {
                each_control_sink(core, |s| unsafe { let _ = s.OnCheckButtonToggled(&c, ctl, on); });
            }
            1
        }
        "activating" => {
            let ctl = proto::n(first, 1);
            if let Ok(c) = me.cast::<IFileDialogCustomize>() {
                each_control_sink(core, |s| unsafe { let _ = s.OnControlActivating(&c, ctl); });
            }
            1
        }
        _ => 1,
    };
    // what the program changed meanwhile (a new file name, its controls...)
    let picker = HWND(sess.picker.get() as *mut c_void);
    if !picker.is_invalid() && sess.outcome.get().is_none() {
        send(picker, proto::MSG_STATE, &state_text(core));
    }
    reply
}

unsafe extern "system" fn proxy_wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m != WM_COPYDATA {
        return unsafe { DefWindowProcW(h, m, wp, lp) };
    }
    let r = catch_unwind(AssertUnwindSafe(|| {
        let cds = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
        let text = if cds.lpData.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) }) };
        let lines = proto::parse(&text);
        SESSION.with(|cell| {
            let b = cell.borrow();
            let Some(sess) = b.as_ref() else { return 0 };
            let core = unsafe { &*sess.core };
            match cds.dwData {
                proto::MSG_HELLO => {
                    let picker: isize = text.trim().parse().unwrap_or(0);
                    sess.picker.set(picker);
                    core.st.borrow_mut().picker = picker;
                    send(HWND(picker as *mut c_void), proto::MSG_REQUEST, &sess.request);
                    1
                }
                proto::MSG_EVENT => on_event(sess, &lines),
                proto::MSG_RESULT => {
                    apply_state(core, &lines);
                    core.st.borrow_mut().results = lines.iter().filter(|l| proto::f(l, 0) == "result").map(|l| proto::f(l, 1).to_string()).collect();
                    sess.outcome.set(Some(Outcome::Ok));
                    reenable(sess);
                    1
                }
                proto::MSG_CANCEL => {
                    sess.outcome.set(Some(Outcome::Cancel));
                    reenable(sess);
                    1
                }
                proto::MSG_FALLBACK => {
                    sess.outcome.set(Some(Outcome::Windows));
                    reenable(sess);
                    1
                }
                _ => 0,
            }
        })
    }));
    LRESULT(r.unwrap_or_else(|_| {
        log("panic in the proxy window");
        0
    }))
}

/// The owner comes back to life before the picker's window goes, so Windows activates it.
fn reenable(sess: &Session) {
    if !sess.owner.is_invalid() && !sess.owner_reenabled.replace(true) {
        unsafe {
            let _ = EnableWindow(sess.owner, true);
        }
    }
}

static CLASS_DONE: AtomicBool = AtomicBool::new(false);

fn proxy_window() -> HWND {
    unsafe {
        let name = w!("WinRustPickerProxy");
        if !CLASS_DONE.swap(true, Relaxed) {
            let wc = WNDCLASSW { lpfnWndProc: Some(proxy_wndproc), hInstance: module().into(), lpszClassName: name, ..Default::default() };
            RegisterClassW(&wc);
        }
        CreateWindowExW(WINDOW_EX_STYLE(0), name, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(module().into()), None).unwrap_or_default()
    }
}

/// Show(): ours when the picker can run, else Windows' own dialog with the same settings.
fn show(core: &Core, me: IFileDialog, owner: HWND) -> HRESULT {
    let t0 = std::time::Instant::now();
    let (n_filters, n_ctls, opts) = { let st = core.st.borrow(); (st.filters.len(), st.controls.len(), st.options) };
    let exe = if skipped() { None } else { picker_exe() };
    let Some(exe) = exe else {
        log(&format!("{} options 0x{opts:x}: windows' dialog (picker missing or skipped)", if core.save { "save" } else { "open" }));
        return show_real(core, owner);
    };
    if SESSION.with(|s| s.borrow().is_some()) {
        return show_real(core, owner); // a second dialog from inside an event of the first: Windows' one
    }
    let hwnd = proxy_window();
    if hwnd.is_invalid() {
        return show_real(core, owner);
    }
    {
        let mut st = core.st.borrow_mut();
        st.ours_shown = true;
        st.used_real = false;
        st.results.clear();
        st.cur_folder = st.folder.clone().or(st.default_folder.clone());
        st.cur_sel.clear();
    }
    let req = request(core, owner);
    SESSION.with(|s| {
        *s.borrow_mut() = Some(Session { core, me, owner, request: req, picker: Cell::new(0), outcome: Cell::new(None), owner_reenabled: Cell::new(false) });
    });
    let cmd = format!("\"{}\" --proxy {} --owner {}", exe.display(), hwnd.0 as isize, owner.0 as isize);
    let mut cmdw = w(&cmd);
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let started = unsafe { CreateProcessW(None, Some(PWSTR(cmdw.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, None, &si, &mut pi) }.is_ok();
    let mut outcome = None;
    let mut disabled = false;
    if started {
        unsafe {
            let _ = AllowSetForegroundWindow(pi.dwProcessId);
            if !owner.is_invalid() && IsWindowEnabled(owner).as_bool() {
                let _ = EnableWindow(owner, false);
                disabled = true;
            }
            let mut msg = MSG::default();
            loop {
                outcome = SESSION.with(|s| s.borrow().as_ref().and_then(|s| s.outcome.get()));
                if outcome.is_some() {
                    break;
                }
                let r = MsgWaitForMultipleObjects(Some(&[pi.hProcess]), false, 250, QS_ALLINPUT);
                if r == WAIT_OBJECT_0 {
                    // the picker ended: a last message may still be queued
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    outcome = SESSION.with(|s| s.borrow().as_ref().and_then(|s| s.outcome.get()));
                    break;
                }
                let mut quit = false;
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        PostQuitMessage(msg.wParam.0 as i32);
                        quit = true;
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if quit {
                    outcome = Some(Outcome::Cancel);
                    break;
                }
                let hello = SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.picker.get() != 0));
                if !hello && t0.elapsed().as_secs() >= 15 {
                    log("the picker never answered: windows' dialog instead");
                    let _ = TerminateProcess(pi.hProcess, 1); // our own child
                    break;
                }
            }
        }
    } else {
        log(&format!("could not start {}: {:?}", exe.display(), unsafe { GetLastError() }));
    }
    let picker = SESSION.with(|s| s.borrow().as_ref().map_or(0, |s| s.picker.get()));
    let reenabled = SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.owner_reenabled.get()));
    SESSION.with(|s| *s.borrow_mut() = None);
    core.st.borrow_mut().picker = 0;
    unsafe {
        if disabled && !reenabled {
            let _ = EnableWindow(owner, true);
        }
        if !owner.is_invalid() {
            let _ = SetForegroundWindow(owner);
        }
        let _ = DestroyWindow(hwnd);
        if started {
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
        }
    }
    let kind = if core.save { "save" } else { "open" };
    let ms = t0.elapsed().as_millis();
    match outcome {
        Some(Outcome::Ok) => {
            let n = core.st.borrow().results.len();
            log(&format!("{kind} options 0x{opts:x} filters {n_filters} controls {n_ctls}: picked {n} ({ms} ms)"));
            S_OK
        }
        Some(Outcome::Cancel) => {
            log(&format!("{kind}: cancelled ({ms} ms)"));
            HRESULT::from_win32(ERROR_CANCELLED.0)
        }
        Some(Outcome::Windows) => {
            log(&format!("{kind}: user chose windows' dialog ({ms} ms)"));
            core.st.borrow_mut().ours_shown = false;
            show_real(core, owner)
        }
        Some(Outcome::Closed(hr)) => {
            log(&format!("{kind}: closed by the program 0x{hr:x}"));
            HRESULT(hr)
        }
        None => {
            // the picker did not start, crashed or vanished: the program still gets a dialog
            log(&format!("{kind}: picker gone (window {picker}), windows' dialog instead"));
            core.st.borrow_mut().ours_shown = false;
            show_real(core, owner)
        }
    }
}

fn show_real(core: &Core, owner: HWND) -> HRESULT {
    let Some(r) = &core.real else { return E_FAIL };
    {
        let mut st = core.st.borrow_mut();
        st.used_real = true;
        st.ours_shown = false;
    }
    unsafe { r.Show(Some(owner)) }.map_or_else(|e| e.code(), |_| S_OK)
}

// ---------------------------------------------------------------- the class factory and the DLL's exports

#[implement(IClassFactory)]
struct Factory {
    save: bool,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut c_void) -> Result<()> {
        guard("CreateInstance", || unsafe {
            if ppv.is_null() {
                return Err(E_POINTER.into());
            }
            *ppv = null_mut();
            if outer.as_ref().is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let unk: IUnknown = if self.save { SaveDialog { core: Core::new(true) }.into() } else { OpenDialog { core: Core::new(false) }.into() };
            unk.query(riid, ppv).ok()
        })
    }
    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// COM asks for a class object: ours for our two CLSIDs (and for the Windows dialog CLSIDs themselves, whichever one a
/// TreatAs lookup hands over).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let r = catch_unwind(|| unsafe {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        let c = *rclsid;
        let save = if c == CLSID_WINRUST_SAVE || c == FileSaveDialog {
            true
        } else if c == CLSID_WINRUST_OPEN || c == FileOpenDialog {
            false
        } else {
            return CLASS_E_CLASSNOTAVAILABLE;
        };
        if passthrough_real_com() {
            return real_class_object(save, riid, ppv);
        }
        let f: IClassFactory = Factory { save }.into();
        f.query(riid, ppv)
    });
    r.unwrap_or(E_UNEXPECTED)
}

/// Never unloaded: windows of ours (and the picker's answers) may still point into this DLL.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
