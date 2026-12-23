#![allow(unsafe_op_in_unsafe_fn)]
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use crate::{client_frame, style::{pal, ui_face}};

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }

struct Prompt<'a> {
    message: &'a str,
    font: HFONT,
    selected: Option<usize>,
    own_glass: bool,
    per_pixel: bool,
}

pub fn ask(owner: HWND, title: &str, message: &str, topmost: bool) -> bool {
    let yes = crate::t!("Да", "Yes", ja: "はい", pt: "Sim", zh: "是");
    let no = crate::t!("Нет", "No", ja: "いいえ", pt: "Não", zh: "否");
    choose(owner, title, message, &[yes, no], false, 1, topmost, |_| {}) == Some(0)
}

const FIRST_BUTTON: usize = 101;

pub fn choose(owner: HWND, title: &str, message: &str, labels: &[&str], vertical: bool, initial: usize,
    topmost: bool, on_show: impl FnOnce(HWND)) -> Option<usize> {
    unsafe {
        let class = wide("WinRustConfirm");
        let instance = GetModuleHandleW(null());
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: instance, lpszClassName: class.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW), ..std::mem::zeroed() });
        });
        let screen = GetDC(null_mut());
        if screen.is_null() { return None; }
        let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32).max(96);
        let scale = |px| (px * dpi + 48) / 96;
        let font = CreateFontW(-scale(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
        let old = SelectObject(screen, font);
        let mut text_size = RECT { left: 0, top: 0, right: scale(420), bottom: 0 };
        DrawTextW(screen, wide(message).as_ptr(), -1, &mut text_size, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(screen, old);
        ReleaseDC(null_mut(), screen);
        let mut prompt = Prompt { message, font, selected: None, own_glass: false, per_pixel: false };
        let extra = if vertical { labels.len().saturating_sub(1) as i32 * 41 } else { 0 };
        let area = client_frame::popup_rect(owner, scale(460), text_size.bottom.max(scale(40)) + scale(128 + extra));
        let parent = if owner.is_null() { owner } else { GetAncestor(owner, GA_ROOT) };
        let window = CreateWindowExW(WS_EX_DLGMODALFRAME | if topmost { WS_EX_TOPMOST } else { 0 },
            class.as_ptr(), wide(title).as_ptr(), WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            area.left, area.top, area.right - area.left, area.bottom - area.top,
            parent, null_mut(), instance, null());
        if !window.is_null() {
            SetWindowLongPtrW(window, GWLP_USERDATA, &mut prompt as *mut Prompt<'_> as isize);
            client_frame::init(window, dpi);
            let look = crate::glass::window_look(window, pal().bg, false);
            prompt.own_glass = look == crate::glass::Look::Own;
            prompt.per_pixel = look == crate::glass::Look::Glass;
            crate::backdrop::live_capture(window);
            let mut client = RECT::default();
            GetClientRect(window, &mut client);
            let button = |index, label: &str| {
                let (left, top, width) = if vertical {
                    (scale(22), client.bottom - scale(51 + (labels.len() - 1 - index) as i32 * 41), client.right - scale(44))
                } else {
                    (client.right - scale(120 + (labels.len() - 1 - index) as i32 * 108), client.bottom - scale(51), scale(100))
                };
                CreateWindowExW(0, wide("BUTTON").as_ptr(), wide(label).as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                    left, top, width, scale(33), window, (FIRST_BUTTON + index) as _, instance, null())
            };
            let buttons: Vec<_> = labels.iter().enumerate().map(|(index, label)| button(index, label)).collect();
            if initial < buttons.len() && buttons.iter().all(|button| !button.is_null()) {
                let restore = !parent.is_null() && IsWindowEnabled(parent) != 0;
                if restore { EnableWindow(parent, 0); }
                ShowWindow(window, SW_SHOW);
                if topmost { SetForegroundWindow(window); }
                SetFocus(buttons[initial]);
                on_show(window);
                let mut msg = MSG::default();
                while IsWindow(window) != 0 {
                    let received = GetMessageW(&mut msg, null_mut(), 0, 0);
                    if received <= 0 {
                        if received == 0 { PostQuitMessage(msg.wParam as i32); }
                        break;
                    }
                    if (msg.hwnd == window || IsChild(window, msg.hwnd) != 0) && msg.message == WM_KEYDOWN {
                        if msg.wParam == VK_ESCAPE as usize { DestroyWindow(window); continue; }
                        if msg.wParam == VK_RETURN as usize {
                            let focus = GetFocus();
                            prompt.selected = buttons.iter().position(|&button| button == focus);
                            DestroyWindow(window);
                            continue;
                        }
                    }
                    if IsDialogMessageW(window, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                if restore && IsWindow(parent) != 0 {
                    EnableWindow(parent, 1);
                    if IsWindowVisible(parent) != 0 { SetActiveWindow(parent); }
                }
            }
            if IsWindow(window) != 0 { DestroyWindow(window); }
        }
        DeleteObject(font);
        prompt.selected
    }
}

unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, rect, brush);
    DeleteObject(brush);
}

unsafe fn paint(window: HWND, prompt: *mut Prompt<'_>, pdc: HDC) {
    let palette = pal();
    let client = {
        let mut rect = RECT::default();
        GetClientRect(window, &mut rect);
        rect
    };
    if (*prompt).per_pixel { crate::glass::bands(window, [-1; 4]); }
    let mut canvas = if (*prompt).per_pixel { crate::glass::Canvas::new(pdc, client.right, client.bottom) } else { None };
    let (dc, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(pdc), CreateCompatibleBitmap(pdc, client.right, client.bottom)),
    };
    let old = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp) };
    let blurred = (*prompt).own_glass && crate::backdrop::paint(window, dc, client, 0, 0, palette.bg, crate::style::style().light());
    if !blurred { fill(dc, &client, palette.bg); }
    client_frame::paint(window, dc, client.right, client.bottom, (*prompt).font as isize);
    if let Some(c) = canvas.as_mut() { c.snapshot(); }
    let caption = client_frame::height(window);
    let padding = caption / 2;
    let mut text_rect = RECT {
        left: client.left + padding,
        top: client.top + caption + padding,
        right: client.right - padding,
        bottom: client.bottom - caption - padding,
    };
    SelectObject(dc, (*prompt).font);
    SetTextColor(dc, palette.text);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, wide((*prompt).message).as_ptr(), -1, &mut text_rect, DT_WORDBREAK | DT_NOPREFIX);
    match canvas.as_mut() {
        Some(c) => {
            c.matte(crate::glass::window_glass_alpha());
            crate::glass::present(pdc, c, 255);
        }
        None => {
            BitBlt(pdc, 0, 0, client.right, client.bottom, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let prompt = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Prompt<'_>;
    if prompt.is_null() { return DefWindowProcW(window, msg, wp, lp); }
    match msg {
        WM_ERASEBKGND => 1,
        WM_CLOSE => { DestroyWindow(window); 0 }
        WM_COMMAND if wp >> 16 == BN_CLICKED as usize && wp as u16 as usize >= FIRST_BUTTON
            && lp != 0 && IsChild(window, lp as HWND) != 0 => {
            (*prompt).selected = Some(wp as u16 as usize - FIRST_BUTTON);
            DestroyWindow(window);
            0
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut ps);
            paint(window, prompt, dc);
            EndPaint(window, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint(window, prompt, wp as HDC);
            0
        }
        WM_MOVE => {
            if (*prompt).own_glass && crate::backdrop::repaint_on_move() { InvalidateRect(window, null(), 0); }
            0
        }
        WM_EXITSIZEMOVE => {
            if (*prompt).own_glass {
                crate::backdrop::live_capture(window);
                InvalidateRect(window, null(), 0);
            }
            0
        }
        WM_DESTROY => {
            crate::backdrop::forget(window);
            0
        }
        WM_DRAWITEM => {
            let draw = &*(lp as *const DRAWITEMSTRUCT);
            let palette = pal();
            let selected = draw.itemState & ODS_SELECTED != 0;
            let width = draw.rcItem.right - draw.rcItem.left;
            let height = draw.rcItem.bottom - draw.rcItem.top;
            let mut canvas = if (*prompt).per_pixel { crate::glass::Canvas::new(draw.hDC, width, height) } else { None };
            let (dc, rect) = canvas.as_ref().map_or((draw.hDC, draw.rcItem), |canvas| {
                (canvas.dc, RECT { left: 0, top: 0, right: width, bottom: height })
            });
            fill(dc, &rect, if selected { palette.active } else { palette.hover });
            let saved = SaveDC(dc);
            SelectObject(dc, (*prompt).font);
            SetTextColor(dc, palette.text);
            SetBkMode(dc, TRANSPARENT as i32);
            let mut title = [0u16; 32];
            let len = GetWindowTextW(draw.hwndItem, title.as_mut_ptr(), title.len() as i32);
            DrawTextW(dc, title.as_ptr(), len, &mut rect.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            if draw.itemState & ODS_FOCUS != 0 {
                let mut focus = rect;
                InflateRect(&mut focus, -3, -3);
                DrawFocusRect(dc, &focus);
            }
            RestoreDC(dc, saved);
            if let Some(canvas) = canvas.as_mut() {
                canvas.matte(255);
                BitBlt(draw.hDC, draw.rcItem.left, draw.rcItem.top, width, height, canvas.dc, 0, 0, SRCCOPY);
            }
            1
        }
        _ => DefWindowProcW(window, msg, wp, lp),
    }
}
