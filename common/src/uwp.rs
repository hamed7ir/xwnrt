//! winrust-rt: Store (UWP) apps when Explorer is not the shell.
//!
//! A Store app's window lives in a frame of ApplicationFrameHost.exe, and that frame is put on screen (uncloaked) by the
//! immersive shell, which is a part of the Explorer process that runs as the shell. With rust-explorer in Explorer's
//! place nothing does that job on Windows 10 before ShellAppRuntime.exe existed (his Surface 2, build 15035): the
//! activation manager either fails, or the app's process starts and its window stays cloaked for ever. From the user's
//! side: "uwp apps wont run at all".
//!
//! So Explorer is lent the shell role for as long as a Store app is on screen, the way `settings.rs` always did it for
//! Windows' Settings alone. [`hosted`] is the one place that does it, for every program of WinRust:
//!  - no Explorer shell: our desktop is ended (Explorer does not become the shell next to a Progman window), Explorer is
//!    started as the shell (the bar hides its taskbar again as soon as it appears), the app is started, and one watcher
//!    waits until no Store app window is left; then Explorer is ended and our desktop comes back, so the RAM is free again;
//!  - Explorer already lent by another WinRust program: the app is only started, and the owner's watcher keeps Explorer
//!    for it (a named marker says "a start is under way" for the seconds before the window shows);
//!  - Explorer is the shell anyway (the "replace Explorer" switch is off, or the first minute after sign-in): just start.
//!
//! Every start writes a few lines to `%ProgramData%\WinRust\uwp.log` (the kit's collect.cmd copies that folder), and
//! [`diag`] (`rs-shell --uwp-diag`) writes down everything that decides whether a Store app can start here.
use crate::proc;
use std::{
    ffi::c_void,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    thread::sleep,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::WindowsAndMessaging::*,
};

const FRAME: &str = "ApplicationFrameWindow";
const CORE: &str = "Windows.UI.Core.CoreWindow";
/// Held by the program whose watcher will end Explorer again. rs-shell reads it too: it must not raise our desktop or
/// end Explorer while it exists.
const LENT: &str = "Local\\WinRust-ExplorerLent";
/// Held by every program for the seconds between "start this app" and its window: the owner's watcher sees no window
/// yet and must not end Explorer under a starting app.
const STARTING: &str = "Local\\WinRust-StoreAppStarting";
const ENROLL: &str = "CredentialEnrollmentManager.exe"; // the PIN / Windows Hello dialog: hosted by the immersive shell too

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn pid_of(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, &mut p) };
    p
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 96];
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

fn title_of(h: HWND) -> String {
    let mut b = [0u16; 160];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

// ---------- the log ----------

fn log_dirs() -> Vec<PathBuf> {
    ["ProgramData", "LOCALAPPDATA"].iter().filter_map(|v| std::env::var_os(v)).map(|d| PathBuf::from(d).join("WinRust")).collect()
}

fn stamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!("{:02}-{:02} {:02}:{:02}:{:02}", t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Appends one line to `<dir>\WinRust\<file>`: ProgramData, or the user's folder when that cannot be written.
fn append(file: &str, text: &str) {
    for d in log_dirs() {
        let _ = std::fs::create_dir_all(&d);
        let path = d.join(file);
        // a tablet's log must not grow for ever: past 256 KB it starts over (the last start is what matters)
        if path.metadata().is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path)
            && f.write_all(text.as_bytes()).is_ok()
        {
            return;
        }
    }
}

/// One line in uwp.log: a handful per app start, none while idle.
pub fn log(msg: &str) {
    let exe = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default();
    append("uwp.log", &format!("[{} {exe} {}] {msg}\r\n", stamp(), std::process::id()));
}

// ---------- what a target is ----------

/// `Microsoft.WindowsStore_8wekyb3d8bbwe!App`: a package family (name, `_`, the 13-character publisher id), `!`, the app.
/// The Apps folder also lists desktop programs (`{6D809377-...}\notepad.exe`, `Chrome`): those are not Store apps.
pub fn is_store_id(id: &str) -> bool {
    let Some((family, app)) = id.split_once('!') else { return false };
    let Some((name, publisher)) = family.rsplit_once('_') else { return false };
    !name.is_empty() && !app.is_empty() && publisher.len() == 13 && publisher.chars().all(|c| c.is_ascii_alphanumeric())
}

/// The app id in `shell:AppsFolder\<id>` when it is a Store app's.
pub fn store_id(target: &str) -> Option<&str> {
    const PREFIX: &str = r"shell:appsfolder\";
    let t = target.trim();
    (t.len() > PREFIX.len() && t.is_char_boundary(PREFIX.len()) && t[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)).then(|| &t[PREFIX.len()..]).filter(|id| is_store_id(id))
}

/// `ms-photos:` -> `ms-photos`. None for a path (`C:\x` is no scheme) and for anything that is not a URI.
fn scheme(target: &str) -> Option<&str> {
    let i = target.find(':')?;
    let s = &target[..i];
    (s.len() >= 2 && s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))).then_some(s)
}

/// A prog id of a Store app: Windows names them `AppX` plus a hash.
fn store_progid(p: &str) -> bool {
    p.len() > 8 && p[..4].eq_ignore_ascii_case("appx")
}

/// True when Windows hands this address or file to a Store app: `ms-windows-store:`, `ms-photos:`, a picture whose
/// default program is Photos. Read from the registry only (the user's choice first), nothing is started or loaded.
/// `ms-settings:` is Settings (see `settings::open`); `shell:AppsFolder\<id>` is told by [`store_id`].
pub fn store_handled(target: &str) -> bool {
    let t = target.trim().trim_matches('"');
    if t.is_empty() || store_id(t).is_some() {
        return !t.is_empty();
    }
    if let Some(s) = scheme(t) {
        if s.eq_ignore_ascii_case("shell") || s.eq_ignore_ascii_case("file") {
            return false;
        }
        if let Some(p) = crate::reg::get_text(&format!(r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{s}\UserChoice"), "ProgId") {
            return store_progid(&p);
        }
        // no choice made: a protocol only a Store app registered has no command line, just the package activation handler
        let cmd = format!(r"HKCR\{s}\shell\open\command");
        return crate::reg::exists(&format!(r"HKCR\{s}"), Some("URL Protocol"))
            && crate::reg::exists(&cmd, Some("DelegateExecute"))
            && crate::reg::get_text(&cmd, "").is_none_or(|c| c.trim().is_empty());
    }
    let Some((_, ext)) = t.rsplit_once('.') else { return false };
    if ext.is_empty() || ext.len() > 16 || ext.contains(['\\', '/', ' ']) {
        return false;
    }
    crate::reg::get_text(&format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\UserChoice"), "ProgId").is_some_and(|p| store_progid(&p))
}

// ---------- the state of the shell ----------

fn shell_pid() -> Option<u32> {
    let h = unsafe { GetShellWindow() };
    (!h.is_null()).then(|| pid_of(h))
}

/// Explorer is the shell right now (its Progman is the shell window).
pub fn explorer_shell() -> bool {
    shell_pid().is_some_and(|p| proc::exe_name(p).is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe")))
}

/// The shell's own taskbar comes last (the topbar has a Shell_TrayWnd of its own, so only one that belongs to the shell
/// process counts).
pub fn explorer_tray() -> bool {
    let Some(sp) = shell_pid() else { return false };
    let cls = w("Shell_TrayWnd");
    let mut t = null_mut();
    loop {
        t = unsafe { FindWindowExW(null_mut(), t, cls.as_ptr(), null()) };
        if t.is_null() {
            return false;
        }
        if pid_of(t) == sp {
            return true;
        }
    }
}

/// The "replace Explorer" switch of the rust-explorer plugin: rs-shell ends the shell Explorer after sign-in.
fn replace_on() -> bool {
    crate::reg::get_dword(r"HKCU\Software\rs-shell", "ReplaceExplorer") == Some(1)
}

/// Our own desktop window is up (class Progman like Explorer's, title "rs-desktop").
fn own_desktop() -> bool {
    unsafe { !FindWindowW(w("Progman").as_ptr(), w("rs-desktop").as_ptr()).is_null() }
}

/// A window the user can see: visible and not cloaked by the shell (a minimized frame counts too).
pub(crate) fn seen(h: HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut cloaked = 0u32;
    unsafe { IsWindowVisible(h) != 0 && (IsIconic(h) != 0 || DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as _, 4) != 0 || cloaked == 0) }
}

/// Every top-level window of a class.
fn top_level(class: &str) -> Vec<HWND> {
    let cls = w(class);
    let (mut v, mut h) = (vec![], null_mut());
    loop {
        h = unsafe { FindWindowExW(null_mut(), h, cls.as_ptr(), null()) };
        if h.is_null() {
            return v;
        }
        v.push(h);
    }
}

/// The app windows inside a frame (a shown app's CoreWindow is a child of its frame).
fn cores_in(frame: HWND) -> Vec<HWND> {
    let cls = w(CORE);
    let (mut v, mut h) = (vec![], null_mut());
    loop {
        h = unsafe { FindWindowExW(frame, h, cls.as_ptr(), null()) };
        if h.is_null() {
            return v;
        }
        v.push(h);
    }
}

/// How many Store app frames are on screen (or minimized). Start, search and the lock screen have no frame: they do not count.
pub fn frames_showing() -> usize {
    top_level(FRAME).into_iter().filter(|&f| seen(f)).count()
}

/// Whether this app process shows a window: its CoreWindow inside a frame on screen, or (not yet inside one, or minimized)
/// a top-level CoreWindow that is on screen itself or whose owner frame is.
pub fn showing(pid: u32) -> bool {
    if top_level(FRAME).into_iter().any(|f| seen(f) && cores_in(f).into_iter().any(|c| pid_of(c) == pid)) {
        return true;
    }
    top_level(CORE).into_iter().filter(|&c| pid_of(c) == pid).any(|c| {
        let o = unsafe { GetWindow(c, GW_OWNER) };
        seen(c) || (!o.is_null() && seen(o))
    })
}

/// The frame that holds (or owns) a window of this app process.
pub(crate) fn frame_of(pid: u32) -> Option<HWND> {
    if let Some(f) = top_level(FRAME).into_iter().find(|&f| cores_in(f).into_iter().any(|c| pid_of(c) == pid)) {
        return Some(f);
    }
    top_level(CORE).into_iter().filter(|&c| pid_of(c) == pid).find_map(|c| {
        let o = unsafe { GetWindow(c, GW_OWNER) };
        (!o.is_null() && class_of(o) == FRAME).then_some(o)
    })
}

// ---------- named markers ----------

/// A named object that exists while a handle to it is open, in any WinRust program of the session.
struct Marker(HANDLE);

impl Drop for Marker {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens or creates the marker: (our handle, whether another program already held it). No handle and "held" when a
/// program with more rights (the elevated bar) made it.
fn marker(name: &str) -> (Option<Marker>, bool) {
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let h = unsafe { CreateMutexW(null(), 0, w(name).as_ptr()) };
    let e = unsafe { GetLastError() };
    if h.is_null() { (None, e == ERROR_ACCESS_DENIED) } else { (Some(Marker(h)), e == ERROR_ALREADY_EXISTS) }
}

fn marker_exists(name: &str) -> bool {
    use windows_sys::Win32::System::Threading::OpenMutexW;
    let h = unsafe { OpenMutexW(0x0010_0000 /* SYNCHRONIZE */, 0, w(name).as_ptr()) };
    if h.is_null() {
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED; // made by the elevated bar: exists, just not ours to open
    }
    unsafe { CloseHandle(h) };
    true
}

/// True while Explorer is the shell only because a Store app (or Settings) needs it. rs-shell must not raise our desktop
/// then: a desktop raised under it leaves the app cloaked, and Explorer stays for ever waiting for a window that never shows.
pub fn explorer_lent() -> bool {
    marker_exists(LENT)
}

/// A Store app is on screen or being started: rs-shell waits with ending the sign-in Explorer until this is false (an
/// app opened in the first minute after sign-in lost its window otherwise).
pub fn in_use() -> bool {
    marker_exists(LENT) || marker_exists(STARTING) || frames_showing() > 0
}

// ---------- starting an app ----------

#[repr(C)]
struct ActivationManagerVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    activate_application: unsafe extern "system" fn(*mut c_void, *const u16, *const u16, i32, *mut u32) -> i32,
}

type Guid = windows_sys::core::GUID;
const CLSID_ACTIVATION_MANAGER: Guid = Guid::from_u128(0x45BA127D_10A8_46EA_8AB7_56EA9078943C);
const IID_ACTIVATION_MANAGER: Guid = Guid::from_u128(0x2e941141_7f97_4756_ba1d_9decde894a3d);
/// The immersive shell's own COM class: only a running shell Explorer serves it, so asking for it tells whether the part
/// Store apps need is there (nothing is started when it is not: the class has no server in the registry).
const CLSID_IMMERSIVE_SHELL: Guid = Guid::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
const IID_IUNKNOWN: Guid = Guid::from_u128(0x00000000_0000_0000_C000_000000000046);
const CLSCTX_INPROC_SERVER: u32 = 1;
const CLSCTX_LOCAL_SERVER: u32 = 4;

/// COM on this thread for one call; left again when it was this call that entered it.
struct Com(bool);

impl Com {
    fn enter() -> Com {
        Com(unsafe { windows_sys::Win32::System::Com::CoInitializeEx(null(), 2 /* COINIT_APARTMENTTHREADED */) } >= 0)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// CoCreateInstance, then Release: only the HRESULT matters. Shows nothing.
fn probe_class(clsid: &Guid, ctx: u32) -> i32 {
    let _com = Com::enter();
    let mut p: *mut c_void = null_mut();
    let hr = unsafe { windows_sys::Win32::System::Com::CoCreateInstance(clsid, null_mut(), ctx, &IID_IUNKNOWN, &mut p) };
    if hr >= 0 && !p.is_null() {
        unsafe {
            let vt = *(p as *const *const ActivationManagerVtbl); // IUnknown's three slots come first in every interface
            ((*vt).release)(p);
        }
    }
    hr
}

/// Explorer owns the desktop and remains running for Store apps in native-desktop mode.
fn native_desktop() -> bool {
    crate::style::native_desktop()
}

/// Starts a Store app by its app id through Windows' activation manager: Ok(process id), or the HRESULT (of creating the
/// manager, or of the activation). Without the immersive shell this fails or starts a process whose window never shows:
/// user code calls [`store_app`], which brings the shell first.
pub fn activate(aumid: &str) -> Result<u32, i32> {
    let _com = Com::enter();
    let mut p: *mut c_void = null_mut();
    let hr = unsafe { windows_sys::Win32::System::Com::CoCreateInstance(&CLSID_ACTIVATION_MANAGER, null_mut(), CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER, &IID_ACTIVATION_MANAGER, &mut p) };
    if hr < 0 || p.is_null() {
        return Err(if hr < 0 { hr } else { 0x8000_4003u32 as i32 });
    }
    unsafe {
        // the app may come to the front although this program (a bar that never takes the focus) is not in front itself
        windows_sys::Win32::System::Com::CoAllowSetForegroundWindow(p, null());
        let vt = *(p as *const *const ActivationManagerVtbl);
        let mut pid = 0u32;
        let hr = ((*vt).activate_application)(p, w(aumid).as_ptr(), null(), 0, &mut pid);
        ((*vt).release)(p);
        if hr < 0 { Err(hr) } else { Ok(pid) }
    }
}

/// What winerror.h calls the activation errors seen with Store apps (a hint for the log's reader).
pub fn hresult_name(hr: i32) -> &'static str {
    match hr as u32 {
        0x8004_0154 => "REGDB_E_CLASSNOTREG: class not registered (no immersive shell)",
        0x8007_0005 => "E_ACCESSDENIED",
        0x8007_0002 => "file not found",
        0x8007_0490 => "element not found (no such app id)",
        0x8027_0251 => "E_ELEVATED_ACTIVATION_NOT_SUPPORTED: not for an elevated caller / the built-in Administrator",
        0x8027_0252 => "E_UAC_DISABLED: Store apps need UAC switched on",
        0x8027_0253 => "E_FULL_ADMIN_NOT_SUPPORTED: not for the built-in Administrator (Admin Approval Mode is off)",
        0x8027_0254 => "E_APPLICATION_NOT_REGISTERED: no app with this id for this user",
        0x8027_0257 => "E_APPLICATION_MANAGER_NOT_RUNNING: the immersive shell (Explorer as the shell) is missing",
        0x8027_025A => "E_APPLICATION_ACTIVATION_TIMED_OUT",
        0x8027_025B => "E_APPLICATION_ACTIVATION_EXEC_FAILURE",
        0x8027_025C => "E_APPLICATION_TEMPORARY_LICENSE_ERROR",
        0x8027_025D => "E_APPLICATION_TRIAL_LICENSE_EXPIRED",
        0x8004_0900 => "activation refused without Explorer as the shell (as seen with Settings)",
        0x8000_4005 => "E_FAIL",
        0x8001_0105 => "RPC_E_SERVERFAULT",
        0x8007_045A => "a DLL failed to start",
        _ => "",
    }
}

fn hr_text(hr: i32) -> String {
    let n = hresult_name(hr);
    if n.is_empty() { format!("0x{:08X}", hr as u32) } else { format!("0x{:08X} ({n})", hr as u32) }
}

/// `GetPackageFamilyName` of a process (asked for at run time: one code path for every Windows). None = not a packaged app.
fn family_of(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::{LibraryLoader::{GetModuleHandleW, GetProcAddress}, Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION}};
    type F = unsafe extern "system" fn(HANDLE, *mut u32, *mut u16) -> i32;
    unsafe {
        let f = GetProcAddress(GetModuleHandleW(w("kernel32.dll").as_ptr()), c"GetPackageFamilyName".as_ptr().cast())?;
        let f: F = std::mem::transmute(f);
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut b, mut n) = ([0u16; 160], 160u32);
        let rc = f(h, &mut n, b.as_mut_ptr());
        CloseHandle(h);
        (rc == 0 && n > 1).then(|| String::from_utf16_lossy(&b[..n as usize - 1]))
    }
}

/// App processes left from an Explorer that is gone: closed, or never shown, with a window nobody will uncloak any more.
/// Such a process swallows the next start of its app (Windows "switches" to it), so the app never shows. `family` = only
/// that package's; None = every framed app's. Processes that show a window are never touched.
fn kill_stale(family: Option<&str>) {
    let mut pids: Vec<u32> = match family {
        Some(f) => proc::list().into_iter().map(|p| p.0).filter(|&p| family_of(p).is_some_and(|x| x.eq_ignore_ascii_case(f))).collect(),
        // winrust-rt: any top-level CoreWindow (on 15035 a leftover Store app's has no owner) plus those in frames;
        // packaged apps only, never Windows' own (cw5n1h2txyewy) or shell parts
        None => top_level(CORE)
            .into_iter()
            .chain(top_level(FRAME).into_iter().flat_map(cores_in))
            .map(pid_of)
            .filter(|&p| family_of(p).is_some_and(|f| !f.to_ascii_lowercase().ends_with("_cw5n1h2txyewy")) && !shell_part(p))
            .collect(),
    };
    pids.sort_unstable();
    pids.dedup();
    for p in pids.into_iter().filter(|&p| p != 0 && p != std::process::id() && !showing(p)) {
        log(&format!("ending a leftover app process {p} ({}): {}", proc::exe_name(p).unwrap_or_default(), app_state(p)));
        proc::kill(p);
    }
}

/// Windows' own shell parts with app windows: never ended as a "leftover app" (Settings: `settings::kill_stale`).
fn shell_part(pid: u32) -> bool {
    const PARTS: [&str; 10] = [
        "ShellExperienceHost.exe", "SearchUI.exe", "SearchApp.exe", "StartMenuExperienceHost.exe", "LockApp.exe", "TextInputHost.exe",
        "ApplicationFrameHost.exe", "SystemSettings.exe", "explorer.exe", "sihost.exe",
    ];
    proc::exe_name(pid).is_some_and(|n| PARTS.iter().any(|s| s.eq_ignore_ascii_case(&n)))
}

fn look(h: HWND) -> String {
    let iconic = unsafe { IsIconic(h) } != 0;
    format!("visible={} cloaked={}{}", unsafe { IsWindowVisible(h) } != 0, cloak_of(h), if iconic { " minimized" } else { "" })
}

/// One uwp.log line about an app process's windows (frame, app windows, owner, cloak).
fn app_state(pid: u32) -> String {
    let mut parts = vec![];
    for f in top_level(FRAME) {
        for c in cores_in(f).into_iter().filter(|&c| pid_of(c) == pid) {
            parts.push(format!("frame {:X} {} holds {:X} {}", f as usize, look(f), c as usize, look(c)));
        }
    }
    for c in top_level(CORE).into_iter().filter(|&c| pid_of(c) == pid) {
        let o = unsafe { GetWindow(c, GW_OWNER) };
        let owner = if o.is_null() { "no owner".to_string() } else { format!("owner {:X} {} {}", o as usize, class_of(o), look(o)) };
        parts.push(format!("window {:X} {} {owner}", c as usize, look(c)));
    }
    if parts.is_empty() { "no app window".into() } else { parts.join("; ") }
}

/// IVirtualDesktopManager (documented, read only): a frame on another virtual desktop is shell-cloaked (2) too.
fn on_current_desktop(h: HWND) -> String {
    #[repr(C)]
    struct Vtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        is_on_current: unsafe extern "system" fn(*mut c_void, HWND, *mut i32) -> i32,
    }
    const CLSID: Guid = Guid::from_u128(0xAA509086_5CA9_4C25_8F95_589D3C07B48A);
    const IID: Guid = Guid::from_u128(0xA5CD92FF_29BE_454C_8D04_D82879FB3F1B);
    let _com = Com::enter();
    let mut p: *mut c_void = null_mut();
    let hr = unsafe { windows_sys::Win32::System::Com::CoCreateInstance(&CLSID, null_mut(), CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER, &IID, &mut p) };
    if hr < 0 || p.is_null() {
        return format!("? {}", hr_text(hr));
    }
    unsafe {
        let vt = *(p as *const *const Vtbl);
        let mut on = 0i32;
        let hr = ((*vt).is_on_current)(p, h, &mut on);
        ((*vt).release)(p);
        if hr < 0 { format!("? {}", hr_text(hr)) } else if on != 0 { "yes".into() } else { "NO".into() }
    }
}

fn user32_fn(name: &std::ffi::CStr) -> Option<unsafe extern "system" fn() -> isize> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    unsafe { GetProcAddress(GetModuleHandleW(w("user32.dll").as_ptr()), name.as_ptr().cast()) }
}

/// GetTaskmanWindow, asked at run time.
pub fn taskman() -> HWND {
    match user32_fn(c"GetTaskmanWindow") {
        Some(f) => unsafe { std::mem::transmute::<_, unsafe extern "system" fn() -> HWND>(f)() },
        None => null_mut(),
    }
}

/// SetTaskmanWindow (null = give the role up).
pub fn set_taskman(h: HWND) -> bool {
    match user32_fn(c"SetTaskmanWindow") {
        Some(f) => unsafe { std::mem::transmute::<_, unsafe extern "system" fn(HWND) -> i32>(f)(h) != 0 },
        None => false,
    }
}

/// Registered message to the bar: wParam 1 = Explorer is about to be lent, 0 = it was handed back.
pub const LEND_MSG: &str = "WinRust-ExplorerLend";

/// winrust-rt (kit 20, device-only hypothesis): the bar takes the task manager role when it starts without Explorer.
/// The one lend that showed apps (12-12 18:43) ran under a bar started next to Explorer (no role); every lend under a
/// bar started without Explorer left apps cloaked. The bar gives the role up before Explorer starts and takes it back
/// after the hand-back; uwp.log shows who holds it once Explorer is up.
fn tell_bar(lend: bool) {
    unsafe {
        let bar = FindWindowW(w("topbar").as_ptr(), w("topbar").as_ptr());
        if bar.is_null() {
            return;
        }
        let msg = RegisterWindowMessageW(w(LEND_MSG).as_ptr());
        let mut r = 0usize;
        let ok = SendMessageTimeoutW(bar, msg, lend as usize, 0, SMTO_ABORTIFHUNG, 1500, &mut r) != 0;
        log(&format!("bar told explorer {}: {}", if lend { "is lent" } else { "was handed back" }, if ok { "answered" } else { "no answer" }));
    }
}

/// Who holds the shell's roles: shell window, task manager window, first Shell_TrayWnd, ShellExperienceHost pids.
fn shell_roles() -> String {
    let who = |h: HWND| {
        if h.is_null() {
            return "none".to_string();
        }
        let p = pid_of(h);
        format!("{:X} {} {p}", h as usize, proc::exe_name(p).unwrap_or_default())
    };
    let tray = unsafe { FindWindowW(w("Shell_TrayWnd").as_ptr(), null()) };
    format!("shell {}; taskman {}; first tray {}; ShellExperienceHost {:?}", who(unsafe { GetShellWindow() }), who(taskman()), who(tray), proc::pids("ShellExperienceHost.exe"))
}

/// Brings the app's frame to the front: the start took seconds (Explorer had to come up), and whatever the user touched
/// meanwhile is in front now.
fn raise(frame: HWND) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::keybd_event;
    unsafe {
        if IsIconic(frame) != 0 {
            ShowWindow(frame, SW_RESTORE);
        }
        if GetForegroundWindow() == frame {
            return;
        }
        if SetForegroundWindow(frame) == 0 || GetForegroundWindow() != frame {
            keybd_event(0x12, 0, 0, 0); // an Alt tap lets SetForegroundWindow through
            keybd_event(0x12, 0, 2, 0);
            SetForegroundWindow(frame);
        }
    }
}

fn wait(n: u32, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..n {
        if done() {
            return true;
        }
        sleep(Duration::from_millis(100));
    }
    done()
}

/// What a start gave: the app's process id when Windows told it, or the reason it failed.
pub struct Started {
    pub ok: bool,
    pub pid: u32,
    pub hr: i32,
}

/// Logs what the app process shows, each time it changes, until it is on screen or `secs` passed. true = on screen.
fn track(pid: u32, secs: u32) -> bool {
    let t0 = std::time::Instant::now();
    let mut last = String::new();
    wait(secs * 10, || {
        let s = app_state(pid);
        if s != last {
            log(&format!("  +{:.1} s process {pid}: {s}", t0.elapsed().as_secs_f32()));
            last = s;
        }
        showing(pid)
    })
}

/// Ends app processes of this package that show nothing (a start that timed out or stayed cloaked) and waits until
/// they are gone.
fn end_unshown(family: &str) {
    let pids: Vec<u32> = proc::list().into_iter().map(|p| p.0).filter(|&p| p != 0 && family_of(p).is_some_and(|f| f.eq_ignore_ascii_case(family)) && !shell_part(p) && !showing(p)).collect();
    for &p in &pids {
        log(&format!("ending app process {p} before the retry: {}", app_state(p)));
        proc::kill(p);
    }
    wait(30, || proc::list().iter().all(|(p, _)| !pids.contains(p)));
}

fn package_pid(family: &str) -> u32 {
    if family.is_empty() {
        return 0;
    }
    proc::list().into_iter().rev().find_map(|(p, _)| family_of(p).filter(|f| f.eq_ignore_ascii_case(family)).map(|_| p)).unwrap_or(0)
}

/// Warmer sibling of `track`: polls every 50 ms with 2-decimal timestamps so `uwp.log` shows real activation cost.
fn track_fast(pid: u32, secs: u32) -> bool {
    let t0 = std::time::Instant::now();
    let mut last = String::new();
    loop {
        if showing(pid) {
            return true;
        }
        let s = app_state(pid);
        if s != last {
            log(&format!("  +{:.2} s process {pid}: {s}", t0.elapsed().as_secs_f32()));
            last = s;
        }
        if t0.elapsed().as_secs() >= u64::from(secs) {
            return showing(pid);
        }
        sleep(Duration::from_millis(50));
    }
}

/// Launches `shell:AppsFolder\<aumid>` through explorer.exe (fallback only in warm mode: it wakes Explorer's shell UI).
fn via_explorer_shell(aumid: &str) -> bool {
    Command::new(r"C:\Windows\explorer.exe").arg(format!(r"shell:AppsFolder\{aumid}")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

/// Warm hidden Explorer start: activate straight through IApplicationActivationManager against the already-running
/// Explorer shell. Never kills the app process, ApplicationFrameHost or Explorer on a slow start; explorer.exe is only
/// a fallback when direct activation errors or shows no window.
fn start_app_warm(aumid: &str) -> Started {
    let family = aumid.split_once('!').map_or("", |p| p.0);
    let t0 = std::time::Instant::now();
    log(&format!("warm start {aumid}: direct IApplicationActivationManager (explorer shell pid {:?})", shell_pid()));
    match activate(aumid) {
        Ok(pid) => {
            log(&format!("ActivateApplication returned Ok(pid={pid}) after {:.2} s", t0.elapsed().as_secs_f32()));
            if pid != 0 && track_fast(pid, 12) {
                log(&format!("warm {aumid}: window on screen {:.2} s after ActivateApplication", t0.elapsed().as_secs_f32()));
                return Started { ok: true, pid, hr: 0 };
            }
            if pid == 0 && family.is_empty() {
                return Started { ok: true, pid: 0, hr: 0 };
            }
            log(&format!("warm {aumid}: not seen at {:.2} s ({}); trying explorer shell:AppsFolder fallback without killing anything", t0.elapsed().as_secs_f32(), app_state(pid)));
            let via = via_explorer_shell(aumid);
            let shown = via && (if family.is_empty() { true } else { track_fast(pid, 8) });
            Started { ok: shown || pid != 0, pid, hr: if shown { 0 } else { -1 } }
        }
        Err(hr) => {
            log(&format!("warm {aumid}: ActivateApplication failed after {:.2} s: {}; trying explorer shell:AppsFolder fallback", t0.elapsed().as_secs_f32(), hr_text(hr)));
            let via = via_explorer_shell(aumid);
            let mut wpid = if family.is_empty() { 0 } else { package_pid(family) };
            let mut shown = false;
            if via {
                let wt0 = std::time::Instant::now();
                while wt0.elapsed().as_secs() < 10 {
                    if !family.is_empty() && wpid == 0 {
                        wpid = package_pid(family);
                    }
                    if (wpid != 0 && showing(wpid)) || (family.is_empty() && wt0.elapsed().as_secs() >= 1) {
                        shown = true;
                        break;
                    }
                    sleep(Duration::from_millis(50));
                }
            }
            log(&format!("warm {aumid}: fallback via_explorer={via} shown={shown} pid={wpid} at {:.2} s total", t0.elapsed().as_secs_f32()));
            Started { ok: via && (shown || wpid != 0), pid: wpid, hr: if via { 0 } else { hr } }
        }
    }
}

/// Upstream WinRust's route first: explorer.exe shell:AppsFolder\<id>, then the activation manager if it stays hidden.
/// On 15035 a cloaked process is ended before one retry; there is never a second COM timeout on the user's path.
fn start_app(aumid: &str) -> Started {
    if crate::style::warm_shell() {
        return start_app_warm(aumid);
    }
    let family = aumid.split_once('!').map_or("", |p| p.0);
    let mut retried = false;
    loop {
        if !retried {
            let via = Command::new(r"C:\Windows\explorer.exe").arg(format!(r"shell:AppsFolder\{aumid}")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok();
            if family.is_empty() {
                return Started { ok: via, pid: 0, hr: 0 };
            }
            let mut pid = 0;
            if via {
                wait(30, || {
                    pid = package_pid(family);
                    pid != 0
                });
                log(&format!("Explorer accepted the launch request for {aumid}; package process {pid}"));
                if pid != 0 && track(pid, 10) {
                    return Started { ok: true, pid, hr: 0 };
                }
            } else {
                log(&format!("could not pass launch request for {aumid} to Explorer"));
            }
        }
        match activate(aumid) {
            Ok(pid) => {
                log(&format!("activated {aumid}: process {pid}"));
                if pid == 0 || retried || track(pid, 15) {
                    return Started { ok: true, pid, hr: 0 };
                }
                let f = frame_of(pid);
                let core_desktops: Vec<_> = top_level(CORE).into_iter().filter(|&window| pid_of(window) == pid)
                    .map(on_current_desktop).collect();
                log(&format!("not on screen after 15 s: {}; frame on current desktop: {}; core on current desktop: {core_desktops:?}; frame host pids {:?}; {}", app_state(pid), f.map_or("-".into(), on_current_desktop), proc::pids("ApplicationFrameHost.exe"), shell_roles()));
                if family.is_empty() || (native_desktop() && explorer_shell()) {
                    return Started { ok: true, pid, hr: 0 };
                }
            }
            Err(hr) => {
                log(&format!("activation of {aumid} failed: {}", hr_text(hr)));
                let pid = package_pid(family);
                return Started { ok: pid != 0 && showing(pid), pid, hr };
            }
        }
        retried = true;
        end_unshown(family);
        sleep(Duration::from_secs(1));
        log(&format!("retrying {aumid}"));
    }
}

/// Waits for the started app's window (up to `secs`) and brings it to the front. `before` = the frames that were on
/// screen before the start, `pid` = the app's process when known (0 otherwise).
fn wait_shown(pid: u32, before: &[HWND], secs: u32) -> bool {
    let new_frame = || top_level(FRAME).into_iter().find(|f| seen(*f) && !before.contains(f));
    let t0 = std::time::Instant::now();
    let mut last = String::new();
    let shown = wait(secs * 10, || {
        if pid != 0 {
            let s = app_state(pid);
            if s != last {
                log(&format!("  +{:.1} s process {pid}: {s}", t0.elapsed().as_secs_f32()));
                last = s;
            }
        }
        (pid != 0 && showing(pid)) || new_frame().is_some()
    });
    if shown {
        sleep(Duration::from_millis(300));
        if let Some(f) = (pid != 0).then(|| frame_of(pid)).flatten().or_else(new_frame) {
            raise(f);
        }
    }
    shown
}

// ---------- Action Center alongside Explorer's desktop ----------

fn action_center(h: HWND) -> bool {
    if class_of(h) != CORE || !proc::exe_name(pid_of(h)).is_some_and(|n| n.eq_ignore_ascii_case("ShellExperienceHost.exe")) {
        return false;
    }
    matches!(title_of(h).to_lowercase().as_str(), "action center" | "notification center" | "центр уведомлений" | "アクション センター" | "central de ações" | "操作中心")
}

fn suppress_one(h: HWND) {
    if action_center(h) && unsafe { IsWindowVisible(h) != 0 } {
        log(&format!("hiding Windows Action Center window {:X}", h as usize));
        unsafe { ShowWindow(h, SW_HIDE) };
    }
}

fn suppress_chrome() {
    for h in top_level(CORE) {
        suppress_one(h);
    }
}

unsafe extern "system" fn service_show(_hook: *mut c_void, _event: u32, h: HWND, object: i32, child: i32, _thread: u32, _time: u32) {
    if object == OBJID_WINDOW && child == CHILDID_SELF as i32 {
        suppress_one(h);
    }
}

/// winrust-rt: with Explorer owning the real desktop, only Windows' Action Center is suppressed so WinRust's charms
/// and Action Center never overlap it. The bar already hides Explorer's taskbar.
pub fn action_center_watch() {
    #[link(name = "user32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn SetWinEventHook(event_min: u32, event_max: u32, module: *mut c_void, callback: Option<unsafe extern "system" fn(*mut c_void, u32, HWND, i32, i32, u32, u32)>, process: u32, thread: u32, flags: u32) -> *mut c_void;
    }
    log("Action Center suppression starting");
    unsafe {
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, null_mut(), Some(service_show), 0, 0, WINEVENT_OUTOFCONTEXT);
        SetTimer(null_mut(), 1, 2000, None);
    }
    suppress_chrome();
    let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        if msg.message == WM_TIMER {
            suppress_chrome();
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ---------- Warm hidden Explorer (kit 77) ----------

fn place_under(h: HWND, after: HWND) {
    if after.is_null() || h == after || unsafe { GetWindow(h, GW_HWNDPREV) } == after {
        return;
    }
    unsafe { SetWindowPos(h, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING) };
}

/// Keeps Explorer's own windows underneath WinRust's desktop without hiding the shell window itself (Explorer must
/// keep its Progman shell window and task manager role so the immersive shell and uncloaking stay healthy).
fn suppress_explorer_chrome() {
    let Some(sp) = shell_pid() else { return };
    let ours = unsafe { FindWindowW(w("Progman").as_ptr(), w("rs-desktop").as_ptr()) };
    let ours = if !ours.is_null() && pid_of(ours) != sp { ours } else { null_mut() };
    for cls in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        for t in top_level(cls).into_iter().filter(|&h| pid_of(h) == sp) {
            if unsafe { IsWindowVisible(t) } != 0 {
                unsafe { ShowWindow(t, SW_HIDE) };
            }
            place_under(t, ours);
        }
    }
    if !ours.is_null() {
        for cls in ["Progman", "WorkerW"] {
            for d in top_level(cls).into_iter().filter(|&h| pid_of(h) == sp && h != ours) {
                place_under(d, ours);
            }
        }
    }
}

unsafe extern "system" fn warm_service_show(_hook: *mut c_void, _event: u32, h: HWND, object: i32, child: i32, _thread: u32, _time: u32) {
    if object == OBJID_WINDOW && child == CHILDID_SELF as i32 {
        suppress_one(h);
        if !h.is_null() && Some(pid_of(h)) == shell_pid() {
            let cls = class_of(h);
            if cls == "Progman" || cls == "WorkerW" || cls.starts_with("Shell_TrayWnd") {
                suppress_explorer_chrome();
            }
        }
    }
}

/// Spawns the background watcher that keeps Explorer's taskbar hidden and its desktop below our `rs-desktop` and
/// suppresses Windows' Action Center (so WinRust's action center / charms never compete with it). Also makes sure a
/// shell Explorer stays alive: if it ever crashes or exits, one is started again with the user's normal token.
pub fn start_warm_chrome_watch() {
    std::thread::spawn(|| unsafe {
        #[link(name = "user32", kind = "raw-dylib")]
        unsafe extern "system" {
            fn SetWinEventHook(event_min: u32, event_max: u32, module: *mut c_void, callback: Option<unsafe extern "system" fn(*mut c_void, u32, HWND, i32, i32, u32, u32)>, process: u32, thread: u32, flags: u32) -> *mut c_void;
        }
        log("warm hidden Explorer chrome watch starting");
        suppress_explorer_chrome();
        suppress_chrome();
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, null_mut(), Some(warm_service_show), 0, 0, WINEVENT_OUTOFCONTEXT);
        SetTimer(null_mut(), 1, 1000, None);
        let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER {
                suppress_explorer_chrome();
                suppress_chrome();
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// Makes sure Explorer is the shell (its window is GetShellWindow()). Only brings it up once if missing: never ends
/// it, never ends ApplicationFrameHost. When our own desktop is covering the session while Explorer is missing, hides
/// (not kills) our Progman window for the moment so Explorer takes the shell role instead of becoming a folder host.
pub fn ensure_warm_shell() -> bool {
    if explorer_shell() {
        suppress_explorer_chrome();
        return true;
    }
    log(&format!("warm: no shell Explorer yet; starting one once ({})", shell_roles()));
    crate::settings::mark_autostart_done();
    let ours = unsafe { FindWindowW(w("Progman").as_ptr(), w("rs-desktop").as_ptr()) };
    let hid = !ours.is_null() && unsafe { IsWindowVisible(ours) } != 0;
    if hid {
        unsafe { ShowWindow(ours, SW_HIDE) };
    }
    let r = proc::start_shell_explorer();
    let up = wait(200, explorer_shell);
    if hid && !ours.is_null() {
        unsafe { ShowWindow(ours, SW_SHOWNA) };
    }
    log(&format!("warm: start_shell_explorer {:?}, shell={up}; {}", r.map(|_| ()), shell_roles()));
    suppress_explorer_chrome();
    up
}

fn warm_hosted(what: &str, start: &mut dyn FnMut() -> Started) -> Started {
    let up = ensure_warm_shell();
    let before: Vec<HWND> = top_level(FRAME).into_iter().filter(|&f| seen(f)).collect();
    log(&format!("{what}: warm hosted start (explorer shell={up})"));
    let s = start();
    let shown = s.ok && wait_shown(s.pid, &before, 15);
    log(&format!("{what}: warm hosted finished started={} process={} shown={shown}", s.ok, s.pid));
    s
}

/// Native desktop mode keeps Explorer running, so Store apps never need a shell hand-back.
/// Runs `start` with the immersive shell present, and keeps it present while a Store app shows a window. Blocks until
/// then when this call is the one that brought Explorer (call it on a thread of a long-lived program: the bar, reshell).
/// `start` returns what it started; `what` is a name for the log; `always` = also where Windows has its own host for
/// Store apps (ShellAppRuntime). Returns what `start` returned.
pub fn hosted(what: &str, always: bool, start: &mut dyn FnMut() -> Started) -> Started {
    if crate::style::warm_shell() {
        return warm_hosted(what, start);
    }
    // Windows 11 24H2 and later: rs-shell runs ShellAppRuntime.exe, which shows Store apps without Explorer. Settings
    // (`always`) still needs Explorer there.
    if !always && !explorer_shell() && !proc::pids("ShellAppRuntime.exe").is_empty() {
        return start();
    }
    if explorer_shell() && native_desktop() {
        log(&format!("{what}: using Explorer's persistent desktop shell"));
        let before: Vec<HWND> = top_level(FRAME).into_iter().filter(|&f| seen(f)).collect();
        let s = start();
        let shown = s.ok && wait_shown(s.pid, &before, 30);
        log(&format!("{what}: started={} process={} shown={shown}", s.ok, s.pid));
        return s;
    }
    let (starting, _) = marker(STARTING);
    let before: Vec<HWND> = top_level(FRAME).into_iter().filter(|&f| seen(f)).collect();
    if explorer_shell() {
        // an Explorer nobody watches although it should be gone (the program that lent it died): this call takes it over.
        // Our desktop is missing then; with it up, this is the sign-in Explorer, which rs-shell ends once no app is open.
        let (own, held) = if replace_on() && !own_desktop() && !native_desktop() { marker(LENT) } else { (None, true) };
        let adopt = own.is_some() && !held;
        log(&format!("{what}: Explorer is the shell ({})", if adopt { "left over: this start watches it" } else if marker_exists(LENT) { "lent by another program" } else { "its own" }));
        let s = start();
        let shown = s.ok && wait_shown(s.pid, &before, 30);
        log(&format!("{what}: started={} process={} shown={shown}", s.ok, s.pid));
        drop(starting);
        if adopt {
            watch(own, s.pid, shown, s.ok);
        }
        return s;
    }
    let (own, held) = marker(LENT);
    if held || own.is_none() {
        // another WinRust program is bringing Explorer up right now: wait for it instead of starting a second one
        log(&format!("{what}: Explorer is being lent by another program, waiting"));
        wait(300, || explorer_shell() && explorer_tray());
        sleep(Duration::from_secs(1));
        let s = if explorer_shell() { start() } else { Started { ok: false, pid: 0, hr: 0 } };
        let shown = s.ok && wait_shown(s.pid, &before, 30);
        log(&format!("{what}: started={} process={} shown={shown}", s.ok, s.pid));
        return s;
    }
    log(&format!("{what}: no Explorer shell, lending it"));
    let note = Note::show(crate::t!("Запуск приложения…", "Starting the app…", ja: "アプリを起動しています…", pt: "Iniciando o aplicativo…", zh: "正在启动应用…"));
    // our desktop is a window of class Progman too: with it up Explorer thinks a shell exists and starts as a plain folder host
    proc::pids("rust-explorer.exe").into_iter().filter(|&p| proc::cmdline(p).is_some_and(|c| c.contains("--desktop"))).for_each(proc::kill);
    // a frame host left from an earlier Explorer stays tied to that dead shell: the frames it hosts are cloaked for good.
    // Without a shell its windows are not on screen anyway; COM starts a fresh one for the new Explorer.
    proc::pids("ApplicationFrameHost.exe").into_iter().for_each(proc::kill);
    crate::settings::mark_autostart_done();
    log(&format!("{what}: before Explorer: {}", shell_roles()));
    tell_bar(true);
    let r = proc::start_shell_explorer();
    let up = wait(200, explorer_shell);
    // the shell window appears before the immersive shell services behind it are up
    let tray = wait(150, explorer_tray);
    sleep(Duration::from_secs(1));
    log(&format!("{what}: explorer start {:?}, shell={up} taskbar={tray}, immersive shell {}; {}", r.map(|_| ()), hr_text(probe_class(&CLSID_IMMERSIVE_SHELL, CLSCTX_LOCAL_SERVER)), shell_roles()));
    tell_bar(true); // hide Explorer's taskbar as soon as it is up, not only before the process starts
    // Explorer that never became the shell would take an address for a folder and show a file window (#328)
    let s = if up { start() } else { Started { ok: false, pid: 0, hr: 0 } };
    let shown = s.ok && wait_shown(s.pid, &before, 30);
    log(&format!("{what}: started={} process={} shown={shown}", s.ok, s.pid));
    drop(note);
    drop(starting);
    watch(own, s.pid, shown, s.ok);
    s
}

/// The owner's wait: Explorer stays while a Store app window is on screen (or minimized), a start is under way or the
/// PIN / Windows Hello dialog is open; then it is ended and our desktop comes back. Looks every 2 s, and only while
/// Explorer is lent.
fn watch(own: Option<Marker>, pid: u32, mut shown: bool, started: bool) {
    let (mut gone, mut waited) = (0, 0);
    let ended_by_us = loop {
        if !explorer_shell() {
            break false; // ended by someone else (uninstall, "close the bar", a crash): nothing to hand back
        }
        // winrust-rt: "on screen" is only a window really seen; the starting marker keeps Explorer but is no proof of it
        let on = frames_showing() > 0 || (pid != 0 && showing(pid));
        let busy = on || marker_exists(STARTING) || !proc::pids(ENROLL).is_empty();
        shown |= on;
        gone = if busy { 0 } else { gone + 1 };
        // closed for 6 s; nothing was started at all; or never on screen for another 20 s: it will not show any more
        // (Explorer must not stay for good)
        if (shown && gone >= 3) || (!busy && !started) || (!shown && waited >= 10) {
            break true;
        }
        sleep(Duration::from_secs(2));
        waited += 1;
    };
    log(&format!("explorer handed back (ended by us: {ended_by_us}, an app was on screen: {shown})"));
    if ended_by_us {
        crate::settings::kill_stale();
        proc::kill_shell_explorers();
        kill_stale(None);
        let rx = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join(r"rust-explorer\rust-explorer.exe");
        if rx.is_file() && !own_desktop() {
            let _ = Command::new(rx).arg("--desktop").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        }
        tell_bar(false);
    }
    drop(own);
}

/// Opens a Store app by its app id, from any WinRust program, whatever the shell is. Returns at once: the work (seconds
/// when Explorer has to come up first) runs on its own thread; a start that fails tells the user why.
pub fn store_app(aumid: &str) {
    let id = aumid.to_string();
    log(&format!("{id}: launch requested"));
    std::thread::spawn(move || {
        // winrust-rt: taps on an app whose start is still under way (any WinRust program) are ignored: on 12-12 three
        // overlapping starts each timed out
        let (mine, held) = marker(&format!("Local\\WinRust-Starting-{}", id.replace('\\', "_")));
        if held || mine.is_none() {
            log(&format!("{id}: a start of it is under way, this tap is ignored"));
            return;
        }
        let fresh = !explorer_shell();
        if fresh && let Some((family, _)) = id.split_once('!') {
            kill_stale(Some(family));
        }
        let mut mine = mine;
        let s = hosted(&id, false, &mut || {
            let s = start_app(&id);
            drop(mine.take()); // the start is over (shown, retried or failed): a new tap may start again
            s
        });
        if !s.ok {
            failed(s.hr);
        }
    });
}

/// Opens an address or a file that a Store app handles (see [`store_handled`]) with the immersive shell present.
/// Through explorer.exe, like every other target: the app gets the desktop user's normal token.
pub fn store_target(target: &str) {
    let t = target.to_string();
    std::thread::spawn(move || {
        hosted(&t, false, &mut || {
            let ok = explorer_shell() && Command::new(r"C:\Windows\explorer.exe").arg(&t).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok();
            Started { ok, pid: 0, hr: 0 }
        });
    });
}

/// Tells the user that the app did not start, with what Windows said and, when the account is the reason, what to change.
fn failed(hr: i32) {
    let mut text = crate::tf!(
        "Windows не удалось запустить это приложение ({}).", "Windows could not start this app ({}).",
        ja: "Windows はこのアプリを起動できませんでした ({})。", pt: "O Windows não conseguiu iniciar este aplicativo ({}).", zh: "Windows 无法启动此应用 ({})。",
        format!("0x{:08X}", hr as u32)
    );
    let tok = token();
    if matches!(hr as u32, 0x8027_0251..=0x8027_0253) || (tok.rid == 500 && crate::reg::get_dword(POLICY, "FilterAdministratorToken") != Some(1)) {
        text.push_str("\n\n");
        text.push_str(crate::t!(
            "Windows не запускает приложения Магазина для встроенной учётной записи администратора и при выключенном контроле учётных записей (UAC). Включите UAC и политику «Режим одобрения администратором для встроенной учётной записи администратора» (secpol.msc), затем выйдите из системы и войдите снова.",
            "Windows does not start Store apps for the built-in Administrator account or while User Account Control (UAC) is off. Turn UAC on and enable the policy \"Admin Approval Mode for the Built-in Administrator account\" (secpol.msc), then sign out and in again.",
            ja: "Windows は、ビルトイン Administrator アカウントの場合、またはユーザー アカウント制御 (UAC) が無効の場合、ストア アプリを起動しません。UAC を有効にし、ポリシー「ビルトイン Administrator アカウントのための管理者承認モード」(secpol.msc) を有効にしてから、サインアウトして再度サインインしてください。",
            pt: "O Windows não inicia aplicativos da Loja para a conta interna de Administrador nem com o Controle de Conta de Usuário (UAC) desligado. Ative o UAC e a política \"Modo de Aprovação de Administrador para a conta interna de Administrador\" (secpol.msc), depois saia e entre novamente.",
            zh: "对于内置管理员帐户，或在用户帐户控制 (UAC) 关闭时，Windows 不会启动应用商店应用。请打开 UAC 并启用策略“用于内置管理员帐户的管理员批准模式”(secpol.msc)，然后注销并重新登录。"
        ));
    }
    text.push_str("\n\n");
    text.push_str(crate::t!(
        "Подробности: %ProgramData%\\WinRust\\uwp.log", "Details: %ProgramData%\\WinRust\\uwp.log",
        ja: "詳細: %ProgramData%\\WinRust\\uwp.log", pt: "Detalhes: %ProgramData%\\WinRust\\uwp.log", zh: "详细信息: %ProgramData%\\WinRust\\uwp.log"
    ));
    unsafe { MessageBoxW(null_mut(), w(&text).as_ptr(), w("WinRust").as_ptr(), MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND) };
}

// ---------- the "starting" note ----------

/// A small line of text near the bottom of the screen while Explorer comes up (seconds on a tablet: a tap that shows
/// nothing looks broken). Its own thread pumps its messages; it never takes the focus and goes when dropped.
struct Note(isize);

impl Drop for Note {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { PostMessageW(self.0 as HWND, WM_CLOSE, 0, 0) };
        }
    }
}

thread_local! {
    static NOTE_TEXT: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn note_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(h, &mut ps);
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                let pal = crate::style::pal();
                let (bg, line) = (CreateSolidBrush(crate::style::card()), CreateSolidBrush(pal.line));
                FillRect(dc, &r, bg);
                FrameRect(dc, &r, line);
                let px = GetDeviceCaps(dc, LOGPIXELSY as i32) * 15 / 96;
                let font = CreateFontW(-px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w(crate::style::ui_face()).as_ptr());
                let old = SelectObject(dc, font);
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, pal.text);
                NOTE_TEXT.with_borrow(|t| DrawTextW(dc, t.as_ptr(), t.len() as i32, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX));
                SelectObject(dc, old);
                DeleteObject(font);
                DeleteObject(bg);
                DeleteObject(line);
                EndPaint(h, &ps);
                0
            }
            WM_ERASEBKGND => 1,
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

impl Note {
    fn show(text: &str) -> Note {
        use windows_sys::Win32::{Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSY, ReleaseDC}, System::LibraryLoader::GetModuleHandleW};
        let text: Vec<u16> = text.encode_utf16().collect();
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        std::thread::spawn(move || unsafe {
            let (hi, cls) = (GetModuleHandleW(null()), w("WinRustStoreAppNote"));
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(note_proc), hInstance: hi, lpszClassName: cls.as_ptr(), hCursor: LoadCursorW(null_mut(), IDC_APPSTARTING), ..std::mem::zeroed() });
            let dc = GetDC(null_mut());
            let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32).max(96);
            ReleaseDC(null_mut(), dc);
            let mut wa: RECT = std::mem::zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as _, 0);
            // wide enough for every translation at 15 px (CJK glyphs are as wide as tall); 44 logical px tall
            let (cw, ch) = ((text.len() as i32 * 16 + 48) * dpi / 96, 44 * dpi / 96);
            let (x, y) = (wa.left + (wa.right - wa.left - cw) / 2, wa.bottom - ch - 72 * dpi / 96);
            NOTE_TEXT.set(text);
            let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, cls.as_ptr(), null(), WS_POPUP, x, y, cw, ch, null_mut(), null_mut(), hi, null());
            let _ = tx.send(h as isize);
            if h.is_null() {
                return;
            }
            ShowWindow(h, SW_SHOWNOACTIVATE);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        });
        Note(rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0))
    }
}

// ---------- the diagnostic ----------

const POLICY: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";

#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertSidToStringSidW(sid: *const c_void, out: *mut *mut u16) -> i32;
}

struct Token {
    sid: String,
    /// The last number of the user's SID: 500 = the built-in Administrator.
    rid: u32,
    elevated: bool,
    /// 1 = default (no split token: UAC off, or a standard user), 2 = full (elevated), 3 = limited.
    kind: u32,
    /// 0x2000 medium, 0x3000 high, 0x4000 system.
    integrity: u32,
    admin: bool,
}

fn token() -> Token {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_QUERY, TokenElevation, TokenElevationType, TokenIntegrityLevel, TokenUser},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let mut t = Token { sid: String::new(), rid: 0, elevated: false, kind: 0, integrity: 0, admin: unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 } };
    unsafe {
        let mut h = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h) == 0 {
            return t;
        }
        let (mut v, mut n) = (0u32, 0u32);
        if GetTokenInformation(h, TokenElevation, (&mut v as *mut u32).cast(), 4, &mut n) != 0 {
            t.elevated = v != 0;
        }
        if GetTokenInformation(h, TokenElevationType, (&mut v as *mut u32).cast(), 4, &mut n) != 0 {
            t.kind = v;
        }
        // TOKEN_USER and TOKEN_MANDATORY_LABEL both start with a SID_AND_ATTRIBUTES: the pointer to the SID comes first
        let mut buf = [0usize; 64];
        let last = |sid: *mut c_void| *GetSidSubAuthority(sid, (*GetSidSubAuthorityCount(sid)).saturating_sub(1) as u32);
        if GetTokenInformation(h, TokenUser, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut n) != 0 {
            let sid = buf[0] as *mut c_void;
            t.rid = last(sid);
            let mut s: *mut u16 = null_mut();
            if ConvertSidToStringSidW(sid, &mut s) != 0 && !s.is_null() {
                let len = (0..).take_while(|&i| *s.add(i) != 0).count();
                t.sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
                LocalFree(s.cast());
            }
        }
        if GetTokenInformation(h, TokenIntegrityLevel, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut n) != 0 {
            t.integrity = last(buf[0] as *mut c_void);
        }
        CloseHandle(h);
    }
    t
}

/// 1 stopped, 2 starting, 3 stopping, 4 running...; None = no such service (or it may not be asked).
fn service_state(name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Services::*;
    unsafe {
        let m = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if m.is_null() {
            return None;
        }
        let s = OpenServiceW(m, w(name).as_ptr(), SERVICE_QUERY_STATUS);
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        let ok = !s.is_null() && QueryServiceStatus(s, &mut st) != 0;
        if !s.is_null() {
            CloseServiceHandle(s);
        }
        CloseServiceHandle(m);
        ok.then_some(st.dwCurrentState)
    }
}

fn cloak_of(h: HWND) -> String {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut c = 0u32;
    let hr = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut c as *mut u32 as _, 4) };
    if hr != 0 { format!("?{:08X}", hr as u32) } else { c.to_string() }
}

fn window_line(h: HWND, indent: &str) -> String {
    let p = pid_of(h);
    let o = unsafe { GetWindow(h, GW_OWNER) };
    format!(
        "{indent}{:08X} {} pid {p} {} visible={} iconic={} cloaked={} hung={} owner={:08X} \"{}\"",
        h as usize,
        class_of(h),
        proc::exe_name(p).unwrap_or_default(),
        unsafe { IsWindowVisible(h) } != 0,
        unsafe { IsIconic(h) } != 0,
        cloak_of(h),
        unsafe { IsHungAppWindow(h) } != 0,
        o as usize,
        title_of(h)
    )
}

/// The Store app windows there are: frames with the app windows inside, then app windows outside a frame.
fn windows_report(out: &mut dyn FnMut(&str)) {
    let frames = top_level(FRAME);
    out(&format!("frames: {} ({} on screen)", frames.len(), frames_showing()));
    for f in frames {
        out(&window_line(f, "  "));
        for c in cores_in(f) {
            out(&window_line(c, "      "));
        }
    }
    let cores = top_level(CORE);
    out(&format!("top-level app windows: {}", cores.len()));
    for c in cores {
        out(&window_line(c, "  "));
    }
}

fn shell_report(out: &mut dyn FnMut(&str)) {
    let sh = unsafe { GetShellWindow() };
    if sh.is_null() {
        out("shell window: none");
    } else {
        out(&format!("shell window:{}", window_line(sh, " ")));
    }
    out(&format!("explorer is the shell: {}   its taskbar: {}   our desktop: {}", explorer_shell(), explorer_tray(), own_desktop()));
    out(&format!("markers: lent={} starting={}", marker_exists(LENT), marker_exists(STARTING)));
    out(&format!("immersive shell class: {}", hr_text(probe_class(&CLSID_IMMERSIVE_SHELL, CLSCTX_LOCAL_SERVER))));
    out(&format!("activation manager class: {}", hr_text(probe_class(&CLSID_ACTIVATION_MANAGER, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER))));
}

fn processes_report(out: &mut dyn FnMut(&str)) {
    const NAMES: [&str; 16] = [
        "explorer.exe", "sihost.exe", "ApplicationFrameHost.exe", "ShellExperienceHost.exe", "SearchUI.exe", "RuntimeBroker.exe", "ShellAppRuntime.exe", "dwm.exe",
        "SystemSettings.exe", "WinStore.App.exe", "rs-shell.exe", "topbar.exe", "reshell.exe", "rust-explorer.exe", "rs-launcher.exe", "taskhostw.exe",
    ];
    let list = proc::list();
    for (pid, name) in &list {
        let fam = family_of(*pid);
        if !NAMES.iter().any(|n| n.eq_ignore_ascii_case(name)) && fam.is_none() {
            continue;
        }
        let cmd = if name.eq_ignore_ascii_case("explorer.exe") || name.to_ascii_lowercase().starts_with("rust-explorer") || name.to_ascii_lowercase().starts_with("rs-shell") {
            proc::cmdline(*pid).map(|c| format!(" [{c}]")).unwrap_or_default()
        } else {
            String::new()
        };
        out(&format!("  {pid:>6} {name}{cmd}{}{}", fam.map(|f| format!(" package {f}")).unwrap_or_default(), if showing(*pid) { " SHOWING" } else { "" }));
    }
}

/// Everything that decides whether a Store app can start here; changes nothing and starts nothing.
fn state_report(out: &mut dyn FnMut(&str)) {
    let cv = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let txt = |k: &str, n: &str| crate::reg::get_text(k, n).unwrap_or_else(|| "-".into());
    let dw = |k: &str, n: &str| crate::reg::get_dword(k, n).map_or("-".to_string(), |v| v.to_string());
    out(&format!("windows: {} build {} ({})", txt(cv, "ProductName"), txt(cv, "CurrentBuild"), txt(cv, "BuildLabEx")));
    let t = token();
    out(&format!(
        "token: sid {} (rid {}{}) elevated={} type={} integrity=0x{:X} admin={}",
        t.sid,
        t.rid,
        if t.rid == 500 { " = the BUILT-IN Administrator" } else { "" },
        t.elevated,
        match t.kind { 1 => "default (no split token)", 2 => "full", 3 => "limited", _ => "?" },
        t.integrity,
        t.admin
    ));
    out(&format!(
        "uac: EnableLUA={} FilterAdministratorToken={} ConsentPromptBehaviorAdmin={}",
        dw(POLICY, "EnableLUA"), dw(POLICY, "FilterAdministratorToken"), dw(POLICY, "ConsentPromptBehaviorAdmin")
    ));
    let wl = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    out(&format!(
        "winlogon shell: machine \"{}\" user \"{}\" AutoRestartShell={}   ReplaceExplorer={}",
        txt(&format!(r"HKLM\{wl}"), "Shell"), txt(&format!(r"HKCU\{wl}"), "Shell"), dw(&format!(r"HKLM\{wl}"), "AutoRestartShell"), dw(r"HKCU\Software\rs-shell", "ReplaceExplorer")
    ));
    let runtime = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join(r"System32\ShellAppRuntime.exe"));
    out(&format!("ShellAppRuntime.exe (newer Windows hosts Store apps with it, without Explorer): {}", if runtime.is_some_and(|p| p.is_file()) { "present" } else { "absent" }));
    shell_report(out);
    out("services (1 stopped, 4 running, - missing):");
    let mut line = String::from(" ");
    for s in ["AppXSvc", "StateRepository", "ClipSVC", "tiledatamodelsvc", "BrokerInfrastructure", "SystemEventsBroker", "TimeBrokerSvc", "CoreMessagingRegistrar", "UserManager", "TokenBroker", "LicenseManager", "AppReadiness", "DcomLaunch", "wlidsvc"] {
        line.push_str(&format!(" {s}={}", service_state(s).map_or("-".to_string(), |v| v.to_string())));
    }
    out(&line);
    out("processes (shell parts, WinRust, packaged apps):");
    processes_report(out);
    windows_report(out);
}

/// Watches one started app for `secs`: a line whenever what can be seen of it changes.
fn observe(pid: u32, before: &[HWND], secs: u32, out: &mut dyn FnMut(&str)) -> bool {
    let (mut last, mut ever) = (String::new(), false);
    for i in 0..secs * 2 {
        let alive = pid != 0 && proc::list().iter().any(|p| p.0 == pid);
        let new: Vec<HWND> = top_level(FRAME).into_iter().filter(|f| !before.contains(f)).collect();
        let on = (pid != 0 && showing(pid)) || new.iter().any(|&f| seen(f));
        ever |= on;
        let now = format!("process alive={alive} on screen={on} new frames={} explorer shell={}", new.len(), explorer_shell());
        if now != last {
            out(&format!("  +{:>4.1} s {now}", i as f32 / 2.0));
            for f in &new {
                out(&window_line(*f, "        "));
            }
            last = now;
        }
        sleep(Duration::from_millis(500));
    }
    ever
}

/// `rs-shell --uwp-diag [--launch [<app id>]]`: writes the report to `out` line by line.
/// Without `--launch` it only looks (safe inside collect.cmd). With it, it starts one Store app (Windows' Store unless an
/// app id is given) in each way WinRust knows and says what came of it; the last way is the real one ([`store_app`]),
/// and the report ends when that app's window is closed.
pub fn diag(args: &[String], out: &mut dyn FnMut(&str)) {
    out(&format!("=== winrust uwp diag {} {} ===", env!("CARGO_PKG_VERSION"), stamp()));
    state_report(out);
    let Some(i) = args.iter().position(|a| a == "--launch") else {
        out("(state only: nothing was started. `rs-shell --uwp-diag --launch` tries a real start.)");
        return;
    };
    let id = args.get(i + 1).cloned().unwrap_or_else(|| "Microsoft.WindowsStore_8wekyb3d8bbwe!App".into());
    out("");
    out(&format!("=== launch test: {id} (a Store app id: {}) ===", is_store_id(&id)));
    let family = id.split_once('!').map_or("", |p| p.0).to_string();
    let frames_now = || top_level(FRAME).into_iter().filter(|&f| seen(f)).collect::<Vec<_>>();
    let end_ours = |pid: u32, out: &mut dyn FnMut(&str)| {
        // only what this test started and what never reached the screen: it would swallow the next way's start
        for p in proc::list().into_iter().map(|p| p.0).filter(|&p| p != 0).filter(|&p| p == pid || (!family.is_empty() && family_of(p).is_some_and(|f| f.eq_ignore_ascii_case(&family)))) {
            if !showing(p) {
                out(&format!("  ending the app process {p} that never showed"));
                proc::kill(p);
            }
        }
    };
    if explorer_shell() {
        out("explorer is the shell already: ways 1 and 2 would only show that it works then; skipped");
    } else {
        out("--- way 1: the activation manager with the shell as it is (no Explorer)");
        end_ours(0, out);
        let before = frames_now();
        match activate(&id) {
            Ok(pid) => {
                out(&format!("  ActivateApplication: ok, process {pid}"));
                let on = observe(pid, &before, 12, out);
                out(&format!("  result: {}", if on { "ON SCREEN without Explorer" } else { "process started, window never on screen" }));
                if !on {
                    end_ours(pid, out);
                }
            }
            Err(hr) => out(&format!("  ActivateApplication: {}", hr_text(hr))),
        }
        if frames_showing() == 0 {
            out("--- way 2: explorer.exe shell:AppsFolder\\<id> (no Explorer shell)");
            let before = frames_now();
            match Command::new(r"C:\Windows\explorer.exe").arg(format!(r"shell:AppsFolder\{id}")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Ok(mut c) => {
                    let pid = c.id();
                    let code = (0..100).find_map(|_| {
                        sleep(Duration::from_millis(100));
                        c.try_wait().ok().flatten()
                    });
                    out(&format!("  explorer.exe {pid}: {}", code.map_or("still running after 10 s".to_string(), |s| format!("exit code {:?}", s.code()))));
                    let on = observe(0, &before, 10, out);
                    out(&format!("  result: {}", if on { "ON SCREEN" } else { "nothing on screen" }));
                    if code.is_none() && !explorer_shell() {
                        out("  ending that explorer.exe");
                        proc::kill(pid);
                    }
                    if !on {
                        end_ours(0, out);
                    }
                }
                Err(e) => out(&format!("  explorer.exe did not start: {e}")),
            }
        }
    }
    if frames_showing() > 0 && !explorer_shell() {
        out("a Store app is on screen without Explorer: way 3 is not needed. close the app.");
        return;
    }
    out("--- way 3: the real one (Explorer lent as the shell while the app is open)");
    let before = frames_now();
    let mark = log_dirs().into_iter().map(|d| d.join("uwp.log")).find(|p| p.is_file()).and_then(|p| p.metadata().ok().map(|m| (p, m.len())));
    let fresh = !explorer_shell();
    if fresh && !family.is_empty() {
        kill_stale(Some(&family));
    }
    let id2 = id.clone();
    let worker = std::thread::spawn(move || hosted(&id2, false, &mut || start_app(&id2)));
    let on = observe(0, &before, 45, out);
    out(&format!("  result: {}", if on { "ON SCREEN" } else { "nothing on screen after 45 s" }));
    shell_report(out);
    windows_report(out);
    if on {
        out("  now CLOSE THE APP'S WINDOW: the test goes on when it is gone (Explorer is then ended, the WinRust desktop returns)");
    }
    let mut n = 0;
    while !worker.is_finished() {
        sleep(Duration::from_secs(1));
        n += 1;
        if n % 15 == 0 {
            out(&format!("  waiting for the app to be closed ({n} s; frames on screen: {})", frames_showing()));
        }
    }
    if let Ok(s) = worker.join() {
        out(&format!("  start: ok={} process={} {}", s.ok, s.pid, if s.hr != 0 { hr_text(s.hr) } else { String::new() }));
    }
    sleep(Duration::from_secs(3));
    out("after the hand-back:");
    shell_report(out);
    processes_report(out);
    // what the launcher itself wrote meanwhile
    out("--- uwp.log of this test");
    let path = mark.as_ref().map(|m| m.0.clone()).or_else(|| log_dirs().into_iter().map(|d| d.join("uwp.log")).find(|p| p.is_file()));
    if let Some(text) = path.and_then(|p| std::fs::read(p).ok()) {
        let from = mark.map_or(0, |m| m.1 as usize).min(text.len());
        String::from_utf8_lossy(&text[from..]).lines().for_each(|l| out(&format!("  {l}")));
    }
    out("=== end ===");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_ids_are_told_from_desktop_programs() {
        assert!(is_store_id("Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
        assert!(is_store_id("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"));
        assert!(!is_store_id(r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe"));
        assert!(!is_store_id("Chrome"));
        assert!(!is_store_id("Some.App_short!App"));
        assert!(!is_store_id("Microsoft.WindowsStore_8wekyb3d8bbwe!"));
        assert_eq!(store_id(r"shell:AppsFolder\Microsoft.WindowsStore_8wekyb3d8bbwe!App"), Some("Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
        assert_eq!(store_id(r"SHELL:appsfolder\Microsoft.WindowsStore_8wekyb3d8bbwe!App"), Some("Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
        assert_eq!(store_id(r"shell:AppsFolder\Chrome"), None);
        assert_eq!(store_id("shell:AppsFolder"), None);
        assert_eq!(store_id(r"C:\Users"), None);
    }

    #[test]
    fn schemes_are_not_drive_letters() {
        assert_eq!(scheme("ms-windows-store://home"), Some("ms-windows-store"));
        assert_eq!(scheme("ms-photos:"), Some("ms-photos"));
        assert_eq!(scheme(r"C:\Users\x.jpg"), None);
        assert_eq!(scheme("notepad.exe"), None);
        assert!(!store_handled(r"C:\Windows"));
        assert!(!store_handled("shell:MyComputerFolder"));
        assert!(!store_handled(""));
        assert!(store_handled(r"shell:AppsFolder\Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
    }

    #[test]
    fn markers_live_as_long_as_a_handle() {
        let name = format!("Local\\WinRust-test-marker-{}", std::process::id());
        assert!(!marker_exists(&name));
        let (a, held) = marker(&name);
        assert!(a.is_some() && !held);
        let (b, held) = marker(&name);
        assert!(b.is_some() && held, "the second opener sees it held");
        drop(a);
        assert!(marker_exists(&name));
        drop(b);
        assert!(!marker_exists(&name));
    }

    #[test]
    fn the_class_probe_shows_nothing_and_reports() {
        // a class nobody registered: the answer is "class not registered", and nothing was started
        let none = Guid::from_u128(0x7B1E_52A4_0D3C_4E8F_9A61_3C5D_2F10_8E47);
        assert_eq!(probe_class(&none, CLSCTX_LOCAL_SERVER) as u32, 0x8004_0154);
        assert!(hr_text(0x8004_0154u32 as i32).contains("0x80040154"));
        assert!(token().integrity >= 0x1000);
    }
}
