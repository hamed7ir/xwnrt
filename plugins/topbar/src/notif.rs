//! Notifications under the calendar (#126): Windows keeps them; `UserNotificationListener` reads and dismisses them.
//! Uses incremental `(Id, CreationTime)` parsing, lock-free WinRT reads, pre-read WAL stamps, and coalesced retries.

use crate::notif_state::{
    CachedNote, PollOutcome, ReadStats, RetryState, Seen, Snapshot, cache_matches, fresh,
    mark_seen_in, one_line, prune_note_cache, record_seen, remember_listed, stamp,
};
pub(crate) use crate::notif_state::{quns_allows_toast, take_fresh_batch};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, atomic::{AtomicBool, AtomicUsize, Ordering::{Acquire, Relaxed, Release}}};
use std::time::Instant;
use windows::UI::Notifications::{
    KnownNotificationBindings, Management::UserNotificationListener,
    Management::UserNotificationListenerAccessStatus, NotificationKinds, UserNotification,
};

static POP_ALLOWED: AtomicBool = AtomicBool::new(false);
static LAST_ACCESS_OK: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_pop_allowed(allow: bool) { POP_ALLOWED.store(allow, Relaxed); }
pub(crate) fn watcher_active() -> bool {
    (POP_ALLOWED.load(Relaxed) || (crate::mac_dock() && crate::i18n::style::glass_cfg().bell))
        && !crate::quiet::on() && !super::FULLSCREEN.load(Relaxed)
}

#[derive(Clone, PartialEq)]
pub struct Note {
    pub id: u32,
    pub aumid: String,
    pub app: String,
    pub text: String,
}

pub const ROWS: usize = 3;
pub static LIST: Mutex<Option<Vec<Note>>> = Mutex::new(None);
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static LAST_SNAP: Mutex<Option<Snapshot>> = Mutex::new(None);
static RETRY: Mutex<RetryState> = Mutex::new(RetryState { dirty: false, first_event: None, busy_skips: 0, gap_skips: 0 });
static NOTE_CACHE: std::sync::LazyLock<Mutex<HashMap<u32, CachedNote>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn watcher_dirty() -> bool { RETRY.lock().unwrap_or_else(|e| e.into_inner()).dirty }

struct Busy(AtomicUsize);
struct BusyGuard(&'static AtomicUsize);
impl Busy {
    const fn new() -> Self { Self(AtomicUsize::new(0)) }
    fn try_enter(&'static self) -> Option<BusyGuard> {
        self.0.compare_exchange(0, 1, Acquire, Relaxed).ok()?;
        Some(BusyGuard(&self.0))
    }
    fn enter(&'static self) -> BusyGuard { self.0.fetch_add(1, Acquire); BusyGuard(&self.0) }
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        if self.0.fetch_sub(1, Release) == 1 && watcher_dirty() {
            crate::notif_watch::wake();
        }
    }
}
static BUSY: Busy = Busy::new();

fn parse_toast(n: &UserNotification, id: u32, ct: i64, stats: &mut ReadStats) -> Option<CachedNote> {
    let Ok(visual) = n.Notification().and_then(|x| x.Visual()) else { stats.drop_visual += 1; return None; };
    let Ok(binding) = visual.GetBinding(&KnownNotificationBindings::ToastGeneric().ok()?).or_else(|_| visual.Bindings().and_then(|b| b.GetAt(0))) else {
        stats.drop_binding += 1;
        return None;
    };
    let parts: Vec<String> = binding.GetTextElements().map(|els| els.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect()).unwrap_or_default();
    let app = n.AppInfo().and_then(|a| a.DisplayInfo()).and_then(|d| d.DisplayName()).map(|s| s.to_string()).unwrap_or_default();
    let aumid = n.AppInfo().and_then(|a| a.AppUserModelId()).map(|s| s.to_string()).unwrap_or_default();
    let text = one_line(&parts);
    if app.is_empty() && text.is_empty() { stats.drop_empty += 1; return None; }
    let (title, body) = crate::notify_ui::split_toast_parts(&parts);
    let time = crate::notify_ui::filetime_hms(ct);
    crate::notify_ui::record_toast_meta(id, title.clone(), body.clone(), time.clone());
    Some(CachedNote { creation_100ns: ct, note: Note { id, aumid, app, text }, title, body, time })
}

fn read_wrt(force_full: bool) -> (Option<Vec<Note>>, ReadStats) {
    let mut stats = ReadStats::default();
    let l = match UserNotificationListener::Current() {
        Ok(l) => l,
        Err(e) => { stats.read_err_hr = Some(e.code().0 as u32); return (None, stats); }
    };
    let ok = match l.GetAccessStatus() {
        Ok(s) => s == UserNotificationListenerAccessStatus::Allowed,
        Err(e) => { stats.read_err_hr = Some(e.code().0 as u32); return (None, stats); }
    };
    LAST_ACCESS_OK.store(ok, Relaxed);
    if !ok { return (None, stats); }
    let all = match l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.join()) {
        Ok(a) => a,
        Err(e) => { stats.read_err_hr = Some(e.code().0 as u32); return (None, stats); }
    };
    let mut live_ids = HashSet::new();
    let mut notes = Vec::new();
    let mut cache = NOTE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    for n in all {
        stats.raw += 1;
        let Ok(id) = n.Id() else { stats.drop_err += 1; continue; };
        let ct = n.CreationTime().map(|dt| dt.UniversalTime).unwrap_or(0);
        live_ids.insert(id);
        if let Some(hit) = cache.get(&id) && cache_matches(hit, ct, force_full) {
            stats.cached += 1;
            crate::notify_ui::record_toast_meta(id, hit.title.clone(), hit.body.clone(), hit.time.clone());
            notes.push(hit.note.clone());
            continue;
        }
        if let Some(entry) = parse_toast(&n, id, ct, &mut stats) {
            notes.push(entry.note.clone());
            cache.insert(id, entry);
        }
    }
    prune_note_cache(&mut cache, &live_ids);
    drop(cache);
    if let Ok(fr) = FRESH.lock() { for n in fr.iter() { live_ids.insert(n.id); } }
    crate::notify_ui::prune_toast_meta(&live_ids);
    notes.reverse();
    stats.listed = notes.len();
    (Some(notes), stats)
}

/// WinRT listener first; on Win10 build 15035 unpackaged callers get E_INVALIDARG (0x80070057), so fall back to reading
/// a private temp copy of `wpndatabase.db` via the OS's built-in `winsqlite3.dll`.
fn read(force_full: bool) -> (Option<Vec<Note>>, ReadStats) {
    let (wrt, stats) = read_wrt(force_full);
    if wrt.is_some() {
        return (wrt, stats);
    }
    match db_fallback::read_db() {
        Ok(v) => {
            let mut s = stats;
            s.read_err_hr = None;
            s.listed = v.len();
            (Some(v), s)
        }
        Err(_) => (None, stats),
    }
}

mod db_fallback {
    use super::{Note, one_line};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    fn hidden_path() -> Option<PathBuf> {
        std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join("WinRust").join("notif-dismissed.txt"))
    }

    fn hidden() -> &'static Mutex<Vec<u32>> {
        static H: std::sync::OnceLock<Mutex<Vec<u32>>> = std::sync::OnceLock::new();
        H.get_or_init(|| {
            let mut v = Vec::new();
            if let Some(p) = hidden_path() && let Ok(s) = std::fs::read_to_string(p) {
                for l in s.lines() {
                    if let Ok(id) = l.trim().parse::<u32>() { v.push(id); }
                }
            }
            v.dedup();
            Mutex::new(v)
        })
    }

    pub(super) fn mark_hidden(ids: &[u32]) {
        if ids.is_empty() { return; }
        let mut h = hidden().lock().unwrap();
        for &id in ids {
            if !h.contains(&id) { h.push(id); }
        }
        let len = h.len();
        if len > 2000 { h.drain(0..len - 2000); }
        if let Some(p) = hidden_path() {
            if let Some(parent) = p.parent() { let _ = std::fs::create_dir_all(parent); }
            let body = h.iter().map(|id| id.to_string()).collect::<Vec<_>>().join("\n");
            let _ = std::fs::write(p, body);
        }
    }

    fn xml_unescape(s: &str) -> String {
        if !s.contains('&') { return s.to_string(); }
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let after = &rest[amp + 1..];
            if let Some(end) = after.find(';').filter(|&e| e <= 12) {
                let ent = &after[..end];
                let decoded = match ent {
                    "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
                    _ => if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else { None }
                };
                if let Some(c) = decoded {
                    out.push(c);
                    rest = &after[end + 1..];
                    continue;
                }
            }
            out.push('&');
            rest = after;
        }
        out.push_str(rest);
        out
    }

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
            let raw = raw.strip_prefix("<![CDATA[").map_or(raw, |i| i.strip_suffix("]]>").unwrap_or(i));
            out.push(xml_unescape(raw.trim()));
            pos = body_start + end_rel + "</text>".len();
        }
        out
    }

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

    fn app_label(aumid: &str) -> String {
        let base = aumid.split('!').next().unwrap_or(aumid);
        let base = base.split('_').next().unwrap_or(base);
        let tail = base.rsplit(['.', '\\', '/']).next().unwrap_or(base);
        let clean = tail.trim_end_matches(".exe").trim_end_matches(".EXE").trim();
        if clean.is_empty() { aumid.to_string() } else { clean.to_string() }
    }

    struct SqlApi {
        _lib: usize,
        open_v2: unsafe extern "system" fn(*const i8, *mut *mut std::ffi::c_void, i32, *const i8) -> i32,
        close: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
        prepare_v2: unsafe extern "system" fn(*mut std::ffi::c_void, *const i8, i32, *mut *mut std::ffi::c_void, *mut *const i8) -> i32,
        step: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
        finalize: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
        col_int64: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> i64,
        col_blob: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> *const std::ffi::c_void,
        col_bytes: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> i32,
        col_text: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> *const u8,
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
                    match GetProcAddress(h, concat!($name, "\0").as_ptr()) {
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
            })
        }).as_ref()
    }

    pub(super) fn read_db() -> Result<Vec<Note>, String> {
        use std::os::windows::ffi::OsStrExt;
        let Some(local) = std::env::var_os("LOCALAPPDATA") else { return Err("no LOCALAPPDATA".into()) };
        let src = PathBuf::from(local).join(r"Microsoft\Windows\Notifications\wpndatabase.db");
        let with_suffix = |p: &Path, suf: &str| {
            let mut s = p.as_os_str().to_os_string();
            s.push(suf);
            PathBuf::from(s)
        };
        let src_wal = with_suffix(&src, "-wal");
        let src_shm = with_suffix(&src, "-shm");
        let Some(api) = sql_api() else { return Err("winsqlite3.dll unavailable".into()) };
        let tick = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        let dir = std::env::temp_dir().join(format!("winrust-wpndb-{}-{tick}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir: {e}"))?;
        let dst = dir.join("wpndatabase.db");
        let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
        let copied = unsafe { windows_sys::Win32::Storage::FileSystem::CopyFileW(wide(&src).as_ptr(), wide(&dst).as_ptr(), 0) };
        if copied == 0 {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("CopyFileW db failed".into());
        }
        for (s, d) in [(&src_wal, &with_suffix(&dst, "-wal")), (&src_shm, &with_suffix(&dst, "-shm"))] {
            if s.metadata().is_ok_and(|m| m.len() > 0) {
                unsafe { windows_sys::Win32::Storage::FileSystem::CopyFileW(wide(s).as_ptr(), wide(d).as_ptr(), 0); }
            }
        }
        let mut db: *mut std::ffi::c_void = std::ptr::null_mut();
        let dst_u8: Vec<u8> = dst.to_string_lossy().into_owned().into_bytes().into_iter().chain([0]).collect();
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
            unsafe { (api.close)(db); }
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("prepare rc={prc}"));
        }
        let hid = hidden().lock().unwrap().clone();
        let mut notes = Vec::new();
        while unsafe { (api.step)(st) } == 100 {
            let id64 = unsafe { (api.col_int64)(st, 0) };
            let Ok(id) = u32::try_from(id64) else { continue };
            if hid.contains(&id) { continue; }
            let tp = unsafe { (api.col_text)(st, 1) };
            let tlen = unsafe { (api.col_bytes)(st, 1) };
            let aumid = if tp.is_null() || tlen <= 0 { String::new() } else { String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(tp, tlen as usize) }).into_owned() };
            let bp = unsafe { (api.col_blob)(st, 2) };
            let blen = unsafe { (api.col_bytes)(st, 2) };
            if bp.is_null() || blen <= 0 { continue; }
            let bytes = unsafe { std::slice::from_raw_parts(bp as *const u8, blen as usize) };
            let Some(xml) = payload_xml(bytes) else { continue };
            let parts = xml_toast_parts(&xml);
            let text = one_line(&parts);
            if text.is_empty() { continue; }
            notes.push(Note { id, app: app_label(&aumid), aumid, text });
            if notes.len() >= 100 { break; }
        }
        unsafe {
            (api.finalize)(st);
            (api.close)(db);
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(notes)
    }
}

fn check_due(from_event: bool) -> (bool, bool, u32) {
    let last = LAST_SNAP.lock().unwrap_or_else(|e| e.into_inner());
    match last.as_ref() {
        None => (true, false, 0),
        Some(s) if from_event => {
            let age = s.at.elapsed();
            let due = s.due_for_event(age);
            let rem = crate::notif_state::EVENT_MIN_GAP.saturating_sub(age).as_millis() as u32;
            (due, age >= crate::notif_state::RECONCILE_FLOOR, rem.max(1))
        }
        Some(s) => {
            let age = s.at.elapsed();
            (s.due(stamp(), age), age >= crate::notif_state::RECONCILE_FLOOR, 0)
        }
    }
}

/// Runs `read()` outside `LAST_SNAP` and stores the pre-read `stamp()` so mid-read WAL appends are never absorbed unseen.
fn refresh_list_inner(force: bool, from_event: bool) -> Option<ReadStats> {
    let (_, floor_due, _) = check_due(from_event);
    if !force && !from_event && !check_due(false).0 { return None; }
    let files_before = stamp();
    let (next, stats) = read(force || floor_due);
    let mut list = LIST.lock().unwrap_or_else(|e| e.into_inner());
    let unchanged = if stats.read_err_hr.is_some() { true } else { *list == next };
    if stats.read_err_hr.is_none() { *list = next; } // preserve cached LIST across transient RPC errors
    drop(list);
    let mut last = LAST_SNAP.lock().unwrap_or_else(|e| e.into_inner());
    let delay = Snapshot::next_delay(last.as_ref(), unchanged);
    *last = Some(Snapshot { files: files_before, at: Instant::now(), delay });
    Some(stats)
}

fn remember_list() {
    if let Some(v) = LIST.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        remember_listed(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner()), v);
    }
}
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn run(f: Option<Box<dyn FnOnce(&UserNotificationListener) + Send>>, force: bool) {
    let Some(guard) = (if force { Some(BUSY.enter()) } else { BUSY.try_enter() }) else { return };
    crate::shared::spawn(move || {
        let _busy = guard;
        let _com = crate::notif_activate::com_guard(windows::Win32::System::Com::COINIT_MULTITHREADED);
        if let Some(f) = f && let Ok(l) = UserNotificationListener::Current() { f(&l); }
        let _ = refresh_list_inner(force, false);
        remember_list();
    });
}

pub fn refresh() { run(None, false); }
pub fn opened() { remember_list(); run(None, true); }
pub fn mark_seen(id: u32) {
    let list = LIST.lock().unwrap_or_else(|e| e.into_inner());
    mark_seen_in(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner()), list.as_deref(), id);
}

/// The effective notification state (#4136): a framed app window's BUSY/D3D report reads as accepting
/// notifications, so toasts are not suppressed for a merely maximized ChatGPT.
pub(crate) fn current_quns() -> Option<i32> {
    unsafe { crate::effective_quns() }
}

pub fn welcome() -> bool { !crate::quiet::on() && quns_allows_toast(current_quns()) }

fn poll_inner(pop: bool, from_event: bool, src: &'static str, origin: Instant) -> PollOutcome {
    let (due, _, gap_rem) = check_due(from_event);
    if !due {
        if from_event {
            let earliest = RETRY.lock().unwrap_or_else(|e| e.into_inner()).defer_gap(origin);
            return PollOutcome::Deferred { retry_in_ms: gap_rem, first: earliest };
        }
        return PollOutcome::Disabled;
    }
    let Some(guard) = BUSY.try_enter() else {
        if from_event {
            let earliest = RETRY.lock().unwrap_or_else(|e| e.into_inner()).defer_busy(origin);
            return PollOutcome::Deferred { retry_in_ms: 50, first: earliest };
        }
        return PollOutcome::Disabled;
    };
    let (retry, busy_skip, gap_skip, retry_origin) = RETRY.lock().unwrap_or_else(|e| e.into_inner()).take_started();
    let origin = retry_origin.map_or(origin, |r| r.min(origin));
    let spawned = crate::shared::spawn(move || {
        let _busy = guard;
        let _com = crate::notif_activate::com_guard(windows::Win32::System::Com::COINIT_MULTITHREADED);
        let Some(stats) = refresh_list_inner(false, from_event) else { return };
        let new = LIST.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|v| fresh(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner()), v));
        let fresh_count = new.as_ref().map_or(0, Vec::len);
        let quns_opt = current_quns();
        let quiet = crate::quiet::on();
        let allow = pop && fresh_count > 0 && !quiet && quns_allows_toast(quns_opt);
        if let Some(new) = new && allow {
            FRESH.lock().unwrap_or_else(|e| e.into_inner()).extend(take_fresh_batch(new));
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(super::BAR.load(Relaxed) as _, super::TOAST, 0, 0) };
        }
        if fresh_count > 0 || from_event || stats.drop_total() > 0 || stats.read_err_hr.is_some() {
            let tray = unsafe { super::tray::find_other("Shell_TrayWnd") };
            let tray_present = !tray.is_null();
            let tray_visible = tray_present && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(tray) != 0 };
            crate::notif_watch::write_timing_log(&crate::notif_watch::TimingMeta {
                src, delta_ms: origin.elapsed().as_millis() as u64, stats, fresh: fresh_count,
                access_ok: LAST_ACCESS_OK.load(Relaxed), tray_present, tray_visible,
                shell_explorer: super::SHELL_EXPLORER.load(Relaxed), native_toast_host: super::NATIVE_TOAST_HOST.load(Relaxed), quns: quns_opt.unwrap_or(-1),
                quiet, fullscreen: super::FULLSCREEN.load(Relaxed), pop, shown: allow, retry, busy_skip, gap_skip,
            });
        }
    });
    if spawned { PollOutcome::Started } else { PollOutcome::Disabled }
}

pub fn poll_from_watcher(first_event: Option<Instant>) -> PollOutcome {
    let pop = POP_ALLOWED.load(Relaxed);
    let mac_bell = crate::mac_dock() && crate::i18n::style::glass_cfg().bell;
    if !pop && !mac_bell { return PollOutcome::Disabled; }
    poll_inner(pop, true, "watcher", first_event.unwrap_or_else(Instant::now))
}

pub fn poll(pop: bool) {
    set_pop_allowed(pop);
    let _ = poll_inner(pop, false, "poll", Instant::now());
}

pub fn activate(id: u32) -> bool {
    crate::notif_activate::activate_sync(id)
}

pub fn dismiss(id: u32) {
    if let Some(v) = LIST.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { v.retain(|n| n.id != id); }
    db_fallback::mark_hidden(&[id]);
    record_seen(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner()), &[id]);
    run(Some(Box::new(move |l| _ = l.RemoveNotification(id))), true);
}

pub fn clear() {
    let ids: Vec<u32> = LIST.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|v| v.drain(..).map(|n| n.id).collect()).unwrap_or_default();
    db_fallback::mark_hidden(&ids);
    record_seen(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner()), &ids);
    run(Some(Box::new(move |l| {
        let _ = l.ClearNotifications();
        for id in ids { let _ = l.RemoveNotification(id); }
    })), true);
}

#[cfg(test)]
mod tests {
    use super::Busy;

    #[test]
    fn busy_tracks_ticks_forced_jobs_and_dropped_workers() {
        static B: Busy = Busy::new();
        let tick = B.try_enter().unwrap();
        assert!(B.try_enter().is_none());
        let forced = B.enter();
        drop(tick);
        assert!(B.try_enter().is_none());
        drop(forced);
        assert!(B.try_enter().is_some());
    }
}
