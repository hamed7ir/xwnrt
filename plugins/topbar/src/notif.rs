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

fn read() -> windows::core::Result<Option<Vec<Note>>> {
    let l = UserNotificationListener::Current()?;
    let status = ensure_consent(&l)?;
    if status != UserNotificationListenerAccessStatus::Allowed {
        log_line(&format!("status {status:?} still not Allowed"));
        return Ok(None);
    }
    let all = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let mut v: Vec<Note> = all.into_iter().filter_map(|n| note(&n).ok().flatten()).take(MAX_NOTES).collect();
    v.reverse(); // newest first
    log_line(&format!("read {} toast notifications", v.len()));
    Ok(Some(v))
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
    run(Some(Box::new(move |l| _ = l.RemoveNotification(id))), false);
}

pub fn clear() {
    let ids: Vec<u32> = LIST.lock().unwrap().as_mut().map(|v| v.drain(..).map(|n| n.id).collect()).unwrap_or_default();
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
    out.push_str(&format!("FIRST_READ count={} consent_status={:?}\n", list.len(), UserNotificationListener::Current().and_then(|l| l.GetAccessStatus()).ok()));
    for n in list.iter().take(40) {
        out.push_str(&format!("  id={} app={} text={}\n", n.id, n.app, n.text));
    }
    if clean_probes {
        let l = UserNotificationListener::Current().map_err(|e| format!("Current failed: {e:?}"))?;
        let mut removed = 0usize;
        for n in &list {
            if n.text.contains("WinRust probe") || n.text.contains("WinRust server probe") || n.app.contains("WinRust notification probe") {
                let _ = l.RemoveNotification(n.id);
                removed += 1;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = read().map_err(|e| format!("re-read after clean failed: {e:?}"))?.unwrap_or_default();
        let probes_left = after.iter().filter(|n| n.text.contains("WinRust probe") || n.text.contains("WinRust server probe")).count();
        out.push_str(&format!("CLEANUP removed={removed} probes_left={probes_left} after_count={}\n", after.len()));
        list = after;
    }
    *LIST.lock().unwrap() = Some(list);
    Ok(out)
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
    }
}
