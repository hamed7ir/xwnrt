//! winrust-rt: the charm bar (Search, Share, Start, Devices, Settings down the right edge) and the clock card it brings
//! along at the bottom left (time, date, network, battery). Both slide in; the bar takes the keyboard (arrows, Enter,
//! Esc) and closes when it loses it.
use super::draw::{self, rc, sc};
use std::{cell::Cell, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Globalization::{GetDateFormatW, GetTimeFormatW},
    Graphics::Gdi::*,
    System::{Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS}, SystemInformation::GetLocalTime},
    UI::{Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP}, WindowsAndMessaging::*},
};
use winrust_common::style::{self, pal};

const BAR_W: i32 = 86;
const ITEM_H: i32 = 96;
const CARD_W: i32 = 420;
const CARD_H: i32 = 150;
const CLS: &str = "winrust_charms_bar";
const CARD_CLS: &str = "winrust_charms_clock";
const T_ANIM: usize = 1;

#[derive(Clone, Copy)]
struct State {
    bar: isize,
    card: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    hot: i32,     // the charm under the pointer or the keyboard (-1 none)
    own: bool,    // WinRust's own blur under the bar
    own_card: bool,
    rest: RECT,   // where the bar rests
    card_rest: RECT,
    fade: u8,
}

thread_local! {
    static S: Cell<State> = const { Cell::new(State { bar: 0, card: 0, open: false, t0: None, opening: false, hot: -1, own: false, own_card: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, card_rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0 }) };
}

pub(super) unsafe fn owns(target: HWND) -> bool {
    let state = S.get();
    [state.bar, state.card].into_iter().any(|window|
        window != 0 && (target == window as HWND || IsChild(window as HWND, target) != 0))
}

fn st() -> State {
    S.get()
}

fn set(f: impl FnOnce(&mut State)) {
    let mut s = S.get();
    f(&mut s);
    S.set(s);
}

/// The five charms: glyph and name.
fn charms() -> [(&'static str, &'static str); 5] {
    [
        ("\u{E721}", winrust_common::t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索")),
        ("\u{E72D}", winrust_common::t!("Поделиться", "Share", ja: "共有", pt: "Compartilhar", zh: "共享")),
        ("", winrust_common::t!("Пуск", "Start", ja: "スタート", pt: "Iniciar", zh: "开始")), // drawn: four squares
        ("\u{E772}", winrust_common::t!("Устройства", "Devices", ja: "デバイス", pt: "Dispositivos", zh: "设备")),
        ("\u{E713}", winrust_common::t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置")),
    ]
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(bar_proc));
    draw::register(hi, CARD_CLS, Some(card_proc));
}

pub fn is_open() -> bool {
    st().open
}

pub unsafe fn open() {
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(BAR_W), mon.bottom - mon.top);
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    let card_rest = rc(mon.left + sc(48), mon.bottom - sc(56) - sc(CARD_H), mon.left + sc(48) + sc(CARD_W), mon.bottom - sc(56));
    let mut s = st();
    if s.bar == 0 {
        s.bar = draw::new_window(CLS, true) as isize;
        s.card = draw::new_window(CARD_CLS, false) as isize;
    }
    let (bar, card) = (s.bar as HWND, s.card as HWND);
    SetWindowPos(bar, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    SetWindowPos(card, HWND_TOPMOST, card_rest.left, card_rest.top, sc(CARD_W), sc(CARD_H), SWP_NOACTIVATE);
    s.own = draw::glass_on(bar, rest);
    s.own_card = draw::glass_on(card, card_rest);
    (s.open, s.t0, s.opening, s.hot, s.rest, s.card_rest, s.fade) = (true, Some(Instant::now()), true, -1, rest, card_rest, 0);
    S.set(s);
    draw::set_fade(bar, 0);
    draw::set_fade(card, 0);
    ShowWindow(card, SW_SHOWNOACTIVATE);
    ShowWindow(bar, SW_SHOWNOACTIVATE);
    draw::focus(bar);
    SetTimer(bar, T_ANIM, 15, None);
}

pub unsafe fn close() {
    let s = st();
    if !s.open {
        return;
    }
    set(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    SetTimer(s.bar as HWND, T_ANIM, 15, None);
}

/// One frame of the slide (and the card's fade).
unsafe fn step() {
    let s = st();
    let (bar, card) = (s.bar as HWND, s.card as HWND);
    let w = s.rest.right - s.rest.left;
    let Some(t0) = s.t0 else { return };
    let (from, to) = if s.opening { (w, 0) } else { (0, w) };
    let (off, fade, moving) = draw::slide(t0, from, to, s.opening);
    SetWindowPos(bar, std::ptr::null_mut(), s.rest.left + off, s.rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    let rise = if s.opening { (sc(14) as f32 * (1.0 - fade as f32 / 255.0)) as i32 } else { 0 };
    SetWindowPos(card, std::ptr::null_mut(), s.card_rest.left, s.card_rest.top + rise, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    draw::set_fade(bar, fade);
    draw::set_fade(card, fade);
    set(|s| s.fade = fade);
    InvalidateRect(bar, null(), 0);
    InvalidateRect(card, null(), 0);
    if !moving {
        KillTimer(bar, T_ANIM);
        set(|s| s.t0 = None);
        if !s.opening {
            ShowWindow(bar, SW_HIDE);
            ShowWindow(card, SW_HIDE);
        }
    }
}

/// Where charm `i` sits in the bar (client coordinates).
fn item_rect(i: i32, h: i32) -> RECT {
    let (w, ih) = (sc(BAR_W), sc(ITEM_H));
    let top = (h - 5 * ih) / 2;
    rc(0, top + i * ih, w, top + (i + 1) * ih)
}

fn item_at(x: i32, y: i32, h: i32) -> i32 {
    (0..5).find(|&i| draw::inside(&item_rect(i, h), x, y)).unwrap_or(-1)
}

/// What charm `i` does.
unsafe fn act(i: i32) {
    let host = super::host();
    match i {
        0 => super::open(super::Pane::Search),
        1 => {
            super::close_all(None);
            (host.snip)(); // a picture of the screen to share (the bar's snip)
        }
        2 => {
            super::close_all(None);
            (host.start)();
        }
        3 => {
            super::close_all(None);
            (host.devices)();
        }
        4 => {
            super::close_all(None);
            (host.settings)();
        }
        _ => {}
    }
}

unsafe fn paint_bar(h: HWND, wdc: HDC) {
    let s = st();
    draw::paint(h, wdc, s.own, s.rest, s.fade, |dc, w, ht| {
        let p = pal();
        draw::fill(dc, rc(0, 0, 1, ht), p.line); // the edge towards the screen
        let (fg, fl) = (draw::font(26, 400, style::icon_face()), draw::font(12, 400, style::ui_face()));
        for (i, (glyph, name)) in charms().iter().enumerate() {
            let r = item_rect(i as i32, ht);
            if s.hot == i as i32 {
                draw::round(dc, rc(r.left + sc(6), r.top + sc(4), r.right - sc(6), r.bottom - sc(4)), p.hover, sc(8));
            }
            let g = rc(r.left, r.top + sc(14), r.right, r.top + sc(52));
            if i == 2 {
                // Start: four squares (the accent when lit)
                let c = if s.hot == 2 { p.accent } else { p.text };
                let (cx, cy, q, gap) = ((g.left + g.right) / 2, (g.top + g.bottom) / 2, sc(9), sc(2));
                for (dx, dy) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
                    let (x0, y0) = (cx + dx * (q + gap) + if dx == 0 { gap / 2 } else { -gap / 2 }, cy + dy * (q + gap) + if dy == 0 { gap / 2 } else { -gap / 2 });
                    draw::fill(dc, rc(x0, y0, x0 + q, y0 + q), c);
                }
            } else {
                draw::text(dc, glyph, g, p.text, fg, DT_CENTER);
            }
            draw::text(dc, name, rc(r.left, r.top + sc(56), r.right, r.top + sc(80)), p.dim, fl, DT_CENTER);
        }
        DeleteObject(fg as _);
        DeleteObject(fl as _);
        let _ = w;
    });
}

/// "13:42", "Sunday", "December 6" in the user's format.
unsafe fn now_text() -> (String, String, String) {
    let mut t = std::mem::zeroed();
    GetLocalTime(&mut t);
    let fmt = |f: &dyn Fn(*mut u16, i32) -> i32| {
        let mut b = [0u16; 64];
        let n = f(b.as_mut_ptr(), 64);
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    };
    const TIME_NOSECONDS: u32 = 2;
    let time = fmt(&|b, n| GetTimeFormatW(0x0400, TIME_NOSECONDS, &t, null(), b, n));
    let (dw, md) = (draw::wide("dddd"), draw::wide("MMMM d"));
    let day = fmt(&|b, n| GetDateFormatW(0x0400, 0, &t, dw.as_ptr(), b, n));
    let date = fmt(&|b, n| GetDateFormatW(0x0400, 0, &t, md.as_ptr(), b, n));
    (time, day, date)
}

unsafe fn paint_card(h: HWND, wdc: HDC) {
    let s = st();
    draw::paint(h, wdc, s.own_card, s.card_rest, s.fade, |dc, w, ht| {
        let p = pal();
        let (time, day, date) = now_text();
        let (ft, fd, fg, fs) = (draw::font(64, 300, style::ui_face()), draw::font(20, 400, style::ui_face()), draw::font(16, 400, style::icon_face()), draw::font(13, 400, style::ui_face()));
        // the time big, the day and the date beside it
        let mut tr = rc(0, 0, 0, 0);
        let tw: Vec<u16> = time.encode_utf16().collect();
        let old = SelectObject(dc, ft as _);
        DrawTextW(dc, tw.as_ptr(), tw.len() as i32, &mut tr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        let x0 = sc(20);
        draw::text(dc, &time, rc(x0, sc(14), x0 + tr.right + sc(4), sc(100)), p.text, ft, DT_LEFT);
        let x1 = x0 + tr.right + sc(18);
        draw::text(dc, &day, rc(x1, sc(28), w - sc(12), sc(56)), p.text, fd, DT_LEFT | DT_END_ELLIPSIS);
        draw::text(dc, &date, rc(x1, sc(56), w - sc(12), sc(84)), p.dim, fd, DT_LEFT | DT_END_ELLIPSIS);
        // network and battery along the bottom
        let host = super::host();
        let (ng, nt) = match (host.net)() {
            super::Net::Wifi(_) => ("\u{E701}", "Wi‑Fi".to_string()),
            super::Net::NoInternet(_) => ("\u{E701}", winrust_common::t!("Нет интернета", "No internet", ja: "インターネットなし", pt: "Sem internet", zh: "无 Internet").to_string()),
            super::Net::Cable => ("\u{E839}", "Ethernet".to_string()),
            super::Net::Offline => ("\u{E871}", winrust_common::t!("Нет сети", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").to_string()),
        };
        let y = ht - sc(40);
        draw::text(dc, ng, rc(x0, y, x0 + sc(24), y + sc(28)), p.text, fg, DT_CENTER);
        draw::text(dc, &nt, rc(x0 + sc(30), y, x0 + sc(170), y + sc(28)), p.dim, fs, DT_LEFT | DT_END_ELLIPSIS);
        let mut ps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut ps) != 0 && ps.BatteryFlag & 128 == 0 && ps.BatteryLifePercent <= 100 {
            let bx = x0 + sc(190);
            let charging = ps.ACLineStatus == 1;
            draw::text(dc, if charging { "\u{E83E}" } else { "\u{E83F}" }, rc(bx, y, bx + sc(24), y + sc(28)), p.text, fg, DT_CENTER);
            draw::text(dc, &format!("{} %", ps.BatteryLifePercent), rc(bx + sc(30), y, w - sc(12), y + sc(28)), p.dim, fs, DT_LEFT);
        }
        for f in [ft, fd, fg, fs] {
            DeleteObject(f as _);
        }
    });
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let height = || {
        let mut r = rc(0, 0, 0, 0);
        GetClientRect(h, &mut r);
        r.bottom
    };
    match m {
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint_bar(h, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint_bar(h, wp as HDC);
            0
        }
        WM_MOUSEMOVE => {
            let i = item_at(x, y, height());
            if i != st().hot {
                set(|s| s.hot = i);
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            set(|s| s.hot = -1);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            act(item_at(x, y, height()));
            0
        }
        WM_KEYDOWN => {
            let k = wp as u16;
            let hot = st().hot;
            if k == VK_ESCAPE {
                close();
            } else if k == VK_DOWN || k == VK_UP {
                let n = if k == VK_DOWN { (hot + 1).rem_euclid(5) } else { (if hot < 0 { 4 } else { hot - 1 }).rem_euclid(5) };
                set(|s| s.hot = n);
                InvalidateRect(h, null(), 0);
            } else if k == VK_RETURN && hot >= 0 {
                act(hot);
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

unsafe extern "system" fn card_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint_card(h, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint_card(h, wp as HDC);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_charms_stack_in_the_middle() {
        let h = 1000;
        let (a, e) = (item_rect(0, h), item_rect(4, h));
        assert_eq!(a.top - 0, h - e.bottom, "centred");
        assert_eq!(item_at(sc(BAR_W) / 2, (a.top + a.bottom) / 2, h), 0);
        assert_eq!(item_at(sc(BAR_W) / 2, 2, h), -1);
    }
}
