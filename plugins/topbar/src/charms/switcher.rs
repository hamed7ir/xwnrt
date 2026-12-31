//! winrust-rt: the app switcher on the left edge: every app window (desktop and Store apps, not only the new kind as in
//! 8.1), the most recent first, each with its live preview (DWM thumbnails: Windows draws them, nothing is copied), the
//! app in front left out. A tap switches to it; a quick swipe in from the left goes straight back to the previous app.
use super::draw::{self, rc, sc};
use std::{cell::RefCell, ptr::{null, null_mut}, sync::atomic::{AtomicU64, Ordering::Relaxed}, time::Instant};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
    Graphics::{Dwm::*, Gdi::*},
    UI::{Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_MENU, VK_RETURN, VK_UP}, WindowsAndMessaging::*},
};
use winrust_common::style::{self, pal};
mod desktops;
#[cfg(test)]
mod screenshot;

const STRIP_W: i32 = 184;
const BOX_H: i32 = 100;
const TITLE_H: i32 = 26;
const CLS: &str = "winrust_charms_switch";
const T_ANIM: usize = 1;
static EDGE_AT: AtomicU64 = AtomicU64::new(0);
const EDGE_GRACE_MS: u64 = 1000;

fn native_active() -> bool {
    let at = EDGE_AT.load(Relaxed);
    at != 0 && super::now_ms().saturating_sub(at) <= EDGE_GRACE_MS
}

pub fn edge_contact(active: bool) {
    let at = if active { super::now_ms() } else { 0 };
    let old = EDGE_AT.swap(at, Relaxed);
    if (old != 0) != active {
        winrust_common::trace::log("switcher", &format!("left-edge native filter active={active} at={at}"));
    }
}

struct State {
    wnd: isize,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    own: bool,
    rest: RECT,
    fade: u8,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { wnd: 0, open: false, t0: None, opening: false, own: false, rest: RECT { left: 0, top: 0, right: 0, bottom: 0 }, fade: 0 });
    static EDGE_CLOAKS: RefCell<Vec<(HWND, u32)>> = const { RefCell::new(Vec::new()) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
    winrust_common::trace::start("switcher");
    std::thread::spawn(native_watch);
}

fn native_task_view(h: HWND) -> bool {
    let class = unsafe { class_of(h) };
    if class == "MultitaskingViewFrame" {
        let mut pid = 0;
        let mut shell_pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, &mut pid);
            GetWindowThreadProcessId(GetShellWindow(), &mut shell_pid);
        }
        if pid != 0 && pid == shell_pid { return true; }
    }
    let class_match = class.eq_ignore_ascii_case("MultitaskingViewFrame") || class == "Windows.UI.Core.CoreWindow";
    if !class_match { return false; }
    let mut title = [0u16; 128];
    let n = unsafe { GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..n]).to_lowercase();
    let title_match = matches!(title.as_str(), "task view" | "taskview" | "представление задач" | "タスク ビュー" | "exibição de tarefas" | "任务视图");
    if !title_match && class != "MultitaskingViewFrame" { return false; }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    winrust_common::proc::exe_name(pid).is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe") || name.eq_ignore_ascii_case("ShellExperienceHost.exe"))
}

unsafe fn trace_window(context: &str, h: HWND, object: i32, child: i32, thread: u32, event_time: u32) {
    if !winrust_common::trace::enabled("switcher-full") { return; }
    let class = class_of(h);
    let mut title = [0u16; 256];
    let n = GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
    let title = String::from_utf16_lossy(&title[..n]);
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    let exe = winrust_common::proc::exe_name(pid).unwrap_or_else(|| "?".into());
    let owner = GetWindow(h, GW_OWNER) as isize;
    let parent = GetParent(h) as isize;
    let mut rect = RECT::default();
    let rect_ok = GetWindowRect(h, &mut rect);
    let mut cloaked = 0u32;
    let cloak_hr = DwmGetWindowAttribute(h, 14, (&mut cloaked as *mut u32).cast(), 4);
    winrust_common::trace::log("switcher-full", &format!(
        "{context} hwnd=0x{:x} object={object} child={child} thread={thread} event_time={event_time} exists={} class={class:?} title={title:?} pid={pid} exe={exe:?} owner=0x{owner:x} parent=0x{parent:x} rect_ok={rect_ok} rect={},{},{},{} visible={} cloak_hr=0x{:08x} cloaked={cloaked}",
        h as isize, IsWindow(h), rect.left, rect.top, rect.right, rect.bottom, IsWindowVisible(h), cloak_hr as u32
    ));
}

unsafe extern "system" fn trace_child(h: HWND, _: LPARAM) -> i32 {
    trace_window("child", h, OBJID_WINDOW, CHILDID_SELF as i32, 0, 0);
    1
}

unsafe extern "system" fn trace_top(h: HWND, _: LPARAM) -> i32 {
    trace_window("top", h, OBJID_WINDOW, CHILDID_SELF as i32, 0, 0);
    EnumChildWindows(h, Some(trace_child), 0);
    1
}

unsafe extern "system" fn native_show(_hook: *mut core::ffi::c_void, event: u32, h: HWND, object: i32, child: i32, thread: u32, time: u32) {
    if native_active() && matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW)
        && object == OBJID_WINDOW && child == CHILDID_SELF as i32 && native_task_view(h) {
        let visible = IsWindowVisible(h) != 0;
        if event == EVENT_OBJECT_CREATE && !visible && winrust_common::glass::build() == 15035 {
            let on = 1i32;
            let hr = DwmSetWindowAttribute(h, DWMWA_CLOAK as u32, (&on as *const i32).cast(), 4);
            if hr >= 0 { EDGE_CLOAKS.with_borrow_mut(|windows| windows.push((h, thread))); }
            winrust_common::trace::log("switcher", &format!("pre-show Task View cloak hwnd=0x{:x} hr=0x{:08x}", h as isize, hr as u32));
        }
        if visible {
            ShowWindow(h, SW_HIDE);
            winrust_common::trace::log("switcher", &format!("hide native Task View event=0x{event:04x} hwnd=0x{:x} visible_after={}", h as isize, IsWindowVisible(h)));
        }
    }
    let diagnostic = winrust_common::trace::enabled("switcher-full");
    if diagnostic && object == OBJID_WINDOW && !native_active() {
        trace_window(&format!("event=0x{event:04x}"), h, object, child, thread, time);
    }
}

unsafe extern "system" fn hide_native(h: HWND, _: LPARAM) -> i32 {
    if IsWindowVisible(h) != 0 && native_task_view(h) {
        let previously_visible = ShowWindow(h, SW_HIDE);
        winrust_common::trace::log("switcher", &format!("hide enumerated native Task View hwnd=0x{:x} previously_visible={previously_visible} visible_after={}", h as isize, IsWindowVisible(h)));
    }
    1
}

fn suppress_native_taskviews() {
    unsafe {
        if winrust_common::trace::enabled("switcher-full") {
            winrust_common::trace::log("switcher-full", "window tree snapshot");
            EnumWindows(Some(trace_top), 0);
        }
        EnumWindows(Some(hide_native), 0);
    }
}

fn native_watch() {
    unsafe {
        use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
        if winrust_common::trace::enabled("switcher-full") {
            SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, null_mut(), Some(native_show), 0, 0, WINEVENT_OUTOFCONTEXT);
            SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, null_mut(), Some(native_show), 0, 0, WINEVENT_OUTOFCONTEXT);
        } else {
            SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, null_mut(), Some(native_show), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        let cleanup = SetTimer(null_mut(), 0, 250, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && msg.wParam == cleanup && msg.hwnd.is_null() && !native_active() {
                for (hwnd, owner_thread) in EDGE_CLOAKS.take() {
                    if GetWindowThreadProcessId(hwnd, null_mut()) == owner_thread && native_task_view(hwnd) {
                        let off = 0i32;
                        DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, (&off as *const i32).cast(), 4);
                    }
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn is_open() -> bool {
    let (open, wnd) = with(|s| (s.open, s.wnd as HWND));
    open && !wnd.is_null() && unsafe { IsWindow(wnd) != 0 }
}

/// True when the switcher strip window is still visible on screen (used by outside-click dismissal).
pub(super) fn any_visible() -> bool {
    let wnd = with(|s| s.wnd as HWND);
    unsafe { !wnd.is_null() && IsWindow(wnd) != 0 && IsWindowVisible(wnd) != 0 }
}

pub(super) fn modal() -> bool { desktops::modal() }

pub(super) unsafe fn owns(target: HWND) -> bool {
    with(|state| state.wnd != 0 && (target == state.wnd as HWND || IsChild(state.wnd as HWND, target) != 0))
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
    if !app_window(h) { return false; }
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(h, 14 /* DWMWA_CLOAKED */, (&mut cloaked as *mut u32).cast(), 4);
    IsIconic(h) != 0 || cloaked == 0
}

unsafe fn app_window(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() || GetWindowTextLengthW(h) == 0 {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_APPWINDOW == 0 && ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 {
        return false;
    }
    let c = class_of(h);
    !(c.starts_with("topbar") || c.starts_with("winrust_charms") || matches!(c.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "MultitaskingViewFrame"))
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
    if let Some(&w) = apps().iter().find(|&&w| w != fg && IsWindow(w) != 0) {
        (super::host().bring)(w);
    }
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

pub(crate) fn router_wnd() -> HWND {
    with(|s| if s.open { s.wnd as HWND } else { null_mut() })
}

pub unsafe fn open() {
    if !is_open() { show(); }
}

unsafe fn show() {
    if native_active() { suppress_native_taskviews(); }
    let (mon, _) = draw::monitor();
    let (w, h) = (sc(STRIP_W), mon.bottom - mon.top);
    let rest = rc(mon.left, mon.top, mon.left + w, mon.bottom);
    let wnd = with(|s| s.wnd as HWND);
    let wnd = if wnd.is_null() || IsWindow(wnd) == 0 { draw::new_window(CLS, true) } else { wnd };
    if wnd.is_null() { return; }
    desktops::reset(wnd);
    SetWindowPos(wnd, HWND_TOPMOST, rest.left - w, rest.top, w, h, SWP_NOACTIVATE);
    let own = draw::glass_on(wnd, rest);
    with(|state| {
        (state.wnd, state.open, state.t0, state.opening, state.own, state.rest, state.fade) =
            (wnd as isize, true, Some(Instant::now()), true, own, rest, 0);
    });
    desktops::begin(wnd, w, h);
    draw::set_fade(wnd, 0);
    ShowWindow(wnd, SW_SHOWNOACTIVATE);
    draw::focus(wnd);
    crate::wheelrouter::refresh();
    if SetTimer(wnd, T_ANIM, 15, None) == 0 {
        with(|s| { s.t0 = None; s.opening = false; s.fade = 255; });
        draw::set_fade(wnd, 255);
        SetWindowPos(wnd, std::ptr::null_mut(), rest.left, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub unsafe fn alt_tab(back: bool) {
    let foreground = GetForegroundWindow();
    open();
    if is_open() { desktops::cycle_alt(with(|state| state.wnd as HWND), foreground, back); }
}

fn next_hot(current: i32, n: i32, back: bool) -> i32 {
    if n <= 0 { 0 } else if back { (current.max(0) + n - 1) % n } else { (current + 1).rem_euclid(n) }
}

pub unsafe fn alt_done(cancel: bool) {
    if is_open() { desktops::finish_alt(with(|state| state.wnd as HWND), cancel); }
}

pub unsafe fn alt_close() {
    if is_open() { desktops::close_highlighted(with(|state| state.wnd as HWND)); }
}

unsafe fn register_thumbnail(host: HWND, source: HWND) -> Option<(isize, SIZE)> {
    let mut affinity = 0;
    if GetWindowDisplayAffinity(source, &mut affinity) != 0 && affinity != WDA_NONE { return None; }
    let mut thumb = 0;
    if DwmRegisterThumbnail(host, source, &mut thumb) < 0 { return None; }
    let mut size = SIZE::default();
    if DwmQueryThumbnailSourceSize(thumb, &mut size) < 0 || size.cx <= 0 || size.cy <= 0 {
        DwmUnregisterThumbnail(thumb);
        return None;
    }
    Some((thumb, size))
}

pub unsafe fn close() {
    let (open, wnd) = with(|s| (s.open, s.wnd as HWND));
    let alive = !wnd.is_null() && IsWindow(wnd) != 0;
    let vis = alive && IsWindowVisible(wnd) != 0;
    if !open && !vis {
        return;
    }
    with(|s| (s.open, s.t0, s.opening) = (false, Some(Instant::now()), false));
    if !alive || style::reduce_motion() || SetTimer(wnd, T_ANIM, 15, None) == 0 {
        with(|s| s.t0 = None);
        if alive {
            KillTimer(wnd, T_ANIM);
            ShowWindow(wnd, SW_HIDE);
            desktops::reset(wnd);
        }
        crate::wheelrouter::refresh();
    }
}

unsafe fn step() {
    let (wnd, rest, t0, opening) = with(|s| (s.wnd as HWND, s.rest, s.t0, s.opening));
    let Some(t0) = t0 else { return };
    let w = rest.right - rest.left;
    let (off, fade, moving) = draw::slide(t0, if opening { -w } else { 0 }, if opening { 0 } else { -w }, opening);
    SetWindowPos(wnd, std::ptr::null_mut(), rest.left + off, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    draw::set_fade(wnd, fade);
    with(|s| s.fade = fade);
    desktops::place(wnd, fade, false);
    if winrust_common::glass::is_per_pixel(wnd) {
        InvalidateRect(wnd, null(), 0);
    }
    if !moving {
        KillTimer(wnd, T_ANIM);
        with(|s| s.t0 = None);
        if !opening {
            ShowWindow(wnd, SW_HIDE);
            desktops::reset(wnd);
            crate::wheelrouter::refresh();
            winrust_common::trace::log("switcher", "switcher closed");
        }
    }
}

unsafe fn paint(window: HWND, target: HDC) {
    let (own, rest, fade) = with(|state| (state.own, state.rest, state.fade));
    draw::paint(window, target, own, rest, fade, |dc, width, height| {
        draw::fill(dc, rc(width - 1, 0, width, height), pal().line);
        desktops::paint(dc);
    });
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == style::msg() || m == WM_SETTINGCHANGE {
        if IsWindowVisible(h) != 0 {
            let (rest, fade) = with(|s| (s.rest, s.fade));
            let own = draw::glass_on(h, rest);
            with(|s| s.own = own);
            draw::set_fade(h, fade);
            InvalidateRect(h, null(), 0);
        }
        return 0;
    }
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    if m == WM_TIMER && wp == desktops::ACTION { desktops::action_tick(h); return 0; }
    if desktops::active() && is_open() && !desktops::modal() {
        if let Some(result) = desktops::message(h, m, wp, x, y) { return result; }
    }
    match m {
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_CLOSE => {
            close();
            0
        }
        WM_NCDESTROY => {
            desktops::reset(h);
            winrust_common::backdrop::forget(h);
            if with(|s| s.wnd as HWND) == h {
                with(|s| { s.wnd = 0; s.open = false; s.t0 = None; s.opening = false; });
            }
            crate::wheelrouter::refresh();
            DefWindowProcW(h, m, wp, lp)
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
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_keep_the_shape() {
        let b = rc(0, 0, 150, 100);
        let wide = fit(SIZE { cx: 1600, cy: 900 }, b);
        assert_eq!((wide.left, wide.right), (0, 150), "a wide window fills the width");
        assert!((wide.bottom - wide.top - 84).abs() <= 1 && wide.top >= 7, "16:9, centred");
        let tall = fit(SIZE { cx: 600, cy: 900 }, b);
        assert!(tall.top <= 1 && tall.bottom >= 99, "a tall window fills the height");
        assert!((tall.right - tall.left - 66).abs() <= 1 && tall.left >= 41, "2:3, centred");
    }

    #[test]
    fn alt_tab_cycles_every_window_including_multiple_from_one_app() {
        assert_eq!(next_hot(0, 4, false), 1, "the previous window first");
        assert_eq!(next_hot(0, 4, true), 3, "Shift+Alt+Tab starts at the end");
        assert_eq!(next_hot(1, 4, false), 2);
        assert_eq!(next_hot(3, 4, false), 0, "wraps through every window");
        assert_eq!(next_hot(0, 4, true), 3);
        assert_eq!(next_hot(0, 1, false), 0);
    }
}
