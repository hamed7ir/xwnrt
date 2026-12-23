use super::{Tracker, START};
use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{BLACK_BRUSH, GetStockObject},
    System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
    UI::{
        Input::{GetCurrentInputMessageSource, IMDT_MOUSE, IMDT_PEN, INPUT_MESSAGE_SOURCE, Pointer::*},
        WindowsAndMessaging::*,
    },
};

pub(in crate::charms) const TIMER: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bounds {
    width: i32,
    top: i32,
    bottom: i32,
}

thread_local! {
    static WINDOWS: Cell<[HWND; 2]> = const { Cell::new([null_mut(); 2]) };
    static LAYOUT: Cell<Option<Bounds>> = const { Cell::new(None) };
    static TRACKER: RefCell<Tracker> = RefCell::new(Tracker::default());
}

fn policy_enabled() -> bool {
    let key = crate::charms::draw::wide(r"SOFTWARE\Policies\Microsoft\Windows\EdgeUI");
    let name = crate::charms::draw::wide("AllowEdgeSwipe");
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD,
            null_mut(), (&mut value as *mut u32).cast(), &mut size)
    };
    result == 0 && value == 0
}

pub(in crate::charms) fn active() -> bool {
    !WINDOWS.get()[0].is_null()
}

pub(in crate::charms) unsafe fn start(instance: HINSTANCE, message: HWND) {
    if winrust_common::glass::build() != 15035 || !policy_enabled() || message.is_null() {
        return;
    }
    let class = crate::charms::draw::wide("winrust_edge_touch");
    if RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hbrBackground: GetStockObject(BLACK_BRUSH) as _,
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    }) == 0 {
        winrust_common::trace::log("switcher", "edge touch capture: window class registration failed");
        return;
    }

    let mut windows = [null_mut(); 2];
    let initialized = windows.iter_mut().all(|window| {
        *window = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TOPMOST,
            class.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), instance, null());
        !window.is_null() && SetLayeredWindowAttributes(*window, 0, 1, LWA_ALPHA) != 0
    });
    if initialized && SetTimer(message, TIMER, 250, None) != 0 {
        WINDOWS.set(windows);
        refresh();
        winrust_common::trace::log("switcher", &format!("edge touch capture: ready; visible={}", LAYOUT.get().is_some()));
    } else {
        for window in windows.into_iter().filter(|window| !window.is_null()) {
            DestroyWindow(window);
        }
        winrust_common::trace::log("switcher", "edge touch capture: window setup failed; using raw input");
    }
}

pub(in crate::charms) unsafe fn stop(message: HWND) {
    if !active() { return; }
    KillTimer(message, TIMER);
    LAYOUT.set(None);
    TRACKER.with_borrow_mut(|tracker| tracker.c = None);
    for window in WINDOWS.replace([null_mut(); 2]) {
        DestroyWindow(window);
    }
}

pub(in crate::charms) unsafe fn refresh() {
    if !active() { return; }
    let config = crate::charms::config();
    let width = GetSystemMetrics(SM_CXSCREEN);
    let height = GetSystemMetrics(SM_CYSCREEN);
    let mut area = RECT { left: 0, top: 0, right: width, bottom: height };
    SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
    let top = area.top.clamp(0, height.max(0));
    let bottom = area.bottom.clamp(top, height.max(top));
    let bounds = (config.on && config.edges && crate::charms::open_pane().is_none()
        && width >= 100 && bottom > top).then_some(Bounds { width, top, bottom });
    if LAYOUT.get() == bounds { return; }

    TRACKER.with_borrow_mut(|tracker| tracker.c = None);
    let windows = WINDOWS.get();
    if let Some(bounds) = bounds {
        let strip = (width / 80).clamp(2, 16).min((width as f32 * START) as i32);
        let placed = windows.into_iter().zip([0, width - strip]).all(|(window, x)| {
            SetWindowPos(window, HWND_TOPMOST, x, top, strip, bottom - top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW) != 0
        });
        if placed {
            LAYOUT.set(Some(bounds));
            return;
        }
        winrust_common::trace::log("switcher", "edge touch capture: positioning failed");
    }
    LAYOUT.set(None);
    for window in windows {
        ShowWindow(window, SW_HIDE);
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let id = (wp & 0xffff) as u32;
    match message {
        WM_NCHITTEST => {
            let mut input = INPUT_MESSAGE_SOURCE::default();
            if GetCurrentInputMessageSource(&mut input) != 0 && matches!(input.deviceType, IMDT_MOUSE | IMDT_PEN) {
                return HTTRANSPARENT as LRESULT;
            }
            HTCLIENT as LRESULT
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_POINTERACTIVATE => PA_NOACTIVATE as LRESULT,
        WM_POINTERCAPTURECHANGED => {
            cancel(id);
            0
        }
        WM_CANCELMODE => {
            TRACKER.with_borrow_mut(|tracker| tracker.c = None);
            0
        }
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
            let mut pointer = POINTER_INFO::default();
            if GetPointerInfo(id, &mut pointer) == 0 {
                cancel(id);
                return 0;
            }
            if pointer.pointerType != PT_TOUCH {
                return DefWindowProcW(window, message, wp, lp);
            }
            if pointer.pointerFlags & POINTER_FLAG_CANCELED != 0 {
                cancel(id);
                return 0;
            }
            let Some(bounds) = LAYOUT.get() else { return 0 };
            let x = pointer.ptPixelLocation.x as f32 / (bounds.width - 1) as f32;
            let now = crate::charms::now_ms();
            let gesture = TRACKER.with_borrow_mut(|tracker| {
                if message != WM_POINTERDOWN && !tracker.c.as_ref().is_some_and(|contact| contact.id == id) {
                    return None;
                }
                if message == WM_POINTERDOWN {
                    winrust_common::trace::log("switcher", &format!("edge touch capture: down x={x:.3}"));
                }
                tracker.feed(id, true, x, now);
                if message == WM_POINTERUP { tracker.feed(id, false, x, now) } else { None }
            });
            if let Some(gesture) = gesture {
                winrust_common::trace::log("switcher", &format!("edge touch capture: {gesture:?}"));
                crate::charms::act(gesture);
            }
            0
        }
        _ => DefWindowProcW(window, message, wp, lp),
    }
}

fn cancel(id: u32) {
    TRACKER.with_borrow_mut(|tracker| {
        if tracker.c.as_ref().is_some_and(|contact| contact.id == id) {
            tracker.c = None;
        }
    });
}
