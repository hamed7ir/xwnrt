#![allow(unsafe_op_in_unsafe_fn)]
use crate::style::{mix, pal};
use std::collections::HashMap;
use std::cell::RefCell;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass}, WindowsAndMessaging::*},
};
use std::cell::Cell;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED, DwmSetWindowAttribute};

const ID: usize = 0x4352464d;
type Frames = HashMap<isize, (i32, Cell<Option<Button>>, Cell<Option<Button>>)>;
thread_local! { static FRAMES: RefCell<Frames> = RefCell::new(HashMap::new()); }

fn state<T>(hwnd: HWND, f: impl FnOnce(&Cell<Option<Button>>, &Cell<Option<Button>>) -> T) -> T {
    FRAMES.with_borrow(|frames| {
        let (_, hover, down) = &frames[&(hwnd as isize)];
        f(hover, down)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button { Minimize, Maximize, Close }

fn scale(hwnd: HWND, px: i32) -> i32 {
    FRAMES.with_borrow(|frames| frames.get(&(hwnd as isize)).map_or(0, |(dpi, _, _)| (px * dpi + 48) / 96))
}
pub fn height(hwnd: HWND) -> i32 { scale(hwnd, 44) }

pub unsafe fn popup_rect(owner: HWND, width: i32, height: i32) -> RECT {
    let root = if owner.is_null() { owner } else { GetAncestor(owner, GA_ROOT) };
    let mut bounds = RECT::default();
    let visible = !root.is_null() && IsWindowVisible(root) != 0 && IsIconic(root) == 0
        && GetWindowRect(root, &mut bounds) != 0;
    let mut pointer = POINT::default();
    GetCursorPos(&mut pointer);
    let monitor = if visible { MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL) } else { null_mut() };
    let on_screen = !monitor.is_null();
    let monitor = if on_screen { monitor } else { MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    let area = if GetMonitorInfoW(monitor, &mut info) != 0 { info.rcWork } else {
        RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
    };
    if !on_screen { bounds = area; }
    place(bounds, area, width, height)
}

fn place(bounds: RECT, area: RECT, width: i32, height: i32) -> RECT {
    let width = width.clamp(1, (area.right - area.left).max(1));
    let height = height.clamp(1, (area.bottom - area.top).max(1));
    let left = (bounds.left + (bounds.right - bounds.left - width) / 2).clamp(area.left, (area.right - width).max(area.left));
    let top = (bounds.top + (bounds.bottom - bounds.top - height) / 2).clamp(area.top, (area.bottom - height).max(area.top));
    RECT { left, top, right: left + width, bottom: top + height }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_stays_inside_a_negative_origin_work_area() {
        let area = RECT { left: -1920, top: 24, right: 0, bottom: 1040 };
        let owner = RECT { left: -2060, top: -250, right: -1890, bottom: 200 };
        let rect = place(owner, area, 600, 321);
        assert_eq!((rect.left, rect.top), (-1920, 24));
        let rect = place(area, area, 2800, 1300);
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (-1920, 24, 0, 1040));
    }
}

pub unsafe fn init(hwnd: HWND, dpi: i32) {
    if hwnd.is_null() || height(hwnd) != 0 { return; }
    FRAMES.with_borrow_mut(|frames| frames.insert(hwnd as isize, (dpi.max(1), Cell::new(None), Cell::new(None))));
    if SetWindowSubclass(hwnd, Some(subclass), ID, 0) == 0 {
        FRAMES.with_borrow_mut(|frames| frames.remove(&(hwnd as isize)));
        return;
    }
    let policy = DWMNCRP_DISABLED;
    let nc_result = DwmSetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY as u32, (&policy as *const i32).cast(), size_of::<i32>() as u32);
    crate::trace::log("settings", &format!("frame init hwnd=0x{:x} dpi={} nc_policy={policy} hr=0x{:08x}", hwnd as isize, scale(hwnd, 96), nc_result as u32));
    SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
}

unsafe fn body(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    rect.bottom = (rect.bottom - height(hwnd)).max(0);
    rect
}

unsafe fn buttons(hwnd: HWND, width: i32) -> impl Iterator<Item = (Button, RECT)> {
    let bw = scale(hwnd, 48);
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    [(Button::Close, WS_SYSMENU), (Button::Maximize, WS_MAXIMIZEBOX), (Button::Minimize, WS_MINIMIZEBOX)]
        .into_iter().filter(move |(_, flag)| style & flag != 0)
        .enumerate().map(move |(index, (button, _))| {
            let right = width - 1 - index as i32 * bw;
            (button, RECT { left: right - bw, top: 1, right, bottom: height(hwnd) })
        })
}

unsafe fn button_at(hwnd: HWND, width: i32, x: i32, y: i32) -> Option<Button> {
    buttons(hwnd, width).find(|(_, rect)| x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom)
        .map(|(button, _)| button)
}

fn pos(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

fn resize_at(point: POINT, width: i32, window_height: i32, edge_x: i32, edge_y: i32) -> Option<u32> {
    let (left, right) = (point.x < edge_x, point.x >= width - edge_x);
    let (top, bottom) = (point.y < edge_y, point.y >= window_height - edge_y);
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(HTTOPLEFT),
        (_, true, true, _) => Some(HTTOPRIGHT),
        (true, _, _, true) => Some(HTBOTTOMLEFT),
        (_, true, _, true) => Some(HTBOTTOMRIGHT),
        (true, ..) => Some(HTLEFT),
        (_, true, ..) => Some(HTRIGHT),
        (_, _, true, _) => Some(HTTOP),
        (.., true) => Some(HTBOTTOM),
        _ => None,
    }
}

unsafe fn invalidate_caption(hwnd: HWND) {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    rect.bottom = height(hwnd).min(rect.bottom);
    crate::trace::log("settings", &format!("frame invalidate-caption hwnd=0x{:x} rect={},{},{},{}", hwnd as isize, rect.left, rect.top, rect.right, rect.bottom));
    InvalidateRect(hwnd, &rect, 0);
}

unsafe fn message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        // winrust-rt: preserve the native maximized insets (the resize frame can extend past the work area).
        WM_NCCALCSIZE => {
            if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZE != 0 {
                let rect = lp as *mut RECT; // NCCALCSIZE_PARAMS starts with the proposed client RECT.
                let top = (*rect).top;
                DefSubclassProc(hwnd, msg, wp, lp);
                (*rect).top = top + GetSystemMetrics(SM_CYSIZEFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
            }
            Some(0)
        }
        WM_NCPAINT => Some(0),
        WM_NCACTIVATE => {
            invalidate_caption(hwnd);
            Some(1)
        }
        WM_NCHITTEST => {
            let (x, y) = pos(lp);
            let mut point = POINT { x, y };
            let mut rect = RECT::default();
            ScreenToClient(hwnd, &mut point);
            GetClientRect(hwnd, &mut rect);
            if IsZoomed(hwnd) == 0 && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME != 0 {
                let pad = GetSystemMetrics(SM_CXPADDEDBORDER);
                let edge_x = (GetSystemMetrics(SM_CXSIZEFRAME) + pad).max(1);
                let edge_y = (GetSystemMetrics(SM_CYSIZEFRAME) + pad).max(1);
                if let Some(hit) = resize_at(point, rect.right, rect.bottom, edge_x, edge_y) { return Some(hit as isize); }
            }
            if point.y < height(hwnd) && button_at(hwnd, rect.right, point.x, point.y).is_none() {
                Some(HTCAPTION as isize)
            } else {
                Some(HTCLIENT as isize)
            }
        }
        WM_GETMINMAXINFO if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME != 0 => {
            DefSubclassProc(hwnd, msg, wp, lp);
            let info = &mut *(lp as *mut MINMAXINFO);
            info.ptMinTrackSize.x = info.ptMinTrackSize.x.max(scale(hwnd, 500));
            info.ptMinTrackSize.y = info.ptMinTrackSize.y.max(scale(hwnd, 250));
            Some(0)
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = pos(lp);
            if y >= height(hwnd) && state(hwnd, |_, down| down.get()).is_none() && state(hwnd, |hover, _| hover.get()).is_none() { return None; }
            let button = button_at(hwnd, body(hwnd).right, x, y);
            match msg {
                WM_MOUSEMOVE => {
                    if state(hwnd, |hover, _| hover.replace(button)) != button { invalidate_caption(hwnd); }
                    if button.is_some() {
                        let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        TrackMouseEvent(&mut track);
                    }
                    (y < height(hwnd) || state(hwnd, |_, down| down.get()).is_some()).then_some(0)
                }
                WM_LBUTTONDOWN if button.is_some() => {
                    state(hwnd, |_, down| down.set(button));
                    SetCapture(hwnd);
                    invalidate_caption(hwnd);
                    Some(0)
                }
                WM_LBUTTONUP if state(hwnd, |_, down| down.get()).is_some() => {
                    let down = state(hwnd, |_, down| down.take());
                    ReleaseCapture();
                    invalidate_caption(hwnd);
                    if down == button {
                        // act on the button directly: a posted WM_SYSCOMMAND depends on the
                        // window proc forwarding it (nwg does not), which left the buttons dead
                        match down.unwrap() {
                            Button::Minimize => {
                                ShowWindow(hwnd, SW_MINIMIZE);
                            }
                            Button::Maximize => {
                                ShowWindow(hwnd, if IsZoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
                            }
                            Button::Close => {
                                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                            }
                        }
                    }
                    Some(0)
                }
                _ => None,
            }
        }
        WM_NCMOUSEMOVE => {
            let was_visible = state(hwnd, |hover, _| hover.take()).is_some();
            if was_visible { invalidate_caption(hwnd); }
            Some(0)
        }
        0x02A3 | WM_CAPTURECHANGED | WM_CANCELMODE => {
            let was_visible = state(hwnd, |hover, _| hover.take()).is_some();
            let cancelled = matches!(msg, WM_CAPTURECHANGED | WM_CANCELMODE) && state(hwnd, |_, down| down.take()).is_some();
            if was_visible || cancelled { invalidate_caption(hwnd); }
            None
        }
        _ => None,
    }
}

unsafe extern "system" fn subclass(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let traced = matches!(msg, WM_PAINT | WM_NCPAINT | WM_NCACTIVATE | WM_PRINTCLIENT | WM_SETTINGCHANGE | WM_STYLECHANGED | WM_DWMCOMPOSITIONCHANGED | WM_MOUSEMOVE | WM_NCMOUSEMOVE | WM_SETTEXT);
    if traced {
        let mut clip = RECT::default();
        let clip_ok = GetUpdateRect(hwnd, &mut clip, 0);
        crate::trace::log("settings", &format!("frame> {} hwnd=0x{:x} wp=0x{wp:x} lp=0x{lp:x} update_ok={clip_ok} update={},{},{},{}", crate::trace::message_name(msg), hwnd as isize, clip.left, clip.top, clip.right, clip.bottom));
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(subclass), ID);
        FRAMES.with_borrow_mut(|frames| frames.remove(&(hwnd as isize)));
    }
    let result = message(hwnd, msg, wp, lp).unwrap_or_else(|| DefSubclassProc(hwnd, msg, wp, lp));
    if msg == WM_SETTEXT { InvalidateRect(hwnd, &RECT { left: 0, top: 0, right: i32::MAX, bottom: height(hwnd) }, 0); }
    if traced {
        crate::trace::log("settings", &format!("frame< {} result={result}", crate::trace::message_name(msg)));
    }
    result
}

unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, &rect, brush);
    DeleteObject(brush);
}

pub unsafe fn paint(hwnd: HWND, dc: HDC, width: i32, window_height: i32, font: isize) {
    if height(hwnd) == 0 { return; }
    let palette = pal();
    let face = mix(palette.bg, palette.text, 0.06);
    let ink = if GetActiveWindow() == hwnd { palette.text } else { mix(palette.text, face, 0.24) };
    fill(dc, RECT { left: 0, top: 0, right: width, bottom: height(hwnd) }, face);
    let border = CreateSolidBrush(palette.accent);
    FrameRect(dc, &RECT { left: 0, top: 0, right: width, bottom: window_height }, border);
    DeleteObject(border);

    let icon = GetClassLongPtrW(hwnd, GCLP_HICON);
    let mut title_left = scale(hwnd, 14);
    if icon != 0 {
        let size = scale(hwnd, 18);
        DrawIconEx(dc, title_left, (height(hwnd) - size) / 2, icon as HICON, size, size, 0, null_mut(), DI_NORMAL);
        title_left += size + scale(hwnd, 9);
    }
    let mut title = [0u16; 128];
    let len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
    let right = buttons(hwnd, width).last().map_or(width, |(_, rect)| rect.left) - scale(hwnd, 6);
    let saved = SaveDC(dc);
    SelectObject(dc, font as HFONT);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, ink);
    DrawTextW(dc, title.as_ptr(), len as i32, &mut RECT { left: title_left, top: 0, right, bottom: height(hwnd) },
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
    RestoreDC(dc, saved);
    for (button, rect) in buttons(hwnd, width) {
        let hot = state(hwnd, |hover, _| hover.get()) == Some(button);
        let pressed = state(hwnd, |_, down| down.get()) == Some(button);
        let danger = hot && button == Button::Close;
        if hot {
            fill(dc, rect, if danger { 0x001c2bc4 } else { mix(face, ink, if pressed { 0.22 } else { 0.12 }) });
        }
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let radius = scale(hwnd, 5).max(3);
        let pen = CreatePen(PS_SOLID, scale(hwnd, 1).max(1), if danger { 0x00ffffff } else { ink });
        let previous = SelectObject(dc, pen);
        let line = |x0, y0, x1, y1| {
            MoveToEx(dc, x0, y0, null_mut());
            LineTo(dc, x1, y1);
        };
        let square = |left, top, right, bottom| {
            line(left, top, right, top);
            line(right, top, right, bottom);
            line(right, bottom, left, bottom);
            line(left, bottom, left, top);
        };
        match button {
            Button::Minimize => line(x - radius, y, x + radius + 1, y),
            Button::Maximize if IsZoomed(hwnd) != 0 => {
                square(x - radius, y - radius + 2, x + radius - 2, y + radius);
                line(x - radius + 2, y - radius, x + radius, y - radius);
                line(x + radius, y - radius, x + radius, y + radius - 2);
            }
            Button::Maximize => square(x - radius, y - radius, x + radius, y + radius),
            Button::Close => {
                line(x - radius, y - radius, x + radius + 1, y + radius + 1);
                line(x + radius, y - radius, x - radius - 1, y + radius + 1);
            }
        }
        SelectObject(dc, previous);
        DeleteObject(pen);
    }
}
