//! winrust-rt: the charm bar (Search, Share, Start, Devices, Settings down the right edge) and the clock card it brings
//! along at the bottom left (time, date, network, battery). The bar keeps the classic WinRust look (width `sc(86)`, centered
//! 5 x `sc(96)` stack, Segoe icon glyphs, 4-square Start mark and palette glass); only the clock card has the redesigned
//! glass matching the charm bar's exact glass (same glass_on / draw::paint tint and alpha) with stacked Wi-Fi / battery
//! vector icons, large light time and weekday/date filling the card,
//! updated once per minute by a timer that runs ONLY while the card is visible. Both slide in; the bar takes the keyboard
//! and closes on Escape.
use super::{
    draw::{self, rc, sc},
    gicons, settings,
};
use std::{cell::Cell, ptr::{null, null_mut}, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM},
    Globalization::{GetDateFormatW, GetTimeFormatW},
    Graphics::{
        Gdi::*,
        GdiPlus::{GdipCreateFromHDC, GdipDeleteGraphics, GdipSetSmoothingMode, GpGraphics, SmoothingModeAntiAlias},
    },
    System::{Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS}, SystemInformation::GetLocalTime},
    UI::{
        Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP},
        WindowsAndMessaging::*,
    },
};
use winrust_common::{style, style::pal};
#[cfg(test)]
use winrust_common::glass;

const BAR_W: i32 = 86;
const ITEM_H: i32 = 96;
const CARD_W: i32 = 456;
const CARD_H: i32 = 124; // accent glass clock card height (logical px)
const CLS: &str = "winrust_charms_bar";
const CARD_CLS: &str = "winrust_charms_clock";
const T_ANIM: usize = 1;
const T_CLOCK: usize = 2;
const T_CARD_CLOSE: usize = 3;
const WHITE: u32 = 0x00FF_FFFF;

#[derive(Clone, Copy)]
struct State {
    bar: isize,
    card: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    hot: i32, // the charm under the pointer or the keyboard (-1 none)
    own: bool, // WinRust's own blur under the bar
    own_card: bool,
    rest: RECT, // where the bar rests
    card_rest: RECT,
    fade: u8,
    clock_aligned: bool,
}

thread_local! {
    static S: Cell<State> = const { Cell::new(State { bar: 0, card: 0, open: false, t0: None, opening: false, hot: -1, own: false, own_card: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, card_rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, clock_aligned: false }) };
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

fn now_scale() -> f32 {
    (sc(100) as f32 / 100.0).max(1.0)
}

/// The five charms in the original bar: glyph and name.
fn charms() -> [(&'static str, &'static str); 5] {
    [
        ("\u{E721}", settings::lbl("Search", winrust_common::t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索"))),
        ("\u{E72D}", settings::lbl("Share", winrust_common::t!("Поделиться", "Share", ja: "共有", pt: "Compartilhar", zh: "共享"))),
        ("", settings::lbl("Start", winrust_common::t!("Пуск", "Start", ja: "スタート", pt: "Iniciar", zh: "开始"))), // drawn: four squares
        ("\u{E772}", settings::lbl("Devices", winrust_common::t!("Устройства", "Devices", ja: "デバイス", pt: "Dispositivos", zh: "设备"))),
        ("\u{E713}", settings::lbl("Settings", winrust_common::t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置"))),
    ]
}

fn mkfont_s(scale: f32, px: i32, weight: i32) -> HFONT {
    unsafe { CreateFontW(-((px as f32 * scale).round() as i32).max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, draw::wide("Segoe UI").as_ptr()) }
}

#[derive(Clone, Copy)]
pub(crate) struct ClockBoxes {
    pub wifi: RECT,
    pub battery: RECT,
    pub time: RECT,
    pub day: RECT,
    pub date: RECT,
}

/// Pure layout of the bottom-left clock card's inner boxes for a measured time width (`time_w` in device pixels).
/// No width cap squeezing day/date: callers pass `clock_fit_fonts` so measured time + day/date always fit together.
pub(crate) fn clock_boxes(scale: f32, w: i32, h: i32, time_w: i32) -> ClockBoxes {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let cx = l(28);
    // Square icon boxes keep gicons' 24x24 grid proportions exact.
    let wifi = rc(cx - l(14), l(20), cx + l(14), l(48));
    let battery = rc(cx - l(14), l(74), cx + l(14), l(102));
    let tx = l(52);
    let right = w - l(14);
    let time = rc(tx, l(10), (tx + time_w + l(4)).min(right - l(20)), h - l(10));
    let rx = time.right + l(12);
    let day = rc(rx, l(28), right, l(60));
    let date = rc(rx, l(64), right, l(96));
    ClockBoxes { wifi, battery, time, day, date }
}

/// Pure font auto-fit for clock card: keeps the base 68 / 26 / 22 logical px proportions whenever they already fit, and
/// otherwise scales all three down by one shared factor so measured `time` plus the wider of `day`/`date` fit inside
/// `card_w` with comfortable slack — neither time nor date is ever clipped or ellipsized (fixes 12-hour `"2:52 AM"`).
pub(crate) fn clock_fit_fonts(scale: f32, card_w: i32, tw0: i32, dw0: i32, dtw0: i32, base_t: i32, base_d: i32, base_s: i32) -> (i32, i32, i32) {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let tx = l(52);
    let right = card_w - l(14);
    let reserved = l(4) + l(12) + l(10); // time slack + column gap + extra safety margin for integer rounding
    let avail = (right - tx - reserved).max(1);
    let need = tw0.max(1) + dw0.max(dtw0).max(1);
    let f = ((avail as f32) / (need as f32)).min(1.0);
    (
        ((base_t as f32 * f).round() as i32).max(20),
        ((base_d as f32 * f).round() as i32).max(13),
        ((base_s as f32 * f).round() as i32).max(12),
    )
}

unsafe fn measure_text_w(dc: HDC, font: HFONT, text: &str) -> i32 {
    let old = SelectObject(dc, font as _);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
    let r = GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut sz);
    SelectObject(dc, old);
    if r != 0 { sz.cx } else { 0 }
}

/// Pure foreground painter: stacked Wi-Fi/battery left, large time filling card height and weekday/date right, with
/// auto-fitted fonts so time, weekday and date never clip or ellipsize on 24-hour or 12-hour (`AM`/`PM`) strings.
pub(crate) unsafe fn paint_clock_content(dc: HDC, w: i32, h: i32, scale: f32, time: &str, day: &str, date: &str, wifi_lit: u32, batt_pct: u8) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let f0 = mkfont_s(scale, 68, 300);
    let d0 = mkfont_s(scale, 26, 400);
    let s0 = mkfont_s(scale, 22, 400);
    let (tw0, dw0, dtw0) = (measure_text_w(dc, f0, time), measure_text_w(dc, d0, day), measure_text_w(dc, s0, date));
    DeleteObject(f0 as _);
    DeleteObject(d0 as _);
    DeleteObject(s0 as _);

    let (tp, dp, sp) = clock_fit_fonts(scale, w, tw0, dw0, dtw0, 68, 26, 22);
    let ft = mkfont_s(scale, tp, 300);
    let fd = mkfont_s(scale, dp, 400);
    let fs = mkfont_s(scale, sp, 400);
    let tw = measure_text_w(dc, ft, time);
    let b = clock_boxes(scale, w, h, tw);
    gicons::draw(g, gicons::Kind::Wifi, b.wifi, WHITE, wifi_lit.min(4), scale);
    gicons::draw(g, gicons::Kind::Battery, b.battery, WHITE, batt_pct.min(100) as u32, scale);
    draw::text(dc, time, b.time, WHITE, ft, DT_LEFT);
    draw::text(dc, day, b.day, WHITE, fd, DT_LEFT);
    draw::text(dc, date, b.date, WHITE, fs, DT_LEFT);
    DeleteObject(ft as _);
    DeleteObject(fd as _);
    DeleteObject(fs as _);
    GdipDeleteGraphics(g);
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(bar_proc));
    draw::register(hi, CARD_CLS, Some(card_proc));
}

pub fn is_open() -> bool {
    let s = st();
    s.open && s.bar != 0 && unsafe { IsWindow(s.bar as HWND) } != 0
}

/// True when either the bar or the clock card window is still visible on screen (e.g. a stranded card after a half-close).
pub(super) fn any_visible() -> bool {
    let s = st();
    unsafe {
        [s.bar, s.card].into_iter().any(|w| w != 0 && IsWindow(w as HWND) != 0 && IsWindowVisible(w as HWND) != 0)
    }
}

/// Pure rule for reusing an existing window handle: only a non-zero, currently live HWND may be reused.
fn slot_reusable(slot: isize, alive: bool) -> bool {
    slot != 0 && alive
}

/// Pure rule for whether `close()` should slide on the bar timer or hide both windows right now.
fn close_slide_plan(open: bool, bar_alive: bool, reduce: bool) -> bool {
    open && bar_alive && !reduce
}

pub(crate) fn ms_to_next_minute() -> u32 {
    unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        let ms = (60u32.saturating_sub(t.wSecond as u32)) * 1000u32;
        ms.saturating_sub(t.wMilliseconds as u32).max(150)
    }
}

pub unsafe fn open() {
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(BAR_W), mon.bottom - mon.top);
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    let card_rest = rc(mon.left + sc(48), mon.bottom - sc(52) - sc(CARD_H), mon.left + sc(48) + sc(CARD_W), mon.bottom - sc(52));
    let mut s = st();
    // Validate bar and card handles independently: reusing a dead non-zero `s.bar` skipped creation and `SetTimer` on it
    // failed, leaving the bar off-screen forever while the still-live clock card was shown alone.
    let bar_ok = s.bar != 0 && IsWindow(s.bar as HWND) != 0;
    if !slot_reusable(s.bar, bar_ok) {
        s.bar = draw::new_window(CLS, true) as isize;
    }
    let card_ok = s.card != 0 && IsWindow(s.card as HWND) != 0;
    if !slot_reusable(s.card, card_ok) {
        s.card = draw::new_window(CARD_CLS, false) as isize;
    }
    let (bar, card) = (s.bar as HWND, s.card as HWND);
    let reduce = style::reduce_motion();
    let init_x = if reduce { rest.left } else { rest.left + w };
    SetWindowPos(bar, HWND_TOPMOST, init_x, rest.top, w, h, SWP_NOACTIVATE);
    SetWindowPos(card, HWND_TOPMOST, card_rest.left, card_rest.top, sc(CARD_W), sc(CARD_H), SWP_NOACTIVATE);
    // Identical palette glass on bar and clock card so they always match (including glass accent-tint and alpha).
    s.own = draw::glass_on(bar, rest);
    s.own_card = draw::glass_on(card, card_rest);
    (s.open, s.t0, s.opening, s.hot, s.rest, s.card_rest, s.fade, s.clock_aligned) = (true, if reduce { None } else { Some(Instant::now()) }, !reduce, -1, rest, card_rest, if reduce { 255 } else { 0 }, false);
    S.set(s);
    draw::set_fade(bar, if reduce { 255 } else { 0 });
    draw::set_fade(card, if reduce { 255 } else { 0 });
    ShowWindow(card, SW_SHOWNOACTIVATE);
    ShowWindow(bar, SW_SHOWNOACTIVATE);
    draw::focus(bar);
    KillTimer(card, T_CARD_CLOSE);
    if !reduce {
        if SetTimer(bar, T_ANIM, 15, None) == 0 {
            // No animation timer: snap the bar to its resting position so it never stays off the right edge.
            set(|st| { st.t0 = None; st.opening = false; st.fade = 255; });
            draw::set_fade(bar, 255);
            draw::set_fade(card, 255);
            SetWindowPos(bar, std::ptr::null_mut(), rest.left, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    // Minute update timer runs ONLY while the clock card is visible.
    SetTimer(card, T_CLOCK, ms_to_next_minute(), None);
    winrust_common::trace::log("switcher", &format!("charms bar open bar=0x{:x} card=0x{:x} t0_set={}", bar as isize, card as isize, st().t0.is_some()));
}

pub unsafe fn close() {
    let s = st();
    let bar = s.bar as HWND;
    let card = s.card as HWND;
    let bar_alive = s.bar != 0 && IsWindow(bar) != 0;
    let card_alive = s.card != 0 && IsWindow(card) != 0;
    let card_visible = card_alive && IsWindowVisible(card) != 0;
    let bar_visible = bar_alive && IsWindowVisible(bar) != 0;
    if !s.open && !card_visible && !bar_visible {
        return; // already closed and nothing left on screen
    }
    if card_alive { KillTimer(card, T_CLOCK); }
    let slide = close_slide_plan(s.open, bar_alive, style::reduce_motion());
    set(|s| {
        s.open = false;
        s.t0 = if slide { Some(Instant::now()) } else { None };
        s.opening = false;
        s.hot = -1;
    });
    if slide {
        // Failsafe timer directly on the card: even if the bar's timer stops, the clock card still hides after the slide.
        if card_alive { SetTimer(card, T_CARD_CLOSE, draw::SLIDE_MS as u32 + 250, None); }
        if SetTimer(bar, T_ANIM, 15, None) != 0 {
            winrust_common::trace::log("switcher", "charms bar close: slide started");
            return;
        }
    }
    // Immediate hide: reduce motion, dead bar, failed SetTimer, or cleaning up a stranded card from an earlier close.
    if bar_alive { KillTimer(bar, T_ANIM); ShowWindow(bar, SW_HIDE); }
    if card_alive { KillTimer(card, T_CARD_CLOSE); ShowWindow(card, SW_HIDE); }
    winrust_common::trace::log("switcher", "charms bar close: immediate hide");
}

/// One frame of the slide (and the card's fade).
unsafe fn step() {
    let s = st();
    let (bar, card) = (s.bar as HWND, s.card as HWND);
    if bar.is_null() || IsWindow(bar) == 0 {
        if !card.is_null() && IsWindow(card) != 0 { ShowWindow(card, SW_HIDE); KillTimer(card, T_CARD_CLOSE); }
        set(|st| { st.open = false; st.t0 = None; st.opening = false; st.bar = 0; });
        return;
    }
    let w = s.rest.right - s.rest.left;
    let Some(t0) = s.t0 else { KillTimer(bar, T_ANIM); return };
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
            KillTimer(card, T_CLOCK);
            ShowWindow(bar, SW_HIDE);
            ShowWindow(card, SW_HIDE);
        }
    }
}

/// Where charm `i` sits in the classic bar (client coordinates).
fn item_rect(i: i32, h: i32) -> RECT {
    let (w, ih) = (sc(BAR_W), sc(ITEM_H));
    let top = (h - 5 * ih) / 2;
    rc(0, top + i * ih, w, top + (i + 1) * ih)
}

fn item_at(x: i32, y: i32, h: i32) -> i32 {
    (0..5).find(|&i| draw::inside(&item_rect(i, h), x, y)).unwrap_or(-1)
}

/// What charm `i` does on the classic bar: Search pane, Share (glass Share pane), Start, Devices (glass Devices pane),
/// Settings (glass Settings root). Start stays open underneath except when toggling Start itself.
unsafe fn act(i: i32) {
    let host = super::host();
    match i {
        0 => super::open(super::Pane::Search),
        1 => {
            super::close_all(None);
            (host.snip)();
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

/// Original bar foreground: Segoe icon glyphs, four-square Start mark (accent when hovered), dim labels, hover pill.
pub(crate) unsafe fn paint_bar_foreground(dc: HDC, ht: i32, hot: i32) {
    let p = pal();
    draw::fill(dc, rc(0, 0, 1, ht), p.line);
    let (fg, fl) = (draw::font(26, 400, style::icon_face()), draw::font(12, 400, style::ui_face()));
    for (i, (glyph, name)) in charms().iter().enumerate() {
        let r = item_rect(i as i32, ht);
        if hot == i as i32 {
            draw::round(dc, rc(r.left + sc(6), r.top + sc(4), r.right - sc(6), r.bottom - sc(4)), p.hover, sc(8));
        }
        let g = rc(r.left, r.top + sc(14), r.right, r.top + sc(52));
        if i == 2 {
            let c = if hot == 2 { p.accent } else { p.text };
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
}

unsafe fn paint_bar(h: HWND, wdc: HDC) {
    let s = st();
    draw::paint(h, wdc, s.own, s.rest, s.fade, |dc, _w, ht| {
        paint_bar_foreground(dc, ht, s.hot);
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
    // Same glass painter as paint_bar (draw::paint -> p.bg + matte(panel_glass_alpha())): card glass == bar glass.
    draw::paint(h, wdc, s.own_card, s.card_rest, s.fade, |dc, w, ht| {
        let scale = now_scale();
        let host = super::host();
        let lit = match (host.net)() {
            super::Net::Wifi(q) | super::Net::NoInternet(q) => gicons::wifi_lit_bars(q),
            super::Net::Cable => 4,
            super::Net::Offline => 0,
        };
        let mut ps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        let batt = if GetSystemPowerStatus(&mut ps) != 0 && ps.BatteryFlag & 128 == 0 && ps.BatteryLifePercent <= 100 {
            ps.BatteryLifePercent as u8
        } else {
            0
        };
        let (time, day, date) = now_text();
        paint_clock_content(dc, w, ht, scale, &time, &day, &date, lit, batt);
    });
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == style::msg() || m == WM_SETTINGCHANGE {
        let state = st();
        if IsWindowVisible(h) != 0 {
            let own = draw::glass_on(h, state.rest);
            S.set(State { own, ..st() });
            draw::set_fade(h, state.fade);
        }
        InvalidateRect(h, null(), 0);
        return 0;
    }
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
        WM_CLOSE => {
            // Never let DefWindowProc destroy the bar window silently: close() also takes the clock card down.
            close();
            0
        }
        WM_NCDESTROY => {
            if h as isize == st().bar {
                let card = st().card as HWND;
                set(|s| { s.bar = 0; s.open = false; s.t0 = None; s.opening = false; s.hot = -1; });
                if card as isize != 0 && IsWindow(card) != 0 {
                    KillTimer(card, T_CLOCK);
                    KillTimer(card, T_CARD_CLOSE);
                    ShowWindow(card, SW_HIDE);
                }
                winrust_common::trace::log("switcher", "charms bar window destroyed: state reset, clock card hidden");
            }
            DefWindowProcW(h, m, wp, lp)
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
            if st().hot != -1 {
                set(|s| s.hot = -1);
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if st().open { act(item_at(x, y, height())); } // ignore clicks on a bar that is already closing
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
                if st().open { act(hot); }
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

unsafe extern "system" fn card_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == style::msg() || m == WM_SETTINGCHANGE {
        let state = st();
        if IsWindowVisible(h) != 0 {
            let own_card = draw::glass_on(h, state.card_rest);
            S.set(State { own_card, ..st() });
            draw::set_fade(h, state.fade);
        }
        InvalidateRect(h, null(), 0);
        return 0;
    }
    match m {
        WM_TIMER if wp == T_CARD_CLOSE => {
            KillTimer(h, T_CARD_CLOSE);
            if !st().open {
                ShowWindow(h, SW_HIDE);
            }
            0
        }
        WM_CLOSE => {
            close();
            0
        }
        WM_NCDESTROY => {
            if h as isize == st().card { set(|s| s.card = 0); }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_TIMER if wp == T_CLOCK => {
            if !st().clock_aligned {
                KillTimer(h, T_CLOCK);
                SetTimer(h, T_CLOCK, 60_000, None);
                set(|s| s.clock_aligned = true);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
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
    use std::{ffi::c_void, path::PathBuf};

    #[test]
    fn dead_bar_handles_are_never_reused_and_never_strand_the_clock_card() {
        assert!(slot_reusable(0x1234, true));
        assert!(!slot_reusable(0x1234, false), "non-zero but dead HWND must be recreated");
        assert!(!slot_reusable(0, true));
        assert!(close_slide_plan(true, true, false), "live open bar animates closed");
        assert!(!close_slide_plan(true, false, false), "dead bar never relies on its timer to hide the card");
        assert!(!close_slide_plan(false, true, false), "already-closed bar never restarts a slide");
        assert!(!close_slide_plan(true, true, true), "reduce motion hides immediately");
    }

    #[test]
    fn the_five_charms_stack_in_the_middle() {
        let h = 1000;
        let (a, e) = (item_rect(0, h), item_rect(4, h));
        assert_eq!(a.top - 0, h - e.bottom, "centred");
        assert_eq!(item_at(sc(BAR_W) / 2, (a.top + a.bottom) / 2, h), 0);
        assert_eq!(item_at(sc(BAR_W) / 2, 2, h), -1);
    }

    fn overlaps(a: &RECT, b: &RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    #[test]
    fn clock_card_layout_is_nonoverlapping_and_compact() {
        assert_eq!(BAR_W, 86);
        assert_eq!(CARD_W, 456);
        assert_eq!(CARD_H, 124);
        for (scale, w, h) in [(1.0f32, 456i32, 124i32), (1.5f32, 684i32, 186i32)] {
            // Both 24-hour ("10:54") and wide 12-hour ("11:59 PM") base measurements must fit without overlap/clipping.
            for (tw0, dw0, dtw0) in [(132, 95, 110), (252, 118, 142)] {
                let (tp, dp, sp) = clock_fit_fonts(scale, w, (tw0 as f32 * scale) as i32, (dw0 as f32 * scale) as i32, (dtw0 as f32 * scale) as i32, 68, 26, 22);
                assert!(tp >= 20 && dp >= 13 && sp >= 12);
                let ratio = tp as f32 / 68.0;
                // Approximate fitted measured widths (fonts scale linearly within 1 px rounding; reserved margin covers it).
                let tw_fit = ((tw0 as f32 * scale) * ratio).round() as i32;
                let rw_fit = ((dtw0.max(dw0) as f32 * scale) * (sp as f32 / 22.0)).round() as i32;
                let cb = clock_boxes(scale, w, h, tw_fit);
                for r in [cb.wifi, cb.battery, cb.time, cb.day, cb.date] {
                    assert!(r.left >= 0 && r.right <= w && r.top >= 0 && r.bottom <= h, "clock box outside card");
                    assert!(r.right > r.left && r.bottom > r.top, "clock box empty");
                }
                assert!(!overlaps(&cb.wifi, &cb.battery));
                assert!(!overlaps(&cb.wifi, &cb.time));
                assert!(!overlaps(&cb.battery, &cb.time));
                assert!(!overlaps(&cb.time, &cb.day));
                assert!(!overlaps(&cb.day, &cb.date));
                assert_eq!(cb.wifi.right - cb.wifi.left, cb.wifi.bottom - cb.wifi.top, "square wifi icon box");
                assert!(cb.time.bottom - cb.time.top >= (100.0 * scale) as i32, "time fills card height");
                assert!(cb.day.right - cb.day.left >= rw_fit && cb.date.right - cb.date.left >= rw_fit, "day/date box fits full measured width (no clipping)");
            }
        }
    }

    #[test]
    fn offscreen_classic_bar_and_redesigned_clock_card_render_over_simulated_wallpaper() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, null_mut()), 0);
            let shot_dir = std::env::var_os("WINRUST_CHARMS_SHOT_DIR").map(PathBuf::from);
            let text_scale = now_scale();
            settings::set_en_preview_labels(true);

            let (sw, sh) = (1920i32, 1080i32);
            let mut bg = vec![0u32; (sw * sh) as usize];
            for y in 0..sh {
                for x in 0..sw {
                    let wave = ((x as f32 * 0.004 + (y as f32 * 0.006).sin() * 3.0).sin() + 1.0) * 0.5;
                    let (r, g, b) = (28 + (wave * 48.0) as u32, 44 + (wave * 52.0) as u32, 78 + (wave * 62.0) as u32);
                    bg[(y * sw + x) as usize] = (r << 16) | (g << 8) | b;
                }
            }
            let over = |dst: &mut Vec<u32>, src: &[u32], ow: i32, oh: i32, dx: i32, dy: i32| {
                for oy in 0..oh {
                    for ox in 0..ow {
                        let tx = dx + ox;
                        let ty = dy + oy;
                        if tx < 0 || tx >= sw || ty < 0 || ty >= sh {
                            continue;
                        }
                        let p = src[(oy * ow + ox) as usize];
                        let a = (p >> 24) & 255;
                        let inv = 255 - a;
                        let d = dst[(ty * sw + tx) as usize];
                        let r = ((p >> 16 & 255) + (d >> 16 & 255) * inv / 255).min(255);
                        let g = ((p >> 8 & 255) + (d >> 8 & 255) * inv / 255).min(255);
                        let b = ((p & 255) + (d & 255) * inv / 255).min(255);
                        dst[(ty * sw + tx) as usize] = (r << 16) | (g << 8) | b;
                    }
                }
            };

            let screen_dc = GetDC(null_mut());
            let bw = sc(BAR_W);
            if let Some(mut bc) = glass::Canvas::new(screen_dc, bw, sh) {
                draw::fill(bc.dc, rc(0, 0, bw, sh), pal().bg);
                bc.snapshot();
                paint_bar_foreground(bc.dc, sh, 2);
                bc.matte_tinted(205, pal().bg, 0, 205);
                over(&mut bg, &bc.raw_pixels(), bw, sh, sw - bw, 0);
                drop(bc);
            }

            let card_bg = pal().bg;
            let (cw, ch) = (sc(CARD_W), sc(CARD_H));
            if let Some(mut cc) = glass::Canvas::new(screen_dc, cw, ch) {
                draw::fill(cc.dc, rc(0, 0, cw, ch), card_bg);
                cc.snapshot();
                paint_clock_content(cc.dc, cw, ch, text_scale, "10:54", "Thursday", "December 24", 3, 78);
                cc.matte(glass::panel_glass_alpha());
                if let Some(dir) = &shot_dir {
                    write_bmp_at(dir, "clock_card_glass", cw, ch, &cc.raw_pixels());
                }
                over(&mut bg, &cc.raw_pixels(), cw, ch, sc(48), sh - sc(52) - ch);
                drop(cc);
            }
            // Render a 12-hour AM/PM case too (the exact clipping report from Surface 2: "2:52 AM" / "Decemb...").
            if let Some(mut cc12) = glass::Canvas::new(screen_dc, cw, ch) {
                draw::fill(cc12.dc, rc(0, 0, cw, ch), card_bg);
                cc12.snapshot();
                paint_clock_content(cc12.dc, cw, ch, text_scale, "2:52 AM", "Friday", "December 24", 3, 30);
                cc12.matte(glass::panel_glass_alpha());
                if let Some(dir) = &shot_dir {
                    write_bmp_at(dir, "clock_card_12h_fit", cw, ch, &cc12.raw_pixels());
                }
                drop(cc12);
            }
            ReleaseDC(null_mut(), screen_dc);
            if let Some(dir) = &shot_dir {
                write_bmp_at(dir, "scene_charms_bar_and_clock_card", sw, sh, &bg);
            }

            // Non-blur fallback fill for clock card is identical to the bar's non-blur fill (pal().bg via draw::paint).
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = cw;
            bmi.bmiHeader.biHeight = -ch;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bmp.is_null() && !bits.is_null());
            let dc = CreateCompatibleDC(null_mut());
            let old = SelectObject(dc, bmp as _);
            draw::fill(dc, rc(0, 0, cw, ch), pal().bg);
            paint_clock_content(dc, cw, ch, text_scale, "10:54", "Thursday", "December 24", 3, 78);
            GdiFlush();
            let raw = std::slice::from_raw_parts(bits as *const u32, (cw * ch) as usize);
            let bg_cref = pal().bg;
            let bg_dib = (bg_cref & 0xFF) << 16 | (bg_cref & 0xFF00) | (bg_cref >> 16 & 0xFF);
            assert_eq!(raw[6 * cw as usize + 4] & 0x00FF_FFFF, bg_dib, "non-blur clock card fill matches bar pal().bg exactly");
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(bmp as _);
            settings::set_en_preview_labels(false);
        }
    }

    fn write_bmp_at(dir: &PathBuf, name: &str, w: i32, h: i32, px: &[u32]) {
        std::fs::create_dir_all(dir).ok();
        let (wu, hu) = (w as usize, h as usize);
        let mut buf = Vec::with_capacity(54 + wu * hu * 4);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(54u32 + (wu * hu * 4) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]);
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&(-h).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&((wu * hu * 4) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 16]);
        for &p in px {
            let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
            buf.extend_from_slice(&((r << 16) | (g << 8) | b).to_le_bytes());
        }
        std::fs::write(dir.join(format!("{name}.bmp")), buf).ok();
    }
}
