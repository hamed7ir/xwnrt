//! Window host for our ported Start family (`start` / `start81`), extracted from our fork's `fly.rs` Start flyout.
//! Owns the Start window class (`xwnrt_start`), GDI memory cache, open/close fade and Start mouse/touch/key/wheel input.
#![allow(dead_code, unused_imports, unused_unsafe, unused_variables, non_camel_case_types, non_snake_case, unsafe_op_in_unsafe_fn, clippy::all)]
use super::*;
use super::{FH, paint_begin_g, paint_end_g, paint_g_for};
use winrust_common as i18n;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    static BG: RefCell<Option<(u64, HDC, HBITMAP, HGDIOBJ)>> = const { RefCell::new(None) };
    static CAL: Cell<(i32, i32)> = const { Cell::new((2026, 1)) };
    static CONNECTING: RefCell<Option<(String, u64)>> = const { RefCell::new(None) };
    static CTX: RefCell<Option<(String, i32, i32, u64)>> = const { RefCell::new(None) };
    static DEACT: Cell<(Option<Kind>, u64)> = const { Cell::new((None, 0)) };
    static DRAG: Cell<u8> = const { Cell::new(0) };
    static FIN: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    static FLY: Cell<Option<Kind>> = const { Cell::new(None) };
    static FLY_FONTS: RefCell<Vec<((i32, u8), [HFONT; 9])>> = const { RefCell::new(Vec::new()) };
    static FRAME_PENDING: Cell<bool> = const { Cell::new(false) };
    static GFADE: Cell<u8> = const { Cell::new(255) };
    static GHOST: Cell<(HWND, u64, (i32, i32))> = const { Cell::new((null_mut(), 0, (0, 0))) };
    static GHOST_FULL: Cell<bool> = const { Cell::new(false) };
    static GPU: RefCell<Option<gpu::Presenter>> = const { RefCell::new(None) };
    static GPU_FIRST_FRAME_PENDING: Cell<bool> = const { Cell::new(false) };
    static GPU_FRAME_PRESENTED: Cell<bool> = const { Cell::new(false) };
    static ICON_REDRAW: Cell<bool> = const { Cell::new(false) };
    static KBTRIES: Cell<u32> = const { Cell::new(0) };
    static MEM: RefCell<Option<(HWND, i32, i32, HDC, HBITMAP, HGDIOBJ, *mut u8)>> = const { RefCell::new(None) };
    static MENU_X: Cell<i32> = const { Cell::new(0) };
static OPEN_SIG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static MPAN: Cell<Option<(i32, i32, bool)>> = const { Cell::new(None) };
    static MREM: Cell<f32> = const { Cell::new(0.0) };
    static MSCROLL: Cell<i32> = const { Cell::new(0) };
    static OPEN_FIRST_HW: Cell<isize> = const { Cell::new(0) };
    static OPEN_FIRST_T0: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static PASS: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
    static PFADE: Cell<u8> = const { Cell::new(255) };
    static SCROLL: Cell<usize> = const { Cell::new(0) };
    static SEL: Cell<usize> = const { Cell::new(0) };
    static START_TOUCH_ID: Cell<Option<u32>> = const { Cell::new(None) };
    static START_TRACK_LEAVE: Cell<bool> = const { Cell::new(false) };
    static T0: Cell<u64> = const { Cell::new(0) };
    static TILE_GRAB: Cell<Option<(u8, (i32, i32), (i32, i32))>> = const { Cell::new(None) };
}

pub(super) fn has_opaque_gpu() -> bool {
    GPU.with_borrow(|gpu| gpu.as_ref().is_some_and(|presenter| !presenter.is_alpha()))
}

pub(super) fn alpha_gpu_steady() -> bool {
    let hw = FH.get();
    !hw.is_null()
        && PFADE.get() == 255
        && GPU.with_borrow(|gpu| gpu.as_ref().is_some_and(|presenter| presenter.is_alpha()))
}

pub(super) fn has_gpu() -> bool {
    GPU.with_borrow(|g| g.is_some())
}

pub(super) fn with_gpu<R>(f: impl FnOnce(&mut gpu::Presenter) -> R) -> Option<R> {
    GPU.with_borrow_mut(|slot| slot.as_mut().map(f))
}

pub(super) fn mark_gpu_frame_presented() {
    GPU_FRAME_PRESENTED.set(true);
}

pub(super) fn drop_gpu_presenter() {
    GPU.set(None);
}

pub(super) unsafe fn blit_panel_bg(dst: HDC, w: i32, h: i32) -> bool {
    BG.with_borrow(|b| {
        if let Some((_, src, ..)) = b.as_ref() {
            BitBlt(dst, 0, 0, w, h, *src, 0, 0, SRCCOPY);
            true
        } else {
            false
        }
    })
}

pub(super) fn panel_bg_key() -> u64 {
    BG.with_borrow(|b| b.as_ref().map_or(0, |b| b.0))
}

static BRIGHT: AtomicI32 = AtomicI32::new(-1);
const CTX_ROW: i32 = 34;
const CTX_W: i32 = 196;
static EXE_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const MROW: i32 = 38;
const NETS_MSG: u32 = WM_APP + 0x72;
static NET_GEN: AtomicU32 = AtomicU32::new(0);
static NET_READING: AtomicBool = AtomicBool::new(false);
pub static PREVIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static PREVIEW_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const TILES: u8 = 9;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Quick,
    Wifi,
    Cal,
    Start,
    Menu, // right-click menu of the bar
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TouchStep {
    PassToDefault,
    ClaimOnly,
    Press,
    Drag,
    Release,
    Cancel,
}


pub(super) struct HostPaintG { own: *mut GpGraphics }
impl Drop for HostPaintG {
    fn drop(&mut self) {
        paint_end_g();
        if !self.own.is_null() { unsafe { GdipDeleteGraphics(self.own); } }
    }
}
pub(super) unsafe fn host_begin_paint_g(dc: HDC) -> HostPaintG {
    let mut own: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() { own = null_mut(); }
    paint_begin_g(dc, own);
    HostPaintG { own }
}


fn size(_k: Kind) -> (i32, i32) { start::size() }
fn act_at(_k: Kind, x: i32, y: i32) -> Option<(RECT, Act)> { start::hit(x, y) }

/// One frame request per composed frame. High-frequency pointer updates must not continually replace the pending timer.
unsafe fn arm_frame(hw: HWND) {
    if !FRAME_PENDING.replace(true) {
        i18n::frames::next(hw, 2);
    }
}
unsafe fn stop_frame(hw: HWND) {
    FRAME_PENDING.set(false);
    KillTimer(hw, 2);
}

/// Opaque fullscreen Start uses ordinary DWM redirection, never an LWA_ALPHA layered surface during scrolling.
unsafe fn normal_fullscreen(hw: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_LAYERED};
    let ex = GetWindowLongW(hw, GWL_EXSTYLE);
    let layered = WS_EX_LAYERED as i32;
    if ex & layered != 0 {
        SetWindowLongW(hw, GWL_EXSTYLE, ex & !layered);
        SetWindowPos(hw, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

/// Attach only after the HWND is ready for an opaque swapchain. Windowed Start
/// keeps its layered opening animation and calls this once the fade completes.
unsafe fn attach_start_gpu(hw: HWND) {
    if PREVIEW.load(Relaxed) || crate::opt(crate::Opt::StartGpu) == 0
        || has_gpu()
    {
        return;
    }
    let alpha = i18n::glass::is_per_pixel(hw);
    if !alpha { normal_fullscreen(hw); }
    let mut client = RECT::default();
    GetClientRect(hw, &mut client);
    let t0 = Instant::now();
    match gpu::Presenter::new(hw as isize, client.right.max(1) as u32, client.bottom.max(1) as u32, alpha) {
        std::result::Result::Ok(p) => {
            let tag = if p.device_created() { "gpu-init-ok" } else { "gpu-swapchain-ok" };
            start::open_trace(&format!("{tag} ms={:.1} feature=0x{:x} swap_effect={} alpha={alpha} adapter=\"{}\"", t0.elapsed().as_secs_f64() * 1000.0, p.feature_level(), p.swap_effect(), p.adapter_name()));
            GPU.set(Some(p));
            GPU_FIRST_FRAME_PENDING.set(true);
        }
        Err(e) => start::open_trace(&format!("gpu-init-unavailable ms={:.1} {e} fallback=gdi", t0.elapsed().as_secs_f64() * 1000.0)),
    }
    InvalidateRect(hw, null(), 0);
}

fn menu(cx: i32, head: Option<(HICON, &'static str, String, String)>, items: Vec<crate::fly::MItem>, pick: impl FnOnce(usize) + 'static) {
    crate::fly::menu(cx, head, items, pick);
}
fn safe_server_mode() -> bool { std::env::var_os("WINRUST_SAFE_SERVER").is_some() }
const NO_WINDOW: u32 = 0x08000000;
fn reveal_desktop() {}
pub(crate) fn is_open() -> bool { FLY.get() == Some(Kind::Start) && unsafe { IsWindow(FH.get()) } != 0 }
pub(crate) fn toggle() { if is_open() { close(); } else { unsafe { open_start_window() }; } }
/// Start clicked on a secondary bar: opens on that bar's monitor (or closes a Start already there).
pub(crate) unsafe fn toggle_on_monitor(rc: RECT) {
    if is_open() {
        let mut r: RECT = zeroed();
        GetWindowRect(FH.get(), &mut r);
        let same = r.left >= rc.left - sc(16) && r.left < rc.right && r.top >= rc.top - sc(16) && r.top < rc.bottom;
        close_now();
        if same { return; }
    }
    start::set_target_mon(Some(rc));
    open_start_window();
    start::set_target_mon(None);
}
fn open_sig() -> u64 {
    let m = i18n::style::start_menu() as u64; // configured model: differs from open MODEL when user picks another
    let k = i18n::glass::glass() as u64;
    let st = i18n::glass::strength() as u64;
    let ac = i18n::glass::accent_tint() as u64;
    let p1 = i18n::glass::part_on(i18n::glass::Part::Panels) as u64;
    let p2 = i18n::glass::part_on(i18n::glass::Part::Menus) as u64;
    m | (k << 4) | (st << 12) | (ac << 16) | (p1 << 17) | (p2 << 18)
}
pub(crate) fn close_now_host() { close_now(); }

const HOST_CLASS: &str = "xwnrt_start";

fn ensure_class() {
    thread_local! { static CLS_DONE: Cell<bool> = const { Cell::new(false) }; }
    if CLS_DONE.get() { return; }
    CLS_DONE.set(true);
    unsafe {
        let cls = wide(HOST_CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(null()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            style: CS_DBLCLKS,
            ..zeroed()
        };
        RegisterClassW(&wc);
    }
}

/// One frame of a flyout fade: opening rises up from the bar while fading in, closing fades out while sinking back down.
unsafe fn anim_step(hw: HWND) {
    let now = now_ms();
    let (g, gt0, gpos) = GHOST.get();
    if hw == g {
        let t = (now.saturating_sub(gt0) as f32 / if GHOST_FULL.get() { 100.0 } else { 150.0 }).min(1.0);
        let q = t * t;
        if i18n::glass::is_per_pixel(hw) {
            // winrust-rt: per pixel the closing panel goes at once: fading it would mean painting it again, and its
            // content already belongs to the next panel
            kill_ghost();
            return;
        }
        // winrust-rt: from the glass alpha (the opaque full-screen Start screen fades out from opaque)
        let full = if GHOST_FULL.get() { 255.0 } else { i18n::glass::panel_alpha() as f32 };
        SetLayeredWindowAttributes(hw, 0, ((1.0 - q) * full) as u8, LWA_ALPHA);
        SetWindowPos(hw, null_mut(), gpos.0, gpos.1 + (q * sc(10) as f32) as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        if t >= 1.0 {
            kill_ghost();
        }
    } else if hw == FH.get() {
        let t = if i18n::style::reduce_motion() { 1.0 } else { (now.saturating_sub(T0.get()) as f32 / if FLY.get() == Some(Kind::Start) && start::fullscreen() { 100.0 } else { 220.0 }).min(1.0) };
        let p = 1.0 - (1.0 - t).powi(3);
        // winrust-rt: per pixel the whole picture fades (its glass is in it); else up to the panel's glass alpha
        if i18n::glass::is_per_pixel(hw) {
            PFADE.set((p * 255.0) as u8);
            InvalidateRect(hw, null(), 0); // painted again at this fade
        } else {
            let full = if FLY.get() == Some(Kind::Start) && start::fullscreen() { 255.0 } else { i18n::glass::panel_alpha() as f32 };
            SetLayeredWindowAttributes(hw, 0, (p * full) as u8, LWA_ALPHA);
        }
        let (x, y) = FIN.get();
        let up = FLY.get().map_or(sc(14), rise); // winrust-rt
        SetWindowPos(hw, null_mut(), x + off_x(), y + ((1.0 - p) * up as f32) as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        if t >= 1.0 {
            KillTimer(hw, 3);
            if FLY.get() == Some(Kind::Start) && !start::fullscreen() {
                attach_start_gpu(hw);
            }
        }
    } else {
        KillTimer(hw, 3);
    }
}

unsafe fn kill_ghost() {
    let (g, _, _) = GHOST.replace((null_mut(), 0, (0, 0)));
    if !g.is_null() {
        DestroyWindow(g);
    }
}

/// winrust-rt: lets go what paint() kept (the panel closed), and the big kept canvas pictures.
unsafe fn free_paint_cache() {
    if let Some((_, dc, bmp, old)) = BG.take() {
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
    }
    if let Some((_, _, _, dc, bmp, old, _)) = MEM.take() {
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
    }
    // Keep FLY_FONTS across opens (bounded to 4 DPI/style sets) to avoid per-open font churn.
    i18n::glass::canvas_trim();
}

/// Base fonts kept for the life of one open panel, rebuilt if its scale or UI style changes.
unsafe fn paint_fonts() -> [HFONT; 9] {
    let key = (sc(100), style() as u8);
    FLY_FONTS.with_borrow_mut(|slot| {
        if let Some((_, fonts)) = slot.iter().find(|(k, _)| *k == key) {
            return *fonts;
        }
        let (face, gface) = (wide(ui_face()), wide(winrust_common::style::icon_face()));
        let font = |f: &[u16], px: i32, wt: i32| CreateFontW(-sc(px), 0, 0, 0, wt, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
        let fonts = [
            font(&face, 13, 400), font(&face, 12, 400), font(&gface, 16, 400), font(&face, 15, 600), font(&face, 34, 600),
            font(&face, 13, 600), font(&face, 18, 700), font(&gface, 11, 400), font(&face, 12, 600),
        ];
        if slot.len() >= 4 {
            let (_, evicted) = slot.remove(0); // bound cached font sets across repeated DPI/scale changes
            for f in evicted { DeleteObject(f); }
        }
        slot.push((key, fonts));
        fonts
    })
}

/// winrust-rt: the key of a panel's background layer: the window, its size and corners, where it rests (our blur shows
/// the wallpaper under that place), the glass and the theme.
fn bg_key(_hw: HWND, cr: RECT, prad: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (cr.right, cr.bottom, prad, FIN.get()).hash(&mut h);
    (i18n::glass::effective() as u8, i18n::glass::strength(), i18n::glass::accent_tint(), i18n::glass::panel_alpha(), i18n::glass::live_gen()).hash(&mut h);
    if i18n::glass::effective().own() {
        // our blur: the wallpaper's picture and time, and the glass level (its tint), as the bar's own layer key has them
        (format!("{:?}", winrust_common::wallpaper::stamp()), i18n::style::bar_opacity()).hash(&mut h);
    }
    let p = pal();
    (p.bg, p.text, p.dim, p.accent, style() as u8, sc(100)).hash(&mut h);
    h.finish()
}

/// winrust-rt: a panel's corner radius in logical px (the Start models have their own; 0 = square).
fn panel_rad(k: Kind) -> i32 {
    if k == Kind::Start { start::corner() } else { 16 }
}

/// winrust-rt: how far a panel rises into place as it opens (the full-screen Start screen does not move).
fn rise(k: Kind) -> i32 {
    if k == Kind::Start && start::fullscreen() { 0 } else { sc(14) }
}

/// Raw Start input evidence, captured before the state machine handles the message. In particular this distinguishes a
/// missing timer/capture from an unrecognised touch source on RT: synthetic mouse messages, pointer messages and tablet
/// gestures are all visible with their original IDs and Windows' own source/signature for that exact message.
// Finger that currently owns Start's touch press/hold/drag/release. Secondary fingers are claimed too so Windows
// never synthesizes a mouse click from any finger touching Start.
unsafe fn raw_start_input(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM, x: i32, y: i32) {
    let pressing = start::pressing();
    let name = match msg {
        WM_ACTIVATE => "activate",
        WM_SETFOCUS => "set-focus",
        WM_KILLFOCUS => "kill-focus",
        WM_CAPTURECHANGED => "capture-changed",
        WM_LBUTTONDOWN => "left-down",
        WM_LBUTTONUP => "left-up",
        WM_RBUTTONDOWN => "right-down",
        WM_RBUTTONUP => "right-up",
        WM_CONTEXTMENU => "context-menu",
        WM_MOUSEMOVE if pressing => "mouse-move",
        WM_MOUSEWHEEL => "mouse-wheel",
        WM_MOUSEHWHEEL => "mouse-hwheel",
        WM_TIMER if wp == 7 => "timer-7",
        WM_GESTURE | WM_GESTURENOTIFY => "gesture",
        0x0240 => "touch",
        0x0245 if pressing => "pointer-update",
        0x0246 => "pointer-down",
        0x0247 => "pointer-up",
        0x0249 => "pointer-enter",
        0x024A => "pointer-leave",
        0x024B => "pointer-activate",
        0x024C => "pointer-capture-changed",
        0x02C0..=0x02DF => "tablet",
        _ => return,
    };
    use windows_sys::Win32::UI::Input::{GetCurrentInputMessageSource, INPUT_MESSAGE_SOURCE};
    let mut source = INPUT_MESSAGE_SOURCE::default();
    let have = GetCurrentInputMessageSource(&mut source) != 0;
    let extra = GetMessageExtraInfo() as usize;
    let touch = start_touch_source(have, source.deviceType, extra);
    let capture = GetCapture();
    let foreground = GetForegroundWindow();
    start::input_trace(&format!(
        "raw {name} msg=0x{msg:04X} wp=0x{wp:X} lp=0x{lp:X} x={x} y={y} msgtime={} source-have={have} device={} origin={} extra=0x{:08X} touch={touch} capture={capture:p} self={hw:p} foreground={foreground:p} left-async={} pressing={pressing}",
        GetMessageTime(), source.deviceType, source.originId, extra as u32, GetAsyncKeyState(VK_LBUTTON as i32),
    ));
}

/// winrust-rt: the open Start takes the size its model asks for now (the Windows 10 panel while an edge is dragged),
/// staying where it hangs by the bar.
unsafe fn start_fit(hw: HWND) {
    if start::fullscreen() {
        return;
    }
    let (w, h) = (sc(start::size().0), sc(start::size().1));
    let mut cur: RECT = zeroed();
    GetWindowRect(hw, &mut cur);
    if (cur.right - cur.left, cur.bottom - cur.top) == (w, h) {
        return;
    }
    let (x, y) = start::place(w, h);
    FIN.set((x, y));
    SetWindowPos(hw, null_mut(), x + off_x(), y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    if rr(panel_rad(Kind::Start)) > 0 {
        SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(panel_rad(Kind::Start)), rr(panel_rad(Kind::Start))), 1);
    }
    let _part = i18n::glass::scope(i18n::glass::Part::Panels);
    i18n::glass::live_pin(hw, RECT { left: x, top: y, right: x + w, bottom: y + h }); // what is behind its new place
}

unsafe fn start_pointer_press(hw: HWND, x: i32, y: i32, id: u32, flags: u32) {
    if start::item_launching() {
        return; // launch transition already owns the screen; PT_TOUCH stays claimed by the caller's return 0
    }
    START_TOUCH_ID.set(Some(id));
    start::press(x, y, true);
    if start::model() == i18n::style::StartMenu::Win81 && crate::charms::settings::tiles_flags().press_tilt {
        InvalidateRect(hw, null(), 0);
    }
    // Touch keeps implicit pointer capture for the contact's window, so no SetCapture is needed (and its
    // WM_CAPTURECHANGED would cancel the press). Timer 7 runs hold(): tile lift or context menu on release.
    let timer = SetTimer(hw, 7, start::HOLD_MS as u32, None);
    start::input_trace(&format!("pointer-press id={id} at=({x},{y}) flags=0x{flags:X} timer7={timer}"));
}

unsafe fn start_pointer_release_dispatch(hw: HWND, x: i32, y: i32, id: u32) {
    START_TOUCH_ID.set(None);
    KillTimer(hw, 7);
    let hit = start::release(x, y);
    start::input_trace(&format!("pointer-release id={id} at=({x},{y}) released={}", hit.is_some()));
    match hit {
        Some(start::Released::Click(rc, a)) => {
            start::input_trace(&format!("dispatch click action={a:?}"));
            if !start81::tap_intercept(a, rc) {
                run_act(a, rc, x);
            }
        }
        Some(start::Released::Menu(a)) => {
            start::input_trace(&format!("dispatch menu action={a:?}"));
            start_context(hw, a, x, y);
        }
        Some(start::Released::BarHoldDone) => {}
        None => { if !start::item_launching() { start81::outside_tap_if_win81(); } }
    }
    if FLY.get().is_some() {
        match start::active_motion_dirty() {
            Some(r) => { InvalidateRect(hw, &r, 0); }
            None => { InvalidateRect(hw, null(), 0); }
        }
    }
}

unsafe fn start_touch_cancel(hw: HWND, reason: &str) {
    START_TOUCH_ID.set(None);
    KillTimer(hw, 7);
    start::cancel_press();
    start::input_trace(&format!("pointer-cancel ({reason})"));
    if FLY.get().is_some() {
        InvalidateRect(hw, null(), 0);
    }
}

fn start_touch_input() -> bool {
    use windows_sys::Win32::UI::Input::{GetCurrentInputMessageSource, INPUT_MESSAGE_SOURCE};
    unsafe {
        let mut source = INPUT_MESSAGE_SOURCE::default();
        let have = GetCurrentInputMessageSource(&mut source) != 0;
        start_touch_source(have, source.deviceType, GetMessageExtraInfo() as usize)
    }
}

/// Start's press classification: Windows' current input-source API first, with the legacy touch/pen signature as a
/// fallback. Keeping the calculation separate also covers synthetic input in the regression tests.
fn start_touch_source(have_source: bool, device_type: i32, extra_info: usize) -> bool {
    use windows_sys::Win32::UI::Input::{IMDT_PEN, IMDT_TOUCH};
    (have_source && matches!(device_type, IMDT_TOUCH | IMDT_PEN)) || (extra_info as u32 & 0xFFFF_FF00) == 0xFF51_5700
}

/// Pure routing for Start's `WM_POINTER*` messages. Kit 73 device `start-input.log` showed Windows delaying
/// touch-promoted `WM_LBUTTONDOWN` by 1078-2250 ms for holds (`extra=0xFF515785`) and synthesizing it after
/// `WM_POINTERUP` for taps (`extra=0xFF515784/786`), so Start's hold timer armed far too late. Claiming `PT_TOUCH`
/// pointer messages (handling them and returning 0 without `DefWindowProcW`) suppresses that promotion.
fn touch_pointer_step(msg: u32, active: Option<u32>, id: u32, cancelled: bool) -> TouchStep {
    match msg {
        WM_POINTERDOWN => {
            if cancelled || active.is_some() { TouchStep::ClaimOnly } else { TouchStep::Press }
        }
        WM_POINTERUPDATE => {
            if cancelled && active == Some(id) { TouchStep::Cancel } else if active == Some(id) { TouchStep::Drag } else { TouchStep::ClaimOnly }
        }
        WM_POINTERUP => {
            if active == Some(id) { TouchStep::Release } else { TouchStep::ClaimOnly }
        }
        WM_POINTERCAPTURECHANGED => {
            if active == Some(id) { TouchStep::Cancel } else { TouchStep::ClaimOnly }
        }
        _ => TouchStep::PassToDefault,
    }
}

/// The manual keyboard icon: a real show/hide toggle. Text fields use `winrust_common::touch::field_focus` instead.
pub fn touch_keyboard() {
    winrust_common::touch::toggle();
}

/// Files dropped on the open Start panel are added to it; the panel stays open and the new row pulses.
unsafe fn on_files(hw: HWND, hd: HDROP) {
    let n = DragQueryFileW(hd, u32::MAX, null_mut(), 0);
    let mut added = vec![];
    for i in 0..n {
        let len = DragQueryFileW(hd, i, null_mut(), 0) as usize;
        let mut b = vec![0u16; len + 1];
        DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32);
        let path = String::from_utf16_lossy(&b[..len]);
        if start_pin(&path) {
            added.push(std::path::Path::new(&path).file_stem().unwrap_or_default().to_string_lossy().to_string());
        }
    }
    DragFinish(hd);
    note(&match added.len() {
        0 => t!("Уже в Пуске", "Already in Start", ja: "すでにスタートにあります", pt: "Já está no Iniciar", zh: "已在开始菜单中").to_string(),
        1 => format!("Added to Start: {}", added[0]),
        n => format!("Added {n} items to Start"),
    });
    KillTimer(hw, 6);
    InvalidateRect(hw, null(), 0);
    force_fg(hw); // active again, so a later click elsewhere closes it as usual
}

/// Partial hover invalidation for Start (no `hit_rects()` Vec clone per hover change).
unsafe fn invalidate_hover_pair(hw: HWND, old: Option<Act>, new: Option<Act>) {
    for action in [old, new].into_iter().flatten() {
        if let Some(mut rect) = start::rect_for_act(action) {
            let pad = sc(6); // include the hover / keyboard stroke outside the hit rectangle
            rect = RECT { left: rect.left - pad, top: rect.top - pad, right: rect.right + pad, bottom: rect.bottom + pad };
            InvalidateRect(hw, &rect, 0);
        }
    }
}

/// Repaints after a `start::drag` step: only old+new lifted sprite rects when the sprite moved inside its target cell,
/// otherwise the whole Start window (scroll offsets or reflowed tiles affect every visible tile).
unsafe fn invalidate_drag(hw: HWND) {
    match start::take_drag_dirty() {
        Some(rc) if rc.right > rc.left && rc.bottom > rc.top => { InvalidateRect(hw, &rc, 0); }
        _ => { InvalidateRect(hw, null(), 0); }
    }
}

fn arm_start_leave_tracking(hw: HWND) {
    if START_TRACK_LEAVE.replace(true) {
        return;
    }
    unsafe {
        let mut tme = windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
            dwFlags: windows_sys::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
            hwndTrack: hw,
            dwHoverTime: 0,
        };
        windows_sys::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
    }
}

/// Programs that have no Start menu shortcut (a loose loliland.exe): asks rust-search for .exe files matching what is typed
/// and adds them to the app list, where the normal ranking picks them up. Debounced; the panel repaints when they arrive.
fn find_loose_exes(hw: HWND) {
    let q = QUERY.with_borrow(|q| q.trim().to_string());
    let gen_ = EXE_GEN.fetch_add(1, Relaxed) + 1;
    let rs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join(r"rs-search\rs.exe");
    if q.chars().count() < 2 || !rs.is_file() {
        return;
    }
    let hw = hw as isize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if EXE_GEN.load(Relaxed) != gen_ {
            return; // typed on: a newer search is coming
        }
        // straight to the service's pipe: no rs.exe process per query (and no full disk scan when the service is down)
        let found = winrust_common::search::ask_all(&q);
        let mut apps = APPS.lock().unwrap();
        let mut added = false;
        for line in found.iter().filter(|l| l.to_lowercase().ends_with(".exe")).take(12) {
            let w = wide(line);
            if apps.iter().any(|a| a.1 == w) {
                continue;
            }
            let name = std::path::Path::new(line).file_stem().unwrap_or_default().to_string_lossy().to_string();
            apps.push((name, w));
            added = true;
        }
        drop(apps);
        if added {
            unsafe { InvalidateRect(hw as HWND, null(), 0) };
        }
    });
}

fn pinned_load() {
    super::init_pins();
    let next: Vec<String> = std::fs::read_to_string(pin_file()).map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    let mut cur = PINNED.lock().unwrap();
    if *cur != next {
        *cur = next;
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

/// Short status line shown at the bottom of the open panel (Start: "Added to Start: ...").
pub fn note(s: &str) {
    NOTE.set(s.to_string());
}

/// One step of a glide toward `to`: frame-rate independent, about 90% of the way in 160 ms.
fn glide(from: f32, to: f32, dt: f32) -> f32 {
    if i18n::style::reduce_motion() || dt > 100.0 { to } else { to + (from - to) * (-dt / 70.0).exp() }
}

fn inset(rc: RECT, d: i32) -> RECT {
    RECT { left: rc.left + d, top: rc.top + d, right: rc.right - d, bottom: rc.bottom - d }
}

/// The dragged tile takes the target's place; the ones in between move up.
fn moved(mut o: [u8; TILES as usize], tile: u8, onto: u8) -> [u8; TILES as usize] {
    let at = |id: u8| o.iter().position(|&x| x == id);
    if let (Some(a), Some(b)) = (at(tile), at(onto)) {
        if a < b { o[a..=b].rotate_left(1) } else { o[b..=a].rotate_right(1) }
    }
    o
}

/// winrust-rt: how far left the preview panel sits (0 normally): FIN keeps the place it would have, the window is moved.
fn off_x() -> i32 {
    if PREVIEW_OFF.load(Relaxed) { unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) - 20000 } } else { 0 }
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}


/// Top left of grid place `p`, in unscaled pixels.
fn slot(p: usize) -> (i32, i32) {
    (16 + 112 * (p % 3) as i32, 16 + 84 * (p / 3) as i32)
}

/// winrust-rt: the right-click menu of a Start entry (also a finger held on it); true = the panel closed or another
/// menu took over (nothing more to paint).
unsafe fn start_context(hw: HWND, a: Act, x: i32, y: i32) -> bool {
    if start::item_launching() {
        return true; // no context menu may interrupt the retained-tile launch
    }
    start::dismiss_user_card_outside(x, y);
    if start::group_pick_active() {
        return false; // while picking tiles for a new group, right-clicks do not open menus
    }
    if start::model() == i18n::style::StartMenu::Win81 && !start::personalizing() {
        if let Some(gi) = start::group_caption_at(a) {
            start81::group_bar_for_caption(gi);
            InvalidateRect(hw, null(), 0);
            return false;
        }
        if a == Act::Model(start::M_EMPTY_SPACE) {
            start81::group_bar_for_empty();
            InvalidateRect(hw, null(), 0);
            return false;
        }
    }
    if !start::personalizing() && matches!(start::model(), i18n::style::StartMenu::Win10 | i18n::style::StartMenu::Win11 | i18n::style::StartMenu::Win7) {
        if let Some(gi) = start::group_caption_at(a) {
            return start::group_menu(hw, gi, x, y); // context menu on a group caption (never a popup dialog box)
        }
        if a == Act::Model(start::M_EMPTY_SPACE) {
            return start::empty_space_menu(hw, x, y);
        }
    }
    if start::model() == i18n::style::StartMenu::Win11 {
        if let Act::Model(n) = a {
            if start11::is_folder_open_code(n) {
                return start11::folder_menu(hw, start11::folder_index_of_code(n), x, y);
            }
        }
    }
    if start::model() == i18n::style::StartMenu::Win81 && !start::personalizing() && matches!(a, Act::Item(..) | Act::Desktop) {
        start81::select_context(a);
        InvalidateRect(hw, null(), 0);
        return false; // 8.1 selection app bar replaces the native context menu and keeps Start open
    }
    match a {
        Act::Item(l, i) => {
            if start::item_menu(hw, l, i, x, y) {
                close();
                return true;
            }
            false
        }
        Act::Desktop => start81::desktop_menu(hw, x, y),
        Act::Power(2) => {
            let mut at = POINT { x, y };
            ClientToScreen(hw, &mut at);
            crate::restart_menu(if vert() { at.y } else { at.x });
            true
        }
        _ => false,
    }
}





pub(super) fn sync_win81_backdrop() {
    let hw = FH.get();
    if hw.is_null() || FLY.get() != Some(Kind::Start) || start::model() != i18n::style::StartMenu::Win81 {
        return;
    }
    unsafe { apply_win81_backdrop(hw) };
}

unsafe fn apply_win81_backdrop(hw: HWND) {
    // Only explicit "Blur only" turns the fullscreen 8.1 screen into glass (following the active system blur under
    // Part::Panels: see-through DWM kinds use per-pixel Canvas, WinRust's own blurs stay opaque and paint_own).
    let _part = i18n::glass::scope(i18n::glass::Part::Panels);
    let blur_only = start81::blur_only_bg();
    let want_pp = start81::backdrop_glass();
    let changed_pp = want_pp != i18n::glass::is_per_pixel(hw);
    if changed_pp {
        GPU.set(None); // release old swapchain before switching between opaque and per-pixel DWM glass
        i18n::glass::per_pixel(hw, want_pp);
        if !want_pp {
            SetLayeredWindowAttributes(hw, 0, 255, LWA_ALPHA);
        }
    }
    if !want_pp {
        normal_fullscreen(hw);
    }
    if blur_only && want_pp {
        i18n::glass::apply(hw, card());
    } else {
        i18n::glass::solid(hw);
    }
    if blur_only && i18n::glass::effective() == i18n::glass::Glass::Live {
        let mut wr: RECT = zeroed();
        GetWindowRect(hw, &mut wr);
        i18n::glass::live_pin(hw, wr);
    }
    if changed_pp {
        attach_start_gpu(hw);
    }
    InvalidateRect(hw, null(), 0);
}

unsafe extern "system" fn proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp == 3 {
        anim_step(hw); // also for the fading-out ghost window
        return 0;
    }
    if hw != FH.get() {
        return DefWindowProcW(hw, msg, wp, lp); // ghost or a window still being created
    }
    if msg == i18n::style::msg() {
        i18n::style::reload();
        gpu::scene::clear_caches();
        if crate::opt(crate::Opt::TileStart) != 0 && open_sig() != OPEN_SIG.with(|c| c.load(Relaxed)) {
            close_now(); // model or glass changed in Settings: avoid reallocating GPU before closing
            return 0;
        }
        start81::reload_person_from_store();
        if FLY.get() == Some(Kind::Start) && start::model() == i18n::style::StartMenu::Win81 {
            apply_win81_backdrop(hw);
        }
        return 0;
    }
    let Some(k) = FLY.get() else { return DefWindowProcW(hw, msg, wp, lp) };
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    if k == Kind::Start {
        raw_start_input(hw, msg, wp, lp, x, y);
    }
    match msg {
        WM_NCDESTROY => {
            GPU.set(None); // also clean up if Windows destroys Start outside our close() path
            return DefWindowProcW(hw, msg, wp, lp);
        }
        WM_PAINT => paint(hw, k),
        WM_ERASEBKGND => return 1,
        WM_ACTIVATE if wp & 0xffff == 0 && !PREVIEW.load(Relaxed) => {
            // A charm pane (switcher, search, etc.) activates while Start is open: keep Start open so the user can
            // use both at once; charms close themselves when the user swipes again or clicks elsewhere.
            if k == Kind::Start && (super::charms::open_pane().is_some() || super::charms::settings::modal()) {
                return 0; // also stay open while a Personalize modal file picker is up (even if pane flag flickers)
            }
            // winrust-rt: the on-screen keyboard takes the activation when it appears (a tap in a text field asks for
            // it): that is not a click outside, so the panel stays and takes the keys back once the keyboard has
            // settled (timer 9 decides; a real click elsewhere still closes it). Kit 70: the search field's keyboard
            // closed Start, and with it the search, before a key could be typed.
            if winrust_common::touch::keyboard_took_activation(lp) {
                KBTRIES.set(0);
                SetTimer(hw, 9, winrust_common::touch::REFOCUS_MS, None);
                return 0;
            }
            // A file drag that began elsewhere (desktop icon, folder window) deactivates this panel with the button still
            // down: keep Start open so the drop can land on it, and close once the button is up (timer 6).
            if k == Kind::Start && GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
                SetTimer(hw, 6, 150, None);
            } else {
                DEACT.set((Some(k), now_ms()));
                close();
            }
        }
        WM_ACTIVATE if k == Kind::Start => {
            // Reactivating topmost Start puts it above non-owned topmost panes in Z-order: lift open panes back above.
            crate::charms::lift_open_panes_above_start();
        }
        WM_TIMER if wp == 9 => {
            // winrust-rt: the on-screen keyboard took the activation (see WM_ACTIVATE)
            use winrust_common::touch::{REFOCUS_MS, Refocus, refocus_step};
            KillTimer(hw, 9);
            let fg = GetForegroundWindow();
            let keyboard = winrust_common::touch::is_keyboard_window(fg);
            let busy = winrust_common::touch::field_busy();
            match refocus_step(fg == hw, keyboard, busy, KBTRIES.get()) {
                Refocus::Settled => {}
                Refocus::Again => {
                    if keyboard && !busy {
                        winrust_common::fg::soft(hw); // no Alt injection into the keyboard window
                    }
                    KBTRIES.set(KBTRIES.get() + 1);
                    SetTimer(hw, 9, REFOCUS_MS, None);
                }
                Refocus::Close => {
                    DEACT.set((Some(k), now_ms()));
                    close();
                }
            }
        }
        WM_TIMER if wp == 6 => {
            if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
                KillTimer(hw, 6);
                if GetForegroundWindow() != hw {
                    close();
                }
            }
        }
        WM_DROPFILES => on_files(hw, wp as HDROP),
        WM_CAPTURECHANGED => {
            MPAN.set(None);
            DRAG.set(0);
            TILE_GRAB.set(None);
            if k == Kind::Start && START_TOUCH_ID.get().is_none() {
                KillTimer(hw, 7);
                start::cancel_press(); // winrust-rt: a lost capture ends the press (mouse; touch uses pointer messages)
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_POINTERACTIVATE if k == Kind::Start => return PA_NOACTIVATE as LRESULT,
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED if k == Kind::Start => {
            use windows_sys::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_FLAG_CANCELED, POINTER_INFO};
            let id = (wp & 0xFFFF) as u32;
            let mut pi = POINTER_INFO::default();
            if GetPointerInfo(id, &mut pi) == 0 {
                return 0; // unknown pointer: still claim rather than hand touch promotion a partial sequence
            }
            if pi.pointerType != PT_TOUCH {
                return DefWindowProcW(hw, msg, wp, lp); // mouse / pen keep their normal message paths
            }
            let cancelled = pi.pointerFlags & POINTER_FLAG_CANCELED != 0;
            let mut pt = pi.ptPixelLocation;
            ScreenToClient(hw, &mut pt);
            match touch_pointer_step(msg, START_TOUCH_ID.get(), id, cancelled) {
                TouchStep::Press => start_pointer_press(hw, pt.x, pt.y, id, pi.pointerFlags),
                TouchStep::Drag => {
                    if start::pressing() {
                        let moved = start::drag(pt.x, pt.y);
                        if moved || start::vswiping() {
                            if !start::vswiping() {
                                start_fit(hw);
                            }
                            arm_frame(hw); // one composed-frame request, not a new 10 ms timer for every pointer packet
                        }
                    }
                }
                TouchStep::Release => start_pointer_release_dispatch(hw, pt.x, pt.y, id),
                TouchStep::Cancel => start_touch_cancel(hw, "pointer-canceled"),
                TouchStep::ClaimOnly | TouchStep::PassToDefault => {}
            }
            return 0; // claim PT_TOUCH: DefWindowProcW is never called, so no promoted mouse button messages
        }
        WM_CANCELMODE if k == Kind::Start => {
            start_touch_cancel(hw, "WM_CANCELMODE");
            return 0;
        }
        // winrust-rt: Start times a finger's hold itself (a held tile lifts and can be moved; anything else opens its
        // menu when the finger goes up), so Windows must not wait for its own press-and-hold: the press comes at once
        0x02CC /* WM_TABLET_QUERYSYSTEMGESTURESTATUS */ if k == Kind::Start => return 1, // TABLET_DISABLE_PRESSANDHOLD
        WM_TIMER if wp == 7 => {
            KillTimer(hw, 7);
            if k == Kind::Start && start::hold() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_SETCURSOR if k == Kind::Start => {
            // winrust-rt: the Windows 10 panel's free edges resize it
            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            match start::edge_at(pt.x, pt.y) {
                0 => return DefWindowProcW(hw, msg, wp, lp),
                e => {
                    SetCursor(LoadCursorW(null_mut(), if e == 1 { IDC_SIZENS } else { IDC_SIZEWE }));
                    return 1;
                }
            }
        }
        WM_START_ICONS if k == Kind::Start => {
            start81::invalidate_scroll_reuse();
            if !ICON_REDRAW.get() && SetTimer(hw, 8, 32, None) != 0 { ICON_REDRAW.set(true); }
        }
        WM_TIMER if wp == 8 && k == Kind::Start => {
            KillTimer(hw, 8);
            ICON_REDRAW.set(false);
            InvalidateRect(hw, null(), 0);
        }
        WM_TIMER if wp == 2 => {
            if !FRAME_PENDING.replace(false) {
                return 0; // a queued frame that was cancelled while closing or settling
            }
            if k == Kind::Start && start::finish_animated_item() {
                close();
                return 0;
            }
            if k == Kind::Start {
                let touch_moved = start::touch_frame_pending();
                if touch_moved {
                    if let Some(r) = start::touch_motion_dirty() {
                        InvalidateRect(hw, &r, 0);
                    } else {
                        InvalidateRect(hw, null(), 0);
                    }
                    start::clear_touch_frame_dirty();
                } else if BUSY.get() {
                    if let Some(r) = start::take_fade_dirty_for_timer() {
                        InvalidateRect(hw, &r, 0);
                    } else {
                        InvalidateRect(hw, null(), 0);
                    }
                } else {
                    stop_frame(hw);
                }
            } else {
                InvalidateRect(hw, null(), 0);
            }
        }
        windows_sys::Win32::UI::Controls::WM_MOUSELEAVE if k == Kind::Start => {
            START_TRACK_LEAVE.set(false);
            let old = OVER.take();
            if old.is_some() {
                invalidate_hover_pair(hw, old, None);
            }
            return 0;
        }
        WM_TIMER => {
            // winrust-rt: Start paints again only when something changed (start::tick); hover, keys and clicks paint
            // by themselves. It repainted every second, the full-screen 8.1 screen included.
            if k == Kind::Start && !start::tick() {
                return 0;
            }
            
            
            // winrust-rt: the brightness slider appears once the brightness was read (its own thread, after the panel
            // opened): the panel grows with it like the Wi-Fi one, instead of cutting off the player at its bottom
            if k == Kind::Quick {
                if crate::TICK.get() % 4 == 0 {
                    crate::quick::refresh(); // cached tile states; never enumerate processes or read the registry in paint
                }
                let (w, h) = (sc(size(k).0), sc(size(k).1));
                let mut cur: RECT = std::mem::zeroed();
                GetWindowRect(hw, &mut cur);
                if cur.bottom - cur.top != h {
                    let (x, _) = FIN.get();
                    let y = pop_y(h);
                    FIN.set((x, y));
                    SetWindowPos(hw, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(16), rr(16)), 1);
                }
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_MOUSEMOVE => {
            if k == Kind::Start && start::pressing() {
                match start::mouse_move_press_action(START_TOUCH_ID.get().is_some(), start::press_is_touch(), wp & 0x0001 != 0) {
                    1 => start::cancel_press(),
                    2 if start::drag(x, y) => {
                        start_fit(hw);
                        invalidate_drag(hw);
                    }
                    _ => {}
                }
            }
            arm_start_leave_tracking(hw);
            let o = act_at(k, x, y).map(|a| a.1);
            let old = OVER.replace(o);
            if old != o {
                invalidate_hover_pair(hw, old, o);
            }
        }
        WM_LBUTTONDOWN if k == Kind::Start => {
            if START_TOUCH_ID.get().is_some() {
                return 0; // a finger press is already handled via WM_POINTER*; never press twice
            }
            if start::item_launching() {
                return 0; // do not grab capture or hold timer during the tile launch transition
            }
            // Start acts on release. Arm our hold timer for every press, not only when the input-source APIs recognize
            // touch: some RT 8.1 touch drivers synthesize an ordinary left-button message. Since Start disables the
            // shell's own press-and-hold gesture below, gating this timer on that classification left no hold path at all.
            // A long left-mouse press gets the same useful menu / lift behavior; ordinary clicks and drags are unchanged.
            let touch = start_touch_input();
            start::press(x, y, touch);
            if start::model() == i18n::style::StartMenu::Win81 && crate::charms::settings::tiles_flags().press_tilt {
                InvalidateRect(hw, null(), 0);
            }
            let previous = SetCapture(hw);
            let timer = SetTimer(hw, 7, start::HOLD_MS as u32, None); // start::hold
            start::input_trace(&format!("capture-arm previous={previous:p} now={:p} timer7={timer}", GetCapture()));
        }
        WM_LBUTTONUP if k == Kind::Start => {
            if START_TOUCH_ID.get().is_some() {
                return 0;
            }
            // winrust-rt: the press first - ReleaseCapture sends WM_CAPTURECHANGED at once, which ends a press
            let killed = KillTimer(hw, 7);
            start::input_trace(&format!("timer7-kill result={killed}"));
            let hit = start::release(x, y);
            let released = ReleaseCapture();
            start::input_trace(&format!("capture-release result={released} now={:p}", GetCapture()));
            match hit {
                Some(start::Released::Click(rc, a)) => {
                    start::input_trace(&format!("dispatch click action={a:?}"));
                    if !start81::tap_intercept(a, rc) {
                        run_act(a, rc, x);
                    }
                }
                Some(start::Released::Menu(a)) => {
                    start::input_trace(&format!("dispatch menu action={a:?}"));
                    if start_context(hw, a, x, y) {
                        return 0;
                    }
                }
                Some(start::Released::BarHoldDone) => {}
                None => { start81::outside_tap_if_win81(); }
            }
            if FLY.get().is_some() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_LBUTTONDOWN => return 0,
        WM_RBUTTONUP => {
            match (k, act_at(k, x, y)) {
                (Kind::Start, Some((_, a))) => { if start_context(hw, a, x, y) { return 0; } }
                (Kind::Start, None) => { if start_context(hw, Act::Model(start::M_EMPTY_SPACE), x, y) { return 0; } }
                _ => {}
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_LBUTTONUP => return 0,
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            let delta = (wp >> 16) as i16 as i32;
            let touchpad = crate::wheelrouter::touchpad_wheel_active(delta, false, now_ms());
            if start::wheel_at_source(delta, false, touchpad, pt.x, pt.y) {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_MOUSEHWHEEL if k == Kind::Start => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            let delta = (wp >> 16) as i16 as i32;
            let _ = crate::wheelrouter::touchpad_wheel_active(delta, true, now_ms());
            if start::wheel_at_source(delta, true, true, pt.x, pt.y) {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_KEYDOWN if k == Kind::Start => {
            // winrust-rt: arrows, Home and End move the focus through the model's entries (start.rs)
            if start::key(wp as u32) {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_CHAR => {
            let c = wp as u32;
            if k == Kind::Start && start::rename_char(c) {
                // winrust-rt: a tile group's caption is being typed
            } else if c == 27 {
                if CTX.with_borrow(|c| c.is_some()) {
                    CTX.set(None);
                } else if PASS.with_borrow(|p| p.is_some()) {
                    PASS.set(None);
                } else if k == Kind::Start && start::escape() {
                    // winrust-rt: the power choices close first, then all apps goes back home
                } else if k == Kind::Start && QUERY.with_borrow(|q| !q.is_empty()) {
                    QUERY.set(String::new()); // Esc clears the search first, the next one closes
                    SCROLL.set(0);
                    SEL.set(0);
                    start::query_changed();
                } else {
                    close();
                    return 0;
                }
            }   else if k == Kind::Start && start::personalizing() && c != 13 {
                // The 8.1 customization pane has no search field: ordinary keys must not expose Start's results below it.
            } else if k == Kind::Start && start81::appbar_open() {
                // Selection app bar open: Enter / typed letters stay on the selection until it is dismissed.
            } else if k == Kind::Start {
                if c == 13 {
                    // winrust-rt: Enter runs the model's focused entry (the best result while typing)
                    if let Some(a) = start::focused() {
                        run_act(a, RECT { left: 0, top: 0, right: 0, bottom: 0 }, 0);
                        if FLY.get().is_none() {
                            return 0;
                        }
                    }
                } else {
                    let before = QUERY.with_borrow(|q| q.clone());
                    QUERY.with_borrow_mut(|q| {
                        let all = SELALL.replace(false);
                        if c == 1 {
                            SELALL.set(!q.is_empty()); // Ctrl+A
                        } else if c == 127 {
                            // Ctrl+Backspace: the last word
                            if all { q.clear() } else { let t = q.trim_end().len(); q.truncate(q[..t].rfind(' ').map_or(0, |i| i + 1)); }
                        } else if c == 8 {
                            if all { q.clear() } else { q.pop(); }
                        } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                            if all { q.clear() }
                            q.push(ch);
                        }
                    });
                    // winrust-rt: only when the text changed (Tab, Ctrl+A and other keys leave the scroll and the focus)
                    if QUERY.with_borrow(|q| *q != before) {
                        SCROLL.set(0);
                        SEL.set(0);
                        start::query_changed();
                        find_loose_exes(hw);
                    }
                }
            }
            InvalidateRect(hw, null(), 0);
        }
        _ => return DefWindowProcW(hw, msg, wp, lp),
    }
    0
}

fn allow_partial_dc(
    cache_ready: bool,
    has_canvas: bool,
    is_start: bool,
    first_frame_pending: bool,
    has_gpu: bool,
    is_win81: bool,
    valid_rc: bool,
) -> bool {
    cache_ready
        && !has_canvas
        && is_start
        && !first_frame_pending
        && !has_gpu
        && { let _ = is_win81; valid_rc }
}

unsafe fn paint(hw: HWND, k: Kind) {
    let fly_paint_t0 = std::time::Instant::now();
    let _profile = (k == Kind::Start).then(|| start_profile::span(start_profile::Phase::Fly)).flatten();
    let prepare = (k == Kind::Start).then(|| start_profile::span(start_profile::Phase::Prepare)).flatten();
    let _part = i18n::glass::scope(if k == Kind::Menu { i18n::glass::Part::Menus } else { i18n::glass::Part::Panels }); // winrust-rt
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hw, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(hw, &mut cr);
    BUSY.set(false);
    // winrust-rt: see-through glass: drawn per pixel (glass.rs Canvas), so text and icons stay solid over the blur
    let mut canvas = if i18n::glass::is_per_pixel(hw) { i18n::glass::Canvas::new(wdc, cr.right, cr.bottom) } else { None };
    // winrust-rt: without per-pixel glass the panel paints into the memory DC of its last paint (same window and size).
    // Only that already complete bitmap can serve a dirty paint; a new memory DC / per-pixel canvas is uninitialized.
    if canvas.is_none() && k == Kind::Start && GPU.with_borrow(|slot| slot.as_ref().is_some_and(|p| p.is_alpha())) {
        GPU.set(None);
        start::open_trace("gpu-alpha-canvas-unavailable fallback=gdi");
    }
    let dib = k == Kind::Start && has_opaque_gpu();
    let matches_mem = |m: &(HWND, i32, i32, HDC, HBITMAP, HGDIOBJ, *mut u8)| {
        m.0 == hw && m.1 == cr.right && m.2 == cr.bottom && dib == !m.6.is_null()
    };
    let cache_ready = canvas.is_none() && MEM.with_borrow(|m| m.as_ref().is_some_and(matches_mem));
    let dc = match &canvas {
        Some(c) => c.dc,
        None => match MEM.with_borrow(|m| m.as_ref().filter(|m| matches_mem(m)).map(|m| m.3)) {
            Some(d) => d,
            None => {
                if let Some((_, _, _, d, b, o, _)) = MEM.take() {
                    SelectObject(d, o);
                    DeleteObject(b as _);
                    DeleteDC(d);
                }
                let d = CreateCompatibleDC(wdc);
                let (mut b, mut bits) = if dib { crate::mac::dib(wdc, cr.right, cr.bottom) } else { (CreateCompatibleBitmap(wdc, cr.right, cr.bottom), null_mut()) };
                if b.is_null() || (dib && bits.is_null()) {
                    if !b.is_null() { DeleteObject(b as _); }
                    if dib {
                        GPU.set(None);
                        start::open_trace("gpu-stage-unavailable stage=cpu-staging-dib fallback=gdi");
                    }
                    b = CreateCompatibleBitmap(wdc, cr.right, cr.bottom);
                    bits = null_mut();
                }
                let o = SelectObject(d, b as _);
                MEM.set(Some((hw, cr.right, cr.bottom, d, b, o, bits as *mut u8)));
                d
            }
        },
    };
    let prad = panel_rad(k); // winrust-rt: the Start models have their own corners
    let use_bg_cache = !(k == Kind::Start && start::fullscreen());
    let bg_cache_key = use_bg_cache.then(|| bg_key(hw, cr, prad));
    let bg_hit = !use_bg_cache || bg_cache_key.is_some_and(|key| BG.with_borrow(|b| b.as_ref().is_some_and(|b| b.0 == key)));
    let partial_dc = allow_partial_dc(
        cache_ready && bg_hit,
        canvas.is_some(),
        k == Kind::Start,
        GPU_FIRST_FRAME_PENDING.get(),
        has_gpu(),
        start::model() == i18n::style::StartMenu::Win81,
        ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top,
    );
    if k == Kind::Start && start::fullscreen() && !partial_dc {
        SelectClipRgn(wdc, null_mut()); // BeginPaint may carry the partial request even though this pass paints the first full frame
    }
    let dirty_clip = if partial_dc {
        // Hover invalidates only the old/new entry. This DC and bitmap live beyond WM_PAINT: the clip must not leak into
        // the next paint, or every later frame is intersected with an older hover/content rectangle.
        let saved = SaveDC(dc);
        IntersectClipRect(dc, ps.rcPaint.left, ps.rcPaint.top, ps.rcPaint.right, ps.rcPaint.bottom);
        saved
    } else {
        0
    };
    // Shared GDI+ graphics for Start's tiles/rings of this pass; dropped before RestoreDC and present below.
    // Kept to Kind::Start so other panels' SelectClipRgn glass setup never interacts with a live GpGraphics.
    let paint_g = if k == Kind::Start { Some(unsafe { host_begin_paint_g(dc) }) } else { None };
    // winrust-rt: the background layer, copied from the last paint while nothing it depends on changed. The full-screen
    // Start screen has none: the 8.1 model draws (and keeps) its own background over the whole screen.
    if let Some(key) = bg_cache_key {
        let kept = BG.with_borrow(|b| b.as_ref().filter(|b| b.0 == key).map(|b| b.1));
        if let Some(src) = kept {
            BitBlt(dc, 0, 0, cr.right, cr.bottom, src, 0, 0, SRCCOPY);
        } else {
            fill(dc, cr, if style().light() { mix(pal().bg, pal().dim, 0.3) } else { mix(pal().bg, pal().text, 0.12) }, sc(prad));
            fill(dc, inset(cr, 1), pal().bg, sc(prad));
            if i18n::glass::effective().own() {
                // winrust-rt: our own blur inside the border, at the panel's resting place (it rises into place while it fades in)
                let (x, y) = FIN.get();
                let rg = CreateRoundRectRgn(1, 1, cr.right, cr.bottom, rr(prad), rr(prad));
                SelectClipRgn(dc, rg);
                i18n::glass::paint_own(dc, RECT { left: x, top: y, right: x + cr.right, bottom: y + cr.bottom }, pal().bg, style().light());
                SelectClipRgn(dc, null_mut());
                DeleteObject(rg as _);
            }
            winrust_common::style::backdrop(dc, inset(cr, 1), sc(100) as f32 / 100.0);
            // kept for the next paint (a section like the canvas's when there is one: the copy is exact)
            if let Some((_, d, b, o)) = BG.take() {
                SelectObject(d, o);
                DeleteObject(b as _);
                DeleteDC(d);
            }
            let d = CreateCompatibleDC(dc);
            let b = CreateCompatibleBitmap(dc, cr.right, cr.bottom);
            let o = SelectObject(d, b as _);
            GdiFlush();
            BitBlt(d, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
            BG.set(Some((key, d, b, o)));
        }
    }
    if k == Kind::Start && start::fullscreen() && canvas.is_some() {
        // Per-pixel full-screen Start: a clean flat base under the glass; start81 skips its opaque wallpaper background.
        fill(dc, cr, card(), 0);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot(); // what is still this background at the end is glass
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let [f_txt, f_small, f_glyph, f_title, f_big, f_semi, f_head, f_gs, f_label] = paint_fonts();
    let card = card();
    let of = SelectObject(dc, f_txt);
    let (w, h) = size(k);
    let over = OVER.get();
    let hot = |a: Act| over == Some(a);
    // hover highlight that fades; the key is the element's position (flyout keys start at 1_000_000)
    let g = |a: Act, rc: RECT, from: u32, to: u32, rad: i32| glow(dc, rc.top * 4096 + rc.left + 1_000_000, hot(a), rc, from, to, rad);
    let (vol, muted) = VOL.get();
    drop(prepare);

    match k {
        Kind::Start => {
            // winrust-rt: the chosen model paints itself and lays out its hit rects (start.rs)
            let fonts = start::Fonts::new(f_txt, f_small, f_glyph, f_title, f_big, f_semi, f_head, f_label);
            GPU_FRAME_PRESENTED.set(false);
            start::set_per_pixel_tiles(canvas.is_some());
            start::paint(dc, cr, &fonts);
            SelectObject(dc, f_txt); // a model's extra font may be selected: put a base font back before Fonts drops it
        }
        _ => {}
    }

    drop(paint_g); // flush and release shared GDI+ graphics into `dc` before RestoreDC / present BitBlt
    if partial_dc {
        RestoreDC(dc, dirty_clip);
    }
    let present = (k == Kind::Start).then(|| start_profile::span(start_profile::Phase::Present)).flatten();
    let mut gpu_presented = false;
    let mut need_full_gdi_repaint = false;
    match canvas.as_mut() {
        Some(c) => {
            if k == Kind::Start && GPU_FRAME_PRESENTED.take() {
                start::set_per_pixel_tiles(false);
                // Stage 2/3 scene already cleared to straight DWM tint and presented on DirectComposition.
                PatBlt(wdc, 0, 0, cr.right, cr.bottom, BLACKNESS);
                gpu_presented = true;
            } else {
                let tiles = start::take_glass_tiles();
                start::set_per_pixel_tiles(false);
                i18n::glass::diag_note(&format!("start paint model={:?} fullscreen={} pp=true glass_eff={:?} panel_a={} tiles={} tint_lvl={}", start::model(), start::fullscreen(), i18n::glass::effective(), i18n::glass::panel_glass_alpha(), tiles.len(), i18n::style::bar_opacity()));
                c.matte_with_tiles(i18n::glass::panel_glass_alpha(), &tiles, start::glass_tile_rad());
                let fade = if hw == GHOST.get().0 { GFADE.get() } else if hw == FH.get() { PFADE.get() } else { 255 };
                c.fade(fade);
                let result = if k == Kind::Start {
                    let _span = start_profile::span(start_profile::Phase::GpuPresent);
                    with_gpu(|p| p.present(c.premultiplied_bytes(), cr.right as u32, cr.bottom as u32))
                } else { None };
                match result {
                    Some(std::result::Result::Ok(())) => {
                        // The accent backdrop remains on the HWND, underneath the composition visual.
                        PatBlt(wdc, 0, 0, cr.right, cr.bottom, BLACKNESS);
                        gpu_presented = true;
                    }
                    Some(Err(e)) => {
                        start::open_trace(&format!("gpu-alpha-present-error {e} fallback=gdi"));
                        GPU.set(None);
                        i18n::glass::present(wdc, c, 255);
                    }
                    None => i18n::glass::present(wdc, c, 255),
                }
            }
        }
        None => {
            if k == Kind::Start && GPU_FRAME_PRESENTED.take() {
                gpu_presented = true;
                // Stage 2/3 scene already drew & presented directly on GPU.
            } else {
                let out = if partial_dc { ps.rcPaint } else { cr };
                let bits = MEM.with_borrow(|m| m.as_ref().filter(|m| m.0 == hw && m.1 == cr.right && m.2 == cr.bottom).map(|m| m.6)).unwrap_or(null_mut());
                let mut presented = false;
                let len = (cr.right as usize).checked_mul(cr.bottom as usize).and_then(|n| n.checked_mul(4));
                if k == Kind::Start && !bits.is_null() && cr.right > 0 && cr.bottom > 0 && len.is_some() {
                    GdiFlush(); // the D2D upload must see every finished GDI/GDI+ pixel
                    let pixels = std::slice::from_raw_parts(bits, len.unwrap_or(0));
                    let dirty = partial_dc.then(|| (
                        out.left.max(0) as u32,
                        out.top.max(0) as u32,
                        out.right.max(0) as u32,
                        out.bottom.max(0) as u32,
                    ));
                    let gpu_span = start_profile::span(start_profile::Phase::GpuPresent);
                    let result = GPU.with_borrow_mut(|slot| slot.as_mut().map(|p| p.present_rect(pixels, cr.right as u32, cr.bottom as u32, dirty)));
                    drop(gpu_span);
                    match result {
                        Some(std::result::Result::Ok(())) => { presented = true; gpu_presented = true; }
                        Some(std::result::Result::Err(e)) => {
                            start::open_trace(&format!("gpu-present-error {e} fallback=gdi"));
                            GPU.set(None); // retry initialization on the next open, not on every scrolling frame
                            if partial_dc {
                                need_full_gdi_repaint = true;
                            }
                        }
                        None => {}
                    }
                } else if k == Kind::Start && has_gpu() {
                    start::open_trace("gpu-present-unavailable stage=cpu-frame fallback=gdi");
                }
                if !presented {
                    BitBlt(wdc, out.left, out.top, out.right - out.left, out.bottom - out.top, dc, out.left, out.top, SRCCOPY);
                }
            }
        }
    }
    SelectObject(dc, of);
    drop(canvas); // (the memory DC without per-pixel glass is kept in MEM for the next paint)
    if present.is_some() { GdiFlush(); }
    drop(present);
    if k == Kind::Start {
        if gpu_presented && GPU_FIRST_FRAME_PENDING.replace(false) {
            start::open_trace("gpu-first-frame-presented");
        }
        if let Some(t0) = OPEN_FIRST_T0.get().filter(|_| OPEN_FIRST_HW.get() == hw as isize) {
            OPEN_FIRST_T0.set(None);
            if !gpu_presented && crate::opt(crate::Opt::StartGpu) != 0 && (start::fullscreen() || i18n::glass::is_per_pixel(hw)) {
                start::open_trace(&format!("gpu-first-frame-fallback per_pixel={} attached={} fallback=gdi",
                    i18n::glass::is_per_pixel(hw), has_gpu()));
            }
            start::open_trace(&format!(
                "open-first-presented total_ms={:.1} paint_ms={:.1} presenter={}",
                t0.elapsed().as_secs_f64() * 1000.0,
                fly_paint_t0.elapsed().as_secs_f64() * 1000.0,
                if gpu_presented { "gpu" } else { "gdi" }
            ));
        }
    }
    if BUSY.get() || start::touch_frame_pending() {
        // The shared pacer posts after the next composed frame; Present(1) remains the GPU's only other sync point.
        arm_frame(hw);
    } else {
        stop_frame(hw);
    }
    EndPaint(hw, &ps);
    if need_full_gdi_repaint {
        InvalidateRect(hw, null(), 0);
    }
}

pub(crate) unsafe fn open_start_window() {
    let k = Kind::Start;
    // The panel counts as open only while its window is alive: Alt+F4 (or anything else destroying the window behind our
    // back) leaves the state saying "open", and then every Win press would only "close" a dead window and never open a new
    // one — the button looks dead until the bar restarts.
    if FLY.get() == Some(k) && unsafe { IsWindow(FH.get()) } != 0 {
        return close();
    }
    // No debounce here: a Win press right after the panel closed (or while it is still fading out) must open it. The bar is
    // WS_EX_NOACTIVATE, so the click that closes the panel never comes back as a second toggle of its own.
    close();
    unsafe {
        let open_t0 = std::time::Instant::now();
        HV.with_borrow_mut(|m| m.retain(|k, _| *k < 1_000_000)); // flyout keys are >= 1_000_000: no stale glow from the last panel
        CTX.set(None);
        QUERY.set(String::new());
        SELALL.set(false);
        SCROLL.set(0);
        SEL.set(0);
        PASS.set(None);
        NOTE.set(String::new());
        CONFIRM.set(-1);
        OVER.set(None);
        DRAG.set(0);
        TILE_GRAB.set(None);
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        CAL.set((t.wYear as i32, t.wMonth as i32));

                ICON_REDRAW.set(false);
                crate::charms::settings::load_tiles_flags_from_disk();
                start::begin(); // winrust-rt: the chosen model, a fresh state (start.rs)
                pinned_load(); // the search card (rs-launcher) can add to this list from another process
                start::open_trace(&format!("open-begin-done ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
                let list_px = match start::model() {
                    winrust_common::style::StartMenu::Win81 => sc(26),
                    winrust_common::style::StartMenu::Win10 => sc(32),
                    winrust_common::style::StartMenu::Win11 => sc(24),
                    winrust_common::style::StartMenu::Win7 => sc(20),
                };
                super::maybe_reload_apps(list_px);
            
        // winrust-rt: the full-screen Start screen takes the monitor's exact size
        let fullscreen_start = k == Kind::Start && start::fullscreen();
        let (w, h) = if fullscreen_start {
            let s = start::screen();
            (s.right - s.left, s.bottom - s.top)
        } else {
            (sc(size(k).0), sc(size(k).1))
        };
        let sm = start::screen();
        let sw = (sm.right - sm.left).max(1);
        let x = if vert() { if k == Kind::Start { sm.left } else { side_x(w) } } else { match k {
            Kind::Start => if i18n::style::start_left() || i18n::style::align_left() { sm.left + sc(8) } else { sm.left + (sw - w) / 2 },
            Kind::Menu => MENU_X.get().min(sw - w - sc(8)).max(sc(8)),
            _ => sw - w - sc(8),
        } };
        ensure_class();
        let class = wide(HOST_CLASS);
        // min/max, not clamp: a page taller than the screen (the bar page at 150 %) made clamp panic and the menu never
        // showed on a side bar (#271)
        let fy = if vert() && k == Kind::Menu { (MENU_X.get() - h / 2).min(GetSystemMetrics(SM_CYSCREEN) - h - sc(8)).max(sc(8)) } else { pop_y(h) }; // above the bar (below it at the top of the screen)
        let (x, fy) = if k == Kind::Start { start::place(w, h) } else { (x, fy) }; // winrust-rt: where the model opens
        // winrust-rt: a preview never takes the focus (a server test must not take the keys of the session it runs in)
        let preview = PREVIEW.load(Relaxed);
        // Opaque full-screen 8.1 Start shows its painted pixels directly on frame 1 (no invisible LWA_ALPHA=0 phase,
        // no 100 ms alpha ramp competing with the first full-screen paint and icon worker).
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | (if fullscreen_start { 0 } else { WS_EX_LAYERED }) | if preview { WS_EX_NOACTIVATE } else { 0 };
        let hw = CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP, x + off_x(), fy + rise(k), w, h, null_mut(), null_mut(), GetModuleHandleW(null()), null());
        // winrust-rt: see-through glass draws the panel per pixel (solid text over the blur, glass.rs); else one alpha
        let _part = i18n::glass::scope(if k == Kind::Menu { i18n::glass::Part::Menus } else { i18n::glass::Part::Panels });
        // Windowed panels follow global glass. Fullscreen 8.1 follows the active system blur (`Part::Panels`) when its
        // explicit Blur-only choice is on (per-pixel for DWM see-through kinds, opaque `paint_own` for WinRust blurs);
        // ordinary patterns stay opaque and eligible for the opt-in GPU presenter.
        let blur_only = k == Kind::Start && start::model() == i18n::style::StartMenu::Win81 && start81::blur_only_bg();
        let pp = if k == Kind::Start && start::model() == i18n::style::StartMenu::Win81 {
            start81::backdrop_glass()
        } else {
            !fullscreen_start && i18n::glass::per_pixel_now()
        };
        if pp || !fullscreen_start {
            i18n::glass::per_pixel(hw, pp);
        } else {
            normal_fullscreen(hw);
        }
        PFADE.set(if fullscreen_start { 255 } else { 0 }); // full-screen 8.1 per-pixel shows at once (no 4K fade loop)
        if !pp && !fullscreen_start {
            SetLayeredWindowAttributes(hw, 0, 0, LWA_ALPHA); // starts invisible, anim_step fades it in
        }
        if blur_only && pp {
            i18n::glass::apply(hw, card());
        } else if fullscreen_start {
            i18n::glass::solid(hw);
        } else {
            i18n::glass::apply(hw, card()); // winrust-rt: this Windows' glass behind the panel
        }
        i18n::glass::diag_note(&format!("open host model={:?} fullscreen={fullscreen_start} pp={pp} glass={} eff={:?} panels_on={}", start::model(), i18n::glass::glass().name(), i18n::glass::effective(), i18n::glass::part_on(i18n::glass::Part::Panels)));
        if k == Kind::Start {
            // accept file drops (an app dragged onto the panel is added to Start); the bar may be elevated, so lift UIPI for them
            DragAcceptFiles(hw, 1);
            for m in [WM_DROPFILES, 0x49 /* WM_COPYGLOBALDATA */, WM_COPYDATA] {
                ChangeWindowMessageFilterEx(hw, m, MSGFLT_ALLOW, null_mut());
            }
        }
        start::set_target_mon(None); // consumed: later primary-bar opens go back to the main bar
        OPEN_SIG.with(|c| c.store(open_sig(), Relaxed));
        FIN.set((x, fy));
        i18n::glass::live_pin(hw, RECT { left: x, top: fy, right: x + w, bottom: fy + h }); // winrust-rt: before it shows
        T0.set(now_ms());
        if rr(panel_rad(k)) > 0 {
            SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(panel_rad(k)), rr(panel_rad(k))), 1);
        }
        FH.set(hw);
        set_start_hwnd(hw);
        FLY.set(Some(k));
        GPU.set(None);
        if fullscreen_start { attach_start_gpu(hw); }

        if k == Kind::Start {
            start::open_trace(&format!("open-pre-show ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
        }
        if k == Kind::Start {
            OPEN_FIRST_HW.set(hw as isize);
            OPEN_FIRST_T0.set(Some(open_t0));
        }
        if fullscreen_start {
            // ShowWindow may synchronously paint a new WS_POPUP, so the update region must exist before it too.
            InvalidateRect(hw, null(), 0);
        }
        if preview {
            ShowWindow(hw, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hw, SW_SHOW);
            if k == Kind::Start {
                start::open_trace(&format!("open-show-window ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
            }
            if fullscreen_start {
                // ShowWindow may consume the pre-show update region without our WM_PAINT presenting a complete frame.
                // Re-invalidating makes UpdateWindow synchronous and guarantees open-first-presented precedes open-shown.
                InvalidateRect(hw, null(), 0);
                UpdateWindow(hw);
                start::open_trace(&format!("open-sync-paint ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
            }
            force_fg(hw);
        }
        if k == Kind::Start {
            start::open_trace(&format!("open-shown ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
        }
        SetTimer(hw, 1, 1000, None);
        if !fullscreen_start {
            SetTimer(hw, 3, anim_interval_ms(hw), None);
        }
        if k == Kind::Start {
            crate::charms::lift_open_panes_above_start();
        }
        crate::wheelrouter::refresh();
    }
}

pub(super) unsafe fn anim_interval_ms(hw: HWND) -> u32 {
    let mon = MonitorFromWindow(hw, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFOEXW = zeroed();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut dm: DEVMODEW = zeroed();
    dm.dmSize = size_of::<DEVMODEW>() as u16;
    if !mon.is_null()
        && GetMonitorInfoW(mon, (&mut mi as *mut MONITORINFOEXW).cast()) != 0
        && EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) != 0
        && dm.dmDisplayFrequency >= 30
        && dm.dmDisplayFrequency <= 1000
    {
        return (1000 / dm.dmDisplayFrequency).clamp(10, 16);
    }
    16
}

/// Starts the fade-out of the open flyout (it stays as a ghost window until the fade ends).
pub fn close() {
    let h = FH.replace(null_mut());
    set_start_hwnd(null_mut());
    let was = FLY.replace(None);
    if was == Some(Kind::Start) {
        unsafe { crate::charms::close_with_start(); } // panes opened over Start close with it (never stranded on the desktop)
    }
    crate::wheelrouter::refresh();
    if h.is_null() {
        return;
    }
    unsafe {
        GPU.set(None); // D3D/D2D/DXGI objects leave on the UI thread, before layered ghost presentation resumes
        free_paint_cache(); // winrust-rt
        GHOST_FULL.set(was == Some(Kind::Start) && start::fullscreen());
        if was == Some(Kind::Start) {
            start::end(); // winrust-rt: the models' big caches go (the 8.1 screen's background)
        }
        kill_ghost();
        GHOST.set((h, now_ms(), FIN.get()));
        GFADE.set(PFADE.get());
        if !i18n::glass::is_per_pixel(h) {
            // Fullscreen 8.1 Start drops WS_EX_LAYERED once its open fade completes (normal DWM window redirection
            // instead of layered-surface copies during scrolling); restore it so the ghost fade-out works.
            use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_LAYERED, SWP_FRAMECHANGED};
            let ex = GetWindowLongW(h, GWL_EXSTYLE);
            let lb = WS_EX_LAYERED as i32;
            if ex & lb == 0 {
                SetWindowLongW(h, GWL_EXSTYLE, ex | lb);
                SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
                SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA);
            }
        }
        KillTimer(h, 1);
        stop_frame(h);
        KillTimer(h, 9); // winrust-rt: a keyboard that was still being looked at
        SetTimer(h, 3, anim_interval_ms(h), None);
    }
}

/// Closes without the fade (another flyout replaces it, or a fullscreen app needs the screen).
pub fn close_now() {
    close();
    unsafe { kill_ghost() };
}

unsafe fn run_act(a: Act, rect: RECT, x: i32) {
    match a {
Act::Keyboard => touch_keyboard(), // the panel stays open: the keys go to its search field
        Act::SearchField => winrust_common::touch::field_focus(),
        Act::Item(l, _) if l == start::LIST_DESKTOP => {
                    start81::desktop_open();
                    close();
                    reveal_desktop();
                    start81::clear_selection();
                }
        Act::Item(l, i) => match start::request_item(l, i, rect) {
                    start::ItemOpen::Opened => close(),
                    start::ItemOpen::Animating => {
                        BUSY.set(true);
                        arm_frame(FH.get());
                    }
                    start::ItemOpen::Missing => {}
                }
        Act::AllApps => start::switch_view(start::View::AllApps),
        Act::Desktop => {
                    if start::group_pick_active() {
                        start::group_pick_toggle_desktop();
                        return;
                    }
                    start81::desktop_open();
                    close();
                    reveal_desktop();
                    start81::clear_selection();
                }
        Act::Back => start::switch_view(start::View::Home),
        Act::PowerMenu => {
                    start::set_power_open(!start::power_open());
                    CONFIRM.set(-1);
                }
        Act::Place(p) => {
                    if start::open_place(p) {
                        close();
                    }
                }
        Act::User => start::toggle_user(), // winrust-rt: account settings, lock, switch user, sign out
        Act::Recent(i) => {
                    if start::open_recent(i as usize) {
                        close();
                    }
                }
        Act::Model(n) => {
                    if start::model_act(n) {
                        close();
                    }
                }
        Act::Nop => {}
        Act::Power(p) => {
                    if matches!(p, 2 | 3) && CONFIRM.get() != p as i32 {
                        CONFIRM.set(p as i32); // first click only arms it
                        return;
                    }
                    close();
                    match p {
                        0 => {
                            let _ = Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).creation_flags(NO_WINDOW).spawn();
                        }
                        1 => {
                            // on its own thread: the call returns only after wake-up
                            std::thread::spawn(|| crate::fly::sleep_now());
                        }
                        2 => {
                            let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/r", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
                        }
                        4 => start::sign_out(),
                        5 => start::switch_user(),
                        _ => {
                            let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/s", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
                        }
                    }
                }
        _ => {}
    }
}
