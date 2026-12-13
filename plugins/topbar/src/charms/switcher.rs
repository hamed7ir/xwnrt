//! winrust-rt: the app switcher on the left edge: every app window (desktop and Store apps, not only the new kind as in
//! 8.1), the most recent first, each with its live preview (DWM thumbnails: Windows draws them, nothing is copied), the
//! app in front left out. A tap switches to it; a quick swipe in from the left goes straight back to the previous app.
use super::draw::{self, rc, sc};
use std::{cell::RefCell, ptr::null, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
    Graphics::{Dwm::*, Gdi::*},
    UI::{Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP}, WindowsAndMessaging::*},
};
use winrust_common::style::{self, pal};

const STRIP_W: i32 = 184;
const BOX_W: i32 = 152;
const BOX_H: i32 = 100;
const TITLE_H: i32 = 26;
const GAP: i32 = 12;
const CLS: &str = "winrust_charms_switch";
const T_ANIM: usize = 1;
const T_THUMBS: usize = 2;

struct State {
    wnd: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    hot: i32,
    own: bool,
    rest: RECT,
    fade: u8,
    apps: Vec<(isize, isize)>, // (window, its thumbnail; 0 = none)
    scroll: i32,
    pan: Option<(i32, i32, bool)>, // start y, starting scroll, became a drag
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, open: false, t0: None, opening: false, hot: -1, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0, apps: Vec::new(), scroll: 0, pan: None });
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

/// Class name of a window.
unsafe fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = GetClassNameW(h, b.as_mut_ptr(), 64).max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

/// Whether `h` is an app window the user switches between: shown, not owned, named, not a tool window (unless it asks
/// to be on the taskbar), not cloaked (a suspended Store app or one on another desktop), not WinRust's own bar and panes.
unsafe fn listable(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() || GetWindowTextLengthW(h) == 0 {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_APPWINDOW == 0 && ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 {
        return false;
    }
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(h, 14 /* DWMWA_CLOAKED */, (&mut cloaked as *mut u32).cast(), 4);
    if IsIconic(h) == 0 && cloaked != 0 {
        return false; // minimized apps stay in the switcher even when DWM cloaks their thumbnail
    }
    let c = class_of(h);
    !(c.starts_with("topbar") || c.starts_with("winrust_charms") || c == "Progman" || c == "WorkerW" || c == "Shell_TrayWnd")
}

unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows_sys::core::BOOL {
    if listable(h) {
        (*(lp as *mut Vec<HWND>)).push(h);
    }
    1
}

/// The app windows, the most recent first (EnumWindows walks the z-order from the top).
pub unsafe fn apps() -> Vec<HWND> {
    let mut v: Vec<HWND> = Vec::new();
    EnumWindows(Some(each), &mut v as *mut _ as LPARAM);
    v
}

/// Back to the app used before the one in front (a quick swipe in from the left).
pub unsafe fn previous() {
    let fg = GetForegroundWindow();
    if let Some(&w) = apps().iter().find(|&&w| w != fg) {
        (super::host().bring)(w);
    }
}

/// Where app `i` sits in the strip (its preview box and its title under it).
fn slot(i: i32, scroll: i32) -> RECT {
    let (x, top, h) = ((sc(STRIP_W) - sc(BOX_W)) / 2, sc(20), sc(BOX_H) + sc(TITLE_H) + sc(GAP));
    rc(x, top + i * h - scroll, x + sc(BOX_W), top + i * h + sc(BOX_H) + sc(TITLE_H) - scroll)
}

fn content_h(n: usize) -> i32 {
    sc(20) + n as i32 * (sc(BOX_H) + sc(TITLE_H) + sc(GAP))
}

fn clamp_scroll(s: &mut State, height: i32) {
    s.scroll = s.scroll.clamp(0, (content_h(s.apps.len()) - height).max(0));
}

/// The preview's place: the window's shape fitted into the box, centred.
fn fit(src: SIZE, b: RECT) -> RECT {
    let (bw, bh) = (b.right - b.left, b.bottom - b.top);
    if src.cx <= 0 || src.cy <= 0 {
        return b;
    }
    let k = (bw as f32 / src.cx as f32).min(bh as f32 / src.cy as f32);
    let (w, h) = ((src.cx as f32 * k) as i32, (src.cy as f32 * k) as i32);
    rc(b.left + (bw - w) / 2, b.top + (bh - h) / 2, b.left + (bw - w) / 2 + w, b.top + (bh - h) / 2 + h)
}

unsafe fn thumbs_place(h: HWND, fade: u8) {
    let (apps, scroll) = with(|s| (s.apps.clone(), s.scroll));
    for (i, &(_, t)) in apps.iter().enumerate() {
        if t == 0 {
            continue;
        }
        let r = slot(i as i32, scroll);
        let b = rc(r.left, r.top, r.right, r.top + sc(BOX_H));
        let mut size = SIZE { cx: 0, cy: 0 };
        DwmQueryThumbnailSourceSize(t, &mut size);
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: fit(size, rc(b.left + sc(4), b.top + sc(4), b.right - sc(4), b.bottom - sc(4))),
            rcSource: rc(0, 0, 0, 0),
            opacity: fade,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        DwmUpdateThumbnailProperties(t, &p);
    }
    let _ = h;
}

unsafe fn drop_thumbs() {
    for (_, t) in with(|s| std::mem::take(&mut s.apps)) {
        if t != 0 {
            DwmUnregisterThumbnail(t);
        }
    }
}

pub unsafe fn open() {
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(STRIP_W), mon.bottom - mon.top);
    let rest = rc(mon.left, mon.top, mon.left + w, mon.bottom);
    let fg = GetForegroundWindow();
    let list: Vec<HWND> = apps().into_iter().filter(|&a| a != fg).collect();
    let wnd = with(|s| s.wnd);
    let wnd = if wnd == 0 { draw::new_window(CLS, true) } else { wnd as HWND };
    drop_thumbs();
    SetWindowPos(wnd, HWND_TOPMOST, rest.left - w, rest.top, w, h, SWP_NOACTIVATE);
    let own = draw::glass_on(wnd, rest);
    // Show the strip immediately, like the charm bar. DWM thumbnail registration happens after it is visible, so a
    // slow or unresponsive app cannot swallow the edge gesture.
    let apps: Vec<(isize, isize)> = list.iter().map(|&a| (a as isize, 0)).collect();
    with(|s| {
        (s.wnd, s.open, s.t0, s.opening, s.hot, s.own, s.rest, s.fade, s.scroll, s.pan) = (wnd as isize, true, Some(Instant::now()), true, -1, own, rest, 0, 0, None);
        s.apps = apps;
    });
    thumbs_place(wnd, 0);
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    draw::focus(wnd);
    SetTimer(wnd, T_ANIM, 15, None);
    SetTimer(wnd, T_THUMBS, 50, None);
}

unsafe fn load_thumbs(wnd: HWND) {
    let apps = with(|s| s.apps.clone());
    let mut made = Vec::with_capacity(apps.len());
    for (a, _) in apps {
        let mut t = 0isize;
        if IsIconic(a as HWND) == 0 {
            DwmRegisterThumbnail(wnd, a as HWND, &mut t);
        }
        made.push((a, t));
    }
    let fade = with(|s| {
        s.apps = made;
        s.fade
    });
    thumbs_place(wnd, fade);
    InvalidateRect(wnd, null(), 0);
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
    let (off, fade, moving) = draw::slide(t0, if opening { -w } else { 0 }, if opening { 0 } else { -w }, opening);
    SetWindowPos(wnd, std::ptr::null_mut(), rest.left + off, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    draw::set_fade(wnd, fade);
    with(|s| s.fade = fade);
    thumbs_place(wnd, fade);
    InvalidateRect(wnd, null(), 0);
    if !moving {
        KillTimer(wnd, T_ANIM);
        with(|s| s.t0 = None);
        if !opening {
            ShowWindow(wnd, SW_HIDE);
            drop_thumbs();
        }
    }
}

/// A window's own icon (for a minimized one).
unsafe fn icon_of(w: HWND) -> HICON {
    let mut r: usize = 0;
    SendMessageTimeoutW(w, WM_GETICON, ICON_BIG as usize, 0, SMTO_ABORTIFHUNG, 100, &mut r);
    if r == 0 {
        r = GetClassLongPtrW(w, GCLP_HICON) as usize;
    }
    if r == 0 {
        r = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) as usize; // a window with no icon of its own
    }
    r as HICON
}

unsafe fn paint(h: HWND, wdc: HDC) {
    let (own, rest, fade, hot, apps, scroll) = with(|s| (s.own, s.rest, s.fade, s.hot, s.apps.clone(), s.scroll));
    draw::paint(h, wdc, own, rest, fade, |dc, w, ht| {
        let p = pal();
        draw::fill(dc, rc(w - 1, 0, w, ht), p.line); // the edge towards the screen
        let ft = draw::font(12, 400, style::ui_face());
        if apps.is_empty() {
            draw::text(dc, winrust_common::t!("Других открытых приложений нет", "No other open apps", ja: "ほかに開いているアプリはありません", pt: "Nenhum outro app aberto", zh: "没有其他打开的应用"), rc(sc(10), sc(20), w - sc(10), sc(80)), p.dim, ft, DT_CENTER | DT_WORDBREAK);
        }
        for (i, &(a, t)) in apps.iter().enumerate() {
            let r = slot(i as i32, scroll);
            if r.bottom < 0 || r.top > ht {
                continue;
            }
            let b = rc(r.left, r.top, r.right, r.top + sc(BOX_H));
            draw::round(dc, b, if hot == i as i32 { p.active } else { p.hover }, sc(8));
            // the app's icon under its live preview (Windows draws the preview over it; a minimized window has none)
            let ic = icon_of(a as HWND);
            let s = sc(32);
            if !ic.is_null() {
                DrawIconEx(dc, (b.left + b.right - s) / 2, (b.top + b.bottom - s) / 2, ic, s, s, 0, std::ptr::null_mut(), DI_NORMAL);
            }
            let _ = t;
            let mut tb = [0u16; 128];
            let n = GetWindowTextW(a as HWND, tb.as_mut_ptr(), 128).max(0) as usize;
            let title = String::from_utf16_lossy(&tb[..n]);
            draw::text(dc, &title, rc(r.left, b.bottom + sc(2), r.right, r.bottom), if hot == i as i32 { p.text } else { p.dim }, ft, DT_LEFT | DT_END_ELLIPSIS);
        }
        DeleteObject(ft as _);
    });
}

fn at(x: i32, y: i32, n: usize, scroll: i32) -> i32 {
    (0..n as i32).find(|&i| draw::inside(&slot(i, scroll), x, y)).unwrap_or(-1)
}

unsafe fn pick(i: i32) {
    let w = with(|s| s.apps.get(i.max(0) as usize).map(|a| a.0));
    if let (true, Some(w)) = (i >= 0, w) {
        close();
        (super::host().bring)(w as HWND);
    }
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_TIMER if wp == T_THUMBS => {
            KillTimer(h, T_THUMBS);
            load_thumbs(h);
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
            let scrolling = with(|s| {
                let Some((y0, start, moved)) = s.pan else { return false };
                let dy = y - y0;
                if !moved && dy.abs() < sc(8) {
                    return false;
                }
                s.pan = Some((y0, start, true));
                s.scroll = start - dy;
                clamp_scroll(s, s.rest.bottom - s.rest.top);
                true
            });
            if scrolling {
                thumbs_place(h, with(|s| s.fade));
                InvalidateRect(h, null(), 0);
                return 0;
            }
            let (n, scroll) = with(|s| (s.apps.len(), s.scroll));
            let i = at(x, y, n, scroll);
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
            let scroll = with(|s| {
                s.pan = Some((y, s.scroll, false));
                s.scroll
            });
            SetCapture(h);
            let n = with(|s| s.apps.len());
            let i = at(x, y, n, scroll);
            with(|s| s.hot = i);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let (n, scroll, pan) = with(|s| (s.apps.len(), s.scroll, s.pan.take()));
            ReleaseCapture();
            if pan.is_none_or(|(_, _, moved)| !moved) {
                pick(at(x, y, n, scroll));
            }
            0
        }
        WM_CAPTURECHANGED => {
            with(|s| s.pan = None);
            0
        }
        WM_MOUSEWHEEL => {
            let dy = (wp >> 16) as i16 as i32;
            with(|s| {
                s.scroll -= dy * sc(BOX_H + TITLE_H + GAP) / 120;
                clamp_scroll(s, s.rest.bottom - s.rest.top);
            });
            thumbs_place(h, with(|s| s.fade));
            InvalidateRect(h, null(), 0);
            0
        }
        WM_KEYDOWN => {
            let (k, hot, n) = (wp as u16, with(|s| s.hot), with(|s| s.apps.len()) as i32);
            if k == VK_ESCAPE {
                close();
            } else if (k == VK_DOWN || k == VK_UP) && n > 0 {
                let i = if k == VK_DOWN { (hot + 1).rem_euclid(n) } else { (if hot < 0 { n - 1 } else { hot - 1 }).rem_euclid(n) };
                with(|s| {
                    s.hot = i;
                    let r = slot(i, s.scroll);
                    let height = s.rest.bottom - s.rest.top;
                    if r.top < 0 {
                        s.scroll += r.top;
                    } else if r.bottom > height {
                        s.scroll += r.bottom - height;
                    }
                    clamp_scroll(s, height);
                });
                thumbs_place(h, with(|s| s.fade));
                InvalidateRect(h, null(), 0);
            } else if k == VK_RETURN {
                pick(hot);
            }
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
    fn previews_keep_the_shape_and_slots_stack() {
        let b = rc(0, 0, 150, 100);
        let wide = fit(SIZE { cx: 1600, cy: 900 }, b);
        assert_eq!((wide.left, wide.right), (0, 150), "a wide window fills the width");
        assert!((wide.bottom - wide.top - 84).abs() <= 1 && wide.top >= 7, "16:9, centred");
        let tall = fit(SIZE { cx: 600, cy: 900 }, b);
        assert!(tall.top <= 1 && tall.bottom >= 99, "a tall window fills the height");
        assert!((tall.right - tall.left - 66).abs() <= 1 && tall.left >= 41, "2:3, centred");
        assert!(slot(1, 0).top >= slot(0, 0).bottom, "one under the other");
        assert!(slot(1, 40).top < slot(1, 0).top, "dragging moves the whole list");
        assert!(content_h(20) > 1080);
    }
}
