//! winrust-rt: the action center: a pane on the right with the notifications Windows keeps, by app (newest first, each
//! one dismissed with its x, or all at once), and the quick actions at the bottom (Wi-Fi, Bluetooth, airplane mode,
//! energy saver, night light, mobile hotspot, Project, all settings). The clock-adjacent notification button opens it;
//! the Settings charm opens Settings or Start personalization. While it is open a one-second tick refreshes the list.
use super::{
    Note, Tile,
    draw::{self, rc, sc},
};
use std::{cell::RefCell, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE}, WindowsAndMessaging::*},
};
use winrust_common::style::{self, pal};

const PANE_W: i32 = 400;
const TILE_H: i32 = 64;
const COLS: i32 = 4;
const CLS: &str = "winrust_charms_action";
const T_ANIM: usize = 1;
const T_TICK: usize = 2;

/// What can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    ClearAll,
    Open(u32),
    Dismiss(u32),
    Tile(usize),
}

struct State {
    wnd: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    own: bool,
    rest: RECT,
    fade: u8,
    hot: Hit,
    hits: Vec<(RECT, Hit)>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, open: false, t0: None, opening: false, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, hot: Hit::None, hits: Vec::new() });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

/// The quick actions: glyph, name, what it switches (None: it opens something).
fn tiles() -> [(&'static str, &'static str, Option<Tile>); 8] {
    use winrust_common::t;
    [
        ("\u{E701}", "Wi‑Fi", Some(Tile::Wifi)),
        ("\u{E702}", "Bluetooth", Some(Tile::Bluetooth)),
        ("\u{E709}", t!("Авиарежим", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式"), Some(Tile::Airplane)),
        ("\u{E945}", t!("Экономия", "Energy saver", ja: "省エネ", pt: "Economia", zh: "节能"), Some(Tile::Saver)),
        ("\u{E708}", t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式"), Some(Tile::Night)),
        ("\u{E704}", t!("Точка доступа", "Hotspot", ja: "ホットスポット", pt: "Hotspot", zh: "热点"), Some(Tile::Hotspot)),
        ("\u{E7F4}", t!("Проецировать", "Project", ja: "表示", pt: "Projetar", zh: "投影"), None),
        ("\u{E713}", t!("Все параметры", "All settings", ja: "すべての設定", pt: "Configurações", zh: "所有设置"), None),
    ]
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
}

pub fn is_open() -> bool {
    with(|s| s.open)
}

/// The notifications by app: (app, its notes), apps in the order of their newest note.
fn groups(notes: &[Note]) -> Vec<(String, Vec<Note>)> {
    let mut out: Vec<(String, Vec<Note>)> = Vec::new();
    for n in notes {
        match out.iter_mut().find(|g| g.0 == n.app) {
            Some(g) => g.1.push(n.clone()),
            None => out.push((n.app.clone(), vec![n.clone()])),
        }
    }
    out
}

pub unsafe fn open() {
    let host = super::host();
    (host.notes_refresh)();
    (host.quick_refresh)();
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(PANE_W), mon.bottom - mon.top);
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    let wnd = with(|s| s.wnd as HWND);
    let wnd = if wnd.is_null() { draw::new_window(CLS, true) } else { wnd };
    SetWindowPos(wnd, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    let own = draw::glass_on(wnd, rest);
    with(|s| (s.wnd, s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.hot) = (wnd as isize, true, Some(Instant::now()), true, own, rest, 0, Hit::None));
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    draw::focus(wnd);
    SetTimer(wnd, T_ANIM, 15, None);
    SetTimer(wnd, T_TICK, 1000, None);
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        return;
    }
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    KillTimer(wnd as HWND, T_TICK);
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

/// Where quick action `i` sits, in a pane `w` x `h`.
fn tile_rect(i: usize, w: i32, h: i32) -> RECT {
    let n = tiles().len() as i32;
    let rows = (n + COLS - 1) / COLS;
    let gap = sc(8);
    let tw = (w - sc(20) * 2 - gap * (COLS - 1)) / COLS;
    let top = h - sc(20) - rows * sc(TILE_H) - (rows - 1) * gap;
    let (c, r) = (i as i32 % COLS, i as i32 / COLS);
    let (x, y) = (sc(20) + c * (tw + gap), top + r * (sc(TILE_H) + gap));
    rc(x, y, x + tw, y + sc(TILE_H))
}

unsafe fn paint(h: HWND, wdc: HDC) {
    let (own, rest, fade, hot) = with(|s| (s.own, s.rest, s.fade, s.hot));
    let host = super::host();
    let notes = (host.notes)();
    let mut hits: Vec<(RECT, Hit)> = Vec::new();
    draw::paint(h, wdc, own, rest, fade, |dc, w, ht| {
        use winrust_common::t;
        let p = pal();
        draw::fill(dc, rc(0, 0, 1, ht), p.line);
        let (fh, fa, fn_, fg, fs) = (draw::font(22, 600, style::ui_face()), draw::font(13, 600, style::ui_face()), draw::font(13, 400, style::ui_face()), draw::font(18, 400, style::icon_face()), draw::font(12, 400, style::ui_face()));
        let fx = draw::font(10, 400, style::icon_face()); // the dismiss cross
        draw::text(dc, t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知"), rc(sc(20), sc(16), w - sc(120), sc(52)), p.text, fh, DT_LEFT);
        let tiles_top = tile_rect(0, w, ht).top;
        let list_bottom = tiles_top - sc(16);
        let mut y = sc(64);
        match notes.as_deref() {
            Some(list) if !list.is_empty() => {
                let clear = rc(w - sc(110), sc(22), w - sc(20), sc(48));
                draw::text(dc, t!("Очистить все", "Clear all", ja: "すべてクリア", pt: "Limpar tudo", zh: "全部清除"), clear, if hot == Hit::ClearAll { p.text } else { p.accent }, fs, DT_RIGHT);
                hits.push((clear, Hit::ClearAll));
                let mut left = list.len();
                'groups: for (app, ns) in groups(list) {
                    if y + sc(30) > list_bottom {
                        break;
                    }
                    draw::text(dc, if app.is_empty() { "?" } else { app.as_str() }, rc(sc(20), y, w - sc(20), y + sc(26)), p.text, fa, DT_LEFT | DT_END_ELLIPSIS);
                    y += sc(28);
                    for n in ns {
                        let card = rc(sc(14), y, w - sc(14), y + sc(52));
                        if card.bottom > list_bottom {
                            break 'groups;
                        }
                        let hit = Hit::Dismiss(n.id);
                        let x = rc(card.right - sc(32), card.top, card.right - sc(6), card.top + sc(26));
                        let body = rc(card.left, card.top, x.left, card.bottom);
                        draw::round(dc, card, if matches!(hot, Hit::Open(id) if id == n.id) || hot == hit { p.active } else { p.hover }, sc(8));
                        draw::text(dc, &n.text, rc(card.left + sc(12), card.top + sc(6), card.right - sc(36), card.bottom - sc(6)), p.dim, fn_, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
                        draw::text(dc, "\u{E711}", x, if hot == hit { p.text } else { p.dim }, fx, DT_CENTER);
                        hits.push((body, Hit::Open(n.id)));
                        hits.push((x, hit));
                        y = card.bottom + sc(6);
                        left -= 1;
                    }
                    y += sc(6);
                }
                if left > 0 {
                    draw::text(dc, &winrust_common::tf!("и ещё {}", "and {} more", ja: "ほか {} 件", pt: "e mais {}", zh: "另有 {} 条", left), rc(sc(20), list_bottom - sc(22), w - sc(20), list_bottom), p.dim, fs, DT_LEFT);
                }
            }
            Some(_) => draw::text(dc, t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知"), rc(sc(20), y, w - sc(20), y + sc(30)), p.dim, fn_, DT_LEFT),
            None => draw::text(dc, t!("Уведомления сейчас недоступны", "Notifications are not available now", ja: "現在、通知は利用できません", pt: "Notificações indisponíveis no momento", zh: "通知目前不可用"), rc(sc(20), y, w - sc(20), y + sc(30)), p.dim, fn_, DT_LEFT | DT_WORDBREAK),
        }
        // the quick actions
        for (i, (glyph, name, tile)) in tiles().iter().enumerate() {
            let r = tile_rect(i, w, ht);
            let state = tile.and_then(|t| (host.quick)(t));
            let on = state == Some(true);
            let off = tile.is_some() && state.is_none(); // not on this device
            let bg = if on { p.accent } else if hot == Hit::Tile(i) { p.active } else { p.hover };
            draw::round(dc, r, bg, sc(8));
            let fgc = if on { winrust_common::style::on_accent() } else if off { style::mix(p.dim, p.bg, 0.4) } else { p.text };
            draw::text(dc, glyph, rc(r.left + sc(10), r.top + sc(8), r.left + sc(40), r.top + sc(32)), fgc, fg, DT_LEFT);
            draw::text(dc, name, rc(r.left + sc(10), r.top + sc(34), r.right - sc(6), r.bottom - sc(6)), fgc, fs, DT_LEFT | DT_END_ELLIPSIS);
            if !off {
                hits.push((r, Hit::Tile(i)));
            }
        }
        for f in [fh, fa, fn_, fg, fs, fx] {
            DeleteObject(f as _);
        }
    });
    with(|s| s.hits = hits);
}

unsafe fn hit_at(x: i32, y: i32) -> Hit {
    with(|s| s.hits.iter().find(|(r, _)| draw::inside(r, x, y)).map_or(Hit::None, |h| h.1))
}

unsafe fn click(h: HWND, hit: Hit) {
    let host = super::host();
    match hit {
        Hit::ClearAll => (host.notes_clear)(),
        Hit::Open(id) => {
            if (host.notes_open)(id) {
                super::close_all(None);
            }
        }
        Hit::Dismiss(id) => (host.notes_dismiss)(id),
        Hit::Tile(i) => match tiles()[i].2 {
            Some(t) => {
                let on = (host.quick)(t) == Some(true);
                (host.quick_set)(t, !on);
                (host.quick_refresh)();
            }
            None if i == 6 => {
                super::close_all(None);
                let _ = std::process::Command::new("DisplaySwitch.exe").spawn(); // Win+P's own panel
            }
            None => {
                super::close_all(None);
                (host.settings)();
            }
        },
        Hit::None => {}
    }
    InvalidateRect(h, null(), 0);
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_TIMER if wp == T_TICK => {
            InvalidateRect(h, null(), 0); // what the bar's threads read meanwhile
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
            let hit = hit_at(x, y);
            if with(|s| std::mem::replace(&mut s.hot, hit)) != hit {
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            with(|s| s.hot = Hit::None);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            click(h, hit_at(x, y));
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            close();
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
    fn notes_group_by_app_newest_first() {
        let n = |id: u32, app: &str| Note { id, app: app.into(), text: format!("n{id}") };
        let g = groups(&[n(5, "Mail"), n(4, "Chat"), n(3, "Mail")]);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].0, "Mail");
        assert_eq!(g[0].1.iter().map(|x| x.id).collect::<Vec<_>>(), vec![5, 3]);
        assert_eq!(g[1].0, "Chat");
    }

    #[test]
    fn tiles_sit_at_the_bottom_in_rows_of_four() {
        let (w, h) = (sc(PANE_W), 1000);
        let (a, d, e) = (tile_rect(0, w, h), tile_rect(3, w, h), tile_rect(4, w, h));
        assert_eq!(a.top, d.top, "one row");
        assert!(e.top > a.top && e.left == a.left, "the next row");
        assert!(tile_rect(7, w, h).bottom <= h);
    }
}
