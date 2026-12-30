//! winrust-rt: the search charm: a pane on the right with a search box; WinRust's search answers (every drive's index,
//! asked on a worker thread so a slow drive never stops the pane), apps first, then files. Enter or a tap opens.
use super::{draw::{self, rc, sc}, gicons, settings};
use crate::fly::start81;
use std::{cell::RefCell, collections::HashMap, ptr::{null, null_mut}, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Gdi::*,
        GdiPlus::{GdipCreateFromHDC, GdipDeleteGraphics, GdipSetSmoothingMode, GpGraphics, SmoothingModeAntiAlias},
    },
    UI::{
        Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_UP},
        Shell::{DefSubclassProc, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
use winrust_common::{glass, style};

const PANE_W: i32 = draw::PANE_W;
const HEAD_H: i32 = 108; // light `Search` title + scope dropdown above the field
const BOX_H: i32 = 36;
const ROW_H: i32 = 52;
const MAX_ROWS: usize = 16;
const CLS: &str = "winrust_charms_search";
const T_ANIM: usize = 1;
const T_QUERY: usize = 2;
const T_REFOCUS: usize = 3;
const T_HOLD: usize = 4;
const T_SCROLL: usize = 5;
const T_WHEEL: usize = 6;
const SCROLL_DUR_MS: u32 = 170;
const HOLD_MS: u32 = 450;
const WM_RESULTS: u32 = WM_APP + 1; // wp = query number, lp = Box<Vec<String>>
const WHITE: u32 = 0x00FF_FFFF;

/// Search scope offered in the in-pane glass dropdown (`Everywhere` is the default).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SearchScope {
    Everywhere,
    Apps,
    Settings,
    Files,
}

pub(crate) const SCOPES: [SearchScope; 4] = [SearchScope::Everywhere, SearchScope::Apps, SearchScope::Settings, SearchScope::Files];

pub(crate) fn scope_label(scope: SearchScope) -> &'static str {
    match scope {
        SearchScope::Everywhere => settings::lbl("Everywhere", winrust_common::t!("Везде", "Everywhere", ja: "すべて", pt: "Em qualquer lugar", zh: "所有位置")),
        SearchScope::Apps => settings::lbl("Apps", winrust_common::t!("Приложения", "Apps", ja: "アプリ", pt: "Aplicativos", zh: "应用")),
        SearchScope::Settings => settings::lbl("Settings", winrust_common::t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置")),
        SearchScope::Files => settings::lbl("Files", winrust_common::t!("Файлы", "Files", ja: "ファイル", pt: "Arquivos", zh: "文件")),
    }
}

fn is_settings_path(p: &str) -> bool {
    let l = p.to_lowercase();
    l.ends_with(".cpl") || l.starts_with("ms-settings:") || l.contains("\\administrative tools\\")
}

/// Pure scope filter over the worker's already ordered & de-duplicated answer (no I/O on the UI thread).
pub(crate) fn filter_scope(v: &[String], scope: SearchScope) -> Vec<String> {
    match scope {
        SearchScope::Everywhere => v.to_vec(),
        SearchScope::Apps => v.iter().filter(|p| is_app(p)).cloned().collect(),
        SearchScope::Files => v.iter().filter(|p| !is_app(p) && !is_settings_path(p)).cloned().collect(),
        SearchScope::Settings => v.iter().filter(|p| is_settings_path(p)).cloned().collect(),
    }
}

struct Down {
    index: i32,
    x: i32,
    y: i32,
    last_y: i32,
    touch: bool,
    dragging: bool,
    menu: bool,    vy: f32,
    t_last: Instant,
}

struct State {
    wnd: isize,
    edit: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    own: bool,
    rest: RECT,
    fade: u8,
    seq: usize,
    raw: Vec<String>,
    results: Vec<String>,
    scope: SearchScope,
    scope_open: bool,
    scope_hot: i32,
    sel: i32,
    hot: i32,
    scroll: i32,
    content_h: i32,
    down: Option<Down>,
    refocus: u32,
    icons: HashMap<String, isize>,
    brush: isize,
    font: isize,
    scroll_target: i32,
    scroll_from: i32,
    scroll_t0: Option<Instant>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, edit: 0, open: false, t0: None, opening: false, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, seq: 0, raw: Vec::new(), results: Vec::new(), scope: SearchScope::Everywhere, scope_open: false, scope_hot: -1, sel: 0, hot: -1, scroll: 0, content_h: 0, down: None, refocus: 0, icons: HashMap::new(), brush: 0, font: 0, scroll_target: 0, scroll_from: 0, scroll_t0: None });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
}

pub fn is_open() -> bool {
    let (o, w) = with(|s| (s.open, s.wnd as HWND));
    o && !w.is_null() && unsafe { IsWindow(w) } != 0
}

/// Visible open pane window handle for `wheelrouter` (NULL when closed/closing/destroyed).
pub(crate) fn router_wnd() -> isize {
    if !is_open() { return 0; }
    let w = with(|s| s.wnd as HWND);
    if !w.is_null() && unsafe { IsWindow(w) } != 0 && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(w) } != 0 { w as isize } else { 0 }
}

/// Re-asserts an already-open Search pane above topmost Start without activation or focus change.
pub(crate) unsafe fn lift_above_start() {
    let wnd = with(|s| if s.open { s.wnd as HWND } else { null_mut() });
    if !wnd.is_null() && IsWindow(wnd) != 0 {
        SetWindowPos(wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// True when `target` is the Search charm window or one of its child controls (e.g. the native edit box).
pub(super) unsafe fn owns(target: HWND) -> bool {
    S.with_borrow(|s| s.wnd != 0 && IsWindow(s.wnd as HWND) != 0 && (target == s.wnd as HWND || IsChild(s.wnd as HWND, target) != 0))
}

/// winrust-rt: server tests. The pane opens far left of every screen, never takes the focus and stays `WS_EX_NOACTIVATE`,
/// so the session's own windows are left alone; the test renders the pane into a bitmap of its own (`WM_PRINTCLIENT`).
#[cfg(test)]
pub(crate) static OFFSCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
fn offscreen() -> bool {
    OFFSCREEN.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(test))]
fn offscreen() -> bool {
    false
}

fn is_app(p: &str) -> bool {
    let l = p.to_lowercase();
    l.ends_with(".lnk") && l.contains("\\start menu\\programs\\")
}

/// The answer as the pane lists it: apps first, each once, at most MAX_ROWS.
fn order(mut v: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.to_lowercase()));
    v.sort_by_key(|p| !is_app(p)); // stable: the search's own order within each group
    v.truncate(MAX_ROWS);
    v
}

/// (name, what / where) of a result.
fn labels(p: &str) -> (String, String) {
    let (dir, file) = p.rsplit_once('\\').unwrap_or(("", p));
    if is_app(p) {
        (file.trim_end_matches(".lnk").trim_end_matches(".LNK").to_string(), winrust_common::t!("Приложение", "App", ja: "アプリ", pt: "Aplicativo", zh: "应用").to_string())
    } else {
        (file.to_string(), dir.to_string())
    }
}

/// A result's icon: shortcuts and programs on a local drive their own, everything else its type's (no file is opened:
/// a cloud-only file or an offline share never stops the pane).
unsafe fn icon(p: &str) -> HICON {
    if let Some(&i) = with(|s| s.icons.get(p).copied()).as_ref() {
        return i as HICON;
    }
    let l = p.to_lowercase();
    let own = !p.starts_with("\\\\") && (l.ends_with(".lnk") || l.ends_with(".exe"));
    let mut fi: SHFILEINFOW = std::mem::zeroed();
    let w = draw::wide(p);
    let flags = SHGFI_ICON | SHGFI_SMALLICON | if own { 0 } else { SHGFI_USEFILEATTRIBUTES };
    SHGetFileInfoW(w.as_ptr(), 0x80 /* FILE_ATTRIBUTE_NORMAL */, &mut fi, size_of::<SHFILEINFOW>() as u32, flags);
    with(|s| s.icons.insert(p.to_string(), fi.hIcon as isize));
    fi.hIcon
}

/// Where row `i` sits (client coordinates).
fn list_top() -> i32 {
    sc(HEAD_H) + sc(BOX_H) + sc(16)
}

fn row_at(i: i32, scroll: i32) -> RECT {
    let top = list_top() + i * sc(ROW_H) - scroll;
    rc(sc(10), top, sc(PANE_W) - sc(10), top + sc(ROW_H))
}

fn row(i: i32) -> RECT {
    row_at(i, with(|s| s.scroll))
}

fn max_scroll(h: i32) -> i32 {
    (with(|s| s.content_h) - (h - list_top())).max(0)
}

fn invalidate(h: HWND) {
    unsafe { InvalidateRect(h, null(), 0) };
}

fn reset_scroll_now(h: HWND, value: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let value = value.clamp(0, max_scroll(cr.bottom));
    let changed = with(|s| {
        s.scroll_t0 = None;
        s.scroll_target = value;
        s.scroll_from = value;
        std::mem::replace(&mut s.scroll, value) != value
    });
    unsafe { KillTimer(h, T_SCROLL) };
    stop_wheel_chase(h);
    if changed {
        invalidate(h);
    }
}

fn scroll_to(h: HWND, value: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let value = value.clamp(0, max_scroll(cr.bottom));
    stop_wheel_chase(h);
    let animate = !style::reduce_motion() && with(|s| s.open);
    if !animate {
        reset_scroll_now(h, value);
        return;
    }
    let (target_now, cur) = with(|s| (s.scroll_target, s.scroll));
    if target_now == value && with(|s| s.scroll_t0.is_some()) {
        return;
    }
    if target_now == value && cur == value {
        reset_scroll_now(h, value);
        return;
    }
    with(|s| {
        s.scroll_from = s.scroll;
        s.scroll_target = value;
        s.scroll_t0 = Some(Instant::now());
    });
    let _ = cur;
    unsafe { SetTimer(h, T_SCROLL, 16, None) };
    invalidate(h);
}

/// Smooth wheel glide target relative to the in-flight target (not the mid-glide frame offset).
fn scroll_by(h: HWND, delta: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let mx = max_scroll(cr.bottom);
    let base = with(|s| s.scroll_target);
    scroll_to(h, base.saturating_add(delta).clamp(0, mx));
}

fn scroll_drag_by(h: HWND, delta: i32) {
    reset_scroll_now(h, with(|s| s.scroll).saturating_add(delta));
}

fn ensure_visible(h: HWND, i: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let r = row(i);
    let delta = if r.top < list_top() { r.top - list_top() } else if r.bottom > cr.bottom { r.bottom - cr.bottom } else { 0 };
    if delta != 0 {
        scroll_by(h, delta);
    }
}

thread_local! {
    static WHEEL_FRAC: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static WHEEL_ANIM: std::cell::RefCell<Option<(f32, Instant)>> = const { std::cell::RefCell::new(None) };
}

fn wheel_px(h: HWND, delta: i32) {
    let mut frac = WHEEL_FRAC.get();
    let whole = winrust_common::scroll::wheel_scroll_px(&mut frac, delta, (2 * sc(ROW_H)) as f32);
    WHEEL_FRAC.set(frac);
    if whole != 0 {
        wheel_chase_by(h, whole);
    }
}

fn stop_wheel_chase(h: HWND) {
    WHEEL_ANIM.with(|w| *w.borrow_mut() = None);
    unsafe { KillTimer(h, T_WHEEL); }
}

/// Exponential chase (`tau = 58ms`) toward a running target: matches the 8.1 app-list glide.
fn wheel_chase_by(h: HWND, delta: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let mx = max_scroll(cr.bottom);
    let base = with(|s| s.scroll_target);
    let to = base.saturating_add(delta).clamp(0, mx);
    if style::reduce_motion() {
        scroll_to(h, to);
        return;
    }
    let cur = with(|s| s.scroll) as f32;
    WHEEL_ANIM.with(|w| {
        let mut b = w.borrow_mut();
        let pos = match *b { Some((pos, _)) => pos, None => cur };
        *b = Some((pos, Instant::now()));
    });
    with(|s| {
        s.scroll_target = to;
        s.scroll_t0 = None;
    });
    unsafe { SetTimer(h, T_WHEEL, 16, None) };
    invalidate(h);
}

fn touch_input() -> bool {
    // Legacy mouse messages retain the touch/pen signature even when Windows generated them from a pointer.
    unsafe { GetMessageExtraInfo() as u32 & 0xFFFF_FF00 == 0xFF51_5700 }
}

fn box_rect() -> RECT {
    rc(sc(34), sc(HEAD_H), sc(PANE_W) - sc(34), sc(HEAD_H) + sc(BOX_H))
}

fn scope_button_rect() -> RECT {
    rc(sc(34), sc(58), sc(PANE_W) - sc(34), sc(94))
}

fn scope_option_rect(i: usize) -> RECT {
    let top = sc(146) + (i as i32) * sc(32);
    rc(sc(34), top, sc(PANE_W) - sc(34), top + sc(30))
}

/// `-2` = scope button, `0..4` = scope option (only while open), `-1` = neither.
fn scope_hit(x: i32, y: i32, open: bool) -> i32 {
    if draw::inside(&scope_button_rect(), x, y) {
        return -2;
    }
    if open {
        for i in 0..SCOPES.len() {
            if draw::inside(&scope_option_rect(i), x, y) {
                return i as i32;
            }
        }
    }
    -1
}

fn magnifier_btn_rect() -> RECT {
    let b = box_rect();
    rc(b.right - sc(30), b.top, b.right, b.bottom)
}

fn field_bg_for(_accent: u32) -> u32 {
    // Slightly deeper shade of the Charm Bar background tint so the search field reads as a recess, never a different hue.
    style::mix(style::pal().bg, 0, 0.25)
}

/// Charm Bar tint: all panes follow `pal().bg` (kept param name-free so old callers pass their accent harmlessly).
fn pane_tint_for(_accent: u32) -> u32 {
    style::pal().bg
}

pub unsafe fn open() {
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(PANE_W), mon.bottom - mon.top);
    let mut rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    if offscreen() {
        rest.left -= 20000;
        rest.right -= 20000;
    }
    let (mut wnd, mut edit) = with(|s| (s.wnd as HWND, s.edit as HWND));
    if !wnd.is_null() && unsafe { IsWindow(wnd) } == 0 {
        with(|s| { if s.wnd as HWND == wnd { s.wnd = 0; s.edit = 0; s.open = false; s.t0 = None; s.down = None; s.scroll_t0 = None; } });
        wnd = null_mut();
        edit = null_mut();
    }
    if wnd.is_null() {
        wnd = draw::new_window(CLS, !offscreen());
        SetWindowLongW(wnd, GWL_STYLE, GetWindowLongW(wnd, GWL_STYLE) | WS_CLIPCHILDREN as i32);
        let e = draw::wide("EDIT");
        edit = CreateWindowExW(0, e.as_ptr(), null(), WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32, 0, 0, 0, 0, wnd, std::ptr::null_mut(), super::inst(), null());
        SetWindowSubclass(edit, Some(edit_sub), 1, 0);
        let cue = draw::wide(winrust_common::t!("Приложения и файлы", "Apps and files", ja: "アプリとファイル", pt: "Aplicativos e arquivos", zh: "应用和文件"));
        SendMessageW(edit, 0x1501 /* EM_SETCUEBANNER */, 1, cue.as_ptr() as isize);
        with(|s| (s.wnd, s.edit) = (wnd as isize, edit as isize));
    }
    let f = draw::font(16, 400, style::ui_face());
    SendMessageW(edit, WM_SETFONT, f as usize, 1);
    let old_font = with(|s| std::mem::replace(&mut s.font, f as isize));
    if old_font != 0 {
        DeleteObject(old_font as _);
    }
    let b = box_rect();
    let eh = sc(22);
    MoveWindow(edit, b.left + sc(12), (b.top + b.bottom - eh) / 2, (b.right - b.left - sc(30) - sc(18)).max(sc(40)), eh, 1);
    SetWindowTextW(edit, draw::wide("").as_ptr());
    SetWindowPos(wnd, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    draw::keep_above_start(wnd);
    KillTimer(wnd, T_SCROLL);
    stop_wheel_chase(wnd);
    let accent = start81::person_snapshot().accent;
    let own = draw::glass_on(wnd, rest);
    glass::solid_child(edit, false);
    let old = with(|s| {
        (s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.raw, s.results, s.sel, s.hot, s.scroll, s.content_h, s.down, s.refocus) = (true, Some(Instant::now()), true, own, rest, 0, Vec::new(), Vec::new(), 0, -1, 0, 0, None, 0);
        s.scroll_target = 0;
        s.scroll_from = 0;
        s.scroll_t0 = None;
        s.scope = SearchScope::Everywhere;
        (s.scope_open, s.scope_hot) = (false, -1);
        std::mem::replace(&mut s.brush, CreateSolidBrush(field_bg_for(accent)) as isize)
    });
    if old != 0 {
        DeleteObject(old as _);
    }
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    if !offscreen() {
        draw::focus(wnd);
        SetFocus(edit);
    }
    SetTimer(wnd, T_ANIM, 15, None);
    crate::wheelrouter::refresh();
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        return;
    }
    if wnd == 0 || unsafe { IsWindow(wnd as HWND) } == 0 {
        with(|s| { s.open = false; s.wnd = 0; s.edit = 0; s.t0 = None; s.down = None; s.scroll_t0 = None; });
        return;
    }
    cancel_down(wnd as HWND);
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    KillTimer(wnd as HWND, T_REFOCUS);
    KillTimer(wnd as HWND, T_SCROLL);
    stop_wheel_chase(wnd as HWND);
    with(|s| { s.scroll_t0 = None; s.scroll_target = s.scroll; });
    SetTimer(wnd as HWND, T_ANIM, 15, None);
    crate::wheelrouter::refresh();
}

unsafe fn step() {
    let (wnd, rest, t0, opening) = with(|s| (s.wnd as HWND, s.rest, s.t0, s.opening));
    if wnd.is_null() || unsafe { IsWindow(wnd) } == 0 {
        with(|s| { if s.wnd as HWND == wnd { s.open = false; s.wnd = 0; s.edit = 0; s.t0 = None; } });
        return;
    }
    let Some(t0) = t0 else { return };
    let w = rest.right - rest.left;
    let (off, fade, moving) = draw::slide(t0, if opening { w } else { 0 }, if opening { 0 } else { w }, opening);
    SetWindowPos(wnd, std::ptr::null_mut(), rest.left + off, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    draw::set_fade(wnd, fade);
    with(|s| s.fade = fade);
    InvalidateRect(wnd, null(), 0);
    if !moving {
        KillTimer(wnd, T_ANIM);
        with(|s| s.t0 = None);
        if !opening {
            ShowWindow(wnd, SW_HIDE);
        }
    }
}

/// Built-in local fallback search when `rs-search` is not installed or returns no hits:
/// scans Start Menu shortcuts, WinRust/Windows Settings URIs, and top-level user Desktop/Documents.
fn fallback_search(q: &str) -> Vec<String> {
    let ql = q.trim().to_lowercase();
    if ql.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    fn push_item(out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, p: String) {
        if out.len() >= 120 {
            return;
        }
        let k = p.to_ascii_lowercase();
        if seen.insert(k) {
            out.push(p);
        }
    }

    // 1. Settings URIs
    const SETTINGS_ENTRIES: &[(&str, &str)] = &[
        ("display screen resolution monitor refresh scale hdr", "ms-settings:display"),
        ("night light blue light", "ms-settings:nightlight"),
        ("sound audio volume speaker microphone", "ms-settings:sound"),
        ("power battery sleep storage disk", "ms-settings:powersleep"),
        ("battery saver energy saver", "ms-settings:batterysaver"),
        ("network wifi wi-fi ethernet vpn proxy dns", "ms-settings:network-wifi"),
        ("mobile hotspot", "ms-settings:network-mobilehotspot"),
        ("bluetooth airplane mode devices", "ms-settings:bluetooth"),
        ("apps programs features uninstall", "ms-settings:appsfeatures"),
        ("default apps", "ms-settings:defaultapps"),
        ("windows update", "ms-settings:windowsupdate"),
        ("personalization theme colors blur glass accent", "ms-settings:personalization"),
        ("wallpaper background lock screen", "ms-settings:lockscreen"),
        ("taskbar topbar start charms", "ms-settings:topbar"),
        ("shortcuts hotkeys keyboard", "ms-settings:shortcuts"),
        ("about system pc info", "ms-settings:about"),
    ];
    for &(keywords, uri) in SETTINGS_ENTRIES {
        if keywords.contains(&ql) || uri.to_ascii_lowercase().contains(&ql) {
            push_item(&mut out, &mut seen, uri.to_string());
        }
    }

    // 2. Start Menu shortcuts (Programs)
    let mut scan_dir = |root: std::path::PathBuf, max_depth: usize, exts: &[&str]| {
        let mut stack = vec![(root, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if out.len() >= 120 {
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                if out.len() >= 120 {
                    break;
                }
                let path = entry.path();
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    if depth < max_depth {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if !exts.is_empty() && !exts.iter().any(|e| name.ends_with(e)) {
                    continue;
                }
                if name.contains(&ql) {
                    push_item(&mut out, &mut seen, path.to_string_lossy().into_owned());
                }
            }
        }
    };
    if let Some(pd) = std::env::var_os("ProgramData") {
        scan_dir(std::path::PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"), 4, &[".lnk", ".exe", ".appref-ms"]);
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        scan_dir(std::path::PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"), 4, &[".lnk", ".exe", ".appref-ms"]);
    }
    if let Some(up) = std::env::var_os("USERPROFILE") {
        let home = std::path::PathBuf::from(up);
        scan_dir(home.join("Desktop"), 1, &[]);
        scan_dir(home.join("Documents"), 1, &[]);
        scan_dir(home.join("Downloads"), 0, &[]);
    }
    out
}

/// Asks the search for what the box says (on a worker thread; only the newest answer counts).
unsafe fn query(h: HWND) {
    let edit = with(|s| s.edit as HWND);
    let mut b = [0u16; 256];
    let n = GetWindowTextW(edit, b.as_mut_ptr(), 256).max(0) as usize;
    let q = String::from_utf16_lossy(&b[..n]).trim().to_string();
    let seq = with(|s| {
        s.seq += 1;
        s.seq
    });
    if q.is_empty() {
        with(|s| {
            s.raw.clear();
            (s.results, s.sel, s.scroll, s.content_h) = (Vec::new(), 0, 0, 0);
            s.scroll_target = 0;
            s.scroll_t0 = None;
        });
        InvalidateRect(h, null(), 0);
        return;
    }
    let hw = h as isize;
    std::thread::spawn(move || {
        let mut raw = winrust_common::search::ask_all(&q);
        if raw.is_empty() {
            raw = fallback_search(&q);
        }
        let v = order(raw);
        unsafe {
            let raw = Box::into_raw(Box::new(v));
            if PostMessageW(hw as HWND, WM_RESULTS, seq, raw as isize) == 0 {
                drop(Box::from_raw(raw)); // pane closed before results arrived: free the box here instead of leaking it
            }
        }
    });
}

unsafe fn launch(i: i32) {
    let p = with(|s| s.results.get(i.max(0) as usize).cloned());
    if let (true, Some(p)) = (i >= 0, p) {
        super::close_all(None);
        (super::host().open)(&p);
    }
}

/// Draws the scope dropdown options (opaque dark accent surface so rows underneath never bleed through; never white).
unsafe fn paint_scope_options(dc: HDC, g: *mut GpGraphics, accent: u32, scope: SearchScope, scope_hot: i32) {
    let bg = style::pal().bg;
    let last = scope_option_rect(SCOPES.len() - 1);
    draw::round(dc, rc(scope_option_rect(0).left - sc(2), scope_option_rect(0).top - sc(2), last.right + sc(2), last.bottom + sc(2)), bg, sc(4));
    let f = draw::font(13, 400, style::ui_face());
    for (i, sc_opt) in SCOPES.iter().enumerate() {
        let r = scope_option_rect(i);
        if scope_hot == i as i32 {
            gicons::fill_alpha(g, r, WHITE, 28);
        } else if *sc_opt == scope {
            gicons::fill_alpha(g, r, accent, 70);
        }
        draw::text(dc, scope_label(*sc_opt), rc(r.left + sc(12), r.top, r.right - sc(8), r.bottom), WHITE, f, DT_LEFT);
    }
    DeleteObject(f as _);
}

/// Pure body painter (given `dc` already holding the accent-tinted glass background): title, scope dropdown, dark field
/// with light border and live-accent square magnifier button, white text result rows. No shell icons when `icons` is None.
pub(crate) unsafe fn paint_search_body_into(dc: HDC, w: i32, ht: i32, accent: u32, scope: SearchScope, scope_open: bool, scope_hot: i32, rows: &[(Option<HICON>, String, String)], sel: i32, hot: i32, scroll: i32) {
    let tint = pane_tint_for(accent);
    let field_bg = field_bg_for(accent);
    let sub_col = style::mix(WHITE, tint, 0.35);
    draw::fill(dc, rc(0, 0, 1, ht), 0x0032_3232);
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let (fh, fn_, fs, fscope) = (draw::font(28, 300, style::ui_face()), draw::font(14, 600, style::ui_face()), draw::font(12, 400, style::ui_face()), draw::font(13, 400, style::ui_face()));
    let title = settings::lbl("Search", winrust_common::t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索"));
    draw::text(dc, title, rc(sc(34), sc(16), w - sc(34), sc(54)), WHITE, fh, DT_LEFT);

    // Scope button (`Everywhere  v`) on a subtle dark glass pill with chevron at the right.
    let sb = scope_button_rect();
    if scope_hot == -2 {
        draw::round(dc, sb, field_bg, sc(3));
    }
    let slbl = scope_label(scope);
    draw::text(dc, slbl, rc(sb.left, sb.top, sb.right - sc(30), sb.bottom), WHITE, fscope, DT_LEFT | DT_SINGLELINE);
    let old_sf = SelectObject(dc, fscope as _);
    let mut ssz = std::mem::zeroed();
    let swide: Vec<u16> = slbl.encode_utf16().collect();
    GetTextExtentPoint32W(dc, swide.as_ptr(), swide.len() as i32, &mut ssz);
    SelectObject(dc, old_sf);
    gicons::chevron_down(g, (sb.left + ssz.cx + sc(12)) as f32, ((sb.top + sb.bottom) / 2) as f32, (sc(4) as f32).max(3.0), WHITE, (w as f32 / PANE_W as f32).max(1.0));

    // Search field: dark-accent surface (seamless with the EDIT child's solid background), light border, accent button.
    let b = box_rect();
    draw::round(dc, b, field_bg, sc(4));
    gicons::stroke_alpha(g, b, WHITE, 130, 1.0);
    let mb = magnifier_btn_rect();
    draw::fill(dc, rc(mb.left, mb.top + 1, mb.right - 1, mb.bottom - 1), accent);
    gicons::draw(g, gicons::Kind::Magnifier, rc(mb.left + sc(8), mb.top + sc(8), mb.right - sc(8), mb.bottom - sc(8)), WHITE, 0, (w as f32 / PANE_W as f32).max(1.0));

    // Results rows (icon at +12, text at +48 as existing tests check).
    let content_h = rows.len() as i32 * sc(ROW_H);
    let max = (content_h - (ht - list_top())).max(0);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, 0, list_top(), w, ht);
    for (i, (ic, name, sub)) in rows.iter().enumerate() {
        let rr = row_at(i as i32, scroll);
        if rr.bottom <= list_top() {
            continue;
        }
        if rr.top >= ht {
            break;
        }
        if i as i32 == sel || i as i32 == hot {
            gicons::fill_alpha(g, rr, WHITE, if i as i32 == sel { 40 } else { 24 });
        }
        if let Some(ic) = ic {
            if !ic.is_null() {
                DrawIconEx(dc, rr.left + sc(12), (rr.top + rr.bottom - sc(24)) / 2, *ic, sc(24), sc(24), 0, null_mut(), DI_NORMAL);
            }
        }
        draw::text(dc, name, rc(rr.left + sc(48), rr.top + sc(6), rr.right - sc(10), rr.top + sc(28)), WHITE, fn_, DT_LEFT | DT_END_ELLIPSIS);
        draw::text(dc, sub, rc(rr.left + sc(48), rr.top + sc(28), rr.right - sc(10), rr.bottom - sc(4)), sub_col, fs, DT_LEFT | DT_PATH_ELLIPSIS);
    }
    RestoreDC(dc, saved);
    if max > 0 {
        let track = rc(w - sc(5), list_top() + sc(4), w - sc(2), ht - sc(4));
        let shown = (ht - list_top()).max(1);
        let thumb_h = ((track.bottom - track.top) as i64 * shown as i64 / content_h.max(1) as i64) as i32;
        let travel = track.bottom - track.top - thumb_h.max(sc(18));
        let thumb_y = track.top + (travel as i64 * scroll as i64 / max as i64) as i32;
        gicons::fill_alpha(g, track, WHITE, 22);
        gicons::fill_alpha(g, rc(track.left, thumb_y, track.right, thumb_y + thumb_h.max(sc(18))), WHITE, 95);
    }

    // Scope dropdown options painted on top of rows while open.
    if scope_open {
        paint_scope_options(dc, g, accent, scope, scope_hot);
    }

    for f in [fh, fn_, fs, fscope] {
        DeleteObject(f as _);
    }
    GdipDeleteGraphics(g);
}

fn apply_scope(h: HWND, scope: SearchScope) {
    with(|s| {
        s.scope = scope;
        s.scope_open = false;
        s.scope_hot = -1;
        s.results = filter_scope(&s.raw, scope);
        s.sel = 0;
        s.hot = -1;
        s.scroll = 0;
        s.scroll_target = 0;
        s.scroll_t0 = None;
        s.content_h = s.results.len() as i32 * sc(ROW_H);
    });
    invalidate(h);
}

unsafe fn paint(h: HWND, wdc: HDC) {
    let _part = glass::scope(glass::Part::Panels);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let (w, ht) = (cr.right.max(1), cr.bottom.max(1));
    let (own, rest, fade, results, sel, hot, _, accent, scope, scope_open, scope_hot) = with(|s| {
        (s.own, s.rest, s.fade, s.results.clone(), s.sel, s.hot, s.scroll, start81::person_snapshot().accent, s.scope, s.scope_open, s.scope_hot)
    });
    let tint = pane_tint_for(accent);
    let alpha = glass::panel_glass_alpha();
    let mut canvas = if glass::is_per_pixel(h) { glass::Canvas::new(wdc, w, ht) } else { None };
    let (dc, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, w, ht)),
    };
    if dc.is_null() || (canvas.is_none() && bmp.is_null()) {
        if !bmp.is_null() { DeleteObject(bmp as _); }
        if !dc.is_null() { DeleteDC(dc); }
        return;
    }
    let old = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp as _) };
    let blurred = canvas.is_none() && own && winrust_common::backdrop::paint_at(h as isize, rest, dc, rc(0, 0, w, ht), 0, 0, tint, style::style().light());
    if !blurred {
        draw::fill(dc, rc(0, 0, w, ht), tint);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot();
    }
    let content_h = results.len() as i32 * sc(ROW_H);
    let max = (content_h - (ht - list_top())).max(0);
    with(|s| {
        s.content_h = content_h;
        s.scroll = s.scroll.clamp(0, max);
    });
    let scroll = with(|s| s.scroll);
    // Resolve icons BEFORE painting into rows (icon() borrows S mutably, outside of `with`).
    let mut icons = Vec::with_capacity(results.len());
    for r in &results {
        icons.push(icon(r));
    }
    let rows: Vec<(Option<HICON>, String, String)> = results.iter().enumerate().map(|(i, r)| {
        let (name, sub) = labels(r);
        (Some(icons[i]), name, sub)
    }).collect();
    paint_search_body_into(dc, w, ht, style::pal().accent, scope, scope_open, scope_hot, &rows, sel, hot, scroll);
    match canvas.as_mut() {
        Some(c) => {
            c.matte(alpha);
            glass::present(wdc, c, fade);
        }
        None => {
            BitBlt(wdc, 0, 0, w, ht, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
        }
    }
}

fn at_scrolled(x: i32, y: i32, n: usize, scroll: i32) -> i32 {
    if y < list_top() {
        return -1;
    }
    (0..n as i32).find(|&i| draw::inside(&row_at(i, scroll), x, y)).unwrap_or(-1)
}

fn at(x: i32, y: i32, n: usize) -> i32 {
    at_scrolled(x, y, n, with(|s| s.scroll))
}

const MI_OPEN: u32 = 1;
const MI_RUNAS: u32 = 2;
const MI_PIN: u32 = 3;
const MI_LOCATION: u32 = 4;

/// One implementation for right-click, touch-hold and Shift+F10. Native shell rows follow our standard actions, so verbs
/// the item supports (notably Uninstall for Store apps) keep Explorer's real implementation and localized label.
unsafe fn context_menu(h: HWND, i: i32, x: i32, y: i32, keyboard: bool) {
    use winrust_common::menu::{At, Menu, Pick, Shell};
    let Some(path) = with(|s| s.results.get(i.max(0) as usize).cloned()).filter(|_| i >= 0) else { return };
    with(|s| s.sel = i);
    invalidate(h);
    let pinned = crate::fly::pin_index(&path).is_some();
    let mut menu = Menu::new();
    menu.item(MI_OPEN, "\u{E8A7}", winrust_common::t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开"));
    menu.item(MI_RUNAS, "\u{E72E}", winrust_common::t!("Запуск от имени администратора", "Run as administrator", ja: "管理者として実行", pt: "Executar como administrador", zh: "以管理员身份运行"));
    menu.item(MI_PIN, if pinned { "\u{E77A}" } else { "\u{E718}" }, if pinned {
        winrust_common::t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar de Iniciar", zh: "从“开始”屏幕取消固定")
    } else {
        winrust_common::t!("Закрепить на начальном экране", "Pin to Start", ja: "スタートにピン留めする", pt: "Fixar em Iniciar", zh: "固定到“开始”屏幕")
    });
    menu.item(MI_LOCATION, "\u{E8B7}", winrust_common::t!("Открыть расположение файла", "Open file location", ja: "ファイルの場所を開く", pt: "Abrir local do arquivo", zh: "打开文件所在位置"));
    if let Some(shell) = Shell::items(h, &[&path]) {
        menu.hide_verbs(&["open", "runas", "opencontaining", "pintostart", "unpinfromstart"]);
        menu.sep();
        menu.shell(shell);
    }
    let mut pt = windows_sys::Win32::Foundation::POINT { x, y };
    ClientToScreen(h, &mut pt);
    let at = if keyboard { At::Keys(pt.x, pt.y) } else { At::Point(pt.x, pt.y) };
    match winrust_common::menu::popup(h, menu, at) {
        Pick::Item(MI_OPEN) => launch(i),
        Pick::Item(MI_RUNAS) => {
            super::close_all(None);
            let _ = winrust_common::launch::run_as_admin(null_mut(), std::path::Path::new(&path), None, None);
        }
        Pick::Item(MI_PIN) => crate::fly::start_toggle(&path),
        Pick::Item(MI_LOCATION) => winrust_common::reveal(&path),
        _ => {}
    }
}

fn cancel_down(h: HWND) {
    if with(|s| s.down.take()).is_some() {
        unsafe {
            KillTimer(h, T_HOLD);
            if GetCapture() == h {
                ReleaseCapture();
            }
        }
    }
}

/// The box's keys: arrows move through the results, Enter opens, Esc closes the pane.
unsafe extern "system" fn edit_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    // A tap in the box asks for the on-screen keyboard; opening the pane does not. The keyboard is a normal window and
    // takes the activation when it appears, and a pane that closed on deactivation was gone before a key could be
    // typed (Kit 70: the charm search and the search button both stopped working).
    if m == WM_LBUTTONDOWN {
        let is_touch = (GetMessageExtraInfo() as u32 & 0xFFFF_FF00) == 0xFF51_5700;
        if is_touch || winrust_common::touch::all_fields() {
            winrust_common::touch::field_focus();
        }
    }
    if m == WM_ERASEBKGND && glass::is_per_pixel(GetParent(h)) {
        return 1;
    }
    if m == WM_PAINT && glass::is_per_pixel(GetParent(h)) {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(h, &mut cr);
        if cr.right > 0 && cr.bottom > 0 {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(h, &mut ps);
            if let Some(mut c) = glass::Canvas::new(hdc, cr.right, cr.bottom) {
                let bg = field_bg_for(start81::person_snapshot().accent);
                draw::fill(c.dc, cr, bg);
                DefSubclassProc(h, WM_PRINTCLIENT, c.dc as usize, (PRF_CLIENT | PRF_ERASEBKGND) as isize);
                c.opaque();
                glass::present(hdc, &mut c, 255);
                EndPaint(h, &ps);
                return 0;
            }
            EndPaint(h, &ps);
        }
    }
    if m == WM_MOUSEWHEEL {
        wheel_px(GetParent(h), winrust_common::scroll::wheel_delta(wp));
        return 0;
    }
    if m == WM_KEYDOWN {
        let k = wp as u16;
        let n = with(|s| s.results.len()) as i32;
        let selected = with(|s| s.sel);
        if k == 0x79 && (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 || k == 0x5D {
            let r = row(selected);
            context_menu(GetParent(h), selected, r.left + sc(32), r.top + sc(20), true);
            return 0;
        }
        if k == VK_ESCAPE {
            close();
            return 0;
        }
        if k == VK_RETURN {
            launch(with(|s| s.sel));
            return 0;
        }
        if (k == VK_DOWN || k == VK_UP) && n > 0 {
            let selected = with(|s| {
                s.sel = if k == VK_DOWN { (s.sel + 1).min(n - 1) } else { (s.sel - 1).max(0) };
                s.sel
            });
            ensure_visible(GetParent(h), selected);
            InvalidateRect(GetParent(h), null(), 0);
            return 0;
        }
    }
    if m == WM_CHAR && (wp == 0x1B || wp == 0x0D) {
        return 0; // no beep
    }
    let res = DefSubclassProc(h, m, wp, lp);
    // Win32 EDIT paints typed characters / caret / selection directly via GetDC (writing alpha=0 to DWM glass).
    // Force an immediate opaque WM_PAINT pass after input/text mutations so the wallpaper never bleeds through.
    if glass::is_per_pixel(GetParent(h))
        && matches!(
            m,
            WM_CHAR
                | WM_KEYDOWN
                | WM_KEYUP
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_MOUSEMOVE
                | WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_PASTE
                | WM_CUT
                | WM_CLEAR
                | WM_SETTEXT
                | 0x00B1 /* EM_SETSEL */
                | 0x00C2 /* EM_REPLACESEL */
        )
    {
        InvalidateRect(h, null(), 0);
        UpdateWindow(h);
    }
    res
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_TIMER if wp == T_WHEEL => {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            let mx = max_scroll(cr.bottom);
            let target = with(|s| s.scroll_target.clamp(0, mx)) as f32;
            let mut finished = false;
            let next = WHEEL_ANIM.with(|w| {
                let mut b = w.borrow_mut();
                match *b {
                    Some((pos, last)) => {
                        let dt = (last.elapsed().as_secs_f32() * 1000.0).clamp(1.0, 64.0);
                        let n = winrust_common::scroll::chase_step(pos, target, dt, winrust_common::scroll::WHEEL_CHASE_TAU_MS);
                        if (n - target).abs() < 0.01 {
                            finished = true;
                            *b = None;
                            target
                        } else {
                            *b = Some((n, Instant::now()));
                            n
                        }
                    }
                    None => {
                        finished = true;
                        target
                    }
                }
            });
            with(|s| {
                s.scroll = (next.round() as i32).clamp(0, mx);
                s.scroll_from = s.scroll;
            });
            if finished {
                KillTimer(h, T_WHEEL);
            }
            invalidate(h);
            0
        }
        WM_TIMER if wp == T_SCROLL => {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            let mx = max_scroll(cr.bottom);
            let done = with(|s| {
                let Some(t0) = s.scroll_t0 else {
                    s.scroll_target = s.scroll;
                    return true;
                };
                let (v, moving) = draw::smooth_scroll_value(s.scroll_from, s.scroll_target, t0.elapsed().as_millis() as u32, SCROLL_DUR_MS);
                s.scroll = v.clamp(0, mx);
                !moving
            });
            if done {
                KillTimer(h, T_SCROLL);
                with(|s| s.scroll_t0 = None);
            }
            invalidate(h);
            0
        }
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_TIMER if wp == T_QUERY => {
            KillTimer(h, T_QUERY);
            query(h);
            0
        }
        WM_TIMER if wp == T_REFOCUS => {
            KillTimer(h, T_REFOCUS);
            use winrust_common::touch::{REFOCUS_MS, Refocus, refocus_step};
            let (open, wnd, edit, tries) = with(|s| (s.open, s.wnd as HWND, s.edit as HWND, s.refocus));
            if !open {
                return 0;
            }
            let fg = GetForegroundWindow();
            let keyboard = winrust_common::touch::is_keyboard_window(fg);
            let busy = winrust_common::touch::field_busy();
            match refocus_step(fg == wnd || fg == edit, keyboard, busy, tries) {
                Refocus::Settled => {
                    SetFocus(edit);
                }
                Refocus::Again => {
                    if keyboard && !busy {
                        winrust_common::fg::soft(wnd); // no Alt injection into the keyboard window; only refocus if it lands
                        SetFocus(edit);
                    }
                    with(|s| s.refocus += 1);
                    SetTimer(h, T_REFOCUS, REFOCUS_MS, None);
                }
                Refocus::Close => {
                    close();
                }
            }
            0
        }
        WM_TIMER if wp == T_HOLD => {
            KillTimer(h, T_HOLD);
            let held = with(|s| s.down.as_mut().and_then(|d| {
                if d.touch && !d.dragging && !d.menu {
                    d.menu = true;
                    Some((d.index, d.x, d.y))
                } else {
                    None
                }
            }));
            if let Some((i, x, y)) = held {
                context_menu(h, i, x, y, false);
                cancel_down(h);
                with(|s| s.hot = -1);
                invalidate(h);
            }
            0
        }
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
            SetTimer(h, T_QUERY, 120, None); // a short pause in the typing
            0
        }
        WM_RESULTS => {
            let v = *Box::from_raw(lp as *mut Vec<String>);
            if with(|s| s.seq) == wp {
                cancel_down(h);
                with(|s| {
                    let filtered = filter_scope(&v, s.scope);
                    s.content_h = filtered.len() as i32 * sc(ROW_H);
                    s.raw = v;
                    (s.results, s.sel, s.hot, s.scroll) = (filtered, 0, -1, 0);
                    s.scroll_target = 0;
                    s.scroll_t0 = None;
                });
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            SetTextColor(dc, WHITE);
            SetBkMode(dc, OPAQUE as i32);
            let accent = start81::person_snapshot().accent;
            SetBkColor(dc, field_bg_for(accent));
            with(|s| s.brush)
        }
        m if m == style::msg() || m == WM_SETTINGCHANGE => {
            // Live accent change: refresh the magnifier button, field background and glass tint without closing.
            let accent = start81::person_snapshot().accent;
            let new_brush = CreateSolidBrush(field_bg_for(accent)) as isize;
            let edit = with(|s| s.edit as HWND);
            let old = with(|s| std::mem::replace(&mut s.brush, new_brush));
            if old != 0 {
                DeleteObject(old as _);
            }
            let _part = glass::scope(glass::Part::Panels);
            let rest_now = with(|s| s.rest);
            let own_now = draw::glass_on(h, rest_now);
            glass::solid_child(edit, false);
            with(|s| s.own = own_now);
            if !edit.is_null() {
                InvalidateRect(edit, null(), 0);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_DESTROY => {
            KillTimer(h, T_ANIM);
            KillTimer(h, T_QUERY);
            KillTimer(h, T_REFOCUS);
            KillTimer(h, T_HOLD);
            KillTimer(h, T_SCROLL);
            stop_wheel_chase(h);
            if with(|s| s.wnd as HWND) == h {
                with(|s| { s.open = false; s.wnd = 0; s.edit = 0; s.t0 = None; s.opening = false; s.down = None; s.scroll_t0 = None; });
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint(h, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint(h, wp as HDC);
            0
        }
        WM_MOUSEMOVE => {
            let drag = with(|s| {
                let d = s.down.as_mut()?;
                if !d.touch || d.menu {
                    return None;
                }
                if !d.dragging && (x - d.x).abs().max((y - d.y).abs()) > sc(10) {
                    d.dragging = true;
                }
                let delta = d.last_y - y;
                d.last_y = y;
                if d.dragging {
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(d.t_last).as_secs_f32() * 1000.0;
                    d.t_last = now;
                    if delta != 0 && (4.0..=80.0).contains(&dt) {
                        let inst = delta as f32 / dt;
                        d.vy = d.vy * 0.25 + inst * 0.75;
                    } else if dt > 80.0 {
                        d.vy = 0.0;
                    }
                }
                Some((d.dragging, delta))
            });
            if let Some((dragging, delta)) = drag {
                if dragging {
                    KillTimer(h, T_HOLD);
                    scroll_drag_by(h, delta);
                    return 0;
                }
            }
            let scope_open = with(|s| s.scope_open);
            let sh = scope_hit(x, y, scope_open);
            let n = with(|s| s.results.len());
            let i = if sh != -1 || scope_open { -1 } else { at(x, y, n) };
            let changed_hot = with(|s| {
                let a = std::mem::replace(&mut s.hot, i);
                let b = std::mem::replace(&mut s.scope_hot, sh);
                a != i || b != sh
            });
            if changed_hot {
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            if with(|s| std::mem::replace(&mut s.hot, -1)) != -1 {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let scope_open = with(|s| s.scope_open);
            let sh = scope_hit(x, y, scope_open);
            if sh == -2 {
                with(|s| {
                    s.scope_open = !s.scope_open;
                    s.scope_hot = -1;
                });
                invalidate(h);
                return 0;
            }
            if sh >= 0 && scope_open {
                apply_scope(h, SCOPES[sh as usize]);
                if !offscreen() {
                    SetFocus(with(|s| s.edit as HWND));
                }
                return 0;
            }
            if scope_open {
                with(|s| (s.scope_open, s.scope_hot) = (false, -1));
                invalidate(h);
            }
            if draw::inside(&magnifier_btn_rect(), x, y) {
                KillTimer(h, T_QUERY);
                query(h);
                return 0;
            }
            let n = with(|s| s.results.len());
            let i = if scope_open { -1 } else { at(x, y, n) };
            if i < 0 {
                return 0;
            }
            cancel_down(h);
            let touch = touch_input();
            with(|s| {
                s.sel = i;
                s.down = Some(Down { index: i, x, y, last_y: y, touch, dragging: false, menu: false, vy: 0.0, t_last: Instant::now() });
            });
            SetCapture(h);
            if touch {
                SetTimer(h, T_HOLD, HOLD_MS, None);
            }
            invalidate(h);
            0
        }
        WM_LBUTTONUP => {
            if with(|s| s.scope_open) {
                return 0;
            }
            let down = with(|s| s.down.take());
            KillTimer(h, T_HOLD);
            if GetCapture() == h {
                ReleaseCapture();
            }
            if let Some(d) = down {
                if d.dragging && d.touch && !style::reduce_motion() && d.t_last.elapsed().as_millis() < 90 {
                    scroll_by(h, (d.vy * 240.0) as i32);
                }
                let n = with(|s| s.results.len());
                if !d.dragging && !d.menu && at(x, y, n) == d.index {
                    launch(d.index);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            cancel_down(h);
            let n = with(|s| s.results.len());
            let i = at(x, y, n);
            if i >= 0 {
                context_menu(h, i, x, y, false);
            }
            0
        }
        WM_MOUSEWHEEL => {
            wheel_px(h, winrust_common::scroll::wheel_delta(wp));
            0
        }
        winrust_common::touch::WM_GESTURENOTIFY => {
            winrust_common::touch::allow_vertical_pan(h);
            DefWindowProcW(h, m, wp, lp)
        }
        winrust_common::touch::WM_GESTURE => {
            if let Some(dy) = winrust_common::touch::vertical_pan(h, lp) {
                if dy != 0 { scroll_drag_by(h, dy); }
                0
            } else {
                DefWindowProcW(h, m, wp, lp)
            }
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            cancel_down(h);
            0
        }
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            // The on-screen keyboard takes the activation when it appears: that is not a click outside, so the pane
            // stays and takes the caret back once the keyboard has settled (timer T_REFOCUS decides; a real click
            // elsewhere still closes it).
            if winrust_common::touch::keyboard_took_activation(lp) {
                with(|s| s.refocus = 0);
                SetTimer(h, T_REFOCUS, winrust_common::touch::REFOCUS_MS, None);
                return 0;
            }
            close();
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        ffi::c_void,
        fs::{File, OpenOptions},
        io::{Read, Write},
        os::windows::io::{FromRawHandle, RawHandle},
        ptr::null_mut,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, HANDLE},
        System::LibraryLoader::GetModuleHandleW,
    };

    #[test]
    fn destroyed_search_window_handle_is_forgotten_and_never_reported_open() {
        unsafe {
            register(GetModuleHandleW(null_mut()));
            let prev = with(|s| (s.wnd, s.open));
            let wnd = draw::new_window(CLS, false); // hidden WS_POPUP: never shown in this test
            assert!(!wnd.is_null());
            with(|s| { s.wnd = wnd as isize; s.open = true; });
            assert!(is_open());
            DestroyWindow(wnd);
            assert_eq!(with(|s| s.wnd), 0);
            assert!(!with(|s| s.open));
            assert!(!is_open());
            with(|s| { s.wnd = prev.0; s.open = prev.1; s.t0 = None; });
        }
    }

    #[test]
    fn apps_come_first_once() {
        let v = order(vec![
            r"C:\docs\notes.txt".into(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Notepad.lnk".into(),
            r"C:\DOCS\NOTES.TXT".into(),
        ]);
        assert_eq!(v.len(), 2, "each once");
        assert!(is_app(&v[0]), "the app first");
        assert_eq!(labels(&v[0]).0, "Notepad");
        assert_eq!(labels(&v[1]), ("notes.txt".to_string(), r"C:\docs".to_string()));
    }

    #[test]
    fn scrolled_rows_are_hit_where_they_are_painted() {
        let scroll = 3 * sc(ROW_H) + sc(11);
        let painted = row_at(6, scroll);
        let x = (painted.left + painted.right) / 2;
        let y = (painted.top + painted.bottom) / 2;
        assert_eq!(at_scrolled(x, y, 16, scroll), 6);
        assert_eq!(at_scrolled(x, y, 16, 0), 3, "the old fixed hit rows would choose the wrong result here");
        assert_eq!(at_scrolled(x, list_top() - 1, 16, scroll), -1, "the search box is not a result");
        assert_eq!(at_scrolled(x, y, 5, scroll), -1, "no invisible row after the end");
    }

    // -----------------------------------------------------------------------------------------------------------------
    // The pane off the screen: the whole way from the Search button to the painted rows, without a real service, a real
    // keyboard or the focus of the session's own windows (Kit 71).
    // -----------------------------------------------------------------------------------------------------------------

    /// What the fake service answers for "note": four files and an app, the app last, so the pane has to put it first.
    const APP: &str = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\WinRust Test App.lnk";
    const FILES: [&str; 4] = [
        r"C:\docs\notes.txt",
        r"C:\docs\notebook\ideas.md",
        r"C:\Users\Public\Documents\note-draft.txt",
        r"C:\Users\Public\Pictures\notes.png",
    ];

    static FAKE_STOP: AtomicBool = AtomicBool::new(false); // the fake services are told to leave
    static FAKE_DONE: AtomicUsize = AtomicUsize::new(0); // how many of them have

    // The pipe server's own calls: topbar does not link the pipes feature (windows-sys), the harness brings the two it
    // needs itself.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(name: *const u16, open_mode: u32, pipe_mode: u32, max_instances: u32, out_size: u32, in_size: u32, timeout: u32, sa: *mut c_void) -> HANDLE;
        fn ConnectNamedPipe(h: HANDLE, overlapped: *mut c_void) -> i32;
    }

    fn bad(h: HANDLE) -> bool {
        h.is_null() || h as isize == -1
    }

    /// A listening pipe instance: duplex, byte mode, blocking, and no remote clients. The first instance of a name is
    /// made with FILE_FLAG_FIRST_PIPE_INSTANCE, which fails when the name is taken: the harness then never stands in
    /// for a service that is really running.
    unsafe fn pipe(name: &[u16], first: bool) -> HANDLE {
        let open_mode = 0x3 | if first { 0x0008_0000 } else { 0 };
        CreateNamedPipeW(name.as_ptr(), open_mode, 0x8, 2, 4096, 4096, 0, null_mut())
    }

    fn reply_for(q: &str) -> String {
        if q.trim().eq_ignore_ascii_case("many") {
            return (0..20).map(|i| format!("C:\\docs\\many\\result-{i:02}.txt\n")).collect();
        }
        if !q.trim().eq_ignore_ascii_case("note") {
            return String::new();
        }
        FILES.iter().chain([APP].iter()).map(|p| format!("{p}\n")).collect()
    }

    /// One drive's fake service: the instance `first` (already listening) answers one query after the other until
    /// FAKE_STOP. A second instance is made the moment a client is connected, so a query never finds the name missing
    /// (that would send the client to the scheduler for the real service, which must never run here).
    unsafe fn serve(name: Vec<u16>, first: isize) {
        let mut cur = first as HANDLE;
        while !FAKE_STOP.load(Relaxed) {
            let connected = ConnectNamedPipe(cur, null_mut()) != 0 || GetLastError() == 535; // ERROR_PIPE_CONNECTED
            let spare = pipe(&name, false);
            if connected {
                let mut f = File::from_raw_handle(cur as RawHandle);
                let mut q = [0u8; 512];
                if let Ok(n) = f.read(&mut q) {
                    if n > 0 {
                        let _ = f.write_all(reply_for(&String::from_utf8_lossy(&q[..n])).as_bytes());
                    }
                }
                drop(f); // hangs up: the client reads its answer to the end
            } else {
                CloseHandle(cur);
            }
            if bad(spare) {
                FAKE_DONE.fetch_add(1, Relaxed);
                return;
            }
            cur = spare;
        }
        CloseHandle(cur);
        FAKE_DONE.fetch_add(1, Relaxed);
    }

    /// What a message loop does for `ms`, or until `done` says so. True when `done` came true.
    unsafe fn pump(ms: u64, done: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if done() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// The pane's client area as it paints itself (BGRA, the top row first), printed into a bitmap of our own: nothing
    /// of the screen is read.
    unsafe fn render(wnd: HWND) -> (Vec<u32>, i32, i32) {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(wnd, &mut cr);
        let (w, h) = (cr.right.max(1), cr.bottom.max(1));
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let screen = GetDC(null_mut());
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let dc = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        assert!(!bmp.is_null() && !bits.is_null() && !dc.is_null(), "no bitmap for the pane");
        let old = SelectObject(dc, bmp as _);
        SendMessageW(wnd, WM_PRINTCLIENT, dc as usize, 0);
        let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize).to_vec();
        SelectObject(dc, old);
        DeleteDC(dc);
        DeleteObject(bmp as _);
        (px, w, h)
    }

    /// How many pixels of `r` differ between two renders of the same pane.
    fn changed(a: &[u32], b: &[u32], w: i32, h: i32, r: RECT) -> usize {
        let mut n = 0;
        for y in r.top.clamp(0, h)..r.bottom.clamp(0, h) {
            for x in r.left.clamp(0, w)..r.right.clamp(0, w) {
                if a[(y * w + x) as usize] != b[(y * w + x) as usize] {
                    n += 1;
                }
            }
        }
        n
    }

    /// The pane as a BMP, for a look at it outside the test (`WINRUST_PANE_SHOT=<file>`).
    fn write_bmp(path: &std::ffi::OsStr, px: &[u32], w: i32, h: i32) {
        let (w, h) = (w as usize, h as usize);
        let mut out = Vec::with_capacity(54 + px.len() * 4);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + px.len() * 4) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes()); // bottom-up
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out.extend_from_slice(&((px.len() * 4) as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 16]);
        for y in (0..h).rev() {
            for x in 0..w {
                out.extend_from_slice(&px[y * w + x].to_le_bytes());
            }
        }
        let _ = std::fs::write(path, out);
    }

    /// The whole way, as the device walks it: the Search button opens the Charm search pane, typing reaches the box,
    /// the pane asks the services and paints the rows (apps first), a keyboard that takes the activation does not
    /// close it (Kit 70), the button toggles it, and a click somewhere else closes it.
    #[test]
    fn the_search_button_opens_a_pane_that_answers_types_and_survives_the_keyboard() {
        unsafe {
            // ---- the machine as the harness needs it
            // This charm-specific harness opts in without writing the user's setting; restore it even after a panic.
            struct RestoreCharms(u32);
            impl Drop for RestoreCharms {
                fn drop(&mut self) { crate::opt_vals()[crate::Opt::CharmsBar as usize].store(self.0, Relaxed); }
            }
            let _charms = RestoreCharms(crate::opt_vals()[crate::Opt::CharmsBar as usize].swap(1, Relaxed));
            assert!(!winrust_common::touch::field_busy(), "a keyboard invocation of this process is still settling");
            assert_ne!(winrust_common::glass::effective(), winrust_common::glass::Glass::Live, "the live glass captures the screen: the harness must not run with it");
            SetProcessDPIAware();

            // ---- a fake service behind every drive's pipe, made before the first query
            let drives = winrust_common::search::drive_letters();
            assert!(!drives.is_empty(), "no drive letter to serve");
            let mut servers = Vec::new();
            for d in &drives {
                let mut name: Vec<u16> = winrust_common::search::pipe_name(*d).encode_utf16().collect();
                name.push(0);
                let h = pipe(&name, true);
                assert!(!bad(h), "the pipe of drive {d} could not be made (a real rs-search service running?): error {}", GetLastError());
                let first = h as isize; // a handle is not Send: the thread takes it as a number
                servers.push(std::thread::spawn(move || serve(name, first)));
            }

            // ---- the pane, far left of every screen, never activated
            let hi = GetModuleHandleW(null());
            super::super::INST.set(hi as isize);
            register(hi);
            OFFSCREEN.store(true, Relaxed);
            crate::click(crate::SEARCH, true, false);
            let (wnd, edit) = with(|s| (s.wnd as HWND, s.edit as HWND));
            assert!(is_open(), "the Search button did not open the Charm search pane");
            assert!(!wnd.is_null() && IsWindow(wnd) != 0 && !edit.is_null(), "the pane has no window or no search box");
            assert!(pump(5000, || with(|s| s.t0.is_none())), "the pane never finished sliding in");
            assert!(with(|s| s.opening && s.fade == 255), "the slide did not end open and opaque");
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(wnd, &mut wr);
            assert!(wr.right < -10000 && IsWindowVisible(wnd) != 0, "the pane is not off the screen: left {} right {}", wr.left, wr.right);
            assert!(GetForegroundWindow() != wnd, "the harness took the focus");

            // ---- typing reaches the box, the pane asks the services and lists the answers, the app first
            for ch in "note".chars() {
                SendMessageW(edit, WM_CHAR, ch as usize, 0);
            }
            let mut b = [0u16; 64];
            let n = GetWindowTextW(edit, b.as_mut_ptr(), 64).max(0) as usize;
            assert_eq!(String::from_utf16_lossy(&b[..n]), "note", "the typing did not reach the box");
            assert!(pump(20_000, || with(|s| s.results.len()) == 5), "the pane never answered: {:?}", with(|s| s.results.clone()));
            let results = with(|s| s.results.clone());
            assert!(is_app(&results[0]), "the app is not first: {results:?}");
            assert_eq!(labels(&results[0]).0, "WinRust Test App");
            assert_eq!(labels(&results[1]), ("notes.txt".to_string(), r"C:\docs".to_string()));

            // ---- the rows are painted where they should be: the pane with its results against the empty one
            let (filled, w, h) = render(wnd);
            if let Some(path) = std::env::var_os("WINRUST_PANE_SHOT") {
                write_bmp(&path, &filled, w, h);
            }
            SetWindowTextW(edit, draw::wide("").as_ptr());
            assert!(pump(5000, || with(|s| s.results.is_empty())), "the box was emptied but the results stayed");
            let (empty, w2, h2) = render(wnd);
            assert_eq!((w, h), (w2, h2), "the pane changed size between the two renders");
            for i in 0..5 {
                let r = row(i);
                let text_area = rc(r.left + sc(48), r.top + sc(6), r.right - sc(10), r.bottom - sc(4));
                let n = changed(&filled, &empty, w, h, text_area);
                assert!(n > 100, "row {i} paints no text: {n} pixels differ from the empty pane");
            }
            let below = changed(&filled, &empty, w, h, rc(0, row(5).bottom, w, h));
            assert_eq!(below, 0, "{below} pixels below the fifth row differ: something else is drawn there");

            // ---- more rows than fit: the wheel and a finger move both the painted rows and their hit targets. These are
            // real window messages, not just calls to the scrolling helper; SetMessageExtraInfo marks the synthetic press
            // as touch in the same way Windows marks its legacy mouse messages.
            SetWindowPos(wnd, null_mut(), 0, 0, sc(PANE_W), sc(720), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE); // the Surface's logical height
            SetWindowTextW(edit, draw::wide("many").as_ptr());
            assert!(pump(20_000, || with(|s| s.results.len()) == MAX_ROWS), "the overflowing query never answered");
            assert!(max_scroll(sc(720)) > 4 * sc(ROW_H), "the test pane does not overflow");
            SendMessageW(wnd, WM_MOUSEWHEEL, (-120i32 as u16 as usize) << 16, 0);
            assert_eq!(with(|s| s.scroll_target), 2 * sc(ROW_H), "the wheel targeted two smooth-scrolled rows");
            for _ in 0..150 {
                SendMessageW(wnd, WM_TIMER, T_WHEEL as usize, 0);
                if with(|s| s.scroll) == 2 * sc(ROW_H) { break; }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(with(|s| s.scroll), 2 * sc(ROW_H), "the smooth wheel glide settled on two rows");
            let r = row(6);
            assert_eq!(at_scrolled((r.left + r.right) / 2, (r.top + r.bottom) / 2, MAX_ROWS, with(|s| s.scroll)), 6);
            let x = sc(100);
            let y = list_top() + 5 * sc(ROW_H);
            let before = with(|s| s.scroll);
            let touch = 0xFF51_5700usize as isize;
            SetMessageExtraInfo(touch);
            SendMessageW(wnd, WM_LBUTTONDOWN, 1, (y as isize) << 16 | x as isize);
            SendMessageW(wnd, WM_MOUSEMOVE, 1, ((y - sc(80)) as isize) << 16 | x as isize);
            assert!(with(|s| s.down.as_ref().is_some_and(|d| d.dragging)), "the finger movement did not become a drag");
            assert_eq!(with(|s| s.scroll), before + sc(80), "the finger did not move the results");
            SendMessageW(wnd, WM_LBUTTONUP, 0, ((y - sc(80)) as isize) << 16 | x as isize);
            SetMessageExtraInfo(0);
            assert!(is_open() && with(|s| s.results.len()) == MAX_ROWS, "releasing the scroll launched a result");

            // ---- the keyboard appears and takes the activation: the pane stays (Kit 70 closed it here). The keyboard's
            // own window is only named in the message, never shown or activated: the machine's when it has one, else a
            // hidden stand-in of the keyboard's class.
            SetWindowTextW(edit, draw::wide("").as_ptr());
            assert!(pump(5000, || with(|s| s.results.is_empty())), "the scrolling query did not clear");
            for ch in "note".chars() {
                SendMessageW(edit, WM_CHAR, ch as usize, 0);
            }
            assert!(pump(20_000, || with(|s| s.results.len()) == 5), "the second query never answered");
            let kb_class = draw::wide("IPTip_Main_Window");
            let mut kb = FindWindowW(kb_class.as_ptr(), null());
            let mut stand_in = false;
            if kb.is_null() {
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: hi, lpszClassName: kb_class.as_ptr(), ..std::mem::zeroed() });
                kb = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, kb_class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hi, null());
                stand_in = true;
            }
            assert!(!kb.is_null(), "no keyboard window to name");
            assert!(winrust_common::touch::is_keyboard_window(kb), "the window named as the keyboard's is not seen as one");
            SendMessageW(wnd, WM_ACTIVATE, WA_INACTIVE as usize, kb as isize);
            assert!(is_open(), "the keyboard's deactivation closed the pane (the Kit 70 regression)");
            assert_eq!(with(|s| s.results.len()), 5, "the results are gone");
            if stand_in {
                DestroyWindow(kb);
            }
            // No keyboard comes to the front of the session, so the bounded refocus gives up and closes the pane (it
            // must not hang open for ever).
            assert!(!winrust_common::touch::is_keyboard_window(GetForegroundWindow()), "a keyboard is in front of the session: the pane would take the focus back");
            assert!(pump(8000, || !is_open()), "the pane stayed open although no keyboard ever came to the front");
            assert!(pump(3000, || with(|s| s.t0.is_none())), "the closing slide never ended");
            assert!(IsWindowVisible(wnd) == 0, "the closed pane is still shown");

            // ---- the button toggles
            crate::click(crate::SEARCH, true, false);
            assert!(is_open(), "the button did not open the pane again");
            crate::click(crate::SEARCH, true, false);
            assert!(!is_open(), "the second click did not close it");
            assert!(pump(3000, || with(|s| s.t0.is_none())), "the closing slide never ended");

            // ---- a click somewhere else closes it
            crate::click(crate::SEARCH, true, false);
            assert!(is_open(), "the pane did not open a third time");
            assert!(pump(3000, || with(|s| s.t0.is_none())), "the slide never ended");
            let desk = GetDesktopWindow();
            assert!(!winrust_common::touch::is_keyboard_window(desk), "the desktop window counts as the keyboard's");
            assert!(!winrust_common::touch::is_keyboard_window(GetForegroundWindow()), "the window in front of the session is a keyboard's");
            SendMessageW(wnd, WM_ACTIVATE, WA_INACTIVE as usize, desk as isize);
            assert!(!is_open(), "a click elsewhere did not close the pane");

            // ---- clean up: the pane and its GDI objects, then the fake services
            if is_open() {
                close();
            }
            assert!(pump(3000, || with(|s| s.t0.is_none())), "the last slide never ended");
            DestroyWindow(wnd);
            with(|s| {
                for gdi in [s.brush, s.font] {
                    if gdi != 0 {
                        DeleteObject(gdi as _);
                    }
                }
                (s.brush, s.font, s.wnd, s.edit, s.open, s.results) = (0, 0, 0, 0, false, Vec::new());
            });
            OFFSCREEN.store(false, Relaxed);
            FAKE_STOP.store(true, Relaxed);
            for d in &drives {
                // one client that hangs up at once lets the service's ConnectNamedPipe return
                let _ = OpenOptions::new().read(true).write(true).open(winrust_common::search::pipe_name(*d));
            }
            let end = Instant::now() + Duration::from_millis(5000);
            while FAKE_DONE.load(Relaxed) < drives.len() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(FAKE_DONE.load(Relaxed), drives.len(), "a fake service did not stop");
            for s in servers {
                let _ = s.join();
            }
        }
    }

    #[test]
    fn search_scope_filter_labels_and_glass_layout_are_pure_and_exact() {
        settings::set_en_preview_labels(true);
        assert_eq!(SCOPES.map(scope_label), ["Everywhere", "Apps", "Settings", "Files"]);
        settings::set_en_preview_labels(false);

        let v = vec![
            APP.to_string(),
            r"C:\docs\notes.txt".to_string(),
            r"C:\Windows\System32\desk.cpl".to_string(),
            "ms-settings:display".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Administrative Tools\Tools.lnk".to_string(),
        ];
        assert_eq!(filter_scope(&v, SearchScope::Everywhere).len(), 5);
        assert_eq!(filter_scope(&v, SearchScope::Apps), vec![APP.to_string()]);
        assert_eq!(filter_scope(&v, SearchScope::Files), vec![r"C:\docs\notes.txt".to_string()]);
        assert_eq!(filter_scope(&v, SearchScope::Settings).len(), 3);

        let overlaps = |a: &RECT, b: &RECT| a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        let sb = scope_button_rect();
        let b = box_rect();
        assert!(!overlaps(&sb, &b));
        assert!(sb.bottom < b.top && b.top == sc(HEAD_H));
        let mb = magnifier_btn_rect();
        assert_eq!(mb.right, b.right);
        assert_eq!(mb.left, b.right - sc(30));
        assert!(scope_option_rect(0).top >= b.bottom, "open scope options never cover the search box or magnifier button");
        assert!(scope_hit(sb.left + 2, sb.top + 2, false) == -2);
        assert_eq!(scope_hit(scope_option_rect(0).left + 2, scope_option_rect(0).top + 2, false), -1);
        for i in 0..SCOPES.len() {
            let r = scope_option_rect(i);
            assert_eq!(scope_hit(r.left + 4, (r.top + r.bottom) / 2, true), i as i32);
            if i > 0 {
                assert!(!overlaps(&scope_option_rect(i - 1), &r));
            }
        }
        // Five rows end well above the bottom of a 720 logical screen, and box leaves enough overflow for `many`.
        assert!(row_at(4, 0).bottom < row_at(5, 0).top + sc(ROW_H));
        assert!(sc(HEAD_H) + sc(BOX_H) + sc(16) + MAX_ROWS as i32 * sc(ROW_H) - (sc(720) - list_top()) > 4 * sc(ROW_H));
    }

    #[test]
    fn offscreen_search_glass_pane_renders_scope_and_magnifier_on_accent_glass() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, null_mut()), 0);
            settings::set_en_preview_labels(true);
            let shot_dir = std::env::var_os("WINRUST_CHARMS_SHOT_DIR").map(std::path::PathBuf::from);
            let accent = 0x00B4_1746;
            let s = (sc(100) as f32 / 100.0).max(1.0);
            let (w, ht) = ((PANE_W as f32 * s).round() as i32, (720.0 * s).round() as i32);
            let sample: Vec<(Option<HICON>, String, String)> = vec![
                (None, "Notepad".into(), "App".into()),
                (None, "notes.txt".into(), r"C:\docs".into()),
                (None, "Notebook".into(), r"C:\docs\notebook".into()),
            ];
            let screen_dc = GetDC(null_mut());
            for (name, scope, sopen) in [
                ("search_charm_glass", SearchScope::Everywhere, false),
                ("search_charm_scope_open_glass", SearchScope::Apps, true),
            ] {
                if let Some(mut c) = glass::Canvas::new(screen_dc, w, ht) {
                    draw::fill(c.dc, rc(0, 0, w, ht), 0x0062_3460); // simulated purple desktop blur
                    c.snapshot();
                    paint_search_body_into(c.dc, w, ht, accent, scope, sopen, -1, &sample, 0, -1, 0);
                    c.matte_tinted(205, pane_tint_for(accent), 0, 205);
                    let px = c.raw_pixels();
                    // Magnifier button is live accent on its interior right edge, field never white.
                    let mb = magnifier_btn_rect();
                    let mbx = (mb.left + mb.right) / 2;
                    let mby = mb.top + sc(3);
                    let center_px = px[(mby * w + (mb.left + 4)) as usize];
                    let accent_bgr_dib = ((accent & 0xFF) << 16) | (accent & 0xFF00) | ((accent >> 16) & 0xFF);
                    assert_eq!(center_px & 0x00FF_FFFF, accent_bgr_dib, "magnifier square is in live accent color");
                    let _ = mbx;
                    let field_px = px[((box_rect().top + sc(4)) * w + (box_rect().left + 4)) as usize] & 0x00FF_FFFF;
                    assert_ne!(field_px, 0x00FF_FFFF, "search field interior is dark, never white");
                    // Body painter covers the whole field interior (including the area under the child EDIT) with one
                    // uniform field_bg color; only the magnifier square on the right is accent.
                    let b = box_rect();
                    let fbg_bgr = {
                        let c = field_bg_for(accent);
                        ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
                    };
                    for yy in (b.top + sc(3))..(b.bottom - sc(3)) {
                        for xx in (b.left + sc(3))..(mb.left - sc(3)) {
                            assert_eq!(px[(yy * w + xx) as usize] & 0x00FF_FFFF, fbg_bgr, "field interior pixel ({xx},{yy}) uniform");
                        }
                    }
                    if let Some(dir) = &shot_dir {
                        write_bmp(dir.join(format!("{name}.bmp")).as_os_str(), &px, w, ht);
                    }
                    drop(c);
                }
            }
            ReleaseDC(null_mut(), screen_dc);
            settings::set_en_preview_labels(false);
        }
    }
}
