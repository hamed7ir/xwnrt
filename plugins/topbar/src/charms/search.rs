//! winrust-rt: the search charm: a pane on the right with a search box; WinRust's search answers (every drive's index,
//! asked on a worker thread so a slow drive never stops the pane), apps first, then files. Enter or a tap opens.
use super::draw::{self, rc, sc};
use std::{cell::RefCell, collections::HashMap, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Input::KeyboardAndMouse::{SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP},
        Shell::{DefSubclassProc, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SetWindowSubclass},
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
const WM_RESULTS: u32 = WM_APP + 1; // wp = query number, lp = Box<Vec<String>>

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
    icons: HashMap<String, isize>,
    brush: isize,
    font: isize,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, edit: 0, open: false, t0: None, opening: false, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, seq: 0, results: Vec::new(), sel: 0, hot: -1, icons: HashMap::new(), brush: 0, font: 0 });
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
fn row(i: i32) -> RECT {
    let top = sc(HEAD_H) + sc(BOX_H) + sc(16);
    rc(sc(10), top + i * sc(ROW_H), sc(PANE_W) - sc(10), top + (i + 1) * sc(ROW_H))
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
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    let (mut wnd, mut edit) = with(|s| (s.wnd as HWND, s.edit as HWND));
    if wnd.is_null() {
        wnd = draw::new_window(CLS, true);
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
        (s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.results, s.sel, s.hot) = (true, Some(Instant::now()), true, own, rest, 0, Vec::new(), 0, -1);
        std::mem::replace(&mut s.brush, CreateSolidBrush(pill()) as isize)
    });
    if old != 0 {
        DeleteObject(old as _);
    }
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    draw::focus(wnd);
    SetFocus(edit);
    SetTimer(wnd, T_ANIM, 15, None);
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        return;
    }
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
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
        with(|s| (s.results, s.sel) = (Vec::new(), 0));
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
        for (i, r) in results.iter().enumerate() {
            let rr = row(i as i32);
            if rr.bottom > ht {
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
        for f in [fh, fn_, fs] {
            DeleteObject(f as _);
        }
    });
}

fn at(x: i32, y: i32, n: usize) -> i32 {
    (0..n as i32).find(|&i| draw::inside(&row(i), x, y)).unwrap_or(-1)
}

/// The box's keys: arrows move through the results, Enter opens, Esc closes the pane.
unsafe extern "system" fn edit_sub(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if m == WM_SETFOCUS {
        winrust_common::touch::field_focus();
    }
    if m == WM_KEYDOWN {
        let k = wp as u16;
        let n = with(|s| s.results.len()) as i32;
        if k == VK_ESCAPE {
            close();
            return 0;
        }
        if k == VK_RETURN {
            launch(with(|s| s.sel));
            return 0;
        }
        if (k == VK_DOWN || k == VK_UP) && n > 0 {
            with(|s| s.sel = if k == VK_DOWN { (s.sel + 1).min(n - 1) } else { (s.sel - 1).max(0) });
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
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
            SetTimer(h, T_QUERY, 120, None); // a short pause in the typing
            0
        }
        WM_RESULTS => {
            let v = *Box::from_raw(lp as *mut Vec<String>);
            if with(|s| s.seq) == wp {
                with(|s| (s.results, s.sel) = (v, 0));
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
        WM_LBUTTONUP => {
            let n = with(|s| s.results.len());
            launch(at(x, y, n));
            0
        }
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            close();
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
