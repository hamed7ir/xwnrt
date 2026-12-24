//! winrust-rt: the search charm: a pane on the right with a search box; WinRust's search answers (every drive's index,
//! asked on a worker thread so a slow drive never stops the pane), apps first, then files. Enter or a tap opens.
use super::draw::{self, rc, sc};
use std::{cell::RefCell, collections::HashMap, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_UP},
        Shell::{DefSubclassProc, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SetWindowSubclass, ShellExecuteW},
        WindowsAndMessaging::*,
    },
};
use winrust_common::style::{self, pal};

const PANE_W: i32 = 400;
const HEAD_H: i32 = 72;
const BOX_H: i32 = 40;
const ROW_H: i32 = 52;
const MAX_ROWS: usize = 16;
const CLS: &str = "winrust_charms_search";
const T_ANIM: usize = 1;
const T_QUERY: usize = 2;
const T_REFOCUS: usize = 3;
const T_HOLD: usize = 4;
const HOLD_MS: u32 = 450;
const WM_RESULTS: u32 = WM_APP + 1; // wp = query number, lp = Box<Vec<String>>

struct Down {
    index: i32,
    x: i32,
    y: i32,
    last_y: i32,
    touch: bool,
    dragging: bool,
    menu: bool,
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
    results: Vec<String>,
    sel: i32,
    hot: i32,
    scroll: i32,
    content_h: i32,
    down: Option<Down>,
    refocus: u32,
    icons: HashMap<String, isize>,
    brush: isize,
    font: isize,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, edit: 0, open: false, t0: None, opening: false, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, seq: 0, results: Vec::new(), sel: 0, hot: -1, scroll: 0, content_h: 0, down: None, refocus: 0, icons: HashMap::new(), brush: 0, font: 0 });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
}

pub fn is_open() -> bool {
    with(|s| s.open)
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

fn scroll_to(h: HWND, value: i32) {
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let value = value.clamp(0, max_scroll(cr.bottom));
    if with(|s| std::mem::replace(&mut s.scroll, value)) != value {
        invalidate(h);
    }
}

fn scroll_by(h: HWND, delta: i32) {
    scroll_to(h, with(|s| s.scroll).saturating_add(delta));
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

fn touch_input() -> bool {
    // Legacy mouse messages retain the touch/pen signature even when Windows generated them from a pointer.
    unsafe { GetMessageExtraInfo() as u32 & 0xFFFF_FF00 == 0xFF51_5700 }
}

fn box_rect() -> RECT {
    rc(sc(20), sc(HEAD_H), sc(PANE_W) - sc(20), sc(HEAD_H) + sc(BOX_H))
}

fn pill() -> u32 {
    style::mix(pal().bg, pal().text, 0.10)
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
    if wnd.is_null() {
        wnd = draw::new_window(CLS, !offscreen());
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
    MoveWindow(edit, b.left + sc(14), (b.top + b.bottom - eh) / 2, b.right - b.left - sc(28), eh, 1);
    SetWindowTextW(edit, draw::wide("").as_ptr());
    SetWindowPos(wnd, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    let own = draw::glass_controls(wnd, rest);
    let old = with(|s| {
        (s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.results, s.sel, s.hot, s.scroll, s.content_h, s.down, s.refocus) = (true, Some(Instant::now()), true, own, rest, 0, Vec::new(), 0, -1, 0, 0, None, 0);
        std::mem::replace(&mut s.brush, CreateSolidBrush(pill()) as isize)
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
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        return;
    }
    cancel_down(wnd as HWND);
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    KillTimer(wnd as HWND, T_REFOCUS);
    SetTimer(wnd as HWND, T_ANIM, 15, None);
}

unsafe fn step() {
    let (wnd, rest, t0, opening) = with(|s| (s.wnd as HWND, s.rest, s.t0, s.opening));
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
        with(|s| (s.results, s.sel, s.scroll, s.content_h) = (Vec::new(), 0, 0, 0));
        InvalidateRect(h, null(), 0);
        return;
    }
    let hw = h as isize;
    std::thread::spawn(move || {
        let v = order(winrust_common::search::ask_all(&q));
        unsafe { PostMessageW(hw as HWND, WM_RESULTS, seq, Box::into_raw(Box::new(v)) as isize) };
    });
}

unsafe fn launch(i: i32) {
    let p = with(|s| s.results.get(i.max(0) as usize).cloned());
    if let (true, Some(p)) = (i >= 0, p) {
        super::close_all(None);
        (super::host().open)(&p);
    }
}

unsafe fn paint(h: HWND, wdc: HDC) {
    let (own, rest, fade, results, sel, hot) = with(|s| (s.own, s.rest, s.fade, s.results.clone(), s.sel, s.hot));
    draw::paint(h, wdc, own, rest, fade, |dc, w, ht| {
        let p = pal();
        draw::fill(dc, rc(0, 0, 1, ht), p.line);
        let (fh, fn_, fs) = (draw::font(28, 300, style::ui_face()), draw::font(14, 600, style::ui_face()), draw::font(12, 400, style::ui_face()));
        draw::text(dc, winrust_common::t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索"), rc(sc(20), sc(16), w - sc(20), sc(60)), p.text, fh, DT_LEFT);
        draw::round(dc, box_rect(), pill(), sc(10));
        let content_h = results.len() as i32 * sc(ROW_H);
        let max = (content_h - (ht - list_top())).max(0);
        with(|s| {
            s.content_h = content_h;
            s.scroll = s.scroll.clamp(0, max);
        });
        let saved = SaveDC(dc);
        IntersectClipRect(dc, 0, list_top(), w, ht);
        for (i, r) in results.iter().enumerate() {
            let rr = row(i as i32);
            if rr.bottom <= list_top() {
                continue;
            }
            if rr.top >= ht {
                break;
            }
            if i as i32 == sel || i as i32 == hot {
                draw::round(dc, rr, if i as i32 == sel { p.active } else { p.hover }, sc(8));
            }
            let ic = icon(r);
            if !ic.is_null() {
                DrawIconEx(dc, rr.left + sc(12), (rr.top + rr.bottom - sc(24)) / 2, ic, sc(24), sc(24), 0, std::ptr::null_mut(), DI_NORMAL);
            }
            let (name, sub) = labels(r);
            draw::text(dc, &name, rc(rr.left + sc(48), rr.top + sc(6), rr.right - sc(10), rr.top + sc(28)), p.text, fn_, DT_LEFT | DT_END_ELLIPSIS);
            draw::text(dc, &sub, rc(rr.left + sc(48), rr.top + sc(28), rr.right - sc(10), rr.bottom - sc(4)), p.dim, fs, DT_LEFT | DT_PATH_ELLIPSIS);
        }
        RestoreDC(dc, saved);
        if max > 0 {
            let track = rc(w - sc(5), list_top() + sc(4), w - sc(2), ht - sc(4));
            let shown = (ht - list_top()).max(1);
            let thumb_h = ((track.bottom - track.top) as i64 * shown as i64 / content_h.max(1) as i64) as i32;
            let travel = track.bottom - track.top - thumb_h.max(sc(18));
            let thumb_y = track.top + (travel as i64 * with(|s| s.scroll) as i64 / max as i64) as i32;
            draw::round(dc, track, style::mix(p.bg, p.text, 0.08), sc(2));
            draw::round(dc, rc(track.left, thumb_y, track.right, thumb_y + thumb_h.max(sc(18))), style::mix(p.bg, p.text, 0.28), sc(2));
        }
        for f in [fh, fn_, fs] {
            DeleteObject(f as _);
        }
    });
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
            let w = draw::wide(&path);
            let verb = draw::wide("runas");
            ShellExecuteW(h, verb.as_ptr(), w.as_ptr(), null(), null(), SW_SHOWNORMAL);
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
        winrust_common::touch::field_focus();
    }
    if m == WM_MOUSEWHEEL {
        let delta = (wp >> 16) as u16 as i16 as i32;
        scroll_by(GetParent(h), -delta / 120 * 3 * sc(ROW_H));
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
    DefSubclassProc(h, m, wp, lp)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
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
                        winrust_common::fg::force(wnd); // the keyboard has settled in front: the caret comes back to the box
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
                    s.content_h = v.len() as i32 * sc(ROW_H);
                    (s.results, s.sel, s.hot, s.scroll) = (v, 0, -1, 0);
                });
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            SetTextColor(dc, pal().text);
            SetBkColor(dc, pill());
            with(|s| s.brush)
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
                Some((d.dragging, delta))
            });
            if let Some((dragging, delta)) = drag {
                if dragging {
                    KillTimer(h, T_HOLD);
                    scroll_by(h, delta);
                    return 0;
                }
            }
            let n = with(|s| s.results.len());
            let i = at(x, y, n);
            if with(|s| std::mem::replace(&mut s.hot, i)) != i {
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            with(|s| s.hot = -1);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONDOWN => {
            let n = with(|s| s.results.len());
            let i = at(x, y, n);
            if i < 0 {
                return 0;
            }
            cancel_down(h);
            let touch = touch_input();
            with(|s| {
                s.sel = i;
                s.down = Some(Down { index: i, x, y, last_y: y, touch, dragging: false, menu: false });
            });
            SetCapture(h);
            if touch {
                SetTimer(h, T_HOLD, HOLD_MS, None);
            }
            invalidate(h);
            0
        }
        WM_LBUTTONUP => {
            let down = with(|s| s.down.take());
            KillTimer(h, T_HOLD);
            if GetCapture() == h {
                ReleaseCapture();
            }
            if let Some(d) = down {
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
            let delta = (wp >> 16) as u16 as i16 as i32;
            scroll_by(h, -delta / 120 * 3 * sc(ROW_H));
            0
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
            assert_eq!(crate::opt(crate::Opt::SearchCharm), 1, "%APPDATA%\\topbar-search-charm.txt turns the new default off; the harness needs the default");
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
            assert_eq!(with(|s| s.scroll), 3 * sc(ROW_H), "the wheel did not scroll three rows");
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
}
