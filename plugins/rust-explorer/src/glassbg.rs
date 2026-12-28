//! winrust-rt: WinRust's own blur behind the file window (common glass.rs; Hamed after ui kit 11: "the winrust own blur
//! is much better ... from whole ui, includes all things"). One bitmap of the blurred wallpaper under the window's client
//! area, made again when the window moves or changes size or the glass changes. Every part copies its piece of it: the
//! tabs and toolbar, the folders pane, the column header, the status line, the list (it lets its parent paint its
//! background: LVS_EX_TRANSPARENTBKGND, then the parent's WM_ERASEBKGND) and our scrollbars beside it. So the blur runs on
//! behind them all without seams, and a scroll copies pixels instead of stretching the wallpaper again.
// Written for WinRust RT (MIT OR Apache-2.0).
use std::cell::{Cell, RefCell};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{
        Controls::{CLR_NONE, LVM_SETBKCOLOR, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETTEXTBKCOLOR, LVS_EX_TRANSPARENTBKGND},
        WindowsAndMessaging::*,
    },
};
use winrust_common::style::{pal, style};

thread_local! {
    static OWN: Cell<bool> = const { Cell::new(false) };
    /// Windows' blur or clear glass (glass::Look::Glass): the window is drawn per pixel in bands (`bands`)
    static GLASS: Cell<bool> = const { Cell::new(false) };
    static MAIN: Cell<isize> = const { Cell::new(0) };
    /// (memory DC holding the bitmap, the bitmap, width, height, the client area's screen origin, the live blur's capture
    /// generation it was made from: glass::live_gen, 0 under the other kinds)
    static CACHE: RefCell<Option<(isize, isize, i32, i32, POINT, u32)>> = const { RefCell::new(None) };
}

/// The window paints WinRust's own blur.
pub fn own() -> bool {
    OWN.get()
}

/// The window shows Windows' glass, drawn per pixel in its bands (Hamed after ui kit 13: "with windows blur can their
/// text and icons stay solid"): the chrome, the folders pane and the status line are glass, the list stays solid.
pub fn glass() -> bool {
    GLASS.get()
}

/// Puts the chosen glass on the file window (again): when it is made, on the style message, on a settings change.
/// The recycle bin window passes itself too (one file window per thread).
pub unsafe fn reglass(main: HWND) {
    unsafe {
        MAIN.set(main as isize);
        // Windows' own blur stays on the chrome/sidebar; list_mode isolates the native list as an opaque child.
        let look = winrust_common::glass::window_look(main, pal().bg, false);
        OWN.set(look == winrust_common::glass::Look::Own);
        GLASS.set(look == winrust_common::glass::Look::Glass);
        forget();
        winrust_common::backdrop::live_capture(main); // WinRust's live blur: what is behind it now
    }
}

/// WinRust's live blur: a new capture of what is behind the window, then all of it painted again (it showed, a move or a
/// resize ended). No-op under the other kinds.
pub unsafe fn live_capture(main: HWND) {
    unsafe {
        if winrust_common::backdrop::live_capture(main) {
            repaint(main);
        }
    }
}

/// Under Windows' glass: tells DWM which edge bands of `main` are glass, [left, top, right, bottom] (glass::bands; the
/// rect between them, where the list and the edit boxes are, stays solid). No-op otherwise. Cheap: call on every layout.
pub unsafe fn set_bands(main: HWND, m: [i32; 4]) {
    if GLASS.get() {
        unsafe { winrust_common::glass::bands(main, m) };
    }
}

/// Under Windows' glass, for a part of the window that lies in a glass band (`in_band`): a canvas to paint it into
/// (fill the background, `snapshot`, paint the rest, then `finish`). None: paint as before.
pub unsafe fn canvas(wdc: HDC, w: i32, h: i32, in_band: bool) -> Option<winrust_common::glass::Canvas> {
    if GLASS.get() && in_band { unsafe { winrust_common::glass::Canvas::new(wdc, w, h) } } else { None }
}

/// Ends a canvas from `canvas`: what still shows the background is glass, the rest solid; into `wdc` at (x, y).
pub unsafe fn finish(wdc: HDC, c: &mut winrust_common::glass::Canvas, x: i32, y: i32) {
    unsafe {
        c.matte(winrust_common::glass::window_glass_alpha());
        let mut old = POINT { x: 0, y: 0 };
        OffsetViewportOrgEx(wdc, x, y, &mut old);
        winrust_common::glass::present(wdc, c, 255);
        SetViewportOrgEx(wdc, old.x, old.y, std::ptr::null_mut());
    }
}

/// The window moved or changed size (or the glass changed): the next paint makes the bitmap again.
pub fn forget() {
    CACHE.with_borrow_mut(|c| {
        if let Some((dc, bmp, ..)) = c.take() {
            unsafe {
                DeleteDC(dc as HDC);
                DeleteObject(bmp as HGDIOBJ);
            }
        }
    });
}

/// Copies the blur under `part` (in the file window's client coordinates) into `dc` at (x, y). False: no own glass here,
/// or no picture wallpaper: the caller paints its colour.
pub unsafe fn paint(dc: HDC, part: RECT, x: i32, y: i32) -> bool {
    unsafe {
        if !OWN.get() {
            return false;
        }
        let main = MAIN.get() as HWND;
        if main.is_null() {
            return false;
        }
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(main, &mut cr);
        let mut o = POINT { x: 0, y: 0 };
        ClientToScreen(main, &mut o);
        // WinRust's live blur captures the screen: while the window is dragged or sized the bitmap it has stays (a capture
        // per step would stutter on the Tegra); WM_EXITSIZEMOVE paints it again (main.rs)
        let live = winrust_common::glass::effective() == winrust_common::glass::Glass::Live;
        let keep_old = live && winrust_common::backdrop::in_move_size();
        let generation = if live { winrust_common::glass::live_gen() } else { 0 }; // a new capture (live_capture): made again
        CACHE.with_borrow_mut(|c| {
            let fresh = c.as_ref().is_some_and(|(_, _, w, h, at, g)| keep_old || (*w == cr.right && *h == cr.bottom && at.x == o.x && at.y == o.y && *g == generation));
            if !fresh {
                if let Some((odc, obmp, ..)) = c.take() {
                    DeleteDC(odc as HDC);
                    DeleteObject(obmp as HGDIOBJ);
                }
                if cr.right <= 0 || cr.bottom <= 0 {
                    return false;
                }
                let wdc = GetDC(main);
                let mdc = CreateCompatibleDC(wdc);
                let bmp = CreateCompatibleBitmap(wdc, cr.right, cr.bottom);
                ReleaseDC(main, wdc);
                SelectObject(mdc, bmp as HGDIOBJ);
                let screen = RECT { left: o.x, top: o.y, right: o.x + cr.right, bottom: o.y + cr.bottom };
                if !winrust_common::glass::paint_own(mdc, screen, pal().bg, style().light()) {
                    DeleteDC(mdc);
                    DeleteObject(bmp as HGDIOBJ);
                    return false;
                }
                *c = Some((mdc as isize, bmp as isize, cr.right, cr.bottom, o, generation));
            }
            let Some((mdc, ..)) = c.as_ref() else { return false };
            BitBlt(dc, x, y, part.right - part.left, part.bottom - part.top, *mdc as HDC, part.left, part.top, SRCCOPY);
            true
        })
    }
}

/// Where `child` lies in the file window's client area.
pub unsafe fn rect_of(child: HWND) -> RECT {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(child, &mut r);
        let main = MAIN.get() as HWND;
        let mut p = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
        ScreenToClient(main, &mut p[0]);
        ScreenToClient(main, &mut p[1]);
        RECT { left: p[0].x, top: p[0].y, right: p[1].x, bottom: p[1].y }
    }
}

/// A list shows WinRust's own blur through its parent. Under Windows' per-pixel blur the native control is instead an
/// opaque layered child: its normal solid GDI background stays readable while the chrome/sidebar retain Windows blur.
pub unsafe fn list_mode(list: HWND) {
    unsafe {
        let prop: Vec<u16> = "WinRustSolidList".encode_utf16().chain([0]).collect();
        let ex_style = GetWindowLongW(list, GWL_EXSTYLE) as u32;
        if GLASS.get() {
            SetWindowLongW(list, GWL_EXSTYLE, (ex_style | WS_EX_LAYERED) as i32);
            SetPropW(list, prop.as_ptr(), 1usize as _);
            SetLayeredWindowAttributes(list, 0, 255, LWA_ALPHA);
            // Force immediate NC frame / dark scrollbar paint so the scrollbar never flashes white until first click.
            SetWindowPos(list, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            RedrawWindow(list, std::ptr::null(), std::ptr::null_mut(), RDW_FRAME | RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
        } else if !GetPropW(list, prop.as_ptr()).is_null() {
            SetWindowLongW(list, GWL_EXSTYLE, (ex_style & !WS_EX_LAYERED) as i32);
            RemovePropW(list, prop.as_ptr());
            SetWindowPos(list, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
        let ex = LVS_EX_TRANSPARENTBKGND as usize;
        if OWN.get() {
            SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex, ex as isize);
            for m in [LVM_SETBKCOLOR, LVM_SETTEXTBKCOLOR] {
                SendMessageW(list, m, 0, CLR_NONE as isize);
            }
        } else {
            SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex, 0);
        }
        InvalidateRect(list, std::ptr::null(), 1);
    }
}

/// The whole window and every child painted again (moved: each part now shows another piece of the wallpaper).
pub unsafe fn repaint(main: HWND) {
    unsafe {
        forget();
        RedrawWindow(main, std::ptr::null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
    }
}
