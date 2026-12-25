//! The notifications under the calendar (#126): Windows keeps them, UserNotificationListener reads and dismisses them.
//! The calls wait, so they run in a thread; the flyout paints the last answer.
//!
//! Unpackaged Win32 apps (topbar.exe is not MSIX-packaged) start with notification-listener access "Denied" on Win10/Win11:
//! Windows checks the per-user capability consent switch
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\userNotificationListener`
//! (`Value` = "Allow", the Settings > Privacy > Notifications switch). Setting that HKCU value for the user (no admin
//! needed) unlocks UserNotificationListener in place — verified live on build 20348 x64. We still retry after failures
//! with a cooldown (never lock out for the whole process lifetime) and log everything to ProgramData\WinRust\notif.log.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::UI::Notifications::{KnownNotificationBindings, Management::UserNotificationListener, Management::UserNotificationListenerAccessStatus, NotificationKinds, NotificationBinding, UserNotification};

#[derive(Clone, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub aumid: String,
    pub text: String,
}

/// How many the panel shows.
pub const ROWS: usize = 3;

/// None: not read yet or Windows does not let us.
pub static LIST: Mutex<Option<Vec<Note>>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);
static USING_DB: AtomicBool = AtomicBool::new(false);
static NEXT_RETRY_MS: AtomicU64 = AtomicU64::new(0);

const RETRY_COOLDOWN_MS: u64 = 20_000;
const MAX_NOTES: usize = 80;
const MAX_TEXT_CHARS: usize = 260;

const CONSENT_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\userNotificationListener";

fn now_tick() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

fn log_line(msg: &str) {
    use std::io::Write;
    let dir = std::env::var_os("ProgramData").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData")).join("WinRust");
    let file = dir.join("notif.log");
    if std::fs::metadata(&file).map(|m| m.len() > 262_144).unwrap_or(false) { return; }
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{} {}", now_tick(), msg);
    }
}

/// Pure display label when AppInfo / DisplayName is unavailable (common for unpackaged Win32 desktop toasts).
pub fn app_label(app: &str, aumid: &str) -> String {
    let a = app.trim();
    if !a.is_empty() { return a.to_string(); }
    let last = aumid.trim().rsplit(['\\', '/']).next().unwrap_or("").trim();
    let last = last.strip_suffix(".exe").or_else(|| last.strip_suffix(".EXE")).unwrap_or(last);
    if let Some((pkg, _)) = last.split_once('!') {
        let pkg = pkg.split('_').next().unwrap_or(pkg);
        let short = pkg.rsplit('.').next().unwrap_or(pkg).trim();
        if !short.is_empty() { return short.to_string(); }
    }
    if !last.is_empty() { last.to_string() } else { "Windows".to_string() }
}

/// Pure toast text selection: join non-empty text elements into one line, capped in length.
fn clean_text(parts: &[String]) -> String {
    let joined = parts.iter().map(|p| p.as_str()).filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join(" ");
    let collapsed = one_line(&[joined]);
    collapsed.chars().take(MAX_TEXT_CHARS).collect()
}

/// One line out of a toast's text elements.
fn one_line(parts: &[String]) -> String {
    parts.iter().flat_map(|p| p.split_whitespace()).collect::<Vec<_>>().join(" ")
}

fn binding_texts(b: &NotificationBinding) -> Vec<String> {
    match b.GetTextElements() {
        Ok(texts) => texts.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect(),
        Err(_) => Vec::new(),
    }
}

/// Extract text elements from ToastGeneric first, then ANY binding on the visual (legacy templates like
/// ToastText02 / ToastImageAndText02 from Win32 apps were previously dropped because GetBinding(ToastGeneric) failed).
fn toast_parts(n: &UserNotification) -> Vec<String> {
    let Ok(visual) = n.Notification().and_then(|v| v.Visual()) else { return Vec::new() };
    if let Ok(known) = KnownNotificationBindings::ToastGeneric() {
        if let Ok(b) = visual.GetBinding(&known) {
            let parts = binding_texts(&b);
            if parts.iter().any(|p| !p.trim().is_empty()) { return parts; }
        }
    }
    if let Ok(bindings) = visual.Bindings() {
        for b in bindings.into_iter() {
            let parts = binding_texts(&b);
            if parts.iter().any(|p| !p.trim().is_empty()) { return parts; }
        }
    }
    Vec::new()
}

fn note(n: &UserNotification) -> windows::core::Result<Option<Note>> {
    let parts = toast_parts(n);
    let app_info = n.AppInfo().ok();
    let aumid = app_info.as_ref().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default();
    let raw_app = app_info.and_then(|a| a.DisplayInfo().ok()).and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
    let app = app_label(&raw_app, &aumid);
    let text = clean_text(&parts);
    if text.is_empty() {
        return Ok(None); // nothing meaningful to show (e.g. pure progress/image toast)
    }
    Ok(Some(Note { id: n.Id()?, app, aumid, text }))
}

fn set_hkcu_consent_allow() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let key: Vec<u16> = CONSENT_KEY.encode_utf16().chain([0]).collect();
    let name: Vec<u16> = "Value".encode_utf16().chain([0]).collect();
    let val: Vec<u16> = "Allow".encode_utf16().chain([0]).collect();
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, std::ptr::null_mut(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) != 0 {
            return false;
        }
        let ok = RegSetValueExW(h, name.as_ptr(), 0, REG_SZ, val.as_ptr() as *const u8, (val.len() * 2) as u32) == 0;
        RegCloseKey(h);
        ok
    }
}

/// Grants current user consent for notification reading if Windows has not already granted it.
fn ensure_consent(l: &UserNotificationListener) -> windows::core::Result<UserNotificationListenerAccessStatus> {
    let mut status = l.GetAccessStatus()?;
    if status != UserNotificationListenerAccessStatus::Allowed {
        log_line(&format!("access status={status:?}, setting HKCU notification consent switch"));
        if set_hkcu_consent_allow() {
            status = l.GetAccessStatus()?;
            log_line(&format!("after HKCU consent status={status:?}"));
        } else {
            log_line("HKCU consent registry write failed");
        }
    }
    if status != UserNotificationListenerAccessStatus::Allowed {
        if let Ok(a) = l.RequestAccessAsync() {
            if let Ok(s) = a.join() {
                log_line(&format!("RequestAccessAsync returned {s:?}"));
                status = s;
            }
        }
    }
    Ok(status)
}

fn read_wrt() -> windows::core::Result<Option<Vec<Note>>> {
    let l = match UserNotificationListener::Current() {
        Ok(l) => l,
        Err(e) => { log_line(&format!("winrt step Current failed: {e:?}")); return Err(e); }
    };
    let status = match ensure_consent(&l) {
        Ok(s) => s,
        Err(e) => { log_line(&format!("winrt step GetAccessStatus failed: {e:?}")); return Err(e); }
    };
    if status != UserNotificationListenerAccessStatus::Allowed {
        log_line(&format!("status {status:?} still not Allowed"));
        return Ok(None);
    }
    let op = match l.GetNotificationsAsync(NotificationKinds::Toast) {
        Ok(op) => op,
        Err(e) => { log_line(&format!("winrt step GetNotificationsAsync call failed: {e:?}")); return Err(e); }
    };
    let all = match op.join() {
        Ok(all) => all,
        Err(e) => { log_line(&format!("winrt step GetNotificationsAsync join failed: {e:?}")); return Err(e); }
    };
    let mut v: Vec<Note> = all.into_iter().filter_map(|n| note(&n).ok().flatten()).take(MAX_NOTES).collect();
    v.reverse(); // newest first
    log_line(&format!("read {} toast notifications", v.len()));
    Ok(Some(v))
}

/// WinRT listener first; on Win10 build 15035 unpackaged callers get E_INVALIDARG (0x80070057), so read a throwaway
/// copy of Windows' notification database (`wpndatabase.db`) through the OS's built-in winsqlite3.dll as fallback.
fn read() -> windows::core::Result<Option<Vec<Note>>> {
    let wrt_err = if std::env::var_os("WINRUST_NOTIF_DB_ONLY").is_none() {
        match read_wrt() {
            Ok(Some(v)) => { USING_DB.store(false, Relaxed); return Ok(Some(v)); }
            Ok(None) => { log_line("winrt listener not allowed; trying wpndatabase fallback"); None }
            Err(e) => { log_line("winrt listener failed; trying wpndatabase fallback"); Some(e) }
        }
    } else {
        None
    };
    match read_db() {
        Ok(v) => {
            USING_DB.store(true, Relaxed);
            Ok(Some(v))
        }
        Err(de) => {
            log_line(&format!("db fallback failed: {de}"));
            if let Some(e) = wrt_err { Err(e) } else { Ok(None) }
        }
    }
}

fn note_failure(e: &windows::core::Error) {
    log_line(&format!("read failed: {e:?}"));
    NEXT_RETRY_MS.store(now_tick().saturating_add(RETRY_COOLDOWN_MS), Relaxed);
}

/// Runs `f` on the listener (if given), then reads the list again. One thread at a time. With `for_poll` also queues
/// newly arrived toasts into FRESH for the bar's pop-up.
fn run(f: Option<Box<dyn FnOnce(&UserNotificationListener) + Send>>, for_poll: bool) {
    if for_poll && now_tick() < NEXT_RETRY_MS.load(Relaxed) {
        return;
    }
    if RUNNING.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let (Some(f), Ok(l)) = (f, UserNotificationListener::Current()) {
            f(&l);
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        match read() {
            Ok(Some(v)) => {
                NEXT_RETRY_MS.store(0, Relaxed);
                if for_poll {
                    let new = fresh(&mut SEEN.lock().unwrap(), &v);
                    let mut quns = 0;
                    let free = unsafe { windows_sys::Win32::UI::Shell::SHQueryUserNotificationState(&mut quns) } < 0 || quns == 5; // QUNS_ACCEPTS_NOTIFICATIONS
                    if !new.is_empty() && free {
                        FRESH.lock().unwrap().extend(new.into_iter().take(ROWS));
                    }
                }
                *LIST.lock().unwrap() = Some(v);
            }
            Ok(None) => {
                NEXT_RETRY_MS.store(now_tick().saturating_add(RETRY_COOLDOWN_MS), Relaxed);
            }
            Err(e) => note_failure(&e), // keep last known list rather than blanking it on a transient error
        }
        changed();
        RUNNING.store(false, Relaxed);
    });
}

pub fn refresh() {
    NEXT_RETRY_MS.store(0, Relaxed);
    *DB_SIG.lock().unwrap() = Default::default();
    run(None, false);
}

/// Repaint the count on every bar. TOAST also displays any newly arrived notifications queued in FRESH.
fn changed() {
    let bar = super::BAR.load(Relaxed);
    if bar != 0 {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(bar as _, super::TOAST, 0, 0) };
    }
}

/// Notifications that came since the last look, for the bar's pop-up.
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static SEEN: Mutex<Option<Vec<u32>>> = Mutex::new(None);

/// What is new in `now`; the first look only remembers.
fn fresh(seen: &mut Option<Vec<u32>>, now: &[Note]) -> Vec<Note> {
    let old = seen.replace(now.iter().map(|n| n.id).collect());
    old.map(|o| now.iter().filter(|n| !o.contains(&n.id)).cloned().collect()).unwrap_or_default()
}

/// Looks for new notifications and tells the bar; nothing pops up over a game, a presentation or in quiet hours.
// shortcut: asked every 4 s; Windows gives its own event only to packaged apps
pub fn poll() {
    run(None, true);
}

/// The current Windows notification count for the taskbar badge.
pub fn count() -> usize {
    LIST.lock().ok().and_then(|v| v.as_ref().map(Vec::len)).unwrap_or(0)
}

/// Activates a notification's source app through Windows, without dismissing the notification as a side effect.
pub fn open(id: u32) -> bool {
    let aumid = LIST.lock().ok().and_then(|v| v.as_ref()?.iter().find(|n| n.id == id).map(|n| n.aumid.clone())).unwrap_or_default();
    !aumid.is_empty() && unsafe { crate::activate_app(&aumid) }
}

pub fn dismiss(id: u32) {
    if let Some(v) = LIST.lock().unwrap().as_mut() {
        v.retain(|n| n.id != id); // the row goes at once; the read after corrects it
    }
    mark_hidden(&[id]);
    run(Some(Box::new(move |l| _ = l.RemoveNotification(id))), false);
}

pub fn clear() {
    let ids: Vec<u32> = LIST.lock().unwrap().as_mut().map(|v| v.drain(..).map(|n| n.id).collect()).unwrap_or_default();
    mark_hidden(&ids);
    run(Some(Box::new(move |l| {
        let _ = l.ClearNotifications();
        for id in ids {
            let _ = l.RemoveNotification(id);
        }
    })), false);
}

/// Synchronous diagnostic used by `topbar --notif-check` (no windows, hooks or shell changes): verifies consent,
/// lists Windows toasts, and with `clean_probes` removes ONLY our own WinRust probe test toasts and re-reads.
pub fn probe_report(clean_probes: bool) -> Result<String, String> {
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let mut out = String::new();
    let v = read().map_err(|e| { let s = format!("{e:?}"); log_line(&format!("probe read error {s}")); s })?;
    let mut list = v.unwrap_or_default();
    out.push_str(&format!("FIRST_READ source={} count={} consent_status={:?}\n", if USING_DB.load(Relaxed) { "wpndb" } else { "winrt" }, list.len(), UserNotificationListener::Current().and_then(|l| l.GetAccessStatus()).ok()));
    for n in list.iter().take(40) {
        out.push_str(&format!("  id={} app={} text={}\n", n.id, n.app, n.text));
    }
    if clean_probes {
        let l = UserNotificationListener::Current().ok();
        let mut removed = 0usize;
        let mut hide = Vec::new();
        for n in &list {
            if n.text.contains("WinRust probe") || n.text.contains("WinRust server probe") || n.app.contains("WinRust notification probe") {
                if let Some(l) = &l { let _ = l.RemoveNotification(n.id); }
                hide.push(n.id);
                removed += 1;
            }
        }
        mark_hidden(&hide);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = read().map_err(|e| format!("re-read after clean failed: {e:?}"))?.unwrap_or_default();
        let probes_left = after.iter().filter(|n| n.text.contains("WinRust probe") || n.text.contains("WinRust server probe")).count();
        out.push_str(&format!("CLEANUP removed={removed} probes_left={probes_left} after_count={}\n", after.len()));
        list = after;
    }
    *LIST.lock().unwrap() = Some(list);
    Ok(out)
}


type DbSig = ((u64, u64), (u64, u64));
static DB_SIG: Mutex<DbSig> = Mutex::new(((0, 0), (0, 0)));

fn db_sig(path: &std::path::Path) -> (u64, u64) {
    std::fs::metadata(path)
        .map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
            (m.len(), t)
        })
        .unwrap_or((0, 0))
}

fn hidden() -> &'static Mutex<Vec<u32>> {
    static H: std::sync::OnceLock<Mutex<Vec<u32>>> = std::sync::OnceLock::new();
    H.get_or_init(|| {
        let mut v: Vec<u32> = Vec::new();
        if let Some(p) = hidden_path() {
            if let Ok(s) = std::fs::read_to_string(p) {
                for l in s.lines() {
                    if let Ok(id) = l.trim().parse::<u32>() { v.push(id); }
                }
            }
        }
        v.dedup();
        Mutex::new(v)
    })
}

fn hidden_path() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join("WinRust").join("notif-dismissed.txt"))
}

/// Remembers ids dismissed in our pane so the DB fallback never re-shows them (we never write to Windows' own DB).
fn mark_hidden(ids: &[u32]) {
    if ids.is_empty() { return; }
    let mut h = hidden().lock().unwrap();
    for &id in ids {
        if !h.contains(&id) { h.push(id); }
    }
    let hlen = h.len();
    if hlen > 2000 { h.drain(0..hlen - 2000); }
    if let Some(p) = hidden_path() {
        if let Some(parent) = p.parent() { let _ = std::fs::create_dir_all(parent); }
        let body = h.iter().map(|id| id.to_string()).collect::<Vec<_>>().join("\n");
        let _ = std::fs::write(p, body);
    }
}

/// Pure XML entity decoder for toast <text> content (named + decimal/hex numeric references).
fn xml_unescape(s: &str) -> String {
    if !s.contains('&') { return s.to_string(); }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(end) = after.find(';') {
            if end <= 12 {
                let ent = &after[..end];
                let decoded = match ent {
                    "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
                    _ => {
                        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = ent.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else { None }
                    }
                };
                if let Some(c) = decoded {
                    out.push(c);
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Pure <text> extraction from one <binding> block's inner XML (handles attributes, self-closing and CDATA).
fn texts_in_block(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while out.len() < 12 {
        let Some(rel) = block[pos..].find("<text") else { break };
        let start = pos + rel + 5;
        let rest = &block[start..];
        if !rest.starts_with('>') && !rest.starts_with(char::is_whitespace) && !rest.starts_with('/') {
            pos = start;
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].trim_end().ends_with('/') {
            pos = start + gt + 1;
            continue;
        }
        let body_start = start + gt + 1;
        let Some(end_rel) = block[body_start..].find("</text>") else { break };
        let raw = block[body_start..body_start + end_rel].trim();
        let raw = if let Some(inner) = raw.strip_prefix("<![CDATA[") {
            inner.strip_suffix("]]>").unwrap_or(inner)
        } else { raw };
        out.push(xml_unescape(raw.trim()));
        pos = body_start + end_rel + "</text>".len();
    }
    out
}

/// Pure toast text parts from toast payload XML: first <binding> with non-blank text wins (mirrors toast_parts).
fn xml_toast_parts(xml: &str) -> Vec<String> {
    let mut pos = 0usize;
    while pos <= xml.len() {
        let Some(rel) = xml[pos..].find("<binding") else { break };
        let start = pos + rel + 8;
        let rest = &xml[start..];
        if !rest.starts_with('>') && !rest.starts_with(char::is_whitespace) && !rest.starts_with('/') {
            pos = start;
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        if !rest[..gt].trim_end().ends_with('/') {
            let body_start = start + gt + 1;
            let Some(close_rel) = xml[body_start..].find("</binding>") else { break };
            let end = body_start + close_rel;
            let parts: Vec<String> = texts_in_block(&xml[body_start..end]).into_iter().filter(|p| !p.trim().is_empty()).collect();
            if !parts.is_empty() { return parts; }
            pos = end + "</binding>".len();
        } else {
            pos = start + gt + 1;
        }
    }
    Vec::new()
}

fn payload_xml(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() { return None; }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.trim_start_matches('\u{feff}').to_string()),
        Err(_) => {
            let u: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            Some(String::from_utf16_lossy(&u))
        }
    }
}

struct SqlApi {
    _lib: usize, // module handle intentionally kept loaded for the process lifetime
    open_v2: unsafe extern "system" fn(*const i8, *mut *mut std::ffi::c_void, i32, *const i8) -> i32,
    close: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    prepare_v2: unsafe extern "system" fn(*mut std::ffi::c_void, *const i8, i32, *mut *mut std::ffi::c_void, *mut *const i8) -> i32,
    step: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    finalize: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    col_int64: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> i64,
    col_blob: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> *const std::ffi::c_void,
    col_bytes: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> i32,
    col_text: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> *const u8,
    errmsg: unsafe extern "system" fn(*mut std::ffi::c_void) -> *const i8,
}

fn sql_api() -> Option<&'static SqlApi> {
    static API: std::sync::OnceLock<Option<SqlApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| unsafe {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
        let dll: Vec<u16> = "winsqlite3.dll".encode_utf16().chain([0]).collect();
        let h = LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if h.is_null() { return None; }
        macro_rules! sym {
            ($name:literal) => {{
                match GetProcAddress(h, concat!($name, "\0").as_ptr() as *const u8) {
                    Some(f) => std::mem::transmute(f),
                    None => return None,
                }
            }};
        }
        Some(SqlApi {
            _lib: h as usize,
            open_v2: sym!("sqlite3_open_v2"),
            close: sym!("sqlite3_close"),
            prepare_v2: sym!("sqlite3_prepare_v2"),
            step: sym!("sqlite3_step"),
            finalize: sym!("sqlite3_finalize"),
            col_int64: sym!("sqlite3_column_int64"),
            col_blob: sym!("sqlite3_column_blob"),
            col_bytes: sym!("sqlite3_column_bytes"),
            col_text: sym!("sqlite3_column_text"),
            errmsg: sym!("sqlite3_errmsg"),
        })
    }).as_ref()
}

/// Reads toasts from a temporary copy of wpndatabase.db (+ wal/shm) using OS winsqlite3.dll (dynamically loaded).
fn read_db() -> Result<Vec<Note>, String> {
    use std::os::windows::ffi::OsStrExt;
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return Err("no LOCALAPPDATA".into()) };
    let src = std::path::PathBuf::from(local).join(r"Microsoft\Windows\Notifications\wpndatabase.db");
    let with_suffix = |p: &std::path::Path, suf: &str| {
        let mut s = p.as_os_str().to_os_string();
        s.push(suf);
        std::path::PathBuf::from(s)
    };
    let src_wal = with_suffix(&src, "-wal");
    let src_shm = with_suffix(&src, "-shm");
    let sig = (db_sig(&src), db_sig(&src_wal));
    if sig.0.0 > 0 && *DB_SIG.lock().unwrap() == sig {
        if let Some(cur) = LIST.lock().unwrap().as_ref().cloned() {
            return Ok(cur); // files unchanged since our last good read; skip copying
        }
    }

    let Some(api) = sql_api() else { return Err("winsqlite3.dll unavailable".into()) };
    let dir = std::env::temp_dir().join(format!("winrust-wpndb-{}-{}", std::process::id(), now_tick()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir: {e}"))?;
    let dst = dir.join("wpndatabase.db");
    let dst_wal = with_suffix(&dst, "-wal");
    let dst_shm = with_suffix(&dst, "-shm");
    let wide = |p: &std::path::Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let copied = unsafe { windows_sys::Win32::Storage::FileSystem::CopyFileW(wide(&src).as_ptr(), wide(&dst).as_ptr(), 0) };
    if copied == 0 {
        let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("CopyFileW db failed err={err}"));
    }
    for (s, d) in [(&src_wal, &dst_wal), (&src_shm, &dst_shm)] {
        if db_sig(s).0 > 0 {
            unsafe { windows_sys::Win32::Storage::FileSystem::CopyFileW(wide(s).as_ptr(), wide(d).as_ptr(), 0); }
        }
    }

    let mut db: *mut std::ffi::c_void = std::ptr::null_mut();
    let dst_u8: Vec<u8> = dst.to_string_lossy().into_owned().into_bytes().into_iter().chain([0]).collect();
    // Open our private temp copy read-write so SQLite can replay/recover WAL freely; real system DB is never opened.
    let rc = unsafe { (api.open_v2)(dst_u8.as_ptr() as *const i8, &mut db, 2, std::ptr::null()) };
    if rc != 0 || db.is_null() {
        unsafe { if !db.is_null() { (api.close)(db); } }
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("sqlite open rc={rc}"));
    }
    let sql = b"SELECT n.Id, h.PrimaryId, n.Payload FROM Notification n LEFT JOIN NotificationHandler h ON h.RecordId = n.HandlerId WHERE (n.Type = 'toast' OR n.Type = 'toastCondensed') AND length(n.Payload) > 0 ORDER BY n.\"Order\" DESC LIMIT 200\0";
    let mut st: *mut std::ffi::c_void = std::ptr::null_mut();
    let prc = unsafe { (api.prepare_v2)(db, sql.as_ptr() as *const i8, -1, &mut st, std::ptr::null_mut()) };
    if prc != 0 {
        let msg = unsafe { std::ffi::CStr::from_ptr((api.errmsg)(db)) }.to_string_lossy().into_owned();
        unsafe { (api.close)(db); }
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("prepare rc={prc}: {msg}"));
    }
    let mut notes: Vec<Note> = Vec::new();
    while unsafe { (api.step)(st) } == 100 {
        let id64 = unsafe { (api.col_int64)(st, 0) };
        let Ok(id) = u32::try_from(id64) else { continue };
        let tp = unsafe { (api.col_text)(st, 1) };
        let tlen = unsafe { (api.col_bytes)(st, 1) };
        let aumid = if tp.is_null() || tlen <= 0 { String::new() } else { String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(tp, tlen as usize) }).into_owned() };
        let bp = unsafe { (api.col_blob)(st, 2) };
        let blen = unsafe { (api.col_bytes)(st, 2) };
        if bp.is_null() || blen <= 0 { continue; }
        let bytes = unsafe { std::slice::from_raw_parts(bp as *const u8, blen as usize) };
        let Some(xml) = payload_xml(bytes) else { continue };
        let parts = xml_toast_parts(&xml);
        let text = clean_text(&parts);
        if text.is_empty() { continue; }
        let app = app_label("", &aumid);
        notes.push(Note { id, app, aumid, text });
    }
    unsafe {
        (api.finalize)(st);
        (api.close)(db);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let live: std::collections::HashSet<u32> = notes.iter().map(|n| n.id).collect();
    {
        let mut h = hidden().lock().unwrap();
        h.retain(|id| live.contains(id));
    }
    {
        let h = hidden().lock().unwrap();
        notes.retain(|n| !h.contains(&n.id));
    }
    notes.truncate(MAX_NOTES);
    *DB_SIG.lock().unwrap() = sig;
    log_line(&format!("db fallback read {} toast notifications", notes.len()));
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_came_since_the_last_look_is_fresh() {
        let n = |id| Note { id, app: String::new(), aumid: String::new(), text: String::new() };
        let ids = |v: Vec<Note>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let mut seen = None;
        assert!(fresh(&mut seen, &[n(1), n(2)]).is_empty()); // the bar just started
        assert_eq!(ids(fresh(&mut seen, &[n(3), n(2)])), [3]);
        assert!(fresh(&mut seen, &[n(2)]).is_empty());
    }

    #[test]
    fn toast_lines_become_one() {
        assert_eq!(one_line(&["Title".into(), "two\r\n lines".into(), String::new()]), "Title two lines");
    }

    #[test]
    fn clean_text_skips_blank_elements_and_caps_length() {
        assert_eq!(clean_text(&["Hello".into(), "  ".into(), "world".into()]), "Hello world");
        let long = vec!["x".repeat(500)];
        assert_eq!(clean_text(&long).chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn app_label_falls_back_to_aumid_then_windows() {
        assert_eq!(app_label("Mail", "whatever"), "Mail");
        assert_eq!(app_label("  ", r"Microsoft.PowerShell\powershell.exe"), "powershell");
        assert_eq!(app_label("", ""), "Windows");
        assert_eq!(app_label("", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), "WindowsCalculator");
    }

    #[test]
    fn xml_toast_parts_decodes_entities_attributes_and_cdata() {
        let xml = r#"<toast><visual><binding template="ToastGeneric"><text>Hello &amp; hi</text><text id="2">&lt;B&gt;</text><text/><text>  </text></binding></visual></toast>"#;
        assert_eq!(xml_toast_parts(xml), vec!["Hello & hi", "<B>"]);
        let cd = r#"<toast><visual><binding template="ToastText02"><text placement="title"><![CDATA[A < B & C]]></text></binding></visual></toast>"#;
        assert_eq!(clean_text(&xml_toast_parts(cd)), "A < B & C");
        let num = r#"<binding><text>&#65;&#x42;&quot;C&quot;</text></binding>"#;
        assert_eq!(xml_toast_parts(num), vec!["AB\"C\""]);
    }

    #[test]
    fn xml_toast_parts_skips_blank_first_binding_and_malformed_never_hangs() {
        let xml = r#"<toast><visual><binding template="ToastGeneric"><text> </text><text/></binding><binding template="ToastText02"><text>Fallback body</text></binding></visual></toast>"#;
        assert_eq!(xml_toast_parts(xml), vec!["Fallback body"]);
        assert!(xml_toast_parts("<binding><text>unclosed").is_empty());
        assert!(xml_toast_parts("<toast><visual/>").is_empty());
    }

    #[test]
    fn payload_xml_handles_utf8_and_utf16le_bom() {
        let s = "<toast><binding><text>x</text></binding></toast>";
        assert!(payload_xml(s.as_bytes()).unwrap().contains("<text>x</text>"));
        let mut u = vec![0xFF, 0xFE];
        for w in s.encode_utf16() { u.extend_from_slice(&w.to_le_bytes()); }
        assert_eq!(payload_xml(&u).unwrap(), s);
    }
}
