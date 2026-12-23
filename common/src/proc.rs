//! Process helpers on plain Win32, so nobody has to start PowerShell (30-60 MB and 0.3 s) just to list or end a process.
use std::{ffi::c_void, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::{
            Debug::ReadProcessMemory,
            ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
        },
        Threading::{OpenProcess, TerminateProcess},
    },
};

// winrust-rt: PEB offsets for 64-bit and 32-bit Windows (ARM32 and x86 share the 32-bit layout; on ARM32 Windows every
// process is ARM32, so the target has our bitness): PEB.ProcessParameters, RTL_USER_PROCESS_PARAMETERS.CommandLine
const PTR: usize = size_of::<usize>();
const PEB_PARAMS: usize = if PTR == 8 { 0x20 } else { 0x10 };
const PARAMS_CMDLINE: usize = if PTR == 8 { 0x70 } else { 0x40 };

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(h: *mut c_void, class: u32, out: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

/// Calls `f` with every running process (one snapshot).
fn each(mut f: impl FnMut(&PROCESSENTRY32W)) {
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if s == INVALID_HANDLE_VALUE {
            return;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(s, &mut e) != 0;
        while ok {
            f(&e);
            ok = Process32NextW(s, &mut e) != 0;
        }
        CloseHandle(s);
    }
}

/// `(pid, exe name)` of every running process.
pub fn list() -> Vec<(u32, String)> {
    let mut v = vec![];
    each(|e| {
        let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        v.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
    });
    v
}

/// Pids of the running processes that one of `parents` started.
pub fn children(parents: &[u32]) -> Vec<u32> {
    let mut v = vec![];
    if !parents.is_empty() {
        each(|e| if parents.contains(&e.th32ParentProcessID) { v.push(e.th32ProcessID) });
    }
    v
}

/// Exe file name of one process (`SearchHost.exe`), without a snapshot of all of them. None when it cannot be opened.
pub fn exe_name(pid: u32) -> Option<String> {
    exe_path(pid).map(|path| path.rsplit('\\').next().unwrap_or("").to_string())
}

/// Full path of the exe of one process. None when it cannot be opened.
pub fn exe_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut b, mut n) = ([0u16; 520], 520u32);
        let ok = QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// Ends every process started from the exe at `path`. By path, not by name: `taskkill /im wiztree.exe` also ends the real
/// WizTree (its 32-bit exe is WizTree.exe), and names are no proof of anything. Returns how many were ended.
pub fn kill_exe(path: &std::path::Path) -> usize {
    let want = path.to_string_lossy().to_lowercase();
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return 0 };
    let hits: Vec<u32> = pids(&name).into_iter().filter(|&p| exe_path(p).is_some_and(|e| e.to_lowercase() == want)).collect();
    hits.iter().for_each(|&p| kill(p));
    hits.len()
}

/// Pids of the processes with this exe name (case-insensitive, e.g. `explorer.exe`).
pub fn pids(name: &str) -> Vec<u32> {
    list().into_iter().filter(|(_, n)| n.eq_ignore_ascii_case(name)).map(|p| p.0).collect()
}

/// The command line of a process of the same user, read from its PEB. None when it cannot be opened.
pub fn cmdline(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(0x0410, 0, pid); // QUERY_INFORMATION | VM_READ
        if h.is_null() {
            return None;
        }
        let read = |addr: usize, buf: *mut c_void, n: usize| ReadProcessMemory(h, addr as *const c_void, buf, n, null_mut()) != 0;
        let r = (|| {
            let mut pbi = [0usize; 6]; // PROCESS_BASIC_INFORMATION: [1] = PebBaseAddress
            if NtQueryInformationProcess(h, 0, pbi.as_mut_ptr().cast(), (6 * PTR) as u32, null_mut()) != 0 {
                return None;
            }
            let mut params = 0usize; // PEB.ProcessParameters
            if !read(pbi[1] + PEB_PARAMS, (&mut params as *mut usize).cast(), PTR) {
                return None;
            }
            // RTL_USER_PROCESS_PARAMETERS.CommandLine, a UNICODE_STRING: len u16, max u16 (+ pad on 64-bit), buffer ptr
            let mut us = [0usize; 2];
            if !read(params + PARAMS_CMDLINE, us.as_mut_ptr().cast(), 2 * PTR) {
                return None;
            }
            let len = us[0] & 0xFFFF;
            let buf = us[1];
            let mut w = vec![0u16; len / 2];
            if !read(buf, w.as_mut_ptr().cast(), len) {
                return None;
            }
            Some(String::from_utf16_lossy(&w))
        })();
        CloseHandle(h);
        r
    }
}

pub fn kill(pid: u32) {
    unsafe {
        let h = OpenProcess(1, 0, pid); // PROCESS_TERMINATE
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

/// An explorer.exe started with no path: the one that runs as the shell. Folder windows (started with a path) and the COM host
/// (`/factory ... -Embedding`) are other explorer.exe processes and must stay.
fn is_shell_cmdline(c: &str) -> bool {
    let mut s = c.trim_end().to_ascii_lowercase();
    if let Some(r) = s.strip_suffix("/nouaccheck") {
        if !r.ends_with(char::is_whitespace) {
            return false;
        }
        s = r.trim_end().to_string();
    }
    s.strip_suffix('"').unwrap_or(&s).ends_with("explorer.exe")
}

/// Pids of the explorer.exe processes that are a shell.
pub fn shell_explorers() -> Vec<u32> {
    pids("explorer.exe").into_iter().filter(|&p| cmdline(p).is_some_and(|c| is_shell_cmdline(&c))).collect()
}

pub fn kill_shell_explorers() {
    shell_explorers().into_iter().for_each(kill);
}

/// Whether this process runs with an elevated (administrator) token.
pub fn elevated() -> bool {
    use windows_sys::Win32::{Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation}, System::Threading::{GetCurrentProcess, OpenProcessToken}};
    let (mut t, mut e, mut n) = (null_mut(), TOKEN_ELEVATION { TokenIsElevated: 0 }, 0u32);
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return false;
        }
        let ok = GetTokenInformation(t, TokenElevation, &mut e as *mut _ as _, size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        CloseHandle(t);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// Starts Explorer as the shell with the user's normal token. Started straight from an unelevated process: under the
/// `runas /trustlevel` token it is a shell that never shows a Store app (Settings stays a blue splash, its window cloaked).
/// That token is only for an elevated caller, which must not hand Explorer its admin rights.
/// winrust-rt: with UAC off (EnableLUA = 0, his Surface 2) there is no separate normal token: an administrator's desktop
/// runs with the full one, and a "basic user" token can never be raised again. An Explorer started that way left every
/// program started from it, "run as administrator" included, without admin rights (the installer failed with "access
/// denied", 12-06). So the basic-user token is only used while UAC is on.
pub fn start_shell_explorer() -> std::io::Result<()> {
    use std::{os::windows::process::CommandExt, process::Command};
    if elevated() && uac_enabled() {
        Command::new("runas.exe")
            .args(["/trustlevel:0x20000", r"C:\Windows\explorer.exe"])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|_| ())
    } else {
        // winrust-rt: rs-shell has freed its console; Explorer must not inherit its invalid standard handles (error 50).
        Command::new(r"C:\Windows\explorer.exe")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
    }
}

/// winrust-rt: UAC is on (HKLM ...\Policies\System EnableLUA, 1 when the value is missing).
pub fn uac_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let key: Vec<u16> = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System".encode_utf16().chain([0]).collect();
    let name: Vec<u16> = "EnableLUA".encode_utf16().chain([0]).collect();
    let (mut v, mut n) = (1u32, 4u32);
    let rc = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n) };
    rc != 0 || v != 0
}

#[cfg(test)]
mod tests {
    use super::is_shell_cmdline;

    #[test]
    fn only_a_bare_explorer_is_the_shell() {
        assert!(is_shell_cmdline(r"C:\Windows\explorer.exe"));
        assert!(is_shell_cmdline(r#""C:\Windows\explorer.exe""#));
        assert!(is_shell_cmdline(r#""C:\Windows\EXPLORER.EXE" /NoUACCheck "#));
        assert!(!is_shell_cmdline(r"C:\Windows\explorer.exe C:\Users"));
        assert!(!is_shell_cmdline(r"C:\Windows\explorer.exe /factory,{5BD95610-9434-43C2-886C-57852CC8A120} -Embedding"));
        assert!(!is_shell_cmdline(r"C:\Windows\explorer.exe ms-settings:"));
    }

    #[test]
    fn lists_own_process() {
        let me = std::process::id();
        assert!(super::list().iter().any(|(p, _)| *p == me));
        assert!(super::cmdline(me).is_some_and(|c| !c.is_empty()));
        let name = super::exe_name(me).unwrap();
        assert!(name.to_lowercase().ends_with(".exe") && !name.contains('\\'), "{name}");
        assert!(super::list().iter().any(|(p, n)| *p == me && n.eq_ignore_ascii_case(&name)));
    }

    #[test]
    fn lists_the_children_of_a_process() {
        let mut child = std::process::Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let kids = super::children(&[std::process::id()]);
        let _ = child.kill();
        assert!(kids.contains(&child.id()), "{kids:?}");
        assert!(super::children(&[]).is_empty());
    }
}
