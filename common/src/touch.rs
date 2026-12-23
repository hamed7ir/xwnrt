//! Touch-only taskbar options and the shared touch-keyboard policy.
//!
//! A text field asks for the keyboard automatically only in slate mode (no convertible keyboard attached). The separate
//! all-fields setting overrides that hardware gate for field activation; the taskbar keyboard button remains a manual
//! toggle. Automatic activation is show-only: it never toggles a visible keyboard away.
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use windows_sys::{
    Win32::{
        System::Com::{CLSCTX_INPROC_HANDLER, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{FindWindowW, GWL_STYLE, GetDesktopWindow, GetSystemMetrics, GetWindowLongW, HWND_BROADCAST, PostMessageW, SM_CONVERTIBLESLATEMODE, WS_DISABLED, WS_VISIBLE},
    },
    core::GUID,
};

static BACK: AtomicU8 = AtomicU8::new(0); // 0 unread, 1 on, 2 off
static BACK_AT: AtomicU64 = AtomicU64::new(0);
static ALL_FIELDS: AtomicU8 = AtomicU8::new(0);
static ALL_FIELDS_AT: AtomicU64 = AtomicU64::new(0);
static FIELD_BUSY: AtomicBool = AtomicBool::new(false);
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
    match tip.filter(|p| p.is_file()) {
        Some(exe) => std::process::Command::new(exe).spawn().is_ok(),
        None => std::process::Command::new("osk.exe").spawn().is_ok(),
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
