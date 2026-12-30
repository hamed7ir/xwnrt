//! Single-finger vertical touch panning (`WM_GESTURE` / `GID_PAN`) for custom-drawn scrollable windows.
//! Windows that draw their own scrollbars have no `WS_VSCROLL`, so `DefWindowProcW` does not scroll them on touch.
//! Handle `WM_GESTURENOTIFY` with [`allow_vertical_pan`] (then fall through to `DefWindowProcW`), and `WM_GESTURE` with
//! [`vertical_pan`], [`vertical_pan_logical`], or [`vertical_pan_steps`] (returning `0` on `Some`, else forwarding to `DefWindowProcW`).
use std::{cell::RefCell, mem::size_of};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::{
        Input::Touch::{CloseGestureInfoHandle, GESTURECONFIG, GESTUREINFO, GID_PAN, GetGestureInfo, HGESTUREINFO, SetGestureConfig},
        WindowsAndMessaging::{GF_BEGIN, GF_END},
    },
};

pub use windows_sys::Win32::UI::WindowsAndMessaging::{WM_GESTURE, WM_GESTURENOTIFY};

const GC_PAN: u32 = 0x0000_0001;
const GC_PAN_WITH_SINGLE_FINGER_VERTICALLY: u32 = 0x0000_0002;
const GC_PAN_WITH_SINGLE_FINGER_HORIZONTALLY: u32 = 0x0000_0004;
const GC_PAN_WITH_GUTTER: u32 = 0x0000_0008;
const GC_PAN_WITH_INERTIA: u32 = 0x0000_0010;

#[derive(Default)]
struct PanState {
    active: Option<(usize, i32)>,
    start_x: i32,
    rem: i32,
}

impl PanState {
    /// Returns vertical scroll delta in physical pixels (positive = finger moved up = scroll down).
    fn pan_px(&mut self, hwnd_key: usize, y: i32, flags: u32) -> i32 {
        let dy = match self.active {
            Some((h, last_y)) if flags & GF_BEGIN == 0 && h == hwnd_key => {
                self.active = Some((hwnd_key, y));
                last_y.saturating_sub(y)
            }
            _ => {
                self.rem = 0;
                self.active = Some((hwnd_key, y));
                0
            }
        };
        if flags & GF_END != 0 {
            self.active = None;
            self.rem = 0;
        }
        dy
    }

    /// Returns vertical scroll delta in 96-DPI logical pixels, accumulating sub-pixel remainders across events.
    fn pan_logical(&mut self, hwnd_key: usize, y: i32, flags: u32, dpi: u32) -> i32 {
        let dpi = dpi.max(96).min(i32::MAX as u32) as i32;
        let prev_rem = self.rem;
        let dy = self.pan_px(hwnd_key, y, flags);
        if dy == 0 {
            return 0;
        }
        let num = (if flags & GF_END != 0 { prev_rem } else { self.rem }).saturating_add(dy.saturating_mul(96));
        let log = num / dpi;
        self.rem = if flags & GF_END != 0 { 0 } else { num - log * dpi };
        log
    }

    /// Accumulates vertical pixel deltas and returns whole steps of `step_px` (positive = scroll down).
    fn pan_steps(&mut self, hwnd_key: usize, y: i32, flags: u32, step_px: i32) -> i32 {
        let step_px = step_px.max(1);
        let prev_rem = self.rem;
        let dy = self.pan_px(hwnd_key, y, flags);
        if dy == 0 {
            return 0;
        }
        let total = if flags & GF_END != 0 { prev_rem.saturating_add(dy) } else { self.rem.saturating_add(dy) };
        let steps = total / step_px;
        self.rem = if flags & GF_END != 0 { 0 } else { total - steps * step_px };
        steps
    }
}

thread_local! {
    static PAN: RefCell<PanState> = RefCell::new(PanState::default());
}

/// Opts `hwnd` into single-finger vertical panning with inertia. Call on `WM_GESTURENOTIFY`, then fall through to
/// `DefWindowProcW` (or `DefSubclassProc`).
///
/// # Safety
/// `hwnd` must be a valid window handle owned by the calling thread.
pub unsafe fn allow_vertical_pan(hwnd: HWND) {
    let cfg = GESTURECONFIG {
        dwID: GID_PAN,
        dwWant: GC_PAN | GC_PAN_WITH_SINGLE_FINGER_VERTICALLY | GC_PAN_WITH_GUTTER | GC_PAN_WITH_INERTIA,
        dwBlock: GC_PAN_WITH_SINGLE_FINGER_HORIZONTALLY,
    };
    unsafe {
        SetGestureConfig(hwnd, 0, 1, &cfg, size_of::<GESTURECONFIG>() as u32);
    }
}

unsafe fn read_pan_at(lp: LPARAM) -> Option<(i32, i32, u32)> {
    let mut gi: GESTUREINFO = unsafe { std::mem::zeroed() };
    gi.cbSize = size_of::<GESTUREINFO>() as u32;
    if unsafe { GetGestureInfo(lp as HGESTUREINFO, &mut gi) } == 0 || gi.dwID != GID_PAN {
        return None;
    }
    unsafe { CloseGestureInfoHandle(lp as HGESTUREINFO) };
    Some((i32::from(gi.ptsLocation.x), i32::from(gi.ptsLocation.y), gi.dwFlags))
}

unsafe fn read_pan(lp: LPARAM) -> Option<(i32, u32)> {
    let (_, y, flags) = unsafe { read_pan_at(lp)? };
    Some((y, flags))
}

/// Like [`vertical_pan_logical`], and also returns the gesture's starting client X coordinate so
/// split-pane windows (e.g. left sidebar + right page) scroll the pane where the finger started.
///
/// # Safety
/// `hwnd` must be a valid window handle and `lp` the `LPARAM` (`HGESTUREINFO`) of an active `WM_GESTURE`.
pub unsafe fn vertical_pan_logical_at(hwnd: HWND, lp: LPARAM, dpi: u32) -> Option<(i32, i32)> {
    use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::ScreenToClient};
    let (sx, y, flags) = unsafe { read_pan_at(lp)? };
    let mut pt = POINT { x: sx, y };
    unsafe { ScreenToClient(hwnd, &mut pt) };
    let (dy, start_x) = PAN.with_borrow_mut(|st| {
        if flags & GF_BEGIN != 0 || st.active.is_none_or(|(h, _)| h != hwnd as usize) {
            st.start_x = pt.x;
        }
        let x0 = st.start_x;
        let dy = st.pan_logical(hwnd as usize, y, flags, dpi);
        (dy, x0)
    });
    Some((dy, start_x))
}

/// Handles a `WM_GESTURE` message if it is `GID_PAN`, returning `Some(dy)` in physical pixels (positive = scroll down).
/// Returns `None` for non-pan gestures without closing the handle so the caller can forward to `DefWindowProcW`.
///
/// # Safety
/// `lp` must be the `LPARAM` (`HGESTUREINFO`) of an active `WM_GESTURE` message for `hwnd`.
pub unsafe fn vertical_pan(hwnd: HWND, lp: LPARAM) -> Option<i32> {
    let (y, flags) = unsafe { read_pan(lp)? };
    Some(PAN.with_borrow_mut(|st| st.pan_px(hwnd as usize, y, flags)))
}

/// Like [`vertical_pan`], but converts physical pixels to 96-DPI logical pixels for windows whose scroll state is logical.
///
/// # Safety
/// `lp` must be the `LPARAM` (`HGESTUREINFO`) of an active `WM_GESTURE` message for `hwnd`.
pub unsafe fn vertical_pan_logical(hwnd: HWND, lp: LPARAM, dpi: u32) -> Option<i32> {
    let (y, flags) = unsafe { read_pan(lp)? };
    Some(PAN.with_borrow_mut(|st| st.pan_logical(hwnd as usize, y, flags, dpi)))
}

/// Like [`vertical_pan`], but accumulates pixels into whole steps of `step_px` (positive = scroll down).
///
/// # Safety
/// `lp` must be the `LPARAM` (`HGESTUREINFO`) of an active `WM_GESTURE` message for `hwnd`.
pub unsafe fn vertical_pan_steps(hwnd: HWND, lp: LPARAM, step_px: i32) -> Option<i32> {
    let (y, flags) = unsafe { read_pan(lp)? };
    Some(PAN.with_borrow_mut(|st| st.pan_steps(hwnd as usize, y, flags, step_px)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_pan_tracks_finger_deltas_and_resets_on_end() {
        let mut st = PanState::default();
        assert_eq!(st.pan_px(1, 500, GF_BEGIN), 0);
        // Finger moves up (y decreases) -> positive scroll down
        assert_eq!(st.pan_px(1, 470, 0), 30);
        // Finger moves down (y increases) -> negative scroll up
        assert_eq!(st.pan_px(1, 490, 0), -20);
        // End still reports final delta and clears state
        assert_eq!(st.pan_px(1, 480, GF_END), 10);
        assert!(st.active.is_none());
        // Next gesture without GF_BEGIN re-anchors cleanly without jumping
        assert_eq!(st.pan_px(1, 100, 0), 0);
        assert_eq!(st.pan_px(1, 85, 0), 15);
    }

    #[test]
    fn switching_windows_reanchors_without_jump() {
        let mut st = PanState::default();
        assert_eq!(st.pan_px(1, 500, GF_BEGIN), 0);
        assert_eq!(st.pan_px(2, 100, 0), 0);
        assert_eq!(st.pan_px(2, 80, 0), 20);
    }

    #[test]
    fn pan_logical_scales_physical_pixels_without_dropping_remainder() {
        let mut st = PanState::default();
        assert_eq!(st.pan_logical(1, 300, GF_BEGIN, 144), 0);
        assert_eq!(st.pan_logical(1, 299, 0, 144), 0); // 1px @ 150% -> 96/144
        assert_eq!(st.pan_logical(1, 298, 0, 144), 1); // 2px -> 192/144 = 1, rem 48
        assert_eq!(st.pan_logical(1, 297, 0, 144), 1); // 3px -> 144/144 = 1, rem 0
        assert_eq!(st.pan_logical(1, 297, GF_END, 144), 0);
        assert_eq!(st.rem, 0);

        assert_eq!(st.pan_logical(1, 200, GF_BEGIN, 192), 0);
        assert_eq!(st.pan_logical(1, 180, 0, 192), 10); // 20px @ 200% -> 10 logical px
        assert_eq!(st.pan_logical(1, 180, GF_END, 192), 0);
    }

    #[test]
    fn pan_steps_accumulates_fractional_pixels() {
        let mut st = PanState::default();
        assert_eq!(st.pan_steps(1, 300, GF_BEGIN, 24), 0);
        assert_eq!(st.pan_steps(1, 290, 0, 24), 0); // +10px
        assert_eq!(st.pan_steps(1, 270, 0, 24), 1); // +20px -> 30px = 1 step, 6px rem
        assert_eq!(st.pan_steps(1, 250, 0, 24), 1); // +20px -> 26px = 1 step, 2px rem
        assert_eq!(st.pan_steps(1, 280, 0, 24), -1); // -30px -> -28px = -1 step, -4px rem
        assert_eq!(st.pan_steps(1, 280, GF_END, 24), 0);
        assert_eq!(st.rem, 0);
    }
}

// Our fork touch-only taskbar and touch-keyboard policy, kept in a submodule so names never collide.
#[allow(unsafe_op_in_unsafe_fn)]
mod touch_kb {
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_HANDLER, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{FindWindowW, GWL_STYLE, GetDesktopWindow, GetForegroundWindow, GetSystemMetrics, GetWindowLongW, GetWindowThreadProcessId, HWND_BROADCAST, PostMessageW, SM_CONVERTIBLESLATEMODE, WS_DISABLED, WS_VISIBLE},
    },
    core::GUID,
};

static BACK: AtomicU8 = AtomicU8::new(0); // 0 unread, 1 on, 2 off
static BACK_AT: AtomicU64 = AtomicU64::new(0);
static ALL_FIELDS: AtomicU8 = AtomicU8::new(0);
static ALL_FIELDS_AT: AtomicU64 = AtomicU64::new(0);
static FIELD_BUSY: AtomicBool = AtomicBool::new(false);
static SPAWNED: AtomicU32 = AtomicU32::new(0); // the keyboard this process started itself
static TIP_CALL: Mutex<()> = Mutex::new(()); // a pair of field activations must not show and then hide TabTip

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn file(name: &str) -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join(name))
}

fn read(name: &str, cache: &AtomicU8, read_at: &AtomicU64) -> bool {
    if cache.load(Relaxed) == 0 || now_ms().saturating_sub(read_at.load(Relaxed)) > 1000 {
        let on = file(name).and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|s| s.trim() == "1");
        cache.store(if on { 1 } else { 2 }, Relaxed);
        read_at.store(now_ms(), Relaxed);
    }
    cache.load(Relaxed) == 1
}

fn write(name: &str, cache: &AtomicU8, read_at: &AtomicU64, on: bool) {
    cache.store(if on { 1 } else { 2 }, Relaxed);
    read_at.store(now_ms(), Relaxed);
    if let Some(f) = file(name) {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
    unsafe { PostMessageW(HWND_BROADCAST, crate::style::msg(), 0, 0) };
}

/// The independent touch-only taskbar mode: Back sits immediately beside Start. Off by default.
pub fn back_button() -> bool {
    read("taskbar-back.txt", &BACK, &BACK_AT)
}

pub fn set_back_button(on: bool) {
    write("taskbar-back.txt", &BACK, &BACK_AT, on);
}

/// Invoke the touch keyboard from every WinRust text field, even with an attached keyboard. Off by default.
pub fn all_fields() -> bool {
    read("touch-keyboard-all-fields.txt", &ALL_FIELDS, &ALL_FIELDS_AT)
}

pub fn set_all_fields(on: bool) {
    write("touch-keyboard-all-fields.txt", &ALL_FIELDS, &ALL_FIELDS_AT, on);
}

/// The style broadcast also invalidates these switches immediately in programs that already cached them.
pub fn reload() {
    BACK.store(0, Relaxed);
    BACK_AT.store(0, Relaxed);
    ALL_FIELDS.store(0, Relaxed);
    ALL_FIELDS_AT.store(0, Relaxed);
}

fn field_permitted(all_fields: bool, slate_mode: i32) -> bool {
    all_fields || slate_mode == 0
}

fn field_allowed() -> bool {
    // Deliberately ask Windows every time: attaching a keyboard must take effect without waiting for a settings cache.
    field_permitted(all_fields(), unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) })
}

/// A text field gained focus or its custom-drawn text area was activated. The hardware gate is checked here and again
/// inside the worker, before any process launch or COM call. Repeated focus notifications coalesce into one request.
pub fn field_focus() {
    if !field_allowed() || FIELD_BUSY.swap(true, Relaxed) {
        return;
    }
    if std::thread::Builder::new().name("winrust-tip-field".into()).spawn(|| {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FIELD_BUSY.store(false, Relaxed);
            }
        }
        let _reset = Reset;
        if field_allowed() {
            unsafe { invoke(false) };
        }
    }).is_err() {
        FIELD_BUSY.store(false, Relaxed);
    }
}

/// A field invocation is still settling: the keyboard is starting up or being toggled (up to a few seconds).
pub fn field_busy() -> bool {
    FIELD_BUSY.load(Relaxed)
}

fn window_pid(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    pid
}

/// Whether `h` is a window of the on-screen keyboard. The keyboard is a normal window: on some builds it takes the
/// activation when it appears, which a surface that closes on deactivation would read as a click outside.
pub fn is_keyboard_window(h: HWND) -> bool {
    if h.is_null() {
        return false;
    }
    let pid = window_pid(h);
    if pid == 0 {
        return false;
    }
    if pid == SPAWNED.load(Relaxed) {
        return true; // the one this process started
    }
    // the keyboard's own processes: TabTip (which also brokers the keyboard on Windows 11), the classic osk, the
    // Windows 10 RS2 touch keyboard app (inputapp.exe, build 15035 era), and the XAML host of later Windows builds
    if crate::proc::exe_name(pid).is_some_and(|n| ["tabtip.exe", "osk.exe", "inputapp.exe", "textinputhost.exe"].iter().any(|k| n.eq_ignore_ascii_case(k))) {
        return true;
    }
    // every window of the process that owns the keyboard's main window is the keyboard's
    ["IPTip_Main_Window", "OSKMainClass"].iter().any(|c| {
        let name: Vec<u16> = c.encode_utf16().chain([0]).collect();
        let main = unsafe { FindWindowW(name.as_ptr(), null()) };
        !main.is_null() && window_pid(main) == pid
    })
}

/// Whether a deactivation (`WM_ACTIVATE`, low word of `wp` = `WA_INACTIVE`) was caused by the on-screen keyboard.
/// `lp` is the window that took the activation (what Windows names in that message); the foreground is asked too, for
/// the messages that do not name it. A field invocation that is still settling counts: the keyboard is about to appear.
pub fn keyboard_took_activation(lp: isize) -> bool {
    field_busy() || is_keyboard_window(lp as HWND) || is_keyboard_window(unsafe { GetForegroundWindow() })
}

/// How far apart a surface looks again while the keyboard settles, and how often before it gives up: a keyboard that
/// never gives the activation back cannot keep a surface open for ever.
pub const REFOCUS_MS: u32 = 250;
pub const REFOCUS_TRIES: u32 = 20;

/// What a deactivation the keyboard may have caused means for a surface that closes when it loses the activation (the
/// Charm search pane, the search card, a flyout panel with a text field).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refocus {
    /// The surface has the foreground again: nothing left to do.
    Settled,
    /// The keyboard is still settling, or sits in front: look again in a moment (and take the activation back once it
    /// has settled).
    Again,
    /// The user really clicked somewhere else: close.
    Close,
}

/// `ours`: the surface is in front again. `keyboard`: the window in front is one of the on-screen keyboard's. `busy`:
/// a keyboard invocation is still settling. `tries`: how often this has been looked at already.
pub fn refocus_step(ours: bool, keyboard: bool, busy: bool, tries: u32) -> Refocus {
    if ours {
        return Refocus::Settled;
    }
    if (keyboard || busy) && tries < REFOCUS_TRIES {
        return Refocus::Again;
    }
    Refocus::Close
}

/// The taskbar / Start keyboard icon: always manual, and a real show/hide toggle rather than a field request.
pub fn toggle() {
    let _ = std::thread::Builder::new().name("winrust-tip-toggle".into()).spawn(|| unsafe { invoke(true) });
}

const CLSID_UIHOST_NO_LAUNCH: GUID = GUID::from_u128(0x4ce576fa_83dc_4f88_951c_9d0782b4e376);
const IID_ITIP_INVOCATION: GUID = GUID::from_u128(0x37c994e7_432b_4834_a2f7_dce1f13b834b);
type Ptr = *mut c_void;

/// TabTip's keyboard object, only when TabTip already runs ("no launch"): an ITipInvocation pointer (caller releases).
unsafe fn tip_object() -> Option<Ptr> {
    let mut tip = null_mut();
    let hr = CoCreateInstance(&CLSID_UIHOST_NO_LAUNCH, null_mut(), CLSCTX_INPROC_HANDLER | CLSCTX_LOCAL_SERVER, &IID_ITIP_INVOCATION, &mut tip);
    (hr >= 0 && !tip.is_null()).then_some(tip)
}

unsafe fn release(tip: Ptr) {
    let vt = *(tip as *const *const usize);
    let release: unsafe extern "system" fn(Ptr) -> u32 = std::mem::transmute(*vt.add(2));
    release(tip);
}

/// Raw vtable: ITipInvocation = IUnknown's 3 slots, then Toggle(HWND).
unsafe fn tip_toggle() -> bool {
    let Some(tip) = tip_object() else { return false };
    let vt = *(tip as *const *const usize);
    let toggle: unsafe extern "system" fn(Ptr, Ptr) -> i32 = std::mem::transmute(*vt.add(3));
    let hr = toggle(tip, GetDesktopWindow());
    release(tip);
    hr >= 0
}

unsafe fn tip_running() -> bool {
    let Some(tip) = tip_object() else { return false };
    release(tip);
    true
}

/// Whether the keyboard shows, from TabTip's window up to Windows 10 1703; None where that window is missing
/// (TabTip not up yet, or a later build that draws the keyboard elsewhere).
unsafe fn tip_visible() -> Option<bool> {
    let name: Vec<u16> = "IPTip_Main_Window".encode_utf16().chain([0]).collect();
    let h = FindWindowW(name.as_ptr(), null());
    if h.is_null() {
        return None;
    }
    let s = GetWindowLongW(h, GWL_STYLE) as u32;
    Some(s & WS_VISIBLE != 0 && s & WS_DISABLED == 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Nothing,
    Toggle,
    Launch,
}

fn initial_action(manual: bool, visible: Option<bool>, running: bool) -> Action {
    if manual {
        return if running { Action::Toggle } else { Action::Launch };
    }
    match visible {
        Some(true) => Action::Nothing, // show-only: never hide a keyboard that is already up
        Some(false) if running => Action::Toggle,
        // Where modern Windows exposes no visibility window, launching is the only safe request: a second TabTip launch
        // cannot hide the running one, whereas Toggle could.
        _ => Action::Launch,
    }
}

fn launch() -> bool {
    let tip = std::env::var_os("CommonProgramFiles").map(|p| PathBuf::from(p).join(r"microsoft shared\ink\TabTip.exe"));
    let exe = tip.filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("osk.exe"));
    match std::process::Command::new(exe).spawn() {
        Ok(child) => {
            SPAWNED.store(child.id(), Relaxed); // its windows are the keyboard's even before its main window exists
            true
        }
        Err(_) => false,
    }
}

/// A fresh TabTip normally shows itself. Older builds can start hidden; only a definitely hidden keyboard is toggled.
unsafe fn after_launch() {
    let mut up = false;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if tip_visible() == Some(true) {
            return;
        }
        if tip_running() {
            up = true;
            break;
        }
    }
    if up {
        std::thread::sleep(Duration::from_millis(500));
        if tip_visible() == Some(false) {
            tip_toggle();
        }
    }
}

unsafe fn invoke(manual: bool) {
    let _call = TIP_CALL.lock().unwrap_or_else(|e| e.into_inner());
    let initialized = CoInitializeEx(null(), COINIT_MULTITHREADED as u32) >= 0;
    let visible = tip_visible();
    let running = tip_running();
    let mut launched = false;
    match initial_action(manual, visible, running) {
        Action::Nothing => {}
        Action::Toggle => {
            if !tip_toggle() {
                launched = launch();
            }
        }
        Action::Launch => launched = launch(),
    }
    if launched {
        after_launch();
    }
    if initialized {
        CoUninitialize();
    }
}


/// True when a legacy mouse message was synthesized by Windows from touch (or pen) rather than a mouse.
/// Also True for pen promotion on some paths; our callers use it only to start finger-drag panning, which is
/// harmless for pen too, and never to suppress a mouse click.
pub fn touch_mouse_message() -> bool {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetMessageExtraInfo() as usize & 0xFFFF_FF00 == 0xFF51_5700 }
}

/// One in-progress finger drag on a scrollable custom-drawn surface. Coordinates and scroll units are in the
/// caller's space (physical px for Task Manager, logical px for launcher/store); `s0` is the scroll offset at
/// finger-down. Dragging the finger UP (`y < y0`) scrolls content DOWN (`scroll` increases), like a touch screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanDrag {
    pub x0: i32,
    pub y0: i32,
    pub s0: f64,
    pub moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanOut {
    Pass,
    Consume { scroll: Option<f64>, tap: Option<(i32, i32)>, release_capture: bool },
}

/// Feed touch-promoted mouse messages here on a surface that chose to pan at `WM_LBUTTONDOWN`.
/// On `WM_LBUTTONDOWN` (`Consume` with `release_capture: false`) the caller must `SetCapture(hwnd)` and must NOT
/// run its click action yet. On `WM_MOUSEMOVE` it applies `scroll` if `Some`. On `WM_LBUTTONUP` the caller
/// releases capture when `release_capture` and performs the click ONLY if `tap` is `Some((x, y))` (finger never
/// exceeded `slop`); a dragged finger (`tap: None`) never fires a click. `WM_CAPTURECHANGED` / `WM_CANCELMODE`
/// abandon the gesture without clicking or scrolling further.
pub fn pan_step(state: &mut Option<PanDrag>, msg: u32, x: i32, y: i32, cur_scroll: f64, max_scroll: f64, slop: i32) -> PanOut {
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
    if msg == WM_CAPTURECHANGED || msg == WM_CANCELMODE {
        return if state.take().is_some() {
            PanOut::Consume { scroll: None, tap: None, release_capture: false }
        } else {
            PanOut::Pass
        };
    }
    let Some(p) = state.as_mut() else {
        if msg != WM_LBUTTONDOWN {
            return PanOut::Pass;
        }
        *state = Some(PanDrag { x0: x, y0: y, s0: cur_scroll, moved: false });
        return PanOut::Consume { scroll: None, tap: None, release_capture: false };
    };
    match msg {
        WM_MOUSEMOVE => {
            if !p.moved && (y - p.y0).abs() > slop.max(0) {
                p.moved = true;
            }
            let scroll = if p.moved { Some((p.s0 - (y - p.y0) as f64).clamp(0.0, max_scroll.max(0.0))) } else { None };
            PanOut::Consume { scroll, tap: None, release_capture: false }
        }
        WM_LBUTTONUP => {
            let p = state.take().expect("state checked Some above");
            let tap = if p.moved { None } else { Some((x, y)) };
            PanOut::Consume { scroll: None, tap, release_capture: true }
        }
        // Extra finger pressing while a pan is active: swallow so it cannot fire a click or restart the drag.
        WM_LBUTTONDOWN => PanOut::Consume { scroll: None, tap: None, release_capture: false },
        _ => PanOut::Pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_pan_tap_defers_and_clicks_once_on_release() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP};
        let mut st = None;
        let o = pan_step(&mut st, WM_LBUTTONDOWN, 100, 300, 40.0, 500.0, 8);
        assert_eq!(o, PanOut::Consume { scroll: None, tap: None, release_capture: false });
        assert!(st.is_some());
        let o = pan_step(&mut st, WM_LBUTTONUP, 102, 304, 40.0, 500.0, 8);
        assert_eq!(o, PanOut::Consume { scroll: None, tap: Some((102, 304)), release_capture: true });
        assert_eq!(st, None);
    }

    #[test]
    fn touch_pan_drag_scrolls_with_finger_and_never_taps_on_release() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
        let mut st = None;
        pan_step(&mut st, WM_LBUTTONDOWN, 50, 400, 100.0, 600.0, 10);
        // finger moves down 6 px (within slop): no scroll yet
        assert_eq!(pan_step(&mut st, WM_MOUSEMOVE, 50, 406, 100.0, 600.0, 10), PanOut::Consume { scroll: None, tap: None, release_capture: false });
        // finger pulls down 30 px from start: content moves down => scroll decreases from 100 to 70
        assert_eq!(pan_step(&mut st, WM_MOUSEMOVE, 50, 430, 100.0, 600.0, 10), PanOut::Consume { scroll: Some(70.0), tap: None, release_capture: false });
        // finger pushes up to 250: scroll = 100 + (400-250) = 250
        assert_eq!(pan_step(&mut st, WM_MOUSEMOVE, 50, 250, 100.0, 600.0, 10), PanOut::Consume { scroll: Some(250.0), tap: None, release_capture: false });
        let o = pan_step(&mut st, WM_LBUTTONUP, 50, 250, 250.0, 600.0, 10);
        assert_eq!(o, PanOut::Consume { scroll: None, tap: None, release_capture: true }, "drag release must not click");
        assert_eq!(st, None);
    }

    #[test]
    fn touch_pan_clamps_to_bounds_and_resets_on_capture_loss_and_cancel() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_MOUSEMOVE};
        let mut st = None;
        pan_step(&mut st, WM_LBUTTONDOWN, 0, 200, 10.0, 300.0, 5);
        assert_eq!(pan_step(&mut st, WM_MOUSEMOVE, 0, 400, 10.0, 300.0, 5), PanOut::Consume { scroll: Some(0.0), tap: None, release_capture: false });
        assert_eq!(pan_step(&mut st, WM_MOUSEMOVE, 0, -400, 10.0, 300.0, 5), PanOut::Consume { scroll: Some(300.0), tap: None, release_capture: false });
        // second finger down while dragging is swallowed without resetting state
        assert_eq!(pan_step(&mut st, WM_LBUTTONDOWN, 10, 10, 300.0, 300.0, 5), PanOut::Consume { scroll: None, tap: None, release_capture: false });
        assert!(st.is_some());
        assert_eq!(pan_step(&mut st, WM_CAPTURECHANGED, 0, 0, 0.0, 300.0, 5), PanOut::Consume { scroll: None, tap: None, release_capture: false });
        assert_eq!(st, None);
        assert_eq!(pan_step(&mut st, WM_CAPTURECHANGED, 0, 0, 0.0, 300.0, 5), PanOut::Pass, "non-pan capture change passes");
        // cancel mode also clears an active drag
        pan_step(&mut st, WM_LBUTTONDOWN, 0, 100, 0.0, 300.0, 5);
        assert!(matches!(pan_step(&mut st, WM_CANCELMODE, 0, 0, 0.0, 300.0, 5), PanOut::Consume { .. }));
        assert_eq!(st, None);
    }

    #[test]
    fn fields_follow_the_hardware_gate_and_the_independent_override() {
        assert!(field_permitted(false, 0)); // slate mode: the convertible keyboard is away
        assert!(!field_permitted(false, 1)); // touch alone must not override an attached keyboard
        assert!(field_permitted(true, 0));
        assert!(field_permitted(true, 1)); // explicit all-fields opt-in
    }

    #[test]
    fn field_activation_is_show_only_but_the_icon_still_toggles() {
        assert_eq!(initial_action(false, Some(true), true), Action::Nothing);
        assert_eq!(initial_action(false, Some(false), true), Action::Toggle);
        assert_eq!(initial_action(false, None, true), Action::Launch); // unknown is never toggled away
        assert_eq!(initial_action(true, Some(true), true), Action::Toggle);
        assert_eq!(initial_action(true, Some(false), true), Action::Toggle);
        assert_eq!(initial_action(true, None, false), Action::Launch);
    }

    /// Kit 70: the keyboard took the activation when it appeared and every search surface read that as a click outside
    /// and closed before a key could be typed. A deactivation the keyboard caused must keep the surface open.
    #[test]
    fn a_keyboard_that_took_the_activation_does_not_close_the_surface() {
        assert_eq!(refocus_step(false, false, true, 0), Refocus::Again, "the invocation is still settling");
        assert_eq!(refocus_step(false, true, false, 0), Refocus::Again, "the keyboard sits in front");
        assert_eq!(refocus_step(false, true, true, 0), Refocus::Again);
        assert_eq!(refocus_step(true, false, false, 0), Refocus::Settled, "the surface has the foreground again");
        assert_eq!(refocus_step(true, true, true, 7), Refocus::Settled, "in front is in front, however often it was looked at");
        assert_eq!(refocus_step(false, false, false, 0), Refocus::Close, "a real click elsewhere");
    }

    /// The looking is bounded: a keyboard that never gives the activation back (or an invocation that never returns)
    /// cannot keep a surface open for ever.
    #[test]
    fn the_looking_is_bounded() {
        assert_eq!(refocus_step(false, true, false, REFOCUS_TRIES - 1), Refocus::Again);
        assert_eq!(refocus_step(false, true, false, REFOCUS_TRIES), Refocus::Close);
        assert_eq!(refocus_step(false, false, true, REFOCUS_TRIES), Refocus::Close);
        assert_eq!(refocus_step(false, false, false, REFOCUS_TRIES), Refocus::Close);
    }
}
}

pub use touch_kb::*;
