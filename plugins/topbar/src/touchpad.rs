//! winrust-rt: an on-screen touchpad for touch tablets (Hamed, 12-06: "in taskbar we need touch keyboard icon, and touch
//! pad"), like Windows 10's virtual touchpad but drawn by WinRust and on every Windows 8 and later:
//! - a finger moved on the pad moves the pointer; a quick tap clicks;
//! - two fingers: a tap is a right click, moving them scrolls;
//! - the two buttons below press and hold, so a finger on the left button and another on the pad drags;
//! - the strip on top moves the touchpad, its x closes it.
//! It never takes the focus (WS_EX_NOACTIVATE): the app under the pointer keeps the keyboard. Touch arrives as
//! WM_POINTER messages, handled here, so Windows makes no mouse clicks of its own out of them.
use super::*;
use std::cell::RefCell;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};

const CLASS: &str = "topbar_touchpad";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    Title,
    Close,
    Pad,
    Left,
    Right,
}

struct Contact {
    id: u32,
    start: (i32, i32),
    last: (i32, i32),
    t0: u32,
    zone: Zone,
    moved: bool,
}

#[derive(Default)]
struct Pad {
    hwnd: isize,
    contacts: Vec<Contact>,
    two: bool,     // two fingers were on the pad at once since the first one touched
    two_t0: u32,   // when the second finger came
    two_moved: bool,
    left: bool,    // left button held
    right: bool,   // right button held
}

thread_local! {
    static PAD: RefCell<Pad> = RefCell::new(Pad::default());
}

/// Opens the touchpad above the bar, or closes it.
pub(crate) unsafe fn toggle() {
    let h = PAD.with_borrow(|p| p.hwnd) as HWND;
    if !h.is_null() && IsWindow(h) != 0 {
        let shown = IsWindowVisible(h) != 0;
        ShowWindow(h, if shown { SW_HIDE } else { SW_SHOWNOACTIVATE });
        return;
    }
    let class = wide(CLASS);
    let wc = WNDCLASSW { style: 0, lpfnWndProc: Some(proc_), cbClsExtra: 0, cbWndExtra: 0, hInstance: GetModuleHandleW(null()), hIcon: null_mut(), hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: null_mut(), lpszMenuName: null(), lpszClassName: class.as_ptr() };
    RegisterClassW(&wc);
    let (w, hgt) = (sc(360), sc(250));
    let mut work: RECT = zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut core::ffi::c_void, 0);
    let (x, y) = (work.right - w - sc(16), work.bottom - hgt - sc(16));
    let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED, class.as_ptr(), wide("Touchpad").as_ptr(), WS_POPUP, x, y, w, hgt, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    if h.is_null() {
        return;
    }
    SetLayeredWindowAttributes(h, 0, 240, LWA_ALPHA);
    SetWindowRgn(h, CreateRoundRectRgn(0, 0, w + 1, hgt + 1, sc(16), sc(16)), 1);
    PAD.with_borrow_mut(|p| p.hwnd = h as isize);
    ShowWindow(h, SW_SHOWNOACTIVATE);
}

/// The zones in client coordinates.
fn zones(w: i32, h: i32) -> [(Zone, RECT); 5] {
    let title = sc(34);
    let bh = sc(52);
    [
        (Zone::Close, RECT { left: w - sc(40), top: 0, right: w, bottom: title }),
        (Zone::Title, RECT { left: 0, top: 0, right: w - sc(40), bottom: title }),
        (Zone::Left, RECT { left: sc(10), top: h - bh - sc(10), right: w / 2 - sc(4), bottom: h - sc(10) }),
        (Zone::Right, RECT { left: w / 2 + sc(4), top: h - bh - sc(10), right: w - sc(10), bottom: h - sc(10) }),
        (Zone::Pad, RECT { left: sc(10), top: title, right: w - sc(10), bottom: h - bh - sc(18) }),
    ]
}

unsafe fn zone_at(h: HWND, sx: i32, sy: i32) -> Option<Zone> {
    let mut p = POINT { x: sx, y: sy };
    ScreenToClient(h, &mut p);
    let mut cr: RECT = zeroed();
    GetClientRect(h, &mut cr);
    zones(cr.right, cr.bottom).into_iter().find(|(_, r)| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom).map(|(z, _)| z)
}

fn mouse(flags: u32, dx: i32, dy: i32, data: i32) {
    let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(h, &mut cr);
    let dc = CreateCompatibleDC(wdc);
    let bmp = CreateCompatibleBitmap(wdc, cr.right, cr.bottom);
    let old = SelectObject(dc, bmp);
    let card = card();
    let b = CreateSolidBrush(card);
    FillRect(dc, &cr, b);
    DeleteObject(b);
    let (left, right) = PAD.with_borrow(|p| (p.left, p.right));
    let f = CreateFontW(-sc(14), 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
    let g = CreateFontW(-sc(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe MDL2 Assets").as_ptr());
    SetBkMode(dc, TRANSPARENT as i32);
    for (z, r) in zones(cr.right, cr.bottom) {
        match z {
            Zone::Title => {
                SelectObject(dc, f);
                text(dc, t!("Сенсорная панель", "Touchpad", ja: "タッチパッド", pt: "Touchpad", zh: "触摸板"), RECT { left: r.left + sc(14), ..r }, pal().dim, DT_LEFT);
            }
            Zone::Close => {
                SelectObject(dc, g);
                text(dc, "\u{E711}", r, pal().dim, DT_CENTER);
            }
            Zone::Pad => fill(dc, r, mix(card, pal().text, 0.07), sc(12)),
            Zone::Left | Zone::Right => {
                let held = if z == Zone::Left { left } else { right };
                fill(dc, r, if held { mix(card, pal().accent, 0.45) } else { mix(card, pal().text, 0.11) }, sc(10));
            }
        }
    }
    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteObject(f);
    DeleteObject(g);
    DeleteDC(dc);
    EndPaint(h, &ps);
}

fn pt_of(l: LPARAM) -> (i32, i32) {
    ((l & 0xFFFF) as i16 as i32, ((l >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_POINTERDOWN => {
            let id = (w & 0xFFFF) as u32;
            let (x, y) = pt_of(l);
            let Some(z) = zone_at(h, x, y) else { return 0 };
            let now = windows_sys::Win32::System::SystemInformation::GetTickCount();
            let mut redraw = false;
            PAD.with_borrow_mut(|p| {
                p.contacts.push(Contact { id, start: (x, y), last: (x, y), t0: now, zone: z, moved: false });
                match z {
                    Zone::Left if !p.left => {
                        p.left = true;
                        mouse(MOUSEEVENTF_LEFTDOWN, 0, 0, 0);
                        redraw = true;
                    }
                    Zone::Right if !p.right => {
                        p.right = true;
                        mouse(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0);
                        redraw = true;
                    }
                    Zone::Pad if p.contacts.iter().filter(|c| c.zone == Zone::Pad).count() == 2 => {
                        p.two = true;
                        p.two_t0 = now;
                        p.two_moved = false;
                    }
                    _ => {}
                }
            });
            if redraw {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_POINTERUPDATE => {
            let id = (w & 0xFFFF) as u32;
            let (x, y) = pt_of(l);
            let mut move_win = None;
            PAD.with_borrow_mut(|p| {
                let pads = p.contacts.iter().filter(|c| c.zone == Zone::Pad).count();
                let first_pad = p.contacts.iter().find(|c| c.zone == Zone::Pad).map(|c| c.id);
                let Some(c) = p.contacts.iter_mut().find(|c| c.id == id) else { return };
                let (dx, dy) = (x - c.last.0, y - c.last.1);
                c.last = (x, y);
                if (x - c.start.0).abs() > sc(6) || (y - c.start.1).abs() > sc(6) {
                    c.moved = true;
                }
                match c.zone {
                    Zone::Title => move_win = Some((dx, dy)),
                    Zone::Pad if pads == 1 => {
                        // pointer speed: a little faster for quick moves
                        let gain = if dx.abs() + dy.abs() > sc(14) { 2.6 } else { 1.7 };
                        mouse(MOUSEEVENTF_MOVE, (dx as f32 * gain) as i32, (dy as f32 * gain) as i32, 0);
                    }
                    Zone::Pad if pads >= 2 && first_pad == Some(id) => {
                        // two fingers: scroll with the first one, content follows the fingers like a touchpad
                        if c.moved {
                            p.two_moved = true;
                        }
                        if dy != 0 {
                            mouse(MOUSEEVENTF_WHEEL, 0, 0, dy * 4);
                        }
                    }
                    _ => {}
                }
            });
            if let Some((dx, dy)) = move_win {
                let mut r: RECT = zeroed();
                GetWindowRect(h, &mut r);
                SetWindowPos(h, null_mut(), r.left + dx, r.top + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            0
        }
        WM_POINTERUP => {
            let id = (w & 0xFFFF) as u32;
            let now = windows_sys::Win32::System::SystemInformation::GetTickCount();
            let mut close = false;
            let mut redraw = false;
            PAD.with_borrow_mut(|p| {
                let Some(i) = p.contacts.iter().position(|c| c.id == id) else { return };
                let c = p.contacts.remove(i);
                let pads_left = p.contacts.iter().filter(|c| c.zone == Zone::Pad).count();
                match c.zone {
                    Zone::Close if !c.moved => close = true,
                    Zone::Left if p.left && !p.contacts.iter().any(|o| o.zone == Zone::Left) => {
                        p.left = false;
                        mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                        redraw = true;
                    }
                    Zone::Right if p.right && !p.contacts.iter().any(|o| o.zone == Zone::Right) => {
                        p.right = false;
                        mouse(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                        redraw = true;
                    }
                    Zone::Pad if p.two => {
                        // the last of two fingers lifted soon, neither moved: a right click
                        if pads_left == 0 {
                            if !p.two_moved && !c.moved && now.wrapping_sub(p.two_t0) < 350 {
                                mouse(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0);
                                mouse(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                            }
                            p.two = false;
                        }
                    }
                    Zone::Pad if !c.moved && now.wrapping_sub(c.t0) < 250 => {
                        mouse(MOUSEEVENTF_LEFTDOWN, 0, 0, 0);
                        mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                    }
                    _ => {}
                }
            });
            if close {
                ShowWindow(h, SW_HIDE);
            }
            if redraw {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        // a mouse on the touchpad: only the x and the moving strip do something
        WM_LBUTTONUP => {
            let (x, y) = pt_of(l);
            let mut p = POINT { x, y };
            ClientToScreen(h, &mut p);
            if zone_at(h, p.x, p.y) == Some(Zone::Close) {
                ShowWindow(h, SW_HIDE);
            }
            0
        }
        WM_DESTROY => {
            PAD.with_borrow_mut(|p| p.hwnd = 0);
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}
