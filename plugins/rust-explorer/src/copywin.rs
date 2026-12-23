//! winrust-rt: our own progress window for copies, moves and deletes, in the WinRust style (dark or light), instead of
//! Windows' white one (his ui kit 9 note: "copy paste dialog ... shows a white window for both server file copy and in
//! device file copy"). Two engines report to it from a worker thread:
//! - the shell's IFileOperation with Windows' own window off (FOF_SILENT) and a progress sink: moves on one drive, drag
//!   and drop, deletes into the Recycle Bin (a delete keeps Windows' own questions, e.g. before a file too big for the bin
//!   is deleted for good);
//! - our own reader of the files a remote desktop session puts on the clipboard (FileGroupDescriptorW + FileContents: no
//!   paths, the contents come over the session on request).
//! Copies between drives stay in jobs.rs (progress in the status line). The window shows after half a second, so quick
//! ones never flash it; Cancel stops at the next item or block; when something failed it stays with the list until Close.
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{
    ffi::c_void,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::HWND as WHWND,
        System::{
            Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL, TYMED_ISTREAM},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{OleGetClipboard, OleInitialize, ReleaseStgMedium},
        },
        UI::Shell::{FILEDESCRIPTORW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_RENAMEONCOLLISION, FOF_SILENT, FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY},
    },
    core::{HRESULT, PCWSTR, Ref, implement, w},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN},
        WindowsAndMessaging::*,
    },
};
use winrust_common::{style::{pal, ui_face}, t, tf};

const ERROR_CANCELLED: u32 = 1223;
const FD_ATTRIBUTES: u32 = 0x4;
const FD_WRITESTIME: u32 = 0x20;
const FD_FILESIZE: u32 = 0x40;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const SHOW_AFTER: Duration = Duration::from_millis(500);

/// What a worker reports.
pub struct Job {
    title: Mutex<String>,
    current: Mutex<String>,
    total: AtomicU64,
    done: AtomicU64,
    /// total / done count bytes (else the shell's own work units: only the share is shown)
    bytes: AtomicBool,
    items: AtomicU64,
    items_done: AtomicU64,
    cancel: AtomicBool,
    finished: AtomicBool,
    errors: Mutex<Vec<String>>,
    started: Instant,
    /// 0 copy, 1 move, 2 delete: the words of the title when something failed
    kind: std::sync::atomic::AtomicU8,
}

impl Job {
    fn new(title: String) -> Arc<Job> {
        Arc::new(Job {
            title: Mutex::new(title),
            current: Mutex::new(String::new()),
            total: 0.into(),
            done: 0.into(),
            bytes: false.into(),
            items: 0.into(),
            items_done: 0.into(),
            cancel: false.into(),
            finished: false.into(),
            errors: Mutex::new(Vec::new()),
            started: Instant::now(),
            kind: 0.into(),
        })
    }
    /// Cancel was pressed (or the window closed): stop at the next item or block.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
    /// Something could not be done: the window stays with the list at the end.
    pub fn fail(&self, s: String) {
        self.errors.lock().unwrap().push(s);
    }
    /// The item being worked on (shown under the title).
    pub fn set_current(&self, s: String) {
        *self.current.lock().unwrap() = s;
    }
    pub fn set_items(&self, n: u64) {
        self.items.store(n, Relaxed);
    }
    pub fn item_done(&self) {
        self.items_done.fetch_add(1, Relaxed);
    }
    /// The job's size in bytes: the window shows bytes, speed and time left.
    pub fn set_bytes(&self, total: u64) {
        self.total.store(total, Relaxed);
        self.bytes.store(true, Relaxed);
    }
    pub fn add_done(&self, n: u64) {
        self.done.fetch_add(n, Relaxed);
    }
    /// Progress in someone else's units (the shell's): only the share is shown.
    pub fn set_work(&self, total: u64, done: u64) {
        self.total.store(total, Relaxed);
        self.done.store(done, Relaxed);
    }
}

fn w16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// "1 item" / "3 items".
fn items_text(n: usize) -> String {
    if n == 1 { t!("1 объект", "1 item").to_string() } else { tf!("{} объект(ов)", "{} items", n) }
}

/// What an error code means, or its number when Windows has no text for it (the copy engine's own codes).
fn reason(hr: HRESULT) -> String {
    // the copy engine's own codes (COPYENGINE_E_*, 0x8027xxxx) have no text in Windows' message table
    let own = match hr.0 as u32 {
        0x8027_0003 => Some(t!("нужны права администратора", "needs administrator rights")),
        0x8027_000D => Some(t!("слишком большой для файловой системы назначения", "too large for the destination's file system")),
        0x8027_001D | 0x8027_001E => Some(t!("слишком длинный путь", "the path is too long")),
        0x8027_0021 | 0x8027_0022 => Some(t!("нет доступа", "access denied")),
        0x8027_0023 | 0x8027_0024 => Some(t!("не найден", "not found")),
        0x8027_0025 | 0x8027_0026 => Some(t!("сетевое соединение прервано", "the network connection was lost")),
        0x8027_0027 | 0x8027_0028 => Some(t!("занят другой программой", "in use by another program")),
        0x8027_0032 | 0x8027_0033 => Some(t!("диск заполнен", "the disk is full")),
        _ => None,
    };
    if let Some(s) = own {
        return s.to_string();
    }
    let m = windows::core::Error::from(hr).message();
    let m = m.trim();
    if m.is_empty() { tf!("ошибка 0x{:08X}", "error 0x{:08X}", hr.0 as u32) } else { m.to_string() }
}

fn place_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

fn size_text(b: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", units[i]) }
}

// ---------- the window ----------

struct Win {
    job: Arc<Job>,
    owner: HWND,
    hot: bool,
    failed_view: bool,
    fonts: (HFONT, HFONT), // title, text
    /// WinRust's own blur (glass.rs): the blurred wallpaper behind the content instead of the flat colour
    own: bool,
}

/// Runs `work` on a worker thread with our progress window over `owner`; the owner reloads (WM_APP) at the end.
pub fn start(owner: HWND, title: String, work: impl FnOnce(Arc<Job>) + Send + 'static) {
    let job = Job::new(title);
    let win = unsafe { window(owner, job.clone()) };
    let (j, wh, oh) = (job.clone(), win as isize, owner as isize);
    std::thread::spawn(move || {
        work(j.clone());
        j.finished.store(true, Relaxed);
        unsafe {
            if wh != 0 {
                PostMessageW(wh as HWND, WM_TIMER, 1, 0); // a last look at once
            } else {
                PostMessageW(oh as HWND, WM_APP, 0, 0); // no window: the owner just reloads
            }
        }
    });
}

unsafe fn window(owner: HWND, job: Arc<Job>) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(null());
        let cls = w16("WinRustCopy");
        static REG: std::sync::Once = std::sync::Once::new();
        REG.call_once(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: cls.as_ptr(), hCursor: LoadCursorW(null_mut(), IDC_ARROW), ..std::mem::zeroed() };
            RegisterClassW(&wc);
        });
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let r = winrust_common::client_frame::popup_rect(owner, crate::ui::sc(460), crate::ui::sc(214));
        let title = w16(&job.title.lock().unwrap());
        let h = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), style, r.left, r.top, r.right - r.left, r.bottom - r.top, owner, null_mut(), inst, null());
        if h.is_null() {
            return h;
        }
        let face = ui_face();
        let fonts = (crate::ui::font(15, 600, face) as HFONT, crate::ui::font(13, 400, face) as HFONT);
        winrust_common::client_frame::init(h, crate::ui::sc(96));
        // Frame first, glass second: changing non-client rendering after the accent policy can clear Windows' blur.
        let own = if winrust_common::glass::per_pixel_now() {
            winrust_common::glass::per_pixel(h, true);
            winrust_common::glass::apply(h, pal().bg);
            false
        } else {
            winrust_common::glass::popup(h, pal().bg)
        };
        let st = Box::new(Win { job, owner, hot: false, failed_view: false, fonts, own });
        SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(st) as isize);
        SetTimer(h, 1, 100, None);
        h
    }
}

/// The button's place (bottom right).
fn button(rc: &RECT) -> RECT {
    let s = crate::ui::sc;
    RECT { left: rc.right - s(20) - s(112), top: rc.bottom - s(18) - s(34), right: rc.right - s(20), bottom: rc.bottom - s(18) }
}

unsafe fn press(h: HWND, s: &Win) {
    unsafe {
        if s.job.finished.load(Relaxed) {
            DestroyWindow(h);
        } else {
            s.job.cancel.store(true, Relaxed);
            InvalidateRect(h, null(), 0);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let st = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Win;
        if st.is_null() {
            return DefWindowProcW(h, m, wp, lp);
        }
        match m {
            WM_TIMER => {
                let s = &mut *st;
                if s.job.finished.load(Relaxed) {
                    let failed = !s.job.errors.lock().unwrap().is_empty();
                    if !failed {
                        DestroyWindow(h);
                        return 0;
                    }
                    if !s.failed_view {
                        // stays with the list of what failed, taller
                        s.failed_view = true;
                        KillTimer(h, 1);
                        let mut r: RECT = std::mem::zeroed();
                        GetWindowRect(h, &mut r);
                        let r = winrust_common::client_frame::popup_rect(h, r.right - r.left, r.bottom - r.top + crate::ui::sc(90));
                        SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                        if s.own {
                            winrust_common::backdrop::live_capture(h); // WinRust's live blur: the taller window
                        }
                        ShowWindow(h, SW_SHOWNORMAL);
                    }
                } else if IsWindowVisible(h) == 0 && s.job.started.elapsed() >= SHOW_AFTER {
                    if s.own {
                        // WinRust's live blur: what is behind it (other WinRust windows too), captured before it shows
                        let mut rc: RECT = std::mem::zeroed();
                        GetClientRect(h, &mut rc);
                        let mut o = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                        ClientToScreen(h, &mut o);
                        winrust_common::glass::live_pin(h, RECT { left: o.x, top: o.y, right: o.x + rc.right, bottom: o.y + rc.bottom });
                    }
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                InvalidateRect(h, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let pdc = BeginPaint(h, &mut ps);
                paint(h, &*st, pdc);
                EndPaint(h, &ps);
                0
            }
            WM_PRINTCLIENT => {
                paint(h, &*st, wp as HDC); // PrintWindow (pictures in tests)
                0
            }
            WM_ERASEBKGND => 1,
            WM_MOVE => {
                if (*st).own && winrust_common::backdrop::repaint_on_move() {
                    InvalidateRect(h, null(), 0); // our blur shows the wallpaper under the window: moved, another part
                }
                0
            }
            // WinRust's live blur (a capture of what is behind): taken again once the move ends, not on every step
            WM_EXITSIZEMOVE => {
                if (*st).own {
                    winrust_common::backdrop::live_capture(h);
                    InvalidateRect(h, null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let s = &mut *st;
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(h, &mut rc);
                let b = button(&rc);
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
                let hot = x >= b.left && x < b.right && y >= b.top && y < b.bottom;
                if hot != s.hot {
                    s.hot = hot;
                    let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    TrackMouseEvent(&mut tme);
                    InvalidateRect(h, null(), 0);
                }
                0
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                (*st).hot = false;
                InvalidateRect(h, null(), 0);
                0
            }
            WM_LBUTTONUP => {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(h, &mut rc);
                let b = button(&rc);
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
                if x >= b.left && x < b.right && y >= b.top && y < b.bottom {
                    press(h, &*st);
                }
                0
            }
            WM_KEYDOWN if wp == VK_ESCAPE as usize || wp == VK_RETURN as usize => {
                press(h, &*st);
                0
            }
            WM_CLOSE => {
                press(h, &*st);
                0
            }
            WM_DESTROY => {
                winrust_common::backdrop::forget(h);
                SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                let s = Box::from_raw(st);
                s.job.cancel.store(true, Relaxed); // closed with its owner while still at work: stop
                DeleteObject(s.fonts.0 as HGDIOBJ);
                DeleteObject(s.fonts.1 as HGDIOBJ);
                PostMessageW(s.owner, WM_APP, 0, 0); // the owner shows what arrived
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        DeleteObject(b as HGDIOBJ);
    }
}

unsafe fn round(dc: HDC, r: RECT, c: u32, rad: i32) {
    unsafe {
        let (b, p) = (CreateSolidBrush(c), CreatePen(PS_SOLID, 1, c));
        let (ob, op) = (SelectObject(dc, b as HGDIOBJ), SelectObject(dc, p as HGDIOBJ));
        RoundRect(dc, r.left, r.top, r.right, r.bottom, rad, rad);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b as HGDIOBJ);
        DeleteObject(p as HGDIOBJ);
    }
}

unsafe fn text(dc: HDC, f: HFONT, s: &str, mut r: RECT, c: u32, flags: u32) {
    unsafe {
        let o = SelectObject(dc, f as HGDIOBJ);
        SetTextColor(dc, c);
        let w = w16(s);
        DrawTextW(dc, w.as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(dc, o);
    }
}

unsafe fn paint(h: HWND, s: &Win, pdc: HDC) {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(h, &mut rc);
        // winrust-rt: Windows' see-through glass: drawn per pixel (glass.rs Canvas), so text stays solid
        let mut canvas = if winrust_common::glass::is_per_pixel(h) { winrust_common::glass::Canvas::new(pdc, rc.right, rc.bottom) } else { None };
        let (dc, bmp) = match &canvas {
            Some(c) => (c.dc, null_mut()),
            None => (CreateCompatibleDC(pdc), CreateCompatibleBitmap(pdc, rc.right, rc.bottom)),
        };
        let old = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp as HGDIOBJ) };
        let p = pal();
        let sc = crate::ui::sc;
        // a kept copy (common backdrop.rs): this paints every 100 ms while the copy runs
        let blurred = s.own && winrust_common::backdrop::paint(h, dc, rc, 0, 0, p.bg, winrust_common::style::style().light());
        if !blurred {
            fill(dc, rc, p.bg);
        }
        if let Some(c) = canvas.as_mut() {
            c.snapshot(); // what is still this background at the end is glass
        }
        let caption = winrust_common::client_frame::height(h);
        winrust_common::client_frame::paint(h, dc, rc.right, rc.bottom, s.fonts.1 as isize);
        SetViewportOrgEx(dc, 0, caption, null_mut());
        rc.bottom -= caption;
        SetBkMode(dc, TRANSPARENT as i32);
        let j = &s.job;
        let (l, r) = (sc(20), rc.right - sc(20));
        let finished = j.finished.load(Relaxed);
        if s.failed_view {
            let errs = j.errors.lock().unwrap().clone();
            let n = items_text(errs.len());
            let title = match j.kind.load(Relaxed) {
                1 => tf!("Готово, но не перемещено: {}", "Done, but {} could not be moved", n),
                2 => tf!("Готово, но не удалено: {}", "Done, but {} could not be deleted", n),
                _ => tf!("Готово, но не скопировано: {}", "Done, but {} could not be copied", n),
            };
            text(dc, s.fonts.0, &title, RECT { left: l, top: sc(14), right: r, bottom: sc(40) }, p.text, DT_LEFT | DT_END_ELLIPSIS);
            for (i, e) in errs.iter().take(6).enumerate() {
                let top = sc(48) + sc(22) * i as i32;
                text(dc, s.fonts.1, e, RECT { left: l, top, right: r, bottom: top + sc(22) }, p.dim, DT_LEFT | DT_END_ELLIPSIS);
            }
            if errs.len() > 6 {
                let top = sc(48) + sc(22) * 6;
                text(dc, s.fonts.1, &tf!("и ещё {}", "and {} more", errs.len() - 6), RECT { left: l, top, right: r, bottom: top + sc(22) }, p.dim, DT_LEFT);
            }
        } else {
            let title = if j.cancelled() && !finished { t!("Отмена…", "Cancelling…").to_string() } else { j.title.lock().unwrap().clone() };
            text(dc, s.fonts.0, &title, RECT { left: l, top: sc(14), right: r, bottom: sc(40) }, p.text, DT_LEFT | DT_END_ELLIPSIS);
            let cur = j.current.lock().unwrap().clone();
            text(dc, s.fonts.1, &cur, RECT { left: l, top: sc(42), right: r, bottom: sc(64) }, p.dim, DT_LEFT | DT_PATH_ELLIPSIS);
            let (done, total) = (j.done.load(Relaxed), j.total.load(Relaxed));
            let (idone, items) = (j.items_done.load(Relaxed), j.items.load(Relaxed));
            let frac = if total > 0 { (done as f64 / total as f64).min(1.0) } else if items > 0 { idone as f64 / items as f64 } else { 0.0 };
            let bar = RECT { left: l, top: sc(74), right: r, bottom: sc(80) };
            round(dc, bar, p.line, sc(6));
            let fw = ((bar.right - bar.left) as f64 * frac) as i32;
            if fw > sc(6) {
                round(dc, RECT { right: bar.left + fw, ..bar }, p.accent, sc(6));
            }
            let secs = j.started.elapsed().as_secs_f64().max(0.1);
            let detail = if j.bytes.load(Relaxed) && total > 0 {
                let speed = done as f64 / secs;
                let left = if speed > 1.0 { ((total - done.min(total)) as f64 / speed) as u64 } else { 0 };
                let tail = if left > 0 { tf!(" · ещё около {} с", " · about {} s left", left) } else { String::new() };
                tf!("{} из {} · {}/с{}", "{} of {} · {}/s{}", size_text(done), size_text(total), size_text(speed as u64), tail)
            } else if items > 0 {
                tf!("{} из {}", "{} of {}", idone.min(items), items_text(items as usize))
            } else {
                String::new()
            };
            text(dc, s.fonts.1, &detail, RECT { left: l, top: sc(86), right: r, bottom: sc(108) }, p.dim, DT_LEFT | DT_END_ELLIPSIS);
        }
        let b = button(&rc);
        round(dc, b, if s.hot { p.active } else { p.hover }, sc(8));
        text(dc, s.fonts.1, if finished { t!("Закрыть", "Close") } else { t!("Отмена", "Cancel") }, b, p.text, DT_CENTER);
        rc.bottom += caption;
        SetViewportOrgEx(dc, 0, 0, null_mut());
        match canvas.as_mut() {
            Some(c) => {
                c.matte(winrust_common::glass::panel_glass_alpha());
                winrust_common::glass::present(pdc, c, 255);
            }
            None => {
                BitBlt(pdc, 0, 0, rc.right, rc.bottom, dc, 0, 0, SRCCOPY);
                SelectObject(dc, old);
                DeleteObject(bmp as HGDIOBJ);
                DeleteDC(dc);
            }
        }
    }
}

// ---------- engine 1: the shell (IFileOperation), Windows' own window off ----------

#[derive(Clone, Copy, PartialEq)]
pub enum What {
    Copy,
    Move,
    Delete,
    /// winrust-rt: deleted for good, not into the Recycle Bin (Shift+Delete; the caller asked the user first)
    Erase,
}

/// Plain paths on a drive (a phone's items keep the shell's own window: their shell items live on the UI thread).
pub fn plain(paths: &[PathBuf]) -> bool {
    !paths.is_empty() && paths.iter().all(|p| p.has_root() && fs::symlink_metadata(p).is_ok())
}

/// Copy / move into `to`, or delete into the Recycle Bin, with our window.
pub fn shell(owner: HWND, what: What, from: Vec<PathBuf>, to: Option<PathBuf>) {
    let n = items_text(from.len());
    let dest = to.as_deref().map(place_name).unwrap_or_default();
    let title = match what {
        What::Copy => tf!("Копирование: {} в «{}»", "Copying {} to {}", n, dest),
        What::Move => tf!("Перемещение: {} в «{}»", "Moving {} to {}", n, dest),
        What::Delete => tf!("Удаление в корзину: {}", "Moving {} to the Recycle Bin", n),
        What::Erase => tf!("Удаление навсегда: {}", "Deleting {} permanently", n),
    };
    let o = owner as isize;
    start(owner, title, move |job| unsafe {
        job.kind.store(if what == What::Erase { What::Delete as u8 } else { what as u8 }, Relaxed);
        run_shell(o, what, &from, to.as_deref(), &job)
    });
}

unsafe fn run_shell(owner: isize, what: What, from: &[PathBuf], to: Option<&Path>, job: &Arc<Job>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        job.set_items(from.len() as u64);
        let item = |p: &Path| -> windows::core::Result<IShellItem> {
            let wp = w16(&p.to_string_lossy());
            SHCreateItemFromParsingName(PCWSTR(wp.as_ptr()), None)
        };
        let r = (|| -> windows::core::Result<()> {
            let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            fo.SetOwnerWindow(WHWND(owner as *mut c_void))?;
            // copies and moves rename on a clash and report their errors here; a delete keeps Windows' questions
            let flags = match what {
                What::Delete => FOF_SILENT | FOF_ALLOWUNDO,
                What::Erase => FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI, // asked already; errors land in our list
                _ => FOF_SILENT | FOF_RENAMEONCOLLISION | FOF_NOERRORUI,
            };
            fo.SetOperationFlags(flags)?;
            let sink: IFileOperationProgressSink = Sink(job.clone()).into();
            let cookie = fo.Advise(&sink)?;
            let dest = match to {
                Some(t) => Some(item(t)?),
                None => None,
            };
            for p in from {
                let it = item(p)?;
                match (what, &dest) {
                    (What::Copy, Some(d)) => fo.CopyItem(&it, d, PCWSTR::null(), None)?,
                    (What::Move, Some(d)) => fo.MoveItem(&it, d, PCWSTR::null(), None)?,
                    _ => fo.DeleteItem(&it, None)?,
                }
            }
            let r = fo.PerformOperations();
            let _ = fo.Unadvise(cookie);
            r
        })();
        if let Err(e) = r
            && !job.cancelled()
            && e.code() != HRESULT::from_win32(ERROR_CANCELLED)
        {
            job.fail(reason(e.code()));
        }
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Job>);

impl Sink {
    fn check(&self) -> windows::core::Result<()> {
        if self.0.cancelled() { Err(HRESULT::from_win32(ERROR_CANCELLED).into()) } else { Ok(()) }
    }
    fn name_of(item: &Ref<IShellItem>) -> String {
        let Some(it) = item.as_ref() else { return String::new() };
        unsafe {
            match it.GetDisplayName(SIGDN_NORMALDISPLAY) {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                }
                Err(_) => String::new(),
            }
        }
    }
    fn pre(&self, item: &Ref<IShellItem>) -> windows::core::Result<()> {
        self.0.set_current(Self::name_of(item));
        self.check()
    }
    fn post(&self, item: &Ref<IShellItem>, hr: HRESULT) -> windows::core::Result<()> {
        self.0.item_done();
        if hr.is_err() && hr != HRESULT::from_win32(ERROR_CANCELLED) && !self.0.cancelled() {
            self.0.fail(format!("{}: {}", Self::name_of(item), reason(hr)));
        }
        Ok(())
    }
}

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _hr: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _f: u32, item: Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        self.pre(&item)
    }
    fn PostRenameItem(&self, _f: u32, item: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, _new: Ref<IShellItem>) -> windows::core::Result<()> {
        self.post(&item, hr)
    }
    fn PreMoveItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        self.pre(&item)
    }
    fn PostMoveItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, _new: Ref<IShellItem>) -> windows::core::Result<()> {
        self.post(&item, hr)
    }
    fn PreCopyItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        self.pre(&item)
    }
    fn PostCopyItem(&self, _f: u32, item: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR, hr: HRESULT, _new: Ref<IShellItem>) -> windows::core::Result<()> {
        self.post(&item, hr)
    }
    fn PreDeleteItem(&self, _f: u32, item: Ref<IShellItem>) -> windows::core::Result<()> {
        self.pre(&item)
    }
    fn PostDeleteItem(&self, _f: u32, item: Ref<IShellItem>, hr: HRESULT, _new: Ref<IShellItem>) -> windows::core::Result<()> {
        self.post(&item, hr)
    }
    fn PreNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        self.check()
    }
    fn PostNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR, _t: &PCWSTR, _a: u32, _hr: HRESULT, _new: Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, total: u32, sofar: u32) -> windows::core::Result<()> {
        self.0.set_work(total as u64, sofar as u64);
        self.check()
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

// ---------- engine 2: files from a remote desktop session (virtual files) ----------

struct Virtual {
    name: String,
    flags: u32,
    attrs: u32,
    size: u64,
    written: u64, // FILETIME, 100 ns since 1601
}

/// A name from the clipboard as a path inside the target folder: no drive, no root, no "..": a file list from another
/// computer must not write anywhere else.
fn safe_rel(name: &str) -> Option<PathBuf> {
    let mut p = PathBuf::new();
    for part in name.split(['\\', '/']) {
        let part = part.trim();
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            continue;
        }
        p.push(part);
    }
    (!p.as_os_str().is_empty()).then_some(p)
}

/// `p`, or "name (2).ext", "name (3).ext"... when it exists (as the shell's rename on a clash).
fn unique(p: PathBuf) -> PathBuf {
    if fs::symlink_metadata(&p).is_err() {
        return p;
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 2..10_000 {
        let q = p.with_file_name(format!("{stem} ({n}){ext}"));
        if fs::symlink_metadata(&q).is_err() {
            return q;
        }
    }
    p
}

/// Pastes the remote desktop files on the clipboard into `dir` with our window.
pub fn paste_virtual(owner: HWND, dir: PathBuf) {
    let title = tf!("Вставка в «{}»", "Pasting into {}", place_name(&dir));
    start(owner, title, move |job| unsafe {
        let _ = OleInitialize(None);
        if let Err(e) = virtual_copy(&dir, &job)
            && !job.cancelled()
        {
            job.fail(e);
        }
    });
}

unsafe fn virtual_copy(dir: &Path, job: &Job) -> Result<(), String> {
    unsafe {
        let data = OleGetClipboard().map_err(|e| e.message())?;
        let (fgd, fc) = (RegisterClipboardFormatW(w!("FileGroupDescriptorW")) as u16, RegisterClipboardFormatW(w!("FileContents")) as u16);
        let fmt = |cf: u16, tymed: u32, lindex: i32| FORMATETC { cfFormat: cf, ptd: null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex, tymed };
        let mut m = data.GetData(&fmt(fgd, TYMED_HGLOBAL.0 as u32, -1)).map_err(|e| e.message())?;
        let mut files = Vec::new();
        {
            let base = GlobalLock(m.u.hGlobal) as *const u8;
            let len = GlobalSize(m.u.hGlobal);
            if !base.is_null() && len >= 4 {
                let n = (base as *const u32).read_unaligned() as usize;
                let one = size_of::<FILEDESCRIPTORW>();
                for i in 0..n.min((len - 4) / one) {
                    let fd = (base.add(4 + i * one) as *const FILEDESCRIPTORW).read_unaligned();
                    let cname = fd.cFileName; // a packed struct: its fields are copied out, not borrowed
                    let end = cname.iter().position(|&c| c == 0).unwrap_or(cname.len());
                    files.push(Virtual {
                        name: String::from_utf16_lossy(&cname[..end]),
                        flags: fd.dwFlags,
                        attrs: fd.dwFileAttributes,
                        size: (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64,
                        written: (fd.ftLastWriteTime.dwHighDateTime as u64) << 32 | fd.ftLastWriteTime.dwLowDateTime as u64,
                    });
                }
            }
            let _ = GlobalUnlock(m.u.hGlobal);
        }
        ReleaseStgMedium(&mut m);
        job.set_items(files.len() as u64);
        if files.iter().all(|f| f.flags & FD_FILESIZE != 0) {
            job.set_bytes(files.iter().map(|f| f.size).sum());
        }
        for (i, f) in files.iter().enumerate() {
            if job.cancelled() {
                break;
            }
            job.set_current(f.name.clone());
            let Some(rel) = safe_rel(&f.name) else {
                job.fail(tf!("{}: имя не подходит", "{}: not a usable name", f.name));
                continue;
            };
            let target = dir.join(&rel);
            if f.flags & FD_ATTRIBUTES != 0 && f.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                if let Err(e) = fs::create_dir_all(&target) {
                    job.fail(format!("{}: {e}", f.name));
                }
                job.item_done();
                continue;
            }
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let target = unique(target);
            let known = (f.flags & FD_FILESIZE != 0).then_some(f.size);
            match write_one(&data, fc, i as i32, &target, known, job) {
                Ok(file) => {
                    if f.flags & FD_WRITESTIME != 0 && f.written > 116_444_736_000_000_000 {
                        let t = SystemTime::UNIX_EPOCH + Duration::from_nanos((f.written - 116_444_736_000_000_000) * 100);
                        let _ = file.set_modified(t);
                    }
                    job.item_done();
                }
                Err(e) => {
                    let _ = fs::remove_file(&target); // our own half-written file
                    if !job.cancelled() {
                        job.fail(format!("{}: {e}", f.name));
                    }
                }
            }
        }
        Ok(())
    }
}

/// One file's contents (a stream from the session, or memory) into `target`.
unsafe fn write_one(data: &IDataObject, fc: u16, i: i32, target: &Path, known: Option<u64>, job: &Job) -> Result<File, String> {
    unsafe {
        let fmt = FORMATETC { cfFormat: fc, ptd: null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: i, tymed: (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0) as u32 };
        let mut m = data.GetData(&fmt).map_err(|e| e.message())?;
        let r = (|| -> Result<File, String> {
            let mut out = File::create(target).map_err(|e| e.to_string())?;
            if m.tymed == TYMED_ISTREAM.0 as u32 {
                let s = (*m.u.pstm).as_ref().ok_or_else(|| "no stream".to_string())?;
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    if job.cancelled() {
                        return Err(t!("отменено", "cancelled").to_string());
                    }
                    let mut got = 0u32;
                    let hr = s.Read(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, Some(&mut got));
                    if hr.is_err() {
                        return Err(reason(hr));
                    }
                    if got == 0 {
                        break;
                    }
                    out.write_all(&buf[..got as usize]).map_err(|e| e.to_string())?;
                    job.add_done(got as u64);
                }
            } else if m.tymed == TYMED_HGLOBAL.0 as u32 {
                let p = GlobalLock(m.u.hGlobal) as *const u8;
                let n = known.map_or(GlobalSize(m.u.hGlobal), |k| (k as usize).min(GlobalSize(m.u.hGlobal)));
                if !p.is_null() {
                    out.write_all(std::slice::from_raw_parts(p, n)).map_err(|e| e.to_string())?;
                }
                let _ = GlobalUnlock(m.u.hGlobal);
                job.add_done(n as u64);
            } else {
                return Err(t!("неизвестный способ передачи", "an unknown way of handing over the data").to_string());
            }
            Ok(out)
        })();
        ReleaseStgMedium(&mut m);
        r
    }
}
