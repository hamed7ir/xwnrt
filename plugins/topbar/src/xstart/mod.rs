//! Our fork's Start menu family (Windows 8.1, 10, 11, 7 + live tiles + tile data) ported onto upstream 0.9.0.
//! `mod.rs` provides the small shared bridge that `fly.rs` used to provide to its Start children, so the ported files
//! keep their sibling `super::` and `crate::` structure unchanged.
#![allow(unused_imports, dead_code, unused_mut, unused_variables)]
use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::Relaxed}},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::GdiPlus::GpGraphics,
    System::SystemInformation::GetTickCount64,
    UI::WindowsAndMessaging::*,
};

pub(crate) mod host;
/// Context menu popup for ported surfaces: our menu engine when `Opt::ShellMenus` is on, native Win32 menu otherwise.
pub(crate) fn ctx_popup(owner: HWND, m: winrust_common::menu::Menu, at: winrust_common::menu::At) -> winrust_common::menu::Pick {
    if crate::opt(crate::Opt::ShellMenus) != 0 {
        let _part = winrust_common::glass::scope(winrust_common::glass::Part::Menus);
        winrust_common::menu::popup(owner, m, at)
    } else {
        winrust_common::menu::native_popup(owner, &m, at)
    }
}

pub(crate) mod start;
pub(crate) mod start10;
pub(crate) mod start11;
pub(crate) mod start7;
pub(crate) mod start81;
pub(crate) mod start81dll;
pub(crate) mod tile_motion;
pub(crate) mod start_profile;
mod custom;
pub(crate) mod gpu;
pub(crate) mod livetile;
pub(crate) mod uwptile;
pub(crate) mod start81_swatches;
pub(crate) mod winaccent;
pub(crate) mod compat;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    VolSlide,
    BrightSlide,
    Mute,
    WifiSwitch,
    Tile(u8),
    WifiMore,
    Net(usize),
    NetOff, // the connected network's Disconnect action in its menu
    Ctx(u8), // an item of the Wi-Fi panel's right-click menu
    Settings(&'static str),
    Menu(u8),
    CalPrev,
    CalNext,
    CalToday,
    Note(u32), // dismiss this notification's cross
    NoteOpen(u32), // activate this notification's source app, leaving the notification in Windows
    NoteClear,
    Power(u8),  // 0 lock, 1 sleep, 2 restart, 3 shut down
    Media(u8),  // quick settings' player: 0 previous, 1 play / pause, 2 next
    Keyboard,   // the small on-screen keyboard icon: a manual show/hide toggle
    SearchField, // the Start search text area: automatic show-only field invocation
    // winrust-rt: the Start models (start.rs)
    Item(u8, usize), // an app: list (start::LIST_*), index in it
    AllApps,         // every app, A to Z
    Desktop,         // the 8.1 desktop tile: close Start to return to the previous desktop
    Back,            // back from every app to the model's home
    PowerMenu,       // the power choices open inside the panel
    Place(u8),       // start::PLACE_*: Documents, Pictures, This PC, Settings ...
    User,            // the user's name / picture: account settings
    Model(u16),      // a model's own action (start::model_act): a letter jump, a rail button, a group ...
    Nop,             // takes a click and does nothing (the power card's padding: nothing under it opens)
    Recent(u8),      // a recently opened file (start::Data::recent)
}


pub(crate) static PINS_GEN: AtomicU64 = AtomicU64::new(1);
static PINNED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PINS_LOADED: AtomicBool = AtomicBool::new(false);
static START_HWND: AtomicIsize = AtomicIsize::new(0);
const WM_START_ICONS: u32 = WM_APP + 0x73;

thread_local! {
    static FH: Cell<HWND> = const { Cell::new(null_mut()) };
    static JUST: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) };
    static FADE_DIRTY: RefCell<Option<RECT>> = const { RefCell::new(None) };
    static FADE_CAPTURE: Cell<bool> = const { Cell::new(false) };
    static PAINT_G: Cell<(HDC, *mut GpGraphics)> = const { Cell::new((std::ptr::null_mut(), std::ptr::null_mut())) };
}

fn pin_file() -> PathBuf {
    crate::options::appdata_file("topbar-start.txt")
}

/// Expands common `%ENV%` prefixes used inside Windows 11 `start2.bin` `"desktopAppLink"` entries.
fn expand_win_env(raw: &str) -> String {
    let mut s = raw.to_string();
    for var in ["ALLUSERSPROFILE", "ProgramData", "APPDATA", "LOCALAPPDATA", "USERPROFILE", "SystemRoot", "WINDIR"] {
        let needle = format!("%{var}%");
        if s.len() >= needle.len() && s[..needle.len()].eq_ignore_ascii_case(&needle) {
            if let Some(val) = std::env::var_os(var) {
                s = format!("{}{}", val.to_string_lossy(), &s[needle.len()..]);
                break;
            }
        }
    }
    s
}

/// Extracts `"desktopAppLink"` and `"packagedAppId"` pinned items from a Windows 11 `start2.bin` / `start.bin` blob.
pub(crate) fn parse_win11_start_bin(bytes: &[u8]) -> Vec<String> {
    fn extract_json_str(hay: &[u8], after_key: usize) -> Option<(String, usize)> {
        let mut i = after_key;
        while i < hay.len() && matches!(hay[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
            i += 1;
        }
        if i >= hay.len() || hay[i] != b'"' {
            return None;
        }
        i += 1;
        let mut raw: Vec<u8> = Vec::new();
        while i < hay.len() {
            let b = hay[i];
            if b == b'"' {
                return String::from_utf8(raw).ok().map(|s| (s, i + 1));
            }
            if b == b'\\' && i + 1 < hay.len() {
                i += 1;
                match hay[i] {
                    b'\\' => raw.push(b'\\'),
                    b'"' => raw.push(b'"'),
                    b'/' => raw.push(b'/'),
                    b'u' if i + 4 < hay.len() => {
                        if let Ok(hex) = std::str::from_utf8(&hay[i + 1..i + 5])
                            && let Ok(code) = u16::from_str_radix(hex, 16)
                            && let Some(ch) = char::from_u32(code as u32)
                        {
                            let mut buf = [0u8; 4];
                            raw.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        i += 4;
                    }
                    other => raw.push(other),
                }
            } else if b >= 0x20 {
                raw.push(b);
            } else {
                return None;
            }
            i += 1;
        }
        None
    }

    let mut hits: Vec<(usize, String)> = Vec::new();
    let keys: [(&[u8], bool); 2] = [(b"\"desktopAppLink\"", false), (b"\"packagedAppId\"", true)];
    for &(key, is_aumid) in &keys {
        let mut pos = 0;
        while pos + key.len() < bytes.len() {
            if let Some(rel) = bytes[pos..].windows(key.len()).position(|w| w == key) {
                let at = pos + rel;
                if let Some((val, next)) = extract_json_str(bytes, at + key.len()) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        let resolved = if is_aumid {
                            format!(r"shell:AppsFolder\{trimmed}")
                        } else {
                            expand_win_env(trimmed)
                        };
                        hits.push((at, resolved));
                    }
                    pos = next;
                } else {
                    pos = at + key.len();
                }
            } else {
                break;
            }
        }
    }
    hits.sort_by_key(|(off, _)| *off);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, item) in hits {
        if seen.insert(item.to_ascii_lowercase()) {
            out.push(item);
        }
    }
    if !out.is_empty() {
        return out;
    }

    // Windows 11 22H2–24H2 `start2.bin` on disk is a binary container storing pinned `.lnk` paths
    // and UWP AUMIDs as UTF-16LE strings (not JSON). Scan UTF-16LE printable runs for valid pins.
    let mut u16_runs: Vec<(usize, String)> = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let mut units: Vec<u16> = Vec::new();
        let start = i;
        while i + 1 < bytes.len() {
            let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
            if (0x20..=0x7E).contains(&u) || (0x00A0..=0xD7FF).contains(&u) || (0xE000..=0xFFFD).contains(&u) {
                units.push(u);
                i += 2;
            } else {
                break;
            }
        }
        if units.len() >= 8 {
            if let Ok(s) = String::from_utf16(&units) {
                let s = s.trim();
                let low = s.to_ascii_lowercase();
                if low.ends_with(".lnk") && (low.contains('\\') || low.starts_with('%')) {
                    let expanded = expand_win_env(s);
                    u16_runs.push((start, expanded));
                } else if let Some((pkg, app_id)) = s.split_once('!')
                    && pkg.contains('_')
                    && !pkg.contains('\\')
                    && !pkg.contains('/')
                    && !pkg.contains(' ')
                    && !app_id.is_empty()
                    && !app_id.contains(' ')
                    && !app_id.contains('\\')
                {
                    u16_runs.push((start, format!(r"shell:AppsFolder\{s}")));
                }
            }
        }
        i += 2;
    }
    for (_, item) in u16_runs {
        if seen.insert(item.to_ascii_lowercase()) {
            out.push(item);
        }
    }
    out
}

/// Parses Windows 10 `LayoutModification.xml` / `DefaultLayouts.xml` for pinned tiles (`DesktopApplicationLinkPath`
/// and `AppUserModelID` attributes), expanding `%ALLUSERSPROFILE%` / `%APPDATA%` / `%PROGRAMDATA%`.
fn parse_win10_layout_xml(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |item: String| {
        if !item.is_empty() && seen.insert(item.to_ascii_lowercase()) {
            out.push(item);
        }
    };
    let expand = |raw: &str| -> String {
        let mut s = raw.to_string();
        for (tok, var) in [("%ALLUSERSPROFILE%", "ProgramData"), ("%PROGRAMDATA%", "ProgramData"), ("%APPDATA%", "APPDATA"), ("%LOCALAPPDATA%", "LOCALAPPDATA"), ("%SYSTEMROOT%", "SystemRoot")] {
            if let Some(val) = std::env::var_os(var) {
                let v = val.to_string_lossy();
                let low = s.to_ascii_lowercase();
                if let Some(pos) = low.find(&tok.to_ascii_lowercase()) {
                    s.replace_range(pos..pos + tok.len(), &v);
                }
            }
        }
        s
    };
    for (attr, is_aumid) in [("DesktopApplicationLinkPath=\"", false), ("AppUserModelID=\"", true)] {
        let mut rest = xml;
        while let Some(pos) = rest.find(attr) {
            rest = &rest[pos + attr.len()..];
            let Some(end) = rest.find('"') else { break };
            let val = rest[..end].trim();
            if !val.is_empty() {
                if is_aumid {
                    push(format!(r"shell:AppsFolder\{val}"));
                } else {
                    push(expand(val));
                }
            }
            rest = &rest[end + 1..];
        }
    }
    out
}

/// Seeds initial Start pins on a fresh install: Desktop tile first (for 8.1), followed by the user's
/// Windows Start pinned apps (from Win11 `start2.bin` / `start.bin` or Win10 `LayoutModification.xml` /
/// `DefaultLayouts.xml`), with a starter fallback if none were found.
fn seed_pins_from_windows() -> Vec<String> {
    let mut out: Vec<String> = vec![start::DESKTOP_PIN_PATH.to_string()];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    seen.insert(start::DESKTOP_PIN_PATH.to_ascii_lowercase());

    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(&local).join(r"Packages\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\LocalState");
        for fname in ["start2.bin", "start.bin"] {
            if let Ok(bytes) = std::fs::read(base.join(fname)) {
                for item in parse_win11_start_bin(&bytes) {
                    let keep = item.starts_with("shell:AppsFolder\\") || std::path::Path::new(&item).exists();
                    if keep && seen.insert(item.to_ascii_lowercase()) {
                        out.push(item);
                        if out.len() >= 25 {
                            break;
                        }
                    }
                }
                if out.len() > 1 {
                    break;
                }
            }
        }
        // Windows 10 (including Build 15035): read Start layout XML when Win11 start2.bin is absent.
        if out.len() <= 1 {
            let shell_dir = PathBuf::from(&local).join(r"Microsoft\Windows\Shell");
            for fname in ["LayoutModification.xml", "DefaultLayouts.xml"] {
                if let Ok(xml) = std::fs::read_to_string(shell_dir.join(fname)) {
                    for item in parse_win10_layout_xml(&xml) {
                        let keep = item.starts_with("shell:AppsFolder\\") || std::path::Path::new(&item).exists();
                        if keep && seen.insert(item.to_ascii_lowercase()) {
                            out.push(item);
                            if out.len() >= 25 {
                                break;
                            }
                        }
                    }
                    if out.len() > 1 {
                        break;
                    }
                }
            }
        }
    }

    // Fallback when Windows Start has no readable start2.bin (e.g. fresh OS or Server): pick a few real Start shortcuts.
    if out.len() <= 1 {
        let mut roots = Vec::new();
        if let Some(pd) = std::env::var_os("ProgramData") {
            roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Some(ad) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        let wanted = ["winrust settings", "winrust explorer", "file explorer", "microsoft edge", "chrome", "firefox", "notepad", "calculator", "terminal", "powershell", "paint"];
        let mut found: Vec<(usize, String)> = Vec::new();
        for root in roots {
            let mut stack = vec![(root, 0usize)];
            while let Some((dir, depth)) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for entry in rd.flatten() {
                    let path = entry.path();
                    let Ok(ft) = entry.file_type() else { continue };
                    if ft.is_dir() {
                        if depth < 3 { stack.push((path, depth + 1)); }
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if !name.ends_with(".lnk") { continue; }
                    if let Some(rank) = wanted.iter().position(|w| name.contains(w)) {
                        found.push((rank, path.to_string_lossy().into_owned()));
                    }
                }
            }
        }
        found.sort_by_key(|(r, _)| *r);
        for (_, p) in found {
            if seen.insert(p.to_ascii_lowercase()) {
                out.push(p);
                if out.len() >= 12 { break; }
            }
        }
    }
    out
}

pub(crate) fn init_pins() {
    if PINS_LOADED.swap(true, Relaxed) {
        return;
    }
    let path = pin_file();
    match std::fs::read_to_string(&path) {
        Ok(s) => {
            let list: Vec<String> = s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            if let Ok(mut p) = PINNED.lock() {
                *p = list;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Fresh install (topbar-start.txt does not exist yet): import Windows Start pins + 8.1 Desktop tile once.
            let seeded = seed_pins_from_windows();
            let body = seeded.join("\n");
            let _ = std::fs::write(&path, &body);
            if let Ok(mut p) = PINNED.lock() {
                *p = seeded;
            }
        }
        Err(_) => {}
    }
}

pub(crate) fn set_start_hwnd(h: HWND) {
    START_HWND.store(h as isize, Relaxed);
}
pub(crate) fn start_hwnd() -> HWND {
    START_HWND.load(Relaxed) as HWND
}

fn start_desktop_hwnd() -> HWND {
    start_hwnd()
}
pub(crate) fn invalidate_starts() {
    unsafe {
        let sd = start_hwnd();
        if !sd.is_null() {
            InvalidateRect(sd, null(), 0);
        }
        let fh = FH.with(|c| c.get());
        if !fh.is_null() {
            InvalidateRect(fh, null(), 0);
        }
    }
}

pub(crate) fn paint_begin_g(dc: HDC, g: *mut GpGraphics) {
    PAINT_G.with(|c| c.set((dc, g)));
}
pub(crate) fn paint_end_g() {
    PAINT_G.with(|c| c.set((std::ptr::null_mut(), std::ptr::null_mut())));
}

pub(crate) unsafe fn paint_g_for(dc: HDC) -> *mut GpGraphics {
    PAINT_G.with(|c| {
        let (gdc, g) = c.get();
        if gdc == dc { g } else { std::ptr::null_mut() }
    })
}

pub(crate) fn hv_idle() -> bool {
    crate::bar_state::HV.with_borrow(|m| m.values().all(|e| e.0 == 0.0))
}

pub(crate) fn begin_fade_capture() {
    FADE_DIRTY.with_borrow_mut(|d| *d = None);
    FADE_CAPTURE.set(true);
}

pub(crate) fn end_fade_capture() -> Option<RECT> {
    FADE_CAPTURE.set(false);
    FADE_DIRTY.with_borrow_mut(|d| d.take()).filter(|r| r.right > r.left && r.bottom > r.top)
}

/// Eased 0..1 hover value of one element: glides toward `on` (1) / off (0) instead of jumping. Sets BUSY while it moves,
/// the painter then schedules another frame. Settled unhovered keys are not kept in the map, so scrolling screens with
/// position-keyed tiles never grow `HV` without bound.
pub(crate) unsafe fn hv_tracked(key: i32, on: bool, r: RECT) -> f32 {
    note_fade_rc(r);
    unsafe { crate::anim::hv(key, on) }
}

fn note_fade_rc(r: RECT) {
    if !FADE_CAPTURE.get() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    FADE_DIRTY.with_borrow_mut(|d| {
        *d = Some(match *d {
            Some(u) => RECT { left: u.left.min(r.left), top: u.top.min(r.top), right: u.right.max(r.right), bottom: u.bottom.max(r.bottom) },
            None => r,
        });
    });
}

/// (display name, app id) of everything in the shell's Apps folder (what the Windows Start menu lists).
pub(crate) fn apps_folder() -> Vec<(String, String)> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING},
    };
    let mut out = vec![];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // this runs on its own thread
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut items = [None];
            let mut got = 0u32;
            if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = items[0].take() else { break };
            let name = |k: SIGDN| {
                it.GetDisplayName(k).ok().map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
            };
            if let (Some(n), Some(id)) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_PARENTRELATIVEPARSING)) {
                out.push((n, id));
            }
        }
    }
    out
}

/// Index of a pinned path, or None.
pub(crate) fn pin_index(path: &str) -> Option<usize> {
    PINNED.lock().unwrap().iter().position(|p| p.eq_ignore_ascii_case(path))
}

/// winrust-rt: the pinned apps in pin order.
pub(crate) fn pins() -> Vec<String> {
    PINNED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// winrust-rt: pinned app `k` takes place `j` (a tile moved in Start); kept in memory until `pins_save`.
pub(crate) fn pins_move(k: usize, j: usize) {
    let mut p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if k != j && k < p.len() && j < p.len() {
        let x = p.remove(k);
        p.insert(j, x);
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

/// Reorders / retains `PINNED` by original indices `order` (each kept index appears once, in the order given).
pub(crate) fn pins_apply_order(order: &[usize]) {
    let mut p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if order.iter().any(|&i| i >= p.len()) {
        return;
    }
    let old = p.clone();
    let next: Vec<String> = order.iter().map(|&i| old[i].clone()).collect();
    if *p != next {
        *p = next;
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

pub(crate) fn pins_save() {
    let p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::write(pin_file(), p.join("\n"));
}

/// Adds the app to the Start panel unless it is already there (a drop on the Start button). true = it was added.
pub(crate) fn start_pin(path: &str) -> bool {
    if start_pinned(path) {
        return false;
    }
    start_toggle(path);
    JUST.set((path.to_string(), unsafe { now_ms() }));
    true
}

/// Adds the app at the given position in the Start pin order if it is not pinned yet.
pub(crate) fn start_pin_at(path: &str, at: usize) {
    let mut p = PINNED.lock().unwrap();
    if p.iter().any(|x| x.eq_ignore_ascii_case(path)) {
        return;
    }
    let at = at.min(p.len());
    p.insert(at, path.to_string());
    PINS_GEN.fetch_add(1, Relaxed);
    let _ = std::fs::write(pin_file(), p.join("\n"));
}

pub(crate) fn start_pinned(path: &str) -> bool {
    PINNED.lock().unwrap().iter().any(|p| p.eq_ignore_ascii_case(path))
}

/// Adds the app to the Start panel, or removes it when it is already there.
pub(crate) fn start_toggle(path: &str) {
    let added = {
        let mut p = PINNED.lock().unwrap();
        let added = match p.iter().position(|x| x.eq_ignore_ascii_case(path)) {
            Some(i) => {
                p.remove(i);
                false
            }
            None => {
                p.push(path.to_string());
                true
            }
        };
        PINS_GEN.fetch_add(1, Relaxed);
        added
    };
    // Never call back into start:: while holding the PINNED mutex (new_pin_added reads the pin list and moves the pin).
    if added {
        start::new_pin_added();
    }
    pins_save();
}

// Extra fly/main ambient items needed by our Start modules.

use std::sync::atomic::{AtomicU32, AtomicUsize};

pub(crate) static APPS_GEN: AtomicU32 = AtomicU32::new(0);
pub(crate) static APPS_BASE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static SELALL: Cell<bool> = const { Cell::new(false) };
    static OVER: Cell<Option<Act>> = const { Cell::new(None) };
    static CONFIRM: Cell<i32> = const { Cell::new(-1) };
}
static APPS: Mutex<Vec<(String, Vec<u16>)>> = Mutex::new(Vec::new());

const EN_KEYS: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
const RU_KEYS: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";

fn wstr(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

/// The same keys typed in the other layout: "сркщьу" -> "chrome", "ntktuhfv" -> "телеграм".
fn flip_layout(q: &str) -> String {
    let (en, ru): (Vec<char>, Vec<char>) = (EN_KEYS.chars().collect(), RU_KEYS.chars().collect());
    q.chars().map(|c| en.iter().position(|&x| x == c).map(|i| ru[i]).or_else(|| ru.iter().position(|&x| x == c).map(|i| en[i])).unwrap_or(c)).collect()
}

/// How well an app name matches the query (both lower-case): 0 the name starts with it, 1 a word does, 2 the word
/// initials do ("vsc" = Visual Studio Code), 3 it is somewhere inside; None = no match.
fn score(name: &str, q: &str) -> Option<u8> {
    if q.is_empty() {
        return None;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if name.starts_with(q) {
        Some(0)
    } else if words.iter().any(|w| w.starts_with(q)) {
        Some(1)
    } else if q.chars().count() >= 2 && initials.starts_with(q) {
        Some(2)
    } else if name.contains(q) {
        Some(3)
    } else {
        None
    }
}

pub(crate) unsafe fn surface(dc: HDC, rc: RECT, base: u32, rad: i32) {
    use winrust_common::style::{mix, pal, style};
    unsafe {
        let light = style().light();
        let sc1 = crate::sc(1);
        let sc2 = crate::sc(2);
        if light {
            crate::fill(dc, RECT { top: rc.top + sc1, bottom: rc.bottom + sc2, ..rc }, mix(pal().bg, pal().dim, 0.16), rad);
        }
        crate::fill(dc, rc, if light { mix(pal().bg, pal().line, 0.9) } else { mix(base, pal().text, 0.07) }, rad);
        crate::fill(dc, RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 }, base, rad - 2);
    }
}


/// "%windir%\explorer.exe" -> "C:\Windows\explorer.exe" (unknown variables stay as they are).
/// A Run-box command ("cmd", "%appdata%", "control") as a real path the shell can draw an icon for: environment
/// variables expanded, a bare name looked up on PATH like Win+R does. Anything else comes back as it was.
unsafe fn resolve_cmd(s: &str) -> String {
    use windows_sys::Win32::Storage::FileSystem::SearchPathW;
    let e = crate::apps::expand_env(s);
    if e.contains(['\\', '/', ':']) {
        return e;
    }
    let mut b = [0u16; 520];
    let n = SearchPathW(null(), wide(&e).as_ptr(), wide(".exe").as_ptr(), b.len() as u32, b.as_mut_ptr(), null_mut()) as usize;
    if n > 0 && n < b.len() { String::from_utf16_lossy(&b[..n]) } else { e }
}

/// Background: collects the Start menu shortcuts once.
pub(crate) fn load_apps(icon_px: i32) {
    fn walk(dir: &std::path::Path, depth: u8, out: &mut Vec<(String, Vec<u16>)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                walk(&p, depth + 1, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                if !name.to_lowercase().contains("uninstall") {
                    out.push((name, wide(&p.to_string_lossy())));
                }
            }
        }
    }
    let mut v = Vec::new();
    for (var, sub) in [("ProgramData", r"Microsoft\Windows\Start Menu\Programs"), ("APPDATA", r"Microsoft\Windows\Start Menu\Programs")] {
        if let Some(b) = std::env::var_os(var) {
            walk(&PathBuf::from(b).join(sub), 0, &mut v);
        }
    }
    // Store apps (Settings, Calculator, Terminal, Photos...) have no .lnk: the shell's Apps folder lists them
    let have: std::collections::HashSet<String> = v.iter().map(|a| a.0.to_lowercase()).collect();
    for (name, id) in apps_folder() {
        let ok = id.contains('!') || id.to_lowercase().ends_with(".exe") || id.starts_with("Microsoft.Windows."); // apps, not docs / web links
        if ok && !have.contains(&name.to_lowercase()) && !name.to_lowercase().contains("uninstall") {
            v.push((name, wide(&format!(r"shell:AppsFolder\{id}"))));
        }
    }
    // the classic panels Windows' own search finds and neither list above has (#307)
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    for (name, file) in [
        (t!("Программы и компоненты", "Programs and Features", ja: "プログラムと機能", pt: "Programas e Recursos", zh: "程序和功能"), "appwiz.cpl"),
        (t!("Диспетчер устройств", "Device Manager", ja: "デバイス マネージャー", pt: "Gerenciador de Dispositivos", zh: "设备管理器"), "devmgmt.msc"),
        (t!("Управление дисками", "Disk Management", ja: "ディスクの管理", pt: "Gerenciamento de Disco", zh: "磁盘管理"), "diskmgmt.msc"),
        (t!("Сетевые подключения", "Network Connections", ja: "ネットワーク接続", pt: "Conexões de Rede", zh: "网络连接"), "ncpa.cpl"),
        (t!("Свойства системы", "System Properties", ja: "システムのプロパティ", pt: "Propriedades do Sistema", zh: "系统属性"), "sysdm.cpl"),
    ] {
        v.push((name.to_string(), wide(&format!(r"{sys}\System32\{file}"))));
    }
    v.sort_by_key(|a| a.0.to_lowercase());
    v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    start::load_recent(&v); // winrust-rt: recent files and new apps for Start, read on this thread
    let changed = {
        let mut g = APPS.lock().unwrap();
        let base = APPS_BASE.load(Relaxed).min(g.len());
        // winrust-rt: an unchanged reload must not invalidate every Start layout and repaint the fullscreen 8.1 Apps view.
        if base == v.len() && g[..base] == v {
            false
        } else {
            APPS_BASE.store(v.len(), Relaxed); // under the lock, so a reader never sees the list and its length apart
            *g = v.clone();
            true
        }
    };
    if changed {
        APPS_GEN.fetch_add(1, Relaxed); // the open Start paints a genuinely new list (start::tick)
    }
    start::warm_apps(&v, icon_px);
    // Also warm pinned tile icons at tile icon sizes + UWP brand metadata on this background thread so the
    // very first Start click after sign-in renders all tiles immediately without waiting on icon extraction.
    let pin_list = pins();
    if !pin_list.is_empty() {
        let pin_pairs: Vec<(String, Vec<u16>)> = pin_list
            .iter()
            .filter(|p| p.as_str() != start::DESKTOP_PIN_PATH)
            .map(|p| (String::new(), wide(p)))
            .collect();
        for tile_px in [crate::sc(24), crate::sc(48)] {
            if tile_px != icon_px {
                start::warm_apps(&pin_pairs, tile_px);
            }
        }
        for p in &pin_list {
            if let Some(aumid) = uwptile::appsfolder_aumid(p) {
                let _ = uwptile::brand_bg(&aumid);
            }
        }
    }
}

/// Throttled background app-list reload on Start open: skips full Start Menu + AppsFolder COM scan if scanned
/// within the last 30 s and neither Start Menu Programs directory changed mtime.
pub(super) fn maybe_reload_apps(icon_px: i32) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_MTIME: AtomicU64 = AtomicU64::new(0);
    let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    let mut sig = 0xcbf29ce484222325u64;
    for var in ["ProgramData", "APPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let dir = std::path::PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs");
            if let Ok(md) = std::fs::metadata(&dir) {
                let t = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64).unwrap_or(0);
                sig = (sig ^ t).wrapping_mul(0x100000001b3);
            }
        }
    }
    let prev_ms = LAST_MS.load(Relaxed);
    let prev_mt = LAST_MTIME.load(Relaxed);
    if prev_ms != 0 && now.saturating_sub(prev_ms) < 30_000 && prev_mt == sig {
        return;
    }
    LAST_MS.store(now, Relaxed);
    LAST_MTIME.store(sig, Relaxed);
    std::thread::spawn(move || load_apps(icon_px));
}

/// UI-thread background pre-warm fired once shortly after topbar startup so Start opens instantaneously on first click.
pub(crate) unsafe fn prewarm_ui() {
    start::prewarm_ui();
}

#[cfg(test)]
mod pin_seed_tests {
    use super::parse_win11_start_bin;

    #[test]
    fn parses_desktop_links_and_packaged_aumids_in_order_without_duplicates() {
        let blob = b"\x00\x01{\"pinnedList\":[{\"packagedAppId\":\"Microsoft.WindowsCalculator_8wekyb3d8bbwe!App\"},{\"desktopAppLink\":\"%ALLUSERSPROFILE%\\\\Microsoft\\\\Windows\\\\Start Menu\\\\Programs\\\\Edge.lnk\"},{\"packagedAppId\":\"Microsoft.WindowsCalculator_8wekyb3d8bbwe!App\"}]}\x00";
        let got = parse_win11_start_bin(blob);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert!(got[1].ends_with(r"\Microsoft\Windows\Start Menu\Programs\Edge.lnk"), "got {:?}", got[1]);
    }
}
