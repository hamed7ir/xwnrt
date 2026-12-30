//! DPI calls introduced after Windows 8.1, resolved at run time so every program still loads on RT 8.1 and 15035.
use std::{ffi::c_void, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::FARPROC,
    Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX},
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
};

fn user32_proc(name: &std::ffi::CStr) -> FARPROC {
    unsafe { GetProcAddress(GetModuleHandleW(windows_sys::w!("user32.dll")), name.as_ptr().cast()) }
}

/// The system DPI, with the Windows 8.1 device-context route when GetDpiForSystem is unavailable.
pub fn system() -> i32 {
    type Get = unsafe extern "system" fn() -> u32;
    static GET: OnceLock<FARPROC> = OnceLock::new();
    if let Some(get) = GET.get_or_init(|| user32_proc(c"GetDpiForSystem")) {
        return unsafe { std::mem::transmute::<_, Get>(*get)() as i32 };
    }
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 96;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
        ReleaseDC(std::ptr::null_mut(), dc);
        if dpi > 0 { dpi as i32 } else { 96 }
    }
}

/// Restores the previous awareness only when the Windows 10 call was available.
pub struct ThreadAwareness {
    set: Option<unsafe extern "system" fn(*mut c_void) -> *mut c_void>,
    previous: *mut c_void,
}

/// Use physical pixels on every monitor where Windows supports per-monitor awareness.
pub fn physical_pixels() -> ThreadAwareness {
    type Set = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    static SET: OnceLock<FARPROC> = OnceLock::new();
    let set = SET.get_or_init(|| user32_proc(c"SetThreadDpiAwarenessContext"))
        .map(|proc| unsafe { std::mem::transmute::<_, Set>(proc) });
    let previous = match set {
        Some(set) => unsafe { set(-4isize as *mut c_void) },
        None => std::ptr::null_mut(),
    };
    ThreadAwareness { set, previous }
}

/// Makes the calling process per-monitor DPI aware (V2) dynamically, falling back to Per-Monitor V1
/// or `SetProcessDPIAware` on older Windows builds (such as 15035 or 8.1) without static imports.
pub fn per_monitor_aware_v2() -> bool {
    type SetCtx = unsafe extern "system" fn(*mut c_void) -> i32;
    type SetLegacy = unsafe extern "system" fn() -> i32;
    if let Some(p) = user32_proc(c"SetProcessDpiAwarenessContext") {
        let f: SetCtx = unsafe { std::mem::transmute(p) };
        if unsafe { f(-4isize as *mut c_void) } != 0 {
            return true;
        }
        if unsafe { f(-3isize as *mut c_void) } != 0 {
            return true;
        }
    }
    if let Some(p) = user32_proc(c"SetProcessDPIAware") {
        let f: SetLegacy = unsafe { std::mem::transmute(p) };
        return unsafe { f() } != 0;
    }
    false
}

/// Enables Per-Monitor V2 DPI awareness dynamically (alias kept for existing callers).
pub fn init_per_monitor_v2() {
    let _ = per_monitor_aware_v2();
}

impl Drop for ThreadAwareness {
    fn drop(&mut self) {
        if let Some(set) = self.set && !self.previous.is_null() {
            unsafe { set(self.previous) };
        }
    }
}
