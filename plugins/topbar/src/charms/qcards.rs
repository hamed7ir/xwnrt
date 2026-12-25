//! Small floating Windows 8.1 glass cards positioned beside (left of) the Settings pane, level with their button:
//! - Volume and Screen (brightness): a compact vertical slider card with glyph on top, thin light divider, translucent
//!   light track, accent lower fill and a white square thumb (mouse + touch drag with pointer capture, live value label).
//! - Power: a compact glass list with `Sleep`, `Shut down`, `Restart` reusing the shell's existing power code at runtime.
//! One layered `WS_EX_NOACTIVATE` window is reused across all three modes (low RAM, instant show/hide, no leftover timers
//! while hidden). Unit tests exercise only pure geometry/reducer/mapping functions and in-memory DIB painters; real volume,
//! brightness and power endpoints are never touched from tests.

use super::{
    draw::{self, rc},
    gicons,
    settings,
};
use crate::winaccent;
use std::{cell::RefCell, ptr::{null, null_mut}, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Gdi::*,
        GdiPlus::{GdipCreateFromHDC, GdipDeleteGraphics, GdipSetSmoothingMode, GpGraphics, SmoothingModeAntiAlias},
    },
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE},
        WindowsAndMessaging::*,
    },
};
use winrust_common::{glass, style};

const CLS: &str = "winrust_charms_qcard";
const T_LIVE: usize = 11;
const WHITE: u32 = 0x00FF_FFFF;
const MUTED: u32 = 0x00D8_D8D8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CardMode {
    Volume,
    Brightness,
    Power,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PowerChoice {
    Sleep,
    ShutDown,
    Restart,
}

pub(crate) const POWER_CHOICES: [PowerChoice; 3] = [PowerChoice::Sleep, PowerChoice::ShutDown, PowerChoice::Restart];

/// Maps a Power row index to `fly::charm_power_exec` code: 0 = Sleep, 1 = Shut down (`/s`), 2 = Restart (`/r`).
pub(crate) fn power_item_exec_code(i: usize) -> u8 {
    match POWER_CHOICES.get(i).copied().unwrap_or(PowerChoice::Sleep) {
        PowerChoice::Sleep => 0,
        PowerChoice::ShutDown => 1,
        PowerChoice::Restart => 2,
    }
}

pub(crate) fn power_label(c: PowerChoice) -> &'static str {
    match c {
        PowerChoice::Sleep => settings::lbl("Sleep", winrust_common::t!("Сон", "Sleep", ja: "スリープ", pt: "Suspender", zh: "睡眠")),
        PowerChoice::ShutDown => settings::lbl("Shut down", winrust_common::t!("Завершение работы", "Shut down", ja: "シャットダウン", pt: "Desligar", zh: "关机")),
        PowerChoice::Restart => settings::lbl("Restart", winrust_common::t!("Перезагрузка", "Restart", ja: "再起動", pt: "Reiniciar", zh: "重启")),
    }
}

/// Logical card dimensions in px (324-width compact pane): narrow tall slider card or compact power menu card.
pub(crate) fn card_logical_size(mode: CardMode) -> (i32, i32) {
    match mode {
        CardMode::Volume | CardMode::Brightness => (68, 236),
        CardMode::Power => (196, 170),
    }
}

/// Pure screen-coordinate window rect for the card: floats to the LEFT of the Settings pane (classic 8.1 flyout position,
/// so it never draws above/on top of its own button or covers pane rows), vertically centred near `anchor` (the button's
/// screen rect). If there is no room to the left of the pane it falls back to the right side. Pure math, no Win32.
pub(crate) fn card_window_rect(mode: CardMode, scale: f32, anchor: RECT, pane: RECT) -> RECT {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let (wl, hl) = card_logical_size(mode);
    let (w, h) = (l(wl), l(hl));
    let gap = l(12);
    let left_left = pane.left - w - gap;
    let left = if left_left >= 0 { left_left } else { pane.right + gap };
    let acy = (anchor.top + anchor.bottom) / 2;
    let min_top = pane.top + l(8);
    let max_top = (pane.bottom - h - l(8)).max(min_top);
    let top = (acy - h / 2).clamp(min_top, max_top);
    rc(left, top, left + w, top + h)
}

pub(crate) fn divider_y(scale: f32) -> i32 {
    (50.0 * scale).round() as i32
}

pub(crate) fn slider_track_rect(scale: f32, w: i32, h: i32) -> RECT {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let tw = l(12).max(8);
    let cx = w / 2;
    rc(cx - tw / 2, l(64), cx - tw / 2 + tw, h - l(28))
}

/// Vertical slider value fraction from pointer Y (top = 1.0, bottom = 0.0, clamped). Pure.
pub(crate) fn vslider_frac(track: RECT, y: i32) -> f32 {
    let span = (track.bottom - track.top).max(1) as f32;
    ((track.bottom - y) as f32 / span).clamp(0.0, 1.0)
}

pub(crate) fn frac_to_pct(frac: f32) -> i32 {
    (frac.clamp(0.0, 1.0) * 100.0).round() as i32
}

pub(crate) fn vslider_thumb(track: RECT, frac: f32, scale: f32) -> RECT {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let cy = track.bottom - (frac.clamp(0.0, 1.0) * (track.bottom - track.top).max(1) as f32).round() as i32;
    let tw = l(24).max(18);
    let th = l(9).max(6);
    let left = (track.left + track.right - tw) / 2;
    rc(left, cy - th / 2, left + tw, cy - th / 2 + th)
}

pub(crate) fn power_row_rects(scale: f32, w: i32, _h: i32) -> [RECT; 3] {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    std::array::from_fn(|i: usize| { let i = i as i32; rc(l(10), l(12) + i * l(50), w - l(10), l(12) + i * l(50) + l(42)) })
}

pub(crate) fn hit_power_row(scale: f32, w: i32, h: i32, x: i32, y: i32) -> i32 {
    for (i, r) in power_row_rects(scale, w, h).iter().enumerate() {
        if draw::inside(r, x, y) {
            return i as i32;
        }
    }
    -1
}

/// Slider dragging is disabled only for brightness on hardware whose level could not be read (`pct < 0`).
pub(crate) fn slider_enabled(mode: CardMode, pct: i32) -> bool {
    !(mode == CardMode::Brightness && pct < 0)
}

fn mkfont(scale: f32, px: i32, weight: i32) -> HFONT {
    unsafe { CreateFontW(-((px as f32 * scale).round() as i32).max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, draw::wide("Segoe UI").as_ptr()) }
}

/// Paints the card's foreground content (glyph, divider, vertical slider or power rows) onto `dc`, which already holds
/// the card's background/glass base. Pure drawing, safe for offscreen DIB renders.
pub(crate) unsafe fn paint_card_content(dc: HDC, w: i32, h: i32, scale: f32, mode: CardMode, pct: i32, accent: u32, hot: i32) {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    gicons::stroke_alpha(g, rc(1, 1, w - 1, h - 1), WHITE, 64, 1.0);
    match mode {
        CardMode::Volume | CardMode::Brightness => {
            let gb = rc(w / 2 - l(12), l(14), w / 2 + l(12), l(38));
            let kind = if mode == CardMode::Volume { gicons::Kind::Speaker } else { gicons::Kind::Screen };
            gicons::draw(g, kind, gb, WHITE, 0, scale);
            gicons::fill_alpha(g, rc(l(12), divider_y(scale), w - l(12), divider_y(scale) + l(1).max(1)), WHITE, 115);
            let track = slider_track_rect(scale, w, h);
            gicons::fill_alpha(g, track, WHITE, 50);
            if slider_enabled(mode, pct) {
                let frac = pct.clamp(0, 100) as f32 / 100.0;
                let thumb = vslider_thumb(track, frac, scale);
                let tcy = (thumb.top + thumb.bottom) / 2;
                gicons::fill_alpha(g, rc(track.left, tcy, track.right, track.bottom), style::mix(accent, WHITE, 0.06), 242);
                gicons::fill_alpha(g, thumb, WHITE, 255);
                gicons::stroke_alpha(g, thumb, 0x0014_1414, 150, (scale * 1.0).max(1.0));
            } else {
                // Unsupported brightness: faint marker dash where the thumb would sit, never crash or capture.
                let dash = rc(track.left - l(3), (track.top + track.bottom) / 2 - l(2), track.right + l(3), (track.top + track.bottom) / 2 + l(2));
                gicons::fill_alpha(g, dash, WHITE, 150);
            }
            gicons::stroke_alpha(g, track, WHITE, 105, scale.max(1.0));
            let f = mkfont(scale, 13, 600);
            let txt = if slider_enabled(mode, pct) { pct.clamp(0, 100).to_string() } else { "--".to_string() };
            draw::text(dc, &txt, rc(0, track.bottom + l(4), w, h - l(2)), if slider_enabled(mode, pct) { WHITE } else { MUTED }, f, DT_CENTER);
            DeleteObject(f as _);
        }
        CardMode::Power => {
            let f = mkfont(scale, 14, 400);
            for (i, r) in power_row_rects(scale, w, h).iter().enumerate() {
                if hot == i as i32 {
                    gicons::fill_alpha(g, *r, accent, 115);
                }
                draw::text(dc, power_label(POWER_CHOICES[i]), rc(r.left + l(12), r.top, r.right - l(10), r.bottom), WHITE, f, DT_LEFT | DT_END_ELLIPSIS);
            }
            DeleteObject(f as _);
        }
    }
    GdipDeleteGraphics(g);
}

// ---------- Runtime window (never created or driven by unit tests) ----------

struct CardState {
    reg: bool,
    wnd: isize,
    open: bool,
    mode: CardMode,
    pct: i32,
    accent: u32,
    rest: RECT,
    own: bool,
    hot: i32,
    down_row: i32,
    dragging: bool,
    last_bright: Option<(i32, Instant)>,
    bright_dirty: Option<i32>,
    owner: isize,
}

thread_local! {
    static Q: RefCell<CardState> = RefCell::new(CardState {
        reg: false, wnd: 0, open: false, mode: CardMode::Volume, pct: 50,
        accent: 0x00B4_1746, rest: rc(0, 0, 0, 0), own: false, hot: -1, down_row: -1,
        dragging: false, last_bright: None, bright_dirty: None, owner: 0,
    });
}

fn with<R>(f: impl FnOnce(&mut CardState) -> R) -> R {
    Q.with_borrow_mut(f)
}

fn scale_now() -> f32 {
    (draw::sc(100) as f32 / 100.0).max(1.0)
}

unsafe fn ensure_registered() {
    if with(|q| q.reg) {
        return;
    }
    draw::register(super::inst(), CLS, Some(proc_));
    with(|q| q.reg = true);
}

pub(crate) unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
    with(|q| q.reg = true);
}

pub(crate) fn is_open() -> bool {
    with(|q| q.open)
}

pub(crate) unsafe fn owns(target: HWND) -> bool {
    if target.is_null() {
        return false;
    }
    let (w, open) = with(|q| (q.wnd as HWND, q.open));
    open && !w.is_null() && (target == w || GetWindow(GetAncestor(target, GA_ROOT), GW_OWNER) == w)
}

fn body_tint_for(accent: u32) -> u32 {
    winaccent::dark_accent_surface(accent, 0.42)
}

unsafe fn paint_window(h: HWND, wdc: HDC) {
    let _part = glass::scope(glass::Part::Panels);
    let (mode, pct, accent, hot, rest, own) = with(|q| (q.mode, q.pct, q.accent, q.hot, q.rest, q.own));
    let body_tint = body_tint_for(accent);
    let mut cr = rc(0, 0, 0, 0);
    GetClientRect(h, &mut cr);
    let (w, ht) = (cr.right.max(1), cr.bottom.max(1));
    let alpha = glass::panel_glass_alpha().max(228);
    let scale = scale_now();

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
    let blurred = canvas.is_none() && own && winrust_common::backdrop::paint_at(h as isize, rest, dc, rc(0, 0, w, ht), 0, 0, body_tint, false);
    if !blurred {
        draw::fill(dc, rc(0, 0, w, ht), body_tint);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot();
    }
    paint_card_content(dc, w, ht, scale, mode, pct, accent, hot);
    match canvas.as_mut() {
        Some(c) => {
            c.matte_tinted(alpha, body_tint, 0, alpha);
            glass::present(wdc, c, 255);
        }
        None => {
            BitBlt(wdc, 0, 0, w, ht, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
        }
    }
}

/// Runtime-only live volume/brightness endpoint write from a real pointer drag. Never called from tests.
unsafe fn apply_live_drag(h: HWND, pct: i32) {
    let mode = with(|q| q.mode);
    match mode {
        CardMode::Volume => {
            with(|q| q.pct = pct);
            crate::status::set_volume_live(pct); // no synchronous COM read-back per mouse move
        }
        CardMode::Brightness => {
            with(|q| q.pct = pct);
            with(|q| {
                q.last_bright = Some((pct, Instant::now()));
                q.bright_dirty = None; // fly's single-worker mailbox coalesces to the latest value without dropping it
            });
            crate::fly::charm_brightness_set(pct);
        }
        CardMode::Power => {}
    }
    InvalidateRect(h, null(), 0); // knob and % label repaint immediately on every pointer move
}

unsafe fn flush_bright_dirty() {
    let pending = with(|q| {
        q.dragging = false;
        q.bright_dirty.take()
    });
    if let Some(v) = pending {
        with(|q| q.last_bright = Some((v, Instant::now())));
        crate::fly::charm_brightness_set(v);
    }
}

/// Opens the card of `mode` above `anchor_cell_screen` (screen coordinates of the quick-grid cell), owned by `owner` so
/// outside-click dismissal of Settings leaves card clicks inside. Clicking the same icon again toggles the card closed.
/// Runtime only.
pub(crate) unsafe fn toggle_for(mode: CardMode, anchor_cell_screen: RECT, owner: HWND, accent: u32) {
    if with(|q| q.open && q.mode == mode) {
        close();
        return;
    }
    if owner.is_null() {
        return;
    }
    ensure_registered();
    let mut pr = rc(0, 0, 0, 0);
    GetWindowRect(owner, &mut pr);
    let scale = scale_now();
    let target = card_window_rect(mode, scale, anchor_cell_screen, pr);
    let (wnd_old, body_tint) = with(|q| (q.wnd as HWND, body_tint_for(accent)));
    let wnd = if wnd_old.is_null() {
        let w = draw::new_window(CLS, false);
        with(|q| q.wnd = w as isize);
        w
    } else { wnd_old };
    if wnd.is_null() {
        return;
    }
    if GetCapture() == wnd {
        ReleaseCapture();
    }
    // Own the card by the Settings pane (owner relationship survives Hide and satisfies GW_OWNER outside-click walks).
    SetWindowLongPtrW(wnd, GWLP_HWNDPARENT, owner as isize);
    SetWindowPos(wnd, HWND_TOPMOST, target.left, target.top, target.right - target.left, target.bottom - target.top, SWP_NOACTIVATE);
    let own = draw::glass_on_tinted(wnd, target, body_tint);

    let pct = match mode {
        CardMode::Volume => {
            crate::status::read_volume();
            crate::status::cached_volume()
        }
        CardMode::Brightness => {
            crate::fly::charm_brightness_refresh();
            crate::fly::charm_brightness_get()
        }
        CardMode::Power => 0,
    };
    with(|q| {
        q.open = true;
        q.mode = mode;
        q.pct = pct;
        q.accent = accent;
        q.rest = target;
        q.own = own;
        q.hot = -1;
        q.down_row = -1;
        q.dragging = false;
        q.last_bright = None;
        q.bright_dirty = None;
        q.owner = owner as isize;
    });
    draw::set_fade(wnd, 255);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    InvalidateRect(wnd, null(), 0);
    SetTimer(wnd, T_LIVE, 350, None);
    let _ = scale;
}

pub(crate) unsafe fn close() {
    let (was, wnd) = with(|q| (q.open, q.wnd as HWND));
    if !was {
        return;
    }
    with(|q| (q.open, q.dragging, q.down_row, q.bright_dirty) = (false, false, -1, None));
    KillTimer(wnd, T_LIVE);
    if GetCapture() == wnd {
        ReleaseCapture();
    }
    ShowWindow(wnd, SW_HIDE);
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    if m == style::msg() {
        let acc = crate::fly::start81::person_snapshot().accent;
        with(|q| q.accent = acc);
        InvalidateRect(h, null(), 0);
        return 0;
    }
    let mut cr = rc(0, 0, 0, 0);
    GetClientRect(h, &mut cr);
    let (w, ht) = (cr.right.max(1), cr.bottom.max(1));
    let scale = scale_now();
    match m {
        WM_TIMER if wp == T_LIVE => {
            if !super::settings::is_open() || !with(|q| q.open) {
                close();
                return 0;
            }
            let mode = with(|q| q.mode);
            if !with(|q| q.dragging) {
                let next = match mode {
                    CardMode::Volume => {
                        crate::status::read_volume();
                        crate::status::cached_volume()
                    }
                    CardMode::Brightness => crate::fly::charm_brightness_get(),
                    CardMode::Power => -1,
                };
                if mode != CardMode::Power && next != with(|q| q.pct) {
                    with(|q| q.pct = next);
                    InvalidateRect(h, null(), 0);
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_POINTERACTIVATE => PA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint_window(h, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint_window(h, wp as HDC);
            0
        }
        WM_MOUSEMOVE => {
            let mode = with(|q| q.mode);
            if with(|q| q.dragging) && mode != CardMode::Power {
                let track = slider_track_rect(scale, w, ht);
                let pct = frac_to_pct(vslider_frac(track, y));
                apply_live_drag(h, pct);
            } else if mode == CardMode::Power {
                let hot = hit_power_row(scale, w, ht, x, y);
                if with(|q| q.hot) != hot {
                    with(|q| q.hot = hot);
                    InvalidateRect(h, null(), 0);
                }
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            with(|q| q.hot = -1);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONDOWN => {
            let mode = with(|q| q.mode);
            match mode {
                CardMode::Volume | CardMode::Brightness => {
                    let track = slider_track_rect(scale, w, ht);
                    if slider_enabled(mode, with(|q| q.pct)) && y >= divider_y(scale) {
                        with(|q| q.dragging = true);
                        SetCapture(h);
                        let pct = frac_to_pct(vslider_frac(track, y));
                        apply_live_drag(h, pct);
                    }
                }
                CardMode::Power => {
                    let row = hit_power_row(scale, w, ht, x, y);
                    with(|q| q.down_row = row);
                    if row >= 0 {
                        SetCapture(h);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let mode = with(|q| q.mode);
            if mode != CardMode::Power && with(|q| q.dragging) {
                let track = slider_track_rect(scale, w, ht);
                let pct = frac_to_pct(vslider_frac(track, y));
                apply_live_drag(h, pct);
                flush_bright_dirty();
                if GetCapture() == h {
                    ReleaseCapture();
                }
            } else if mode == CardMode::Power {
                let down = with(|q| std::mem::replace(&mut q.down_row, -1));
                if GetCapture() == h {
                    ReleaseCapture();
                }
                if down >= 0 && hit_power_row(scale, w, ht, x, y) == down {
                    let code = power_item_exec_code(down as usize);
                    close();
                    super::settings::close();
                    crate::fly::charm_power_exec(code);
                }
            }
            0
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            flush_bright_dirty();
            with(|q| q.down_row = -1);
            if GetCapture() == h {
                ReleaseCapture();
            }
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            close();
            0
        }
        WM_DESTROY => {
            KillTimer(h, T_LIVE);
            with(|q| (q.wnd, q.open, q.dragging) = (0, false, false));
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    fn overlaps(a: &RECT, b: &RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    #[test]
    fn card_geometry_positions_beside_pane_near_anchor_and_sliders_are_exact() {
        for scale in [1.0f32, 1.5f32] {
            let l = |v: i32| (v as f32 * scale).round() as i32;
            let pane = rc(1000, 20, 1000 + l(324), 20 + l(720));
            let col_w = (l(324) - 2 * l(18)) / 3;
            for (mode, cell_i) in [(CardMode::Volume, 1), (CardMode::Brightness, 2), (CardMode::Power, 4)] {
                let cx = pane.left + l(18) + (cell_i % 3) * col_w + col_w / 2;
                let icon_top = pane.top + l(484);
                let cell = rc(cx - col_w / 2, icon_top, cx + col_w / 2, icon_top + l(90));
                let r = card_window_rect(mode, scale, cell, pane);
                assert!(r.right <= pane.left - l(11), "{mode:?} card floats left of pane, never over its button: right={} pane.left={}", r.right, pane.left);
                assert!(r.top >= pane.top + l(8), "{mode:?} card top clamped inside pane vertical span");
                assert!(r.bottom <= pane.bottom, "{mode:?} card bottom within pane");
                let acy = (cell.top + cell.bottom) / 2;
                assert!(((r.top + r.bottom) / 2 - acy).abs() <= l(2), "{mode:?} card centred on anchor row: card_cy={} anchor_cy={}", (r.top + r.bottom) / 2, acy);
            }
            // Fallback when there is no room to the left of the pane: card goes to the right of the pane.
            let pane_left_edge = rc(10, 20, 10 + l(324), 20 + l(720));
            let r_right = card_window_rect(CardMode::Power, scale, rc(20, 100, 40, 140), pane_left_edge);
            assert_eq!(r_right.left, pane_left_edge.right + l(12));

            let track = slider_track_rect(scale, l(68), l(236));
            assert_eq!(vslider_frac(track, track.top), 1.0);
            assert_eq!(vslider_frac(track, track.bottom), 0.0);
            assert_eq!(frac_to_pct(vslider_frac(track, (track.top + track.bottom) / 2)), 50);
            assert_eq!(frac_to_pct(vslider_frac(track, track.top - 99)), 100);
            assert_eq!(frac_to_pct(vslider_frac(track, track.bottom + 99)), 0);
            for f in [0.0f32, 0.25, 0.5, 1.0] {
                let th = vslider_thumb(track, f, scale);
                assert!(th.right - th.left >= 18 && th.bottom - th.top >= 6);
            }
            assert!(slider_enabled(CardMode::Volume, 0));
            assert!(!slider_enabled(CardMode::Brightness, -1));
            assert!(slider_enabled(CardMode::Brightness, 0));

            let pr = power_row_rects(scale, l(196), l(170));
            for i in 0..3 {
                assert!(pr[i].left >= 0 && pr[i].right <= l(196) && pr[i].bottom <= l(170));
                assert_eq!(hit_power_row(scale, l(196), l(170), (pr[i].left + pr[i].right) / 2, (pr[i].top + pr[i].bottom) / 2), i as i32);
                for j in (i + 1)..3 {
                    assert!(!overlaps(&pr[i], &pr[j]));
                }
            }
            assert_eq!(hit_power_row(scale, l(196), l(170), 1, 1), -1);
        }
    }

    #[test]
    fn power_menu_order_is_sleep_shut_down_restart_and_codes_match_exec_contract() {
        assert_eq!(POWER_CHOICES, [PowerChoice::Sleep, PowerChoice::ShutDown, PowerChoice::Restart]);
        assert_eq!([power_item_exec_code(0), power_item_exec_code(1), power_item_exec_code(2)], [0, 1, 2], "0=Sleep 1=shutdown /s 2=shutdown /r");
        settings::set_en_preview_labels(true);
        let labels: Vec<&str> = POWER_CHOICES.iter().map(|&c| power_label(c)).collect();
        settings::set_en_preview_labels(false);
        assert_eq!(labels, ["Sleep", "Shut down", "Restart"]);
    }

    struct Dib {
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u32,
    }

    unsafe fn dib(w: i32, h: i32) -> Dib {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        assert!(!bmp.is_null() && !bits.is_null());
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, bmp as _);
        Dib { dc, bmp, old, bits: bits as *mut u32 }
    }

    unsafe fn drop_dib(d: &mut Dib) {
        SelectObject(d.dc, d.old);
        DeleteDC(d.dc);
        DeleteObject(d.bmp as _);
    }

    #[test]
    fn offscreen_cards_render_slider_and_power_rows_on_glass_and_nonblur_without_windows() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, null_mut()), 0);
            settings::set_en_preview_labels(true);
            let shot_dir = std::env::var_os("WINRUST_CHARMS_SHOT_DIR").map(std::path::PathBuf::from);
            let scale = 1.5f32;
            let accent = 0x00B4_1746;
            let tint = body_tint_for(accent);
            for (mode, pct, label) in [
                (CardMode::Volume, 75i32, "volume_slider_card"),
                (CardMode::Brightness, 62i32, "screen_brightness_card"),
                (CardMode::Brightness, -1i32, "brightness_unsupported_card"),
                (CardMode::Power, 0i32, "power_popup_card"),
            ] {
                let (wl, hl) = card_logical_size(mode);
                let (w, h) = ((wl as f32 * scale).round() as i32, (hl as f32 * scale).round() as i32);
                let screen_dc = GetDC(null_mut());
                if let Some(mut c) = glass::Canvas::new(screen_dc, w, h) {
                    draw::fill(c.dc, rc(0, 0, w, h), tint);
                    c.snapshot();
                    paint_card_content(c.dc, w, h, scale, mode, pct, accent, 1);
                    c.matte_tinted(205, tint, 0, 205);
                    let px = c.raw_pixels();
                    let mut white_controls = 0usize;
                    for &p in &px {
                        let a = p >> 24;
                        if a == 255 {
                            let r = (p >> 16) & 255;
                            if r > 230 { white_controls += 1; }
                        }
                    }
                    assert!(white_controls > 120, "{label}: expected white thumb/labels drawn opaque ({white_controls})");
                    if let Some(dir) = &shot_dir {
                        std::fs::create_dir_all(dir).ok();
                        write_card_bmp(dir, label, w, h, &px);
                    }
                    drop(c);
                }
                ReleaseDC(null_mut(), screen_dc);

                // Non-blur fallback fill is darkened accent, never white.
                let mut d = dib(w, h);
                draw::fill(d.dc, rc(0, 0, w, h), tint);
                paint_card_content(d.dc, w, h, scale, mode, pct, accent, 0);
                GdiFlush();
                let px = std::slice::from_raw_parts(d.bits, (w * h) as usize);
                assert_ne!(px[3 * w as usize + 4] & 0x00FF_FFFF, 0x00FF_FFFF, "fallback card must not be white");
                drop_dib(&mut d);
            }
            settings::set_en_preview_labels(false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_card_bmp(dir: &std::path::Path, name: &str, w: i32, h: i32, premul_bgra: &[u32]) {
        // Canvas stores premultiplied 0xAARRGGBB; write opaque BGRA BMP.
        let row_bytes = w as usize * 4;
        let image_size = row_bytes * h as usize;
        let mut buf = Vec::with_capacity(54 + image_size);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(54u32 + image_size as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]);
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&(-h).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(image_size as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 16]);
        for &p in premul_bgra {
            let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
            let v = (r << 16) | (g << 8) | b;
            buf.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(dir.join(format!("{name}.bmp")), buf).ok();
    }

    #[test]
    fn card_window_scale_matches_logical_design() {
        assert_eq!(card_logical_size(CardMode::Volume), (68, 236));
        assert_eq!(card_logical_size(CardMode::Power), (196, 170));
    }
}
