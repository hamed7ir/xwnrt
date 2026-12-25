//! First-paint reveal helper: cloak a not-yet-visible top-level window with DWM, show and synchronously paint it (and all
//! child controls) while DWM cannot compose it, flush DWM, then uncloak so the first visible frame is fully painted.
//! Same sequence as rust-explorer's main window (15035 `explorer-first-paint`), shared by Task Manager, WinRust Disk,
//! Photo viewer and Recycle Bin so their first appearance never flashes a blank white frame.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmFlush, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow, UpdateWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

/// Pure rule: only cloak a non-null top-level window that is not already visible (never hide/cloak a window on screen).
pub fn should_cloak(is_null: bool, already_visible: bool) -> bool {
    !is_null && !already_visible
}

/// Safety-net RAII guard: even if a caller early-returns or unwinds without calling `reveal`, `Drop` always uncloaks so
/// the window can never be left permanently invisible to DWM.
pub struct CloakGuard {
    hwnd: HWND,
    cloaked: bool,
}

impl CloakGuard {
    /// Cloak `hwnd` via DWM (`DWMWA_CLOAK = 1`). Call BEFORE `ShowWindow` / `SetWindowPlacement` / `set_visible(true)`
    /// on a top-level window that has not been shown yet. If DWM rejects cloaking (returns a failing HRESULT), nothing
    /// is cloaked and `reveal` still runs the synchronous paint pass normally.
    pub unsafe fn before_show(hwnd: HWND) -> Self {
        let already_visible = if hwnd.is_null() { false } else { unsafe { IsWindowVisible(hwnd) != 0 } };
        if !should_cloak(hwnd.is_null(), already_visible) {
            return Self { hwnd, cloaked: false };
        }
        let val: i32 = 1;
        let hr = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, (&val as *const i32).cast(), std::mem::size_of::<i32>() as u32) };
        Self { hwnd, cloaked: hr >= 0 }
    }

    /// Synchronously paint the window and every child control (`RDW_ALLCHILDREN | RDW_UPDATENOW`) and `UpdateWindow`
    /// once more, then (when cloaked) `DwmFlush()` and `DWMWA_CLOAK = 0` so DWM's first composed frame is the finished paint.
    pub unsafe fn reveal(mut self) {
        unsafe { self.paint_and_uncloak() };
    }

    unsafe fn paint_and_uncloak(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            RedrawWindow(self.hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW);
            UpdateWindow(self.hwnd);
        }
        if self.cloaked {
            unsafe {
                let _ = DwmFlush();
                let val: i32 = 0;
                let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_CLOAK as u32, (&val as *const i32).cast(), std::mem::size_of::<i32>() as u32);
            }
            self.cloaked = false;
        }
    }
}

impl Drop for CloakGuard {
    fn drop(&mut self) {
        if self.cloaked && !self.hwnd.is_null() {
            unsafe {
                let val: i32 = 0;
                let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_CLOAK as u32, (&val as *const i32).cast(), std::mem::size_of::<i32>() as u32);
            }
            self.cloaked = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::should_cloak;

    #[test]
    fn only_unshown_non_null_windows_are_cloaked() {
        assert!(should_cloak(false, false));
        assert!(!should_cloak(true, false)); // null window handle
        assert!(!should_cloak(false, true)); // already on screen: never cloak it out from under the user
        assert!(!should_cloak(true, true));
    }
}
