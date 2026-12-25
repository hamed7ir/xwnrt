#![windows_subsystem = "windows"]
// photoview [picture]   Fast picture viewer (WIC decoder, GDI window). The other pictures of the folder are one key away.
// Left/Right, Space, Backspace, PgUp/PgDn: previous / next    Home/End: first / last    wheel: zoom    drag: pan
// double click, F: fit <-> 100%    1: 100%    R / Shift+R: turn right / left    Del: to the Recycle Bin    Esc: close
// shortcuts: files sorted by plain case-insensitive name (no "2 before 10" ordering), only the shown picture is decoded
// (no preloading of neighbours). Shown smaller than it is, the picture is scaled by WIC's high-quality filter, once per size.
mod decode;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, FOF_ALLOWUNDO, FO_DELETE, HDROP, SHFileOperationW, SHFILEOPSTRUCTW, ShellExecuteW},
        WindowsAndMessaging::*,
    },
};

pub const EXTS: [&str; 11] = ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "heic", "avif"];
const WM_IMG: u32 = WM_APP + 1; // lparam = Box<(u32, Result<Img, String>)>
const BG: [u8; 3] = [24, 22, 22]; // BGR of rgb(22, 22, 24), the shared graphite

static GEN: AtomicU32 = AtomicU32::new(0); // newest load; older decodes that finish late are dropped
static DECODING: AtomicBool = AtomicBool::new(false);
static NEXT: Mutex<Option<(u32, isize, PathBuf)>> = Mutex::new(None);

#[derive(Default)]
struct App {
    files: Vec<PathBuf>,
    idx: usize,
    img: Option<decode::Img>,
    note: String,
    zoom: Option<f64>, // None = fit
    off: (f64, f64),
    drag: Option<(i32, i32)>,
    font: isize,
    dpi: i32,
    own: bool,
    glass: bool,
    small: Option<(i32, i32, Vec<u8>)>, // the picture scaled down to the size it is shown at, kept until that changes
}
thread_local! { static APP: RefCell<App> = RefCell::new(App::default()) }

/// The window's colour as 0x00BBGGRR.
const fn bg_colour() -> u32 {
    BG[2] as u32 | (BG[1] as u32) << 8 | (BG[0] as u32) << 16
}

/// winrust-rt: the window's glass around the picture (glass::window_look): WinRust's own blur painted there, or Windows'
/// blur / clear glass behind a window drawn per pixel. Either way the picture and the text stay solid.
unsafe fn reglass(hwnd: HWND) {
    let look = unsafe { winrust_common::glass::window_look(hwnd, bg_colour(), false) }; // no real controls
    if look == winrust_common::glass::Look::Glass {
        unsafe { winrust_common::glass::bands(hwnd, [-1; 4]) }; // no controls: the whole client area is glass
    }
    APP.with_borrow_mut(|a| (a.own, a.glass) = (look == winrust_common::glass::Look::Own, look == winrust_common::glass::Look::Glass));
    unsafe { winrust_common::backdrop::live_capture(hwnd) }; // WinRust's live blur: what is behind it now
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn is_pic(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn open(hwnd: HWND, path: &Path) {
    let Some(dir) = path.parent() else { return };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_pic(p)).collect();
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let idx = files.iter().position(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str())).unwrap_or_else(|| {
        files.insert(0, path.to_path_buf());
        0
    });
    APP.with_borrow_mut(|a| (a.files, a.idx) = (files, idx));
    load(hwnd);
}

fn load(hwnd: HWND) {
    let Some(path) = APP.with_borrow_mut(|a| {
        (a.zoom, a.off) = (None, (0.0, 0.0));
        a.small = None;
        a.note = "...".into();
        a.files.get(a.idx).cloned()
    }) else {
        return;
    };
    let g = GEN.fetch_add(1, Relaxed) + 1;
    *NEXT.lock().unwrap() = Some((g, hwnd as isize, path));
    if !DECODING.swap(true, Relaxed) {
        std::thread::spawn(|| {
            decode::com_init();
            loop {
                let next = {
                    let mut q = NEXT.lock().unwrap();
                    if q.is_none() {
                        DECODING.store(false, Relaxed);
                        break;
                    }
                    q.take().unwrap()
                };
                let (g, h, path) = next;
                if g != GEN.load(Relaxed) {
                    continue; // a newer keypress already chose another picture: do not decode this one
                }
                let r = decode::decode(&path.to_string_lossy(), BG).map_err(|e| e.message());
                if g == GEN.load(Relaxed) {
                    unsafe { PostMessageW(h as HWND, WM_IMG, 0, Box::into_raw(Box::new((g, r))) as isize) };
                }
            }
        });
    }
    unsafe { InvalidateRect(hwnd, null(), 0) };
    title(hwnd);
}

fn go(hwnd: HWND, to: impl FnOnce(usize, usize) -> usize) {
    let moved = APP.with_borrow_mut(|a| {
        let n = to(a.idx, a.files.len());
        (!a.files.is_empty() && n != a.idx).then(|| a.idx = n).is_some()
    });
    if moved {
        load(hwnd);
    }
}

/// (scale, x, y) of the picture inside a client area of cw x ch.
fn view(a: &App, cw: f64, ch: f64) -> Option<(f64, f64, f64)> {
    let i = a.img.as_ref()?;
    let z = a.zoom.unwrap_or_else(|| (cw / i.w as f64).min(ch / i.h as f64).min(1.0));
    Some((z, (cw - i.w as f64 * z) / 2.0 + a.off.0, (ch - i.h as f64 * z) / 2.0 + a.off.1))
}

/// The drawable body below the shared caption. Image layout, hit testing and zoom all use this origin.
fn body_area(mut rc: RECT, caption: i32) -> RECT {
    rc.top = caption.clamp(0, rc.bottom - rc.top);
    rc
}

unsafe fn body(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rc) };
    body_area(rc, winrust_common::client_frame::height(hwnd))
}

/// File, place in the folder, size and the zoom it is shown at.
fn title(hwnd: HWND) {
    let rc = unsafe { body(hwnd) };
    let t = APP.with_borrow(|a| match (a.files.get(a.idx), &a.img) {
        (Some(p), img) => {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let size = img.as_ref().map_or(String::new(), |i| format!("  {}x{}", i.w, i.h));
            let zoom = view(a, (rc.right - rc.left) as f64, (rc.bottom - rc.top) as f64).map_or(String::new(), |(z, _, _)| format!("  {} %", (z * 100.0).round()));
            format!("{name}  ({}/{}){size}{zoom}  - {}", a.idx + 1, a.files.len(), winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器"))
        }
        _ => winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器").into(),
    });
    unsafe { SetWindowTextW(hwnd, wide(&t).as_ptr()) };
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        render(hwnd, dc);
        EndPaint(hwnd, &ps);
    }
}

/// Draws the window into `dc` (WM_PAINT; WM_PRINTCLIENT for PrintWindow, winrust-rt).
unsafe fn render(hwnd: HWND, dc: HDC) {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (cw, ch) = (rc.right, rc.bottom);
        let body = body_area(rc, winrust_common::client_frame::height(hwnd));
        let (bw, bh) = ((body.right - body.left) as f64, (body.bottom - body.top) as f64);
        let (own, glass) = APP.with_borrow(|a| (a.own, a.glass));
        let mut canvas = if glass { winrust_common::glass::Canvas::new(dc, cw, ch) } else { None };
        let (mem, bmp) = match &canvas {
            Some(c) => (c.dc, null_mut()),
            None => (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, cw, ch)),
        };
        let old = if bmp.is_null() { null_mut() } else { SelectObject(mem, bmp) };
        if own {
            winrust_common::backdrop::paint(hwnd, mem, rc, 0, 0, bg_colour(), false);
        } else {
            let b = CreateSolidBrush(bg_colour());
            FillRect(mem, &rc, b);
            DeleteObject(b as _);
        }
        if let Some(c) = canvas.as_mut() {
            c.snapshot(); // the backdrop alone is glass; the caption, picture and message stay solid
        }
        APP.with_borrow_mut(|a| {
            if let Some((z, x, y)) = view(a, bw, bh) {
                let (iw, ih) = a.img.as_ref().map_or((1, 1), |i| (i.w, i.h));
                let (dw, dh) = ((iw as f64 * z).round() as i32, (ih as f64 * z).round() as i32);
                // smaller than it is: the high-quality copy for this size (made once), drawn 1:1
                if z < 1.0 && dw > 0 && dh > 0 && a.small.as_ref().is_none_or(|s| (s.0, s.1) != (dw, dh)) {
                    a.small = a.img.as_ref().and_then(|i| decode::scaled(i, dw, dh)).map(|p| (dw, dh, p));
                }
                let Some(i) = a.img.as_ref() else { return };
                let (sw, sh, px) = match &a.small {
                    Some((w, h, p)) if z < 1.0 && (*w, *h) == (dw, dh) => (*w, *h, p.as_slice()),
                    _ => (i.w, i.h, i.bgra.as_slice()),
                };
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw, biHeight: -sh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
                SetStretchBltMode(mem, if z < 1.0 { HALFTONE } else { COLORONCOLOR } as _);
                SetBrushOrgEx(mem, 0, 0, null_mut());
                StretchDIBits(mem, body.left + x as i32, body.top + y as i32, dw, dh, 0, 0, sw, sh, px.as_ptr() as _, &bi, DIB_RGB_COLORS, SRCCOPY);
            } else {
                SelectObject(mem, a.font as _);
                SetBkMode(mem, TRANSPARENT as _);
                SetTextColor(mem, 0x93_8e_8e);
                let mut r = body;
                let t = wide(if a.files.is_empty() { winrust_common::t!("Откройте фото этой программой или перетащите его сюда", "Open a picture with this program, or drop one here", ja: "このプログラムで画像を開くか、ここにドロップしてください", pt: "Abra uma imagem com este programa ou solte uma aqui", zh: "用它打开一张图片，或把图片拖到这里") } else { &a.note });
                DrawTextW(mem, t.as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
        });
        APP.with_borrow(|a| winrust_common::client_frame::paint(hwnd, mem, cw, ch, a.font));
        match canvas.as_mut() {
            Some(c) => {
                c.matte_bands(winrust_common::glass::window_glass_alpha(), [-1; 4]); // no controls: the whole client
                winrust_common::glass::present(dc, c, 255);
            }
            None => {
                BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
                SelectObject(mem, old);
                DeleteObject(bmp as _);
                DeleteDC(mem);
            }
        }
    }
}

/// Moves the current file to the Recycle Bin (Explorer asks first) and shows the next picture.
fn delete_current(hwnd: HWND) {
    let Some(p) = APP.with_borrow(|a| a.files.get(a.idx).cloned()) else { return };
    let mut from = wide(&p.to_string_lossy());
    from.push(0); // the list ends with a double NUL
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    (op.hwnd, op.wFunc, op.pFrom, op.fFlags) = (hwnd, FO_DELETE, from.as_ptr(), FOF_ALLOWUNDO as u16);
    if unsafe { SHFileOperationW(&mut op) } == 0 && op.fAnyOperationsAborted == 0 {
        APP.with_borrow_mut(|a| {
            a.files.remove(a.idx);
            a.idx = a.idx.min(a.files.len().saturating_sub(1));
            a.img = None;
        });
        load(hwnd);
    }
}

fn current_path() -> Option<PathBuf> {
    APP.with_borrow(|a| a.files.get(a.idx).cloned())
}

fn set_wallpaper(hwnd: HWND) {
    let Some(path) = current_path() else { return };
    let path_w = wide(&path.to_string_lossy());
    let ok = unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, path_w.as_ptr() as *mut _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) } != 0;
    let text = if ok {
        winrust_common::t!("Обои рабочего стола изменены", "Desktop wallpaper updated", ja: "デスクトップの壁紙を更新しました", pt: "Papel de parede atualizado", zh: "桌面壁纸已更新")
    } else {
        winrust_common::t!("Не удалось изменить обои", "Could not set the wallpaper", ja: "壁紙を設定できませんでした", pt: "Não foi possível definir o papel de parede", zh: "无法设置壁纸")
    };
    unsafe { MessageBoxW(hwnd, wide(text).as_ptr(), wide("WinRust").as_ptr(), MB_ICONINFORMATION) };
}

fn show_in_folder(hwnd: HWND) {
    let Some(path) = current_path() else { return };
    let exe = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(r"rust-explorer\rust-explorer.exe")).filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("explorer.exe"));
    let args = wide(&format!("/select,\"{}\"", path.to_string_lossy()));
    unsafe { ShellExecuteW(hwnd, wide("open").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL) };
}

fn rotate(hwnd: HWND, cw: bool) {
    APP.with_borrow_mut(|a| {
        if let Some(i) = a.img.as_ref() {
            a.img = Some(decode::turned(i, cw));
            (a.zoom, a.off, a.small) = (None, (0.0, 0.0), None);
        }
    });
    unsafe { InvalidateRect(hwnd, null(), 0) };
    title(hwnd);
}

unsafe fn context_menu(hwnd: HWND, x: i32, y: i32) {
    unsafe {
    let m = CreatePopupMenu();
    for (id, label) in [
        (1, winrust_common::t!("Сделать обоями", "Set as wallpaper", ja: "壁紙に設定", pt: "Definir como papel de parede", zh: "设为壁纸")),
        (2, winrust_common::t!("Показать в папке", "Show in folder", ja: "フォルダーで表示", pt: "Mostrar na pasta", zh: "在文件夹中显示")),
        (3, winrust_common::t!("Повернуть вправо", "Rotate right", ja: "右に回転", pt: "Girar à direita", zh: "向右旋转")),
        (4, winrust_common::t!("Повернуть влево", "Rotate left", ja: "左に回転", pt: "Girar à esquerda", zh: "向左旋转")),
        (5, winrust_common::t!("Удалить в корзину", "Move to Recycle Bin", ja: "ごみ箱へ移動", pt: "Mover para a Lixeira", zh: "移到回收站")),
    ] {
        AppendMenuW(m, MF_STRING, id, wide(label).as_ptr());
    }
    let picked = winrust_common::menu::track(hwnd, m, x, y);
    DestroyMenu(m);
    match picked {
        1 => set_wallpaper(hwnd),
        2 => show_in_folder(hwnd),
        3 => rotate(hwnd, true),
        4 => rotate(hwnd, false),
        5 => delete_current(hwnd),
        _ => {}
    }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let client = || {
            let rc = body(hwnd);
            ((rc.right - rc.left) as f64, (rc.bottom - rc.top) as f64)
        };
        if msg == winrust_common::style::msg() {
            winrust_common::style::reload();
            reglass(hwnd); // the glass choice changed in the bar or in Settings
            return 0;
        }
        match msg {
            WM_CREATE => {
                let dpi = winrust_common::dpi::system();
                let f = CreateFontW(-(18 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(winrust_common::style::sans_face()).as_ptr());
                APP.with_borrow_mut(|a| (a.dpi, a.font) = (dpi, f as isize));
                winrust_common::client_frame::init(hwnd, dpi); // winrust-rt: the shared caption and its real buttons
                DragAcceptFiles(hwnd, 1);
                reglass(hwnd);
                0
            }
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_PRINTCLIENT => {
                render(hwnd, wp as HDC); // winrust-rt: PrintWindow (pictures of the window) gets the same drawing
                0
            }
            WM_ERASEBKGND => 1,
            WM_SIZE => {
                // winrust-rt: WinRust's live blur: a resize outside a drag (maximise, restore, snap) is captured at once
                if APP.with_borrow(|a| a.own) && !winrust_common::backdrop::in_move_size() {
                    winrust_common::backdrop::live_capture(hwnd);
                }
                InvalidateRect(hwnd, null(), 0);
                title(hwnd); // a fitted picture changes its zoom with the window
                0
            }
            // winrust-rt: the blur shows what is under the window, so it follows the window
            WM_MOVE if APP.with_borrow(|a| a.own) && winrust_common::backdrop::repaint_on_move() => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            // WinRust's live blur: a new capture of what is behind once the move ends (not on every step of a drag)
            WM_EXITSIZEMOVE if APP.with_borrow(|a| a.own) => {
                winrust_common::backdrop::live_capture(hwnd);
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_SETTINGCHANGE => {
                reglass(hwnd); // Windows' transparency switch or the wallpaper changed
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_DROPFILES => {
                let d = wp as HDROP;
                let mut buf = [0u16; 1024];
                let n = DragQueryFileW(d, 0, buf.as_mut_ptr(), buf.len() as u32) as usize;
                DragFinish(d);
                open(hwnd, Path::new(&String::from_utf16_lossy(&buf[..n])));
                0
            }
            WM_IMG => {
                let (g, r) = *Box::from_raw(lp as *mut (u32, Result<decode::Img, String>));
                if g == GEN.load(Relaxed) {
                    APP.with_borrow_mut(|a| match r {
                        Ok(i) => (a.img, a.note) = (Some(i), String::new()),
                        Err(e) => (a.img, a.note) = (None, winrust_common::tf!("Не удалось открыть это изображение: {}", "Cannot open this picture: {}", ja: "この画像を開けません: {}", pt: "Não foi possível abrir esta imagem: {}", zh: "无法打开这张图片：{}", e)),
                    });
                    InvalidateRect(hwnd, null(), 0);
                    title(hwnd);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: (lp >> 16) as i16 as i32 };
                ScreenToClient(hwnd, &mut p);
                let caption = winrust_common::client_frame::height(hwnd);
                if p.y < caption { return 0; }
                p.y -= caption; // view() and its offsets are relative to the body, not the whole client
                let (cw, ch) = client();
                let k = if (wp >> 16) as i16 > 0 { 1.15 } else { 1.0 / 1.15 };
                APP.with_borrow_mut(|a| {
                    if let (Some(i), Some((z, x, y))) = (&a.img, view(a, cw, ch)) {
                        let z2 = (z * k).clamp(0.02, 32.0);
                        // keep the image point under the cursor where it is
                        let (u, v) = ((p.x as f64 - x) / z, (p.y as f64 - y) / z);
                        a.off = (p.x as f64 - u * z2 - (cw - i.w as f64 * z2) / 2.0, p.y as f64 - v * z2 - (ch - i.h as f64 * z2) / 2.0);
                        a.zoom = Some(z2);
                    }
                });
                InvalidateRect(hwnd, null(), 0);
                title(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16) as i16 as i32);
                if y >= winrust_common::client_frame::height(hwnd) {
                    SetCapture(hwnd);
                    APP.with_borrow_mut(|a| a.drag = Some((x, y)));
                }
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16) as i16 as i32);
                let moved = APP.with_borrow_mut(|a| {
                    let Some((px, py)) = a.drag else { return false };
                    a.off = (a.off.0 + (x - px) as f64, a.off.1 + (y - py) as f64);
                    a.drag = Some((x, y));
                    true
                });
                if moved {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                APP.with_borrow_mut(|a| a.drag = None);
                0
            }
            WM_LBUTTONDBLCLK => {
                let y = (lp >> 16) as i16 as i32;
                if y >= winrust_common::client_frame::height(hwnd) {
                    APP.with_borrow_mut(|a| (a.zoom, a.off) = (a.zoom.is_none().then_some(1.0), (0.0, 0.0)));
                    InvalidateRect(hwnd, null(), 0);
                    title(hwnd);
                }
                0
            }
            WM_RBUTTONUP => {
                if (lp >> 16) as i16 as i32 >= winrust_common::client_frame::height(hwnd) {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    context_menu(hwnd, pt.x, pt.y);
                }
                0
            }
            WM_KEYDOWN => {
                match wp as u16 {
                    VK_ESCAPE => {
                        DestroyWindow(hwnd);
                    }
                    VK_RIGHT | VK_SPACE | VK_NEXT => go(hwnd, |i, n| (i + 1).min(n.saturating_sub(1))),
                    VK_LEFT | VK_BACK | VK_PRIOR => go(hwnd, |i, _| i.saturating_sub(1)),
                    VK_HOME => go(hwnd, |_, _| 0),
                    VK_END => go(hwnd, |_, n| n.saturating_sub(1)),
                    VK_DELETE => delete_current(hwnd),
                    0x52 => rotate(hwnd, GetKeyState(VK_SHIFT as i32) >= 0),
                    0x57 => set_wallpaper(hwnd),
                    k if k == b'1' as u16 || k == b'F' as u16 || k == b'0' as u16 => {
                        APP.with_borrow_mut(|a| (a.zoom, a.off) = (if k == b'1' as u16 { Some(1.0) } else { None }, (0.0, 0.0)));
                        InvalidateRect(hwnd, null(), 0);
                        title(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                winrust_common::backdrop::forget(hwnd);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_excludes_the_caption_without_going_negative() {
        let fields = |r: RECT| (r.left, r.top, r.right, r.bottom);
        assert_eq!(fields(body_area(RECT { left: 0, top: 0, right: 1000, bottom: 700 }, 44)), (0, 44, 1000, 700));
        assert_eq!(fields(body_area(RECT { left: 0, top: 0, right: 1000, bottom: 30 }, 44)), (0, 30, 1000, 30));
    }
}

fn main() {
    winrust_common::pgo::init(); // winrust-rt: periodic PGO profile flush on instrumented builds
    winrust_common::scrollbars::install(); // winrust-rt: dark scrollbars on every list or tree this thread makes (Windows before 1809)
    winrust_common::glass::set_app(winrust_common::glass::Part::Photos); // winrust-rt: its own glass switch
    unsafe {
        decode::com_init();
        SetProcessDPIAware();
        let (inst, class) = (GetModuleHandleW(null()), wide("WinRustPhoto"));
        let wc = WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: null_mut(), hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: null_mut(), lpszMenuName: null(), lpszClassName: class.as_ptr() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), wide(winrust_common::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "图片查看器")).as_ptr(), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 1280, 800, null_mut(), null_mut(), inst, null());
        if let Some(p) = std::env::args_os().nth(1) {
            open(hwnd, Path::new(&p));
        }
        if !hwnd.is_null() {
            // winrust-rt: show cloaked and paint the glass backdrop once before DWM reveals it (no white flash).
            let guard = winrust_common::first_show::CloakGuard::before_show(hwnd);
            ShowWindow(hwnd, SW_SHOWNORMAL);
            guard.reveal();
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
