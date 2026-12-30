//! winrust-rt: the action center: a pane on the right with the notifications Windows keeps, by app (newest first, each
//! one dismissed with its x, or all at once). The clock-adjacent notification button opens it; the Settings charm opens
//! Settings or Start personalization. While it is open a one-second tick refreshes the list.
use super::{
    Note,
    draw::{self, rc, sc},
};
use std::{cell::RefCell, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE}, WindowsAndMessaging::*},
};
use winrust_common::style::{self, pal};

const PANE_W: i32 = draw::PANE_W;
const CLS: &str = "winrust_charms_action";
const T_ANIM: usize = 1;
const T_TICK: usize = 2;
const T_SCROLL: usize = 3;
const T_WHEEL: usize = 4;
const SCROLL_DUR_MS: u32 = 170;

thread_local! {
    static WHEEL_FRAC: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static WHEEL_ANIM: std::cell::RefCell<Option<(f32, Instant)>> = const { std::cell::RefCell::new(None) };
}

/// What can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    ClearAll,
    Open(u32),
    Dismiss(u32),
}

#[derive(Clone, Copy)]
struct Down {
    x: i32,
    y: i32,
    last_y: i32,
    touch: bool,
    dragging: bool,
    hit: Hit,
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
    scroll: i32,
    scroll_target: i32,
    scroll_from: i32,
    scroll_t0: Option<Instant>,
    content_h: i32,
    down: Option<Down>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State {
        wnd: 0, open: false, t0: None, opening: false, own: false,
        rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, hot: Hit::None,
        hits: Vec::new(), scroll: 0, scroll_target: 0, scroll_from: 0, scroll_t0: None, content_h: 0, down: None,
    });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
}

/// True when `target` is the Action pane window or one of its child controls.
pub(super) unsafe fn owns(target: HWND) -> bool {
    S.with_borrow(|s| s.wnd != 0 && (target == s.wnd as HWND || IsChild(s.wnd as HWND, target) != 0))
}

pub fn is_open() -> bool {
    with(|s| s.open)
}

/// Visible open pane window handle for `wheelrouter` (0 when closed/closing/destroyed).
pub(crate) fn router_wnd() -> isize {
    if !is_open() { return 0; }
    let w = with(|s| s.wnd as HWND);
    if !w.is_null() && unsafe { IsWindow(w) } != 0 && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(w) } != 0 { w as isize } else { 0 }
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

fn list_top() -> i32 {
    sc(64)
}

fn notification_list_bottom(pane_h: i32) -> i32 {
    pane_h - sc(20)
}

fn notes_content_height(groups: &[(String, Vec<Note>)]) -> i32 {
    groups.iter().map(|(_, notes)| sc(28 + 6) + notes.len() as i32 * sc(52 + 6)).sum()
}

fn max_scroll(content_h: i32, pane_h: i32) -> i32 {
    let shown = (notification_list_bottom(pane_h) - list_top()).max(0);
    (content_h - shown).max(0)
}

fn bounded_scroll(value: i32, content_h: i32, pane_h: i32) -> i32 {
    value.clamp(0, max_scroll(content_h, pane_h))
}

fn scroll_to(h: HWND, value: i32) {
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(h, &mut client) };
    let value = with(|s| bounded_scroll(value, s.content_h, client.bottom));
    let changed = with(|s| {
        s.scroll_target = value;
        s.scroll_from = value;
        s.scroll_t0 = None;
        std::mem::replace(&mut s.scroll, value) != value
    });
    unsafe { KillTimer(h, T_SCROLL) };
    stop_wheel_chase(h);
    if changed {
        unsafe { InvalidateRect(h, null(), 0) };
    }
}

fn scroll_drag_by(h: HWND, delta: i32) {
    scroll_to(h, with(|s| s.scroll).saturating_add(delta));
}

fn scroll_by(h: HWND, delta: i32) {
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(h, &mut client) };
    let base = with(|s| s.scroll_target);
    let to = with(|s| bounded_scroll(base.saturating_add(delta), s.content_h, client.bottom));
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
    if to == with(|s| s.scroll_target) && with(|s| s.scroll) == to {
        stop_wheel_chase(h);
        return;
    }
    with(|s| {
        s.scroll_target = to;
        s.scroll_t0 = None;
    });
    unsafe {
        SetTimer(h, T_WHEEL, 16, None);
        InvalidateRect(h, null(), 0);
    }
}

fn stop_wheel_chase(h: HWND) {
    WHEEL_ANIM.with(|w| *w.borrow_mut() = None);
    unsafe { KillTimer(h, T_WHEEL); }
}

fn touch_input() -> bool {
    unsafe { GetMessageExtraInfo() as u32 & 0xFFFF_FF00 == 0xFF51_5700 }
}

unsafe fn cancel_down(h: HWND) {
    with(|s| s.down = None);
    if GetCapture() == h {
        ReleaseCapture();
    }
}

pub unsafe fn open() {
    let host = super::host();
    (host.notes_refresh)();
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(PANE_W), mon.bottom - mon.top);
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    let wnd = with(|s| s.wnd as HWND);
    let wnd = if wnd.is_null() { draw::new_window(CLS, true) } else { wnd };
    SetWindowPos(wnd, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    let own = draw::glass_on(wnd, rest);
    cancel_down(wnd);
    with(|s| {
        (s.wnd, s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.hot) = (wnd as isize, true, Some(Instant::now()), true, own, rest, 0, Hit::None);
        (s.scroll, s.content_h) = (0, 0);
    });
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    draw::focus(wnd);
    SetTimer(wnd, T_ANIM, 15, None);
    SetTimer(wnd, T_TICK, 1000, None);
    crate::wheelrouter::refresh();
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        return;
    }
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    cancel_down(wnd as HWND);
    KillTimer(wnd as HWND, T_TICK);
    KillTimer(wnd as HWND, T_SCROLL);
    stop_wheel_chase(wnd as HWND);
    SetTimer(wnd as HWND, T_ANIM, 15, None);
    crate::wheelrouter::refresh();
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

unsafe fn paint(h: HWND, wdc: HDC) {
    let (own, rest, fade, hot) = with(|s| (s.own, s.rest, s.fade, s.hot));
    let host = super::host();
    let notes = (host.notes)();
    let mut hits: Vec<(RECT, Hit)> = Vec::new();
    draw::paint(h, wdc, own, rest, fade, |dc, w, ht| {
        use winrust_common::t;
        let p = pal();
        draw::fill(dc, rc(0, 0, 1, ht), p.line);
        let (fh, fa, fn_, fs) = (draw::font(22, 600, style::ui_face()), draw::font(13, 600, style::ui_face()), draw::font(13, 400, style::ui_face()), draw::font(12, 400, style::ui_face()));
        let fx = draw::font(10, 400, style::icon_face()); // the dismiss cross
        draw::text(dc, t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知"), rc(sc(20), sc(16), w - sc(120), sc(52)), p.text, fh, DT_LEFT);
        let list_bottom = notification_list_bottom(ht);
        let grouped = notes.as_deref().map(groups);
        let content_h = grouped.as_ref().map_or(0, |groups| notes_content_height(groups));
        with(|s| {
            s.content_h = content_h;
            s.scroll = bounded_scroll(s.scroll, content_h, ht);
            s.scroll_target = bounded_scroll(s.scroll_target, content_h, ht);
        });
        let scroll = with(|s| s.scroll);
        let max = max_scroll(content_h, ht);
        match notes.as_deref() {
            Some(list) if !list.is_empty() => {
                let clear = rc(w - sc(110), sc(22), w - sc(20), sc(48));
                draw::text(dc, t!("Очистить все", "Clear all", ja: "すべてクリア", pt: "Limpar tudo", zh: "全部清除"), clear, if hot == Hit::ClearAll { p.text } else { p.accent }, fs, DT_RIGHT);
                hits.push((clear, Hit::ClearAll));
                let saved = SaveDC(dc);
                IntersectClipRect(dc, 0, list_top(), w, list_bottom);
                let mut y = list_top() - scroll;
                for (app, ns) in grouped.as_ref().unwrap() {
                    if y + sc(26) > list_top() && y < list_bottom {
                        draw::text(dc, if app.is_empty() { "?" } else { app.as_str() }, rc(sc(20), y, w - sc(20), y + sc(26)), p.text, fa, DT_LEFT | DT_END_ELLIPSIS);
                    }
                    y += sc(28);
                    for n in ns {
                        let card = rc(sc(14), y, w - sc(14), y + sc(52));
                        y = card.bottom + sc(6);
                        if card.bottom <= list_top() || card.top >= list_bottom {
                            continue;
                        }
                        let hit = Hit::Dismiss(n.id);
                        let x = rc(card.right - sc(32), card.top, card.right - sc(6), card.top + sc(26));
                        let body = rc(card.left, card.top, x.left, card.bottom);
                        draw::round(dc, card, if matches!(hot, Hit::Open(id) if id == n.id) || hot == hit { p.active } else { p.hover }, sc(8));
                        draw::text(dc, &n.text, rc(card.left + sc(12), card.top + sc(6), card.right - sc(36), card.bottom - sc(6)), p.dim, fn_, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
                        draw::text(dc, "\u{E711}", x, if hot == hit { p.text } else { p.dim }, fx, DT_CENTER);
                        hits.push((body, Hit::Open(n.id)));
                        hits.push((x, hit));
                    }
                    y += sc(6);
                }
                RestoreDC(dc, saved);
            }
            Some(_) => draw::text(dc, t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知"), rc(sc(20), list_top(), w - sc(20), list_top() + sc(30)), p.dim, fn_, DT_LEFT),
            None => draw::text(dc, t!("Уведомления сейчас недоступны", "Notifications are not available now", ja: "現在、通知は利用できません", pt: "Notificações indisponíveis no momento", zh: "通知目前不可用"), rc(sc(20), list_top(), w - sc(20), list_top() + sc(30)), p.dim, fn_, DT_LEFT | DT_WORDBREAK),
        }
        if max > 0 {
            let track = rc(w - sc(5), list_top() + sc(4), w - sc(2), list_bottom - sc(4));
            let shown = (list_bottom - list_top()).max(1);
            let thumb_h = ((track.bottom - track.top) as i64 * shown as i64 / content_h.max(1) as i64) as i32;
            let travel = track.bottom - track.top - thumb_h.max(sc(18));
            let thumb_y = track.top + (travel as i64 * scroll as i64 / max as i64) as i32;
            draw::round(dc, track, style::mix(p.bg, p.text, 0.08), sc(2));
            draw::round(dc, rc(track.left, thumb_y, track.right, thumb_y + thumb_h.max(sc(18))), style::mix(p.bg, p.text, 0.28), sc(2));
        }
        for f in [fh, fa, fn_, fs, fx] {
            DeleteObject(f as _);
        }
    });
    with(|s| s.hits = hits);
}

unsafe fn hit_at(x: i32, y: i32) -> Hit {
    with(|s| {
        let list_bottom = notification_list_bottom(s.rest.bottom - s.rest.top);
        s.hits.iter().rev().find(|(r, hit)| {
            draw::inside(r, x, y) && (*hit == Hit::ClearAll || (y >= list_top() && y < list_bottom))
        }).map_or(Hit::None, |h| h.1)
    })
}

fn released_hit(down: Down, current: Hit) -> Hit {
    if !down.dragging && current != Hit::None && current == down.hit { current } else { Hit::None }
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
        Hit::None => {}
    }
    InvalidateRect(h, null(), 0);
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_TIMER if wp == T_WHEEL => {
            let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(h, &mut client);
            let target = with(|s| bounded_scroll(s.scroll_target, s.content_h, client.bottom));
            let mut finished = false;
            let next = WHEEL_ANIM.with(|w| {
                let mut b = w.borrow_mut();
                match *b {
                    Some((pos, last)) => {
                        let dt = (last.elapsed().as_secs_f32() * 1000.0).clamp(1.0, 64.0);
                        let n = winrust_common::scroll::chase_step(pos, target as f32, dt, winrust_common::scroll::WHEEL_CHASE_TAU_MS);
                        if (n - target as f32).abs() < 0.01 {
                            finished = true;
                            *b = None;
                            target as f32
                        } else {
                            *b = Some((n, Instant::now()));
                            n
                        }
                    }
                    None => {
                        finished = true;
                        target as f32
                    }
                }
            });
            let changed = with(|s| {
                let old = s.scroll;
                s.scroll = next.round() as i32;
                s.scroll_from = s.scroll;
                s.scroll != old
            });
            if finished {
                KillTimer(h, T_WHEEL);
            }
            if changed {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_TIMER if wp == T_SCROLL => {
            let done = with(|s| {
                let Some(t0) = s.scroll_t0 else {
                    s.scroll_target = s.scroll;
                    return true;
                };
                let (v, moving) = draw::smooth_scroll_value(s.scroll_from, s.scroll_target, t0.elapsed().as_millis() as u32, SCROLL_DUR_MS);
                s.scroll = v;
                !moving
            });
            if done {
                KillTimer(h, T_SCROLL);
                with(|s| s.scroll_t0 = None);
            }
            InvalidateRect(h, null(), 0);
            0
        }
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
            let drag = with(|s| {
                let d = s.down.as_mut()?;
                if !d.touch {
                    return None;
                }
                if !d.dragging && (x - d.x).abs().max((y - d.y).abs()) > sc(10) {
                    d.dragging = true;
                }
                let delta = d.last_y - y;
                d.last_y = y;
                Some((d.dragging, delta))
            });
            if let Some((true, delta)) = drag {
                scroll_drag_by(h, delta);
                return 0;
            }
            let hit = hit_at(x, y);
            if with(|s| std::mem::replace(&mut s.hot, hit)) != hit {
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => {
            if with(|s| std::mem::replace(&mut s.hot, Hit::None)) != Hit::None {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let hit = hit_at(x, y);
            let pane_h = with(|s| s.rest.bottom - s.rest.top);
            if hit != Hit::None || (y >= list_top() && y < notification_list_bottom(pane_h)) {
                cancel_down(h);
                with(|s| s.down = Some(Down { x, y, last_y: y, touch: touch_input(), dragging: false, hit }));
                SetCapture(h);
            }
            0
        }
        WM_LBUTTONUP => {
            let down = with(|s| s.down.take());
            if GetCapture() == h {
                ReleaseCapture();
            }
            if let Some(d) = down {
                click(h, released_hit(d, hit_at(x, y)));
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = winrust_common::scroll::wheel_delta(wp);
            let mut frac = WHEEL_FRAC.get();
            let whole = winrust_common::scroll::wheel_scroll_px(&mut frac, delta, (3 * sc(52)) as f32);
            WHEEL_FRAC.set(frac);
            if whole != 0 {
                scroll_by(h, whole);
            }
            0
        }
        winrust_common::touch::WM_GESTURENOTIFY => {
            winrust_common::touch::allow_vertical_pan(h);
            DefWindowProcW(h, m, wp, lp)
        }
        winrust_common::touch::WM_GESTURE => {
            if let Some(dy) = winrust_common::touch::vertical_pan(h, lp) {
                if dy != 0 { scroll_by(h, dy); }
                0
            } else {
                DefWindowProcW(h, m, wp, lp)
            }
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            with(|s| s.down = None);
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
    use std::{
        ffi::c_void,
        ptr::null_mut,
        sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed},
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    static OPENED: AtomicU32 = AtomicU32::new(0);
    static DISMISSED: AtomicU32 = AtomicU32::new(0);
    static CLEARED: AtomicU8 = AtomicU8::new(0);

    unsafe fn bring(_: HWND) {}
    fn test_notes() -> Option<Vec<Note>> {
        Some((0..24).map(|i| Note { id: 100 + i, app: "WinRust probe".into(), text: format!("WinRust probe {:02}/24. Scroll to test this numbered card.", i + 1) }).collect())
    }
    fn test_open(id: u32) -> bool { OPENED.store(id, Relaxed); false }
    fn test_dismiss(id: u32) { DISMISSED.store(id, Relaxed); }
    fn test_clear() { CLEARED.fetch_add(1, Relaxed); }

    unsafe fn render(wnd: HWND) -> (Vec<u32>, i32, i32) {
        let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(wnd, &mut cr);
        let (w, h) = (cr.right.max(1), cr.bottom.max(1));
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let screen = GetDC(null_mut());
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let dc = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        assert!(!bmp.is_null() && !bits.is_null() && !dc.is_null(), "no DIB for notification render");
        let old = SelectObject(dc, bmp as _);
        SendMessageW(wnd, WM_PRINTCLIENT, dc as usize, 0);
        let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize).to_vec();
        SelectObject(dc, old);
        DeleteDC(dc);
        DeleteObject(bmp as _);
        (px, w, h)
    }

    fn changed(a: &[u32], b: &[u32], w: i32, h: i32, r: RECT) -> usize {
        let mut n = 0;
        for y in r.top.clamp(0, h)..r.bottom.clamp(0, h) {
            for x in r.left.clamp(0, w)..r.right.clamp(0, w) {
                if a[(y * w + x) as usize] != b[(y * w + x) as usize] { n += 1; }
            }
        }
        n
    }

    #[test]
    fn real_wheel_and_touch_messages_scroll_painted_notifications_without_clicks() {
        unsafe {
            SetProcessDPIAware();
            let hi = GetModuleHandleW(std::ptr::null());
            super::super::INST.set(hi as isize);
            register(hi);
            let _ = super::super::HOST.set(super::super::Host {
                start: || {}, snip: || {}, devices: || {}, settings: || {}, bring, open: |_| {}, net: || super::super::Net::Offline,
                notes: test_notes, notes_refresh: || {}, notes_open: test_open, notes_dismiss: test_dismiss, notes_clear: test_clear,
            });
            OPENED.store(0, Relaxed); DISMISSED.store(0, Relaxed); CLEARED.store(0, Relaxed);

            let wnd = draw::new_window(CLS, false);
            assert!(!wnd.is_null(), "notification pane window creation failed");
            let (w, h) = (sc(PANE_W), sc(720));
            let x0 = GetSystemMetrics(SM_XVIRTUALSCREEN) - 20000;
            let rest = RECT { left: x0, top: 0, right: x0 + w, bottom: h };
            SetWindowPos(wnd, HWND_TOPMOST, rest.left, rest.top, w, h, SWP_NOACTIVATE);
            draw::set_fade(wnd, 255);
            ShowWindow(wnd, SW_SHOWNOACTIVATE);
            with(|s| {
                (s.wnd, s.open, s.t0, s.opening, s.own, s.rest, s.fade, s.hot) = (wnd as isize, true, None, false, false, rest, 255, Hit::None);
                (s.scroll, s.content_h, s.down) = (0, 0, None);
                s.scroll_target = 0;
                s.scroll_from = 0;
                s.scroll_t0 = None;
                s.hits.clear();
            });
            let mut actual = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(wnd, &mut actual);
            assert!(actual.right < -10000 && IsWindowVisible(wnd) != 0, "notification pane not visible off-screen");
            assert!(GetForegroundWindow() != wnd, "notification harness stole focus");
            assert!(sc(720) >= 400, "test pane is too small for the Surface layout");

            let (top, rw, rh) = render(wnd);
            assert_eq!((rw, rh), (w, h));
            let (content, max, before_ids) = with(|s| (s.content_h, max_scroll(s.content_h, h), s.hits.iter().filter_map(|(_, hit)| match hit { Hit::Open(id) => Some(*id), _ => None }).collect::<Vec<_>>()));
            assert!(max > sc(300), "24 notifications do not overflow 720px: content {content}, max {max}");
            assert!(before_ids.contains(&100), "first notification is not painted and hittable: {before_ids:?}");
            assert!(!before_ids.contains(&123), "last notification is already visible before scrolling");

            // Mouse wheel: actual WM_MOUSEWHEEL scrolls three rows and changes both paint and hit testing.
            SendMessageW(wnd, WM_MOUSEWHEEL, ((120i32 * -1) as u16 as usize) << 16, 0);
            for _ in 0..150 {
                SendMessageW(wnd, WM_TIMER, T_WHEEL, 0);
                if with(|s| (s.scroll as f32 - (3 * sc(52)).min(max) as f32).abs() < 0.5) { break; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let wheel_scroll = with(|s| s.scroll);
            assert_eq!(wheel_scroll, (3 * sc(52)).min(max), "wheel did not scroll three rows");
            let (scrolled, _, _) = render(wnd);
            let list = RECT { left: 0, top: list_top(), right: w, bottom: notification_list_bottom(h) };
            assert!(changed(&top, &scrolled, rw, rh, list) > 500, "wheel changed scroll but not the painted cards");
            assert_eq!(changed(&top, &scrolled, rw, rh, RECT { left: 0, top: 0, right: w, bottom: list_top() }), 0, "wheel repainted the fixed header");
            let after_wheel: Vec<u32> = with(|s| s.hits.iter().filter_map(|(_, hit)| match hit { Hit::Open(id) => Some(*id), _ => None }).collect());
            assert!(!after_wheel.contains(&100) && after_wheel.len() >= 5, "scrolled hit targets did not follow painted rows: {after_wheel:?}");

            // Touch drag starting on a visible notification body: real messages marked as touch, no click on release.
            let (body, drag_id) = with(|s| s.hits.iter().find_map(|(r, hit)| match hit { Hit::Open(id) => Some((*r, *id)), _ => None })).expect("no visible notification body");
            let tx = (body.left + body.right) / 2;
            let ty = (body.top + body.bottom) / 2;
            let touch = 0xFF51_5700usize as isize;
            SetMessageExtraInfo(touch);
            SendMessageW(wnd, WM_LBUTTONDOWN, 1, (ty as isize) << 16 | tx as isize);
            SendMessageW(wnd, WM_MOUSEMOVE, 1, ((ty - sc(80)) as isize) << 16 | tx as isize);
            let dragged_scroll = with(|s| s.scroll);
            assert!(with(|s| s.down.as_ref().is_some_and(|d| d.dragging)), "finger movement did not become a scroll drag");
            assert!(dragged_scroll > wheel_scroll, "touch drag did not scroll the notifications");
            SendMessageW(wnd, WM_LBUTTONUP, 0, ((ty - sc(80)) as isize) << 16 | tx as isize);
            SetMessageExtraInfo(0);
            assert!(is_open(), "scroll release closed the pane");
            assert_eq!((OPENED.load(Relaxed), DISMISSED.load(Relaxed)), (0, 0), "drag release opened or dismissed notification {drag_id}");
            let (dragged, _, _) = render(wnd);
            assert!(changed(&scrolled, &dragged, rw, rh, list) > 100, "touch drag scrolled but did not repaint cards");

            // After scrolling, a real tap on a fully visible X dismisses the notification painted at that coordinate.
            let (dismiss_rect, dismiss_id) = with(|s| s.hits.iter().find_map(|(r, hit)| match hit {
                Hit::Dismiss(id) if r.top >= list_top() && r.bottom <= notification_list_bottom(h) => Some((*r, *id)),
                _ => None,
            })).expect("no fully visible dismiss target");
            let dx = (dismiss_rect.left + dismiss_rect.right) / 2;
            let dy = (dismiss_rect.top + dismiss_rect.bottom) / 2;
            let actual_hit = hit_at(dx, dy);
            let nearby: Vec<String> = with(|s| s.hits.iter().filter(|(r, _)| draw::inside(r, dx, dy)).map(|(r, hit)| format!("{hit:?} ({},{},{},{})", r.left, r.top, r.right, r.bottom)).collect());
            assert_eq!(actual_hit, Hit::Dismiss(dismiss_id), "dismiss {dismiss_id} at ({dx},{dy}) rect ({},{},{},{}) nearby {nearby:?}", dismiss_rect.left, dismiss_rect.top, dismiss_rect.right, dismiss_rect.bottom);
            SendMessageW(wnd, WM_LBUTTONDOWN, 1, (dy as isize) << 16 | dx as isize);
            SendMessageW(wnd, WM_LBUTTONUP, 0, (dy as isize) << 16 | dx as isize);
            assert_eq!(DISMISSED.load(Relaxed), dismiss_id, "tap on scrolled X dismissed the wrong or no notification");
            assert_eq!(OPENED.load(Relaxed), 0);

            // The fixed Clear all affordance remains hittable and separate from notification scrolling.
            let (clear, _) = with(|s| s.hits.iter().find(|(_, hit)| *hit == Hit::ClearAll).copied()).expect("Clear all missing");
            SendMessageW(wnd, WM_LBUTTONDOWN, 1, (((clear.top + clear.bottom) / 2) as isize) << 16 | ((clear.left + clear.right) / 2) as isize);
            SendMessageW(wnd, WM_LBUTTONUP, 0, (((clear.top + clear.bottom) / 2) as isize) << 16 | ((clear.left + clear.right) / 2) as isize);
            assert_eq!(CLEARED.load(Relaxed), 1, "Clear all was not activated");

            DestroyWindow(wnd);
            with(|s| {
                s.wnd = 0; s.open = false; s.hits.clear(); s.down = None; s.scroll = 0; s.content_h = 0;
            });
        }
    }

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
    fn notifications_use_the_freed_bottom_and_scroll_without_clipping_forever() {
        let notes: Vec<Note> = (0..24).map(|id| Note { id, app: "Probe".into(), text: format!("n{id}") }).collect();
        let height = notes_content_height(&groups(&notes));
        assert!(height > 1000 - list_top());
        assert_eq!(notification_list_bottom(1000), 1000 - sc(20), "no quick-action reservation remains");
        let max = max_scroll(height, 1000);
        assert!(max > 0);
        assert_eq!(bounded_scroll(-50, height, 1000), 0);
        assert_eq!(bounded_scroll(max + 50, height, 1000), max);
        assert_eq!(bounded_scroll(max, 0, 1000), 0, "an empty pane cannot retain an old offset");
    }

    #[test]
    fn a_touch_scroll_release_never_activates_or_dismisses_a_notification() {
        let down = |dragging| Down { x: 100, y: 400, last_y: 320, touch: true, dragging, hit: Hit::Open(7) };
        assert_eq!(released_hit(down(false), Hit::Open(7)), Hit::Open(7));
        assert_eq!(released_hit(down(true), Hit::Open(7)), Hit::None);
        assert_eq!(released_hit(down(false), Hit::Dismiss(7)), Hit::None, "a changed row is not a click");
        assert_eq!(released_hit(down(false), Hit::None), Hit::None);
    }

    #[test]
    fn tiny_touchpad_wheel_ticks_accumulate_into_real_scroll_target() {
        unsafe {
            let wnd = draw::new_window(CLS, false);
            assert!(!wnd.is_null());
            with(|s| {
                s.wnd = wnd as isize;
                s.open = true;
                s.content_h = 5000;
                s.scroll = 0;
                s.scroll_target = 0;
            });
            // 8 tiny deltas of -15 (sum = -120 = 1 notch): previously -15/120 = 0 -> 0 px per tick!
            for _ in 0..8 {
                SendMessageW(wnd, WM_MOUSEWHEEL, ((-15i32) as u16 as usize) << 16, 0);
            }
            let target = with(|s| s.scroll_target);
            assert_eq!(target, (3 * sc(52)).min(bounded_scroll(5000, with(|s| s.content_h), {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(wnd, &mut r);
                r.bottom
            })), "tiny touchpad wheel ticks accumulate to one full notch instead of truncating to zero");
            close();
            DestroyWindow(wnd);
            with(|s| { s.wnd = 0; s.open = false; s.scroll = 0; s.scroll_target = 0; });
        }
    }
}
