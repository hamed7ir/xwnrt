//! Turns the picker on and off for every program: our two COM classes and the TreatAs keys that send Windows' Open /
//! Save dialog classes to them, all in HKLM\SOFTWARE\Classes\CLSID.
//!
//! Why HKLM and why this way:
//! - on his tablets every program runs elevated (UAC off), and elevated programs never read per-user (HKCU) COM classes;
//! - on Windows for ARM (RT 8.1, Windows 10 15035) the parent keys there let only TrustedInstaller write: an
//!   Administrator gets "access denied" even for a new subkey (the reason 7-Zip's menu keys did not install there).
//!   So every key is created, written and deleted through the restore privilege (RegCreateKeyExW with
//!   REG_OPTION_BACKUP_RESTORE): no ownership or ACL is ever changed, Windows' own values are not touched, and the new
//!   keys inherit their parents' permissions.
//! Every value is read back and logged (%ProgramData%\WinRust\picker-register.log). Undo: --unregister, the same way.
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{ffi::c_void, path::Path, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::*,
        System::{LibraryLoader::*, Registry::*, Threading::*},
    },
    core::GUID,
};

pub const OPEN_DIALOG: &str = "{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}"; // CLSID_FileOpenDialog
pub const SAVE_DIALOG: &str = "{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}"; // CLSID_FileSaveDialog
pub const OUR_OPEN: &str = "{6E2A1D3C-5B84-4F2E-9C71-0A3D8E5F4B21}";
pub const OUR_SAVE: &str = "{6E2A1D3C-5B84-4F2E-9C71-0A3D8E5F4B22}";
const CLSID: &str = r"SOFTWARE\Classes\CLSID";

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct Log(String);

impl Log {
    fn say(&mut self, s: impl AsRef<str>) {
        println!("{}", s.as_ref());
        self.0.push_str(s.as_ref());
        self.0.push_str("\r\n");
    }
    fn save(&self) {
        let dir = std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap_or_default()).join("WinRust");
        let _ = std::fs::create_dir_all(&dir);
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("picker-register.log")) {
            let _ = f.write_all(self.0.as_bytes());
        }
    }
}

/// Turns on a privilege of this process's token (SeRestorePrivilege, SeBackupPrivilege).
fn privilege(name: &str) -> bool {
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        let ok = LookupPrivilegeValueW(std::ptr::null(), w(name).as_ptr(), &mut luid) != 0 && {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(tok, 0, &tp, 0, null_mut(), null_mut()) != 0 && GetLastError() == ERROR_SUCCESS
        };
        CloseHandle(tok);
        ok
    }
}

/// Opens (creating it if needed) a key with the restore privilege's rights: write and delete, whatever its ACL says.
fn open_restore(path: &str) -> Result<HKEY, u32> {
    unsafe {
        let mut k = null_mut();
        let mut disp = 0u32;
        let r = RegCreateKeyExW(HKEY_LOCAL_MACHINE, w(path).as_ptr(), 0, std::ptr::null(), REG_OPTION_BACKUP_RESTORE, 0, std::ptr::null(), &mut k, &mut disp);
        if r == ERROR_SUCCESS { Ok(k) } else { Err(r) }
    }
}

fn set_string(k: HKEY, name: Option<&str>, value: &str) -> u32 {
    let v = w(value);
    let n = name.map(w);
    unsafe { RegSetValueExW(k, n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32) }
}

/// A string value as it reads back with plain read access (what COM will see). None: no key or no value.
pub fn read_string(path: &str, name: Option<&str>) -> Option<String> {
    unsafe {
        let mut k = null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w(path).as_ptr(), 0, KEY_READ, &mut k) != ERROR_SUCCESS {
            return None;
        }
        let n = name.map(w);
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let mut ty = 0u32;
        let r = RegQueryValueExW(k, n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()), std::ptr::null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut size);
        RegCloseKey(k);
        if r != ERROR_SUCCESS {
            return None;
        }
        let len = (size as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').to_string())
    }
}

fn exists(path: &str) -> bool {
    unsafe {
        let mut k = null_mut();
        let ok = RegOpenKeyExW(HKEY_LOCAL_MACHINE, w(path).as_ptr(), 0, KEY_READ, &mut k) == ERROR_SUCCESS;
        if ok {
            RegCloseKey(k);
        }
        ok
    }
}

/// Deletes one key (no subkeys left) through the restore privilege.
fn delete_key(path: &str) -> Result<(), String> {
    if !exists(path) {
        return Ok(());
    }
    let k = open_restore(path).map_err(|e| format!("open {e}"))?;
    unsafe {
        let nt = GetModuleHandleW(w("ntdll.dll").as_ptr());
        let f = GetProcAddress(nt, b"NtDeleteKey\0".as_ptr());
        let r = match f {
            Some(f) => std::mem::transmute::<_, unsafe extern "system" fn(HANDLE) -> i32>(f)(k as HANDLE),
            None => -1,
        };
        RegCloseKey(k);
        if r < 0 {
            return Err(format!("NtDeleteKey 0x{r:08x}"));
        }
    }
    if exists(path) { Err("still there".into()) } else { Ok(()) }
}

/// Does the DLL load here and export DllGetClassObject? (Before any program is sent to it.)
fn dll_ok(dll: &Path) -> bool {
    unsafe {
        let h = LoadLibraryW(w(&dll.to_string_lossy()).as_ptr());
        if h.is_null() {
            return false;
        }
        let ok = GetProcAddress(h, b"DllGetClassObject\0".as_ptr()).is_some();
        FreeLibrary(h);
        ok
    }
}

fn elevated() -> bool {
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut e as *mut _ as *mut c_void, size_of::<TOKEN_ELEVATION>() as u32, &mut n) != 0 && e.TokenIsElevated != 0;
        CloseHandle(tok);
        ok
    }
}

/// --register: our classes, then the TreatAs keys. 0 = on, else what failed.
pub fn register(dll: &Path) -> i32 {
    let mut log = Log(String::new());
    log.say(format!("--- register {}", stamp()));
    let code = (|| {
        if !elevated() {
            log.say("not elevated: run it as administrator");
            return 2;
        }
        if !dll.is_file() || !dll_ok(dll) {
            log.say(format!("the proxy dll is missing or does not load: {}", dll.display()));
            return 3;
        }
        let restore = privilege("SeRestorePrivilege");
        let backup = privilege("SeBackupPrivilege");
        log.say(format!("SeRestorePrivilege {restore}, SeBackupPrivilege {backup}"));
        if !restore {
            log.say("cannot use the restore privilege: nothing written");
            return 4;
        }
        let dllp = dll.to_string_lossy().into_owned();
        for (clsid, name) in [(OUR_OPEN, "WinRust file picker (open)"), (OUR_SAVE, "WinRust file picker (save)")] {
            let key = format!(r"{CLSID}\{clsid}");
            let inproc = format!(r"{key}\InprocServer32");
            let r = (|| -> Result<(), String> {
                let k = open_restore(&key).map_err(|e| format!("create {key}: {e}"))?;
                let a = set_string(k, None, name);
                unsafe { RegCloseKey(k) };
                let k = open_restore(&inproc).map_err(|e| format!("create {inproc}: {e}"))?;
                let b = set_string(k, None, &dllp);
                let c = set_string(k, Some("ThreadingModel"), "Apartment");
                unsafe { RegCloseKey(k) };
                if a != 0 || b != 0 || c != 0 {
                    return Err(format!("set values {a} {b} {c}"));
                }
                Ok(())
            })();
            let back = (read_string(&inproc, None), read_string(&inproc, Some("ThreadingModel")));
            log.say(format!("{key}: {r:?}; reads back {:?} / {:?}", back.0, back.1));
            if r.is_err() || back.0.as_deref() != Some(dllp.as_str()) || back.1.as_deref() != Some("Apartment") {
                log.say("class not registered: stopping before Windows' dialogs are touched");
                return 5;
            }
        }
        for (dialog, ours) in [(OPEN_DIALOG, OUR_OPEN), (SAVE_DIALOG, OUR_SAVE)] {
            let key = format!(r"{CLSID}\{dialog}\TreatAs");
            if let Some(old) = read_string(&key, None) {
                if !old.eq_ignore_ascii_case(ours) {
                    log.say(format!("{key} already says {old} (not ours): left alone"));
                    return 6;
                }
            }
            let r = open_restore(&key).map(|k| {
                let e = set_string(k, None, ours);
                unsafe { RegCloseKey(k) };
                e
            });
            let back = read_string(&key, None);
            log.say(format!("{key}: {r:?}; reads back {back:?}"));
            if back.as_deref().is_none_or(|b| !b.eq_ignore_ascii_case(ours)) {
                log.say("TreatAs not set: undoing");
                unregister_inner(&mut log);
                return 7;
            }
        }
        log.say(format!("windows' open dialog now -> {:?}", treat_as(OPEN_DIALOG)));
        log.say(format!("windows' save dialog now -> {:?}", treat_as(SAVE_DIALOG)));
        log.say("on: programs opened from now on use the winrust picker");
        0
    })();
    log.save();
    code
}

/// What COM itself says about a dialog class's TreatAs.
fn treat_as(clsid: &str) -> String {
    let mut g = GUID::from_u128(0);
    let parsed = parse_guid(clsid);
    unsafe {
        let hr = windows_sys::Win32::System::Com::CoGetTreatAsClass(&parsed, &mut g);
        format!("hr 0x{:08x} {:08X}-{:04X}-{:04X}", hr, g.data1, g.data2, g.data3)
    }
}

fn parse_guid(s: &str) -> GUID {
    let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    u128::from_str_radix(&h, 16).map(GUID::from_u128).unwrap_or(GUID::from_u128(0))
}

fn unregister_inner(log: &mut Log) -> bool {
    let mut ok = true;
    for key in [
        format!(r"{CLSID}\{OPEN_DIALOG}\TreatAs"),
        format!(r"{CLSID}\{SAVE_DIALOG}\TreatAs"),
        format!(r"{CLSID}\{OUR_OPEN}\InprocServer32"),
        format!(r"{CLSID}\{OUR_OPEN}"),
        format!(r"{CLSID}\{OUR_SAVE}\InprocServer32"),
        format!(r"{CLSID}\{OUR_SAVE}"),
    ] {
        // a TreatAs that is not ours (another program's) stays
        if key.ends_with("TreatAs") {
            if let Some(v) = read_string(&key, None) {
                if !v.eq_ignore_ascii_case(OUR_OPEN) && !v.eq_ignore_ascii_case(OUR_SAVE) {
                    log.say(format!("{key} says {v} (not ours): left alone"));
                    continue;
                }
            }
        }
        let r = delete_key(&key);
        log.say(format!("delete {key}: {r:?}"));
        ok &= r.is_ok();
    }
    ok
}

/// --unregister: Windows' own dialogs again (TreatAs keys first, then our classes). 0 = all gone.
pub fn unregister() -> i32 {
    let mut log = Log(String::new());
    log.say(format!("--- unregister {}", stamp()));
    let code = if !elevated() {
        log.say("not elevated: run it as administrator");
        2
    } else if !privilege("SeRestorePrivilege") {
        log.say("cannot use the restore privilege");
        4
    } else {
        privilege("SeBackupPrivilege");
        let ok = unregister_inner(&mut log);
        log.say(format!("windows' open dialog now -> {:?}", treat_as(OPEN_DIALOG)));
        log.say(format!("windows' save dialog now -> {:?}", treat_as(SAVE_DIALOG)));
        if ok { log.say("off: programs opened from now on use windows' own dialog"); 0 } else { 8 }
    };
    log.save();
    code
}

/// --selftest: proves the restore-privilege route on this Windows without turning anything on. Under Windows' own
/// FileOpenDialog key (TrustedInstaller's) and under CLSID itself it makes a key with a name COM never reads, writes
/// and reads back a value, deletes the key and checks it is gone. 0 = the picker can be registered here.
pub fn selftest() -> i32 {
    let mut log = Log(String::new());
    log.say(format!("--- selftest {}", stamp()));
    let code = (|| {
        if !elevated() {
            log.say("not elevated: run it as administrator");
            return 2;
        }
        let restore = privilege("SeRestorePrivilege");
        log.say(format!("SeRestorePrivilege {restore}"));
        if !restore {
            return 4;
        }
        let mut ok = true;
        for key in [format!(r"{CLSID}\{OPEN_DIALOG}\WinRustRestoreTest"), format!(r"{CLSID}\{{6E2A1D3C-5B84-4F2E-9C71-0A3D8E5F4BFF}}")] {
            let plain = unsafe {
                let mut k = null_mut();
                let r = RegCreateKeyExW(HKEY_LOCAL_MACHINE, w(&key).as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE, std::ptr::null(), &mut k, null_mut());
                if r == ERROR_SUCCESS {
                    RegCloseKey(k);
                }
                r
            };
            log.say(format!("{key}: without the privilege {}", if plain == ERROR_SUCCESS { "allowed".to_string() } else { format!("refused ({plain})") }));
            let made = open_restore(&key).map(|k| {
                let e = set_string(k, None, "test");
                unsafe { RegCloseKey(k) };
                e
            });
            let back = read_string(&key, None);
            let del = delete_key(&key);
            let gone = !exists(&key);
            log.say(format!("  with it: create+write {made:?}, reads back {back:?}, delete {del:?}, gone {gone}"));
            ok &= made == Ok(0) && back.as_deref() == Some("test") && del.is_ok() && gone;
        }
        log.say(if ok { "ok: the picker can be turned on here" } else { "FAILED: do not turn the picker on" });
        if ok { 0 } else { 9 }
    })();
    log.save();
    code
}

/// --status: what is registered.
pub fn status() -> i32 {
    let mut log = Log(String::new());
    log.say(format!("--- status {}", stamp()));
    for (d, label) in [(OPEN_DIALOG, "open"), (SAVE_DIALOG, "save")] {
        log.say(format!("{label}: TreatAs {:?}; com: {}", read_string(&format!(r"{CLSID}\{d}\TreatAs"), None), treat_as(d)));
    }
    for c in [OUR_OPEN, OUR_SAVE] {
        log.say(format!("{c}: {:?}", read_string(&format!(r"{CLSID}\{c}\InprocServer32"), None)));
    }
    log.say(format!("elevated: {}", elevated()));
    log.save();
    0
}

fn stamp() -> String {
    let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}
