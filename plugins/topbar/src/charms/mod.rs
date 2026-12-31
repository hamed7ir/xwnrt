//! winrust-rt: charms in the way of Windows 8.1, written fresh for WinRust (MIT OR Apache-2.0; Hamed 12-06: "the charm bar
//! (swipe from the right edge) and the charm app switcher (left swipe) ... and charm search and action center ... in
//! rust from scratch, following our themes, smooth animation, light weight and fast; the app switcher should support
//! all apps").
//! - The charm bar: a swipe in from the right edge of the touch screen, or the mouse in a free corner on the right.
//!   Search, Share, Start, Devices, Settings, and the clock card (time, date, network, battery) at the bottom left.
//! - The app switcher: a swipe in from the left edge goes back to the previous app; in and back out again shows the
//!   strip of open apps on the left (every app window, desktop and Store apps, with their live previews). The mouse in a
//!   free corner on the left shows the strip too.
//! - The search charm: a pane on the right that asks WinRust's search (apps first, then files).
//! - The action center: a pane on the right with notifications; Settings routes to Settings or an
//!   open Windows 8.1 Start screen's own customization pane.
//! Everything runs on the bar's thread (its windows, the touch input, the timers only while something moves); the mouse
//! corners are watched by a small hook thread. What the charms need of the bar comes through `Host` (charms_host.rs),
//! so this folder knows nothing else of it. The choice: %ProgramData%\WinRust\charms.txt ("on=0|1", "edges=0|1",
//! "corners=0|1"; all on when it is missing).
#![allow(unsafe_op_in_unsafe_fn)]
mod action;
mod bar;
pub(crate) mod draw;
pub(crate) mod edge;
mod gicons;
mod qcards;
mod search;
pub(crate) mod settings;

/// Open visible charm pane windows (Settings, Search, Action, Switcher) for `wheelrouter`.
pub(crate) fn router_wnds() -> Vec<windows_sys::Win32::Foundation::HWND> {
    [settings::router_wnd() as _, search::router_wnd() as _, action::router_wnd() as _, switcher::router_wnd() as _]
        .into_iter()
        .filter(|w: &windows_sys::Win32::Foundation::HWND| !w.is_null())
        .collect()
}

pub(crate) fn switcher_modal() -> bool {
    switcher::modal()
}

mod switcher;

use std::{
    cell::Cell,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
    UI::WindowsAndMessaging::*,
};

/// The bar's network state, for the clock card and the Wi-Fi tile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Net {
    Wifi(i32),       // with internet, signal 0..100
    NoInternet(i32), // on Wi-Fi, no way out
    Cable,
    Offline,
}

/// One notification (Windows keeps them; the bar reads them).
#[derive(Clone, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub text: String,
}

/// What the charms use of the bar (charms_host.rs fills it in; a test harness passes stand-ins).
pub struct Host {
    /// Opens or closes Start (the Start charm).
    pub start: fn(),
    /// The Share charm (the bar's share menu: snip / screenshot).
    pub snip: fn(),
    /// winrust-rt: the Devices charm (project modes, Bluetooth, printers).
    pub devices: fn(),
    /// Settings: the open 8.1 Start's customization pane, otherwise WinRust Settings.
    pub settings: fn(),
    /// Switches to a window (restores it when minimized).
    pub bring: unsafe fn(HWND),
    /// Opens a path, app, shortcut or URI with the user's normal rights.
    pub open: fn(&str),
    pub net: fn() -> Net,
    /// The notifications, newest first (None: not read yet, or Windows does not let us).
    pub notes: fn() -> Option<Vec<Note>>,
    pub notes_refresh: fn(),
    pub notes_open: fn(u32) -> bool,
    pub notes_dismiss: fn(u32),
    pub notes_clear: fn(),
}

static HOST: OnceLock<Host> = OnceLock::new();

pub(crate) fn host() -> &'static Host {
    HOST.get().expect("charms::init first")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub on: bool,
    pub edges: bool,
    pub corners: bool,
}

static CFG: Mutex<Option<(Config, u64)>> = Mutex::new(None);

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn parse_config(s: &str) -> Config {
    let mut c = Config { on: true, edges: true, corners: true };
    for l in s.lines() {
        // read like the settings read it (style::charms): spaces around the key and the value do not matter
        match l.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
            Some(("on", v)) => c.on = v != "0",
            Some(("edges", v)) => c.edges = v != "0",
            Some(("corners", v)) => c.corners = v != "0",
            _ => {}
        }
    }
    c
}

/// The user's choice, read again at most once a second.
pub fn config() -> Config {
    let mut g = CFG.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none_or(|(_, at)| now_ms().saturating_sub(at) > 1000) {
        let f = std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join(r"WinRust\charms.txt"));
        let c = f.and_then(|f| std::fs::read_to_string(f).ok()).map_or(Config { on: true, edges: true, corners: true }, |s| parse_config(&s));
        *g = Some((c, now_ms()));
    }
    g.map(|(c, _)| c).unwrap_or(Config { on: true, edges: true, corners: true })
}

/// The panes the charms open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Charms,
    Switcher,
    Search,
    Action,
    Settings,
}

/// A corner of the mouse (the hook thread posts it) or a swipe (the touch input).
pub(crate) const WM_CORNER: u32 = WM_APP + 0x31; // wp: 0 = right (charms), 1 = left (switcher)
pub(crate) const WM_OUTSIDE_CLICK: u32 = WM_APP + 0x32;

/// Pure outside-click dismissal decision: bitmask of open panes to close (`open & !inside`), or 0 while modal dialogs run.
pub(crate) const fn outside_close_mask(open: u32, inside: u32, modal: bool) -> u32 {
    if modal { 0 } else { open & !inside }
}

thread_local! {
    static MSGWND: Cell<isize> = const { Cell::new(0) };
    static INST: Cell<isize> = const { Cell::new(0) };
}

pub(crate) fn inst() -> HINSTANCE {
    INST.get() as HINSTANCE
}

/// Sets the charms up on the calling thread (the bar's): their window classes, a hidden window for the touch input, the
/// corner watch. Call once, after the bar's window exists.
pub unsafe fn init(hi: HINSTANCE, h: Host) {
    let _ = HOST.set(h);
    INST.set(hi as isize);
    let cls = draw::wide("winrust_charms_msg");
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(msg_proc), hInstance: hi, lpszClassName: cls.as_ptr(), ..std::mem::zeroed() });
    // a plain hidden window (not message-only: raw input sinks want a real one)
    let m = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, cls.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hi, null());
    MSGWND.set(m as isize);
    bar::register(hi);
    switcher::register(hi);
    search::register(hi);
    action::register(hi);
    settings::register(hi);
    qcards::register(hi);
    edge::start(m);
    edge::capture::start(hi, m);
}

/// Opens a pane; the others close. Opening the one that is open closes it.
pub(crate) fn pane_allowed(p: Pane) -> bool {
    match p {
        Pane::Switcher => crate::opt(crate::Opt::CharmsSwitcher) != 0,
        _ => crate::opt(crate::Opt::CharmsBar) != 0,
    }
}

pub unsafe fn open(p: Pane) {
    if !pane_allowed(p) {
        return;
    }
    let was = open_pane();
    close_all(Some(p));
    if was == Some(p) {
        close(p);
        edge::capture::refresh();
        return;
    }
    match p {
        Pane::Charms => bar::open(),
        Pane::Switcher => switcher::open(),
        Pane::Search => search::open(),
        Pane::Action => action::open(),
        Pane::Settings => settings::open_root(),
    }
    edge::capture::refresh();
}

/// Settings charm: opens the Settings glass pane (or closes it if already showing root from the charm).
pub(crate) unsafe fn open_settings_charm() {
    open(Pane::Settings);
}

/// Opens Settings directly on its Personalize view without toggling it closed (bridge for Start's Personalize).
/// Never closes Start and never steals focus from it. Returns false if the pane window could not be created.
pub(crate) unsafe fn open_personalize() -> bool {
    close_all(Some(Pane::Settings));
    let ok = settings::open_personalize();
    edge::capture::refresh();
    ok
}

pub(crate) fn try_open_uri(uri: &str) {
    if let Some(h) = HOST.get() {
        (h.open)(uri);
    }
}

/// Header search magnifier on the 8.1 Start screen: brings up the Search charm (without toggling an already-open one
/// closed) and leaves Start itself open behind it.
pub(crate) unsafe fn open_search_charm() {
    if !pane_allowed(Pane::Search) { return; }
    close_all(Some(Pane::Search));
    search::open();
    edge::capture::refresh();
}

/// Alt+Tab opens the same left switcher as the edge gesture, without toggling it closed on repeat presses.
pub(crate) unsafe fn alt_tab(back: bool) {
    if !pane_allowed(Pane::Switcher) { return; }
    close_all(Some(Pane::Switcher));
    switcher::alt_tab(back);
    edge::capture::refresh();
}

pub(crate) unsafe fn alt_done(cancel: bool) {
    if !pane_allowed(Pane::Switcher) { return; }
    switcher::alt_done(cancel);
}

pub(crate) unsafe fn alt_close() {
    if !pane_allowed(Pane::Switcher) { return; }
    switcher::alt_close();
}

/// Which pane shows now.
pub fn open_pane() -> Option<Pane> {
    if bar::is_open() {
        Some(Pane::Charms)
    } else if switcher::is_open() {
        Some(Pane::Switcher)
    } else if search::is_open() {
        Some(Pane::Search)
    } else if action::is_open() {
        Some(Pane::Action)
    } else if settings::is_open() {
        Some(Pane::Settings)
    } else {
        None
    }
}

pub(crate) unsafe fn close(p: Pane) {
    match p {
        Pane::Charms => bar::close(),
        Pane::Switcher => switcher::close(),
        Pane::Search => search::close(),
        Pane::Action => action::close(),
        Pane::Settings => settings::close(),
    }
}

/// Closes the charm panes that float over 8.1 Start when Start itself closes or hides (including Start-as-desktop's
/// Desktop reveal), so Settings/Personalize, Search or Action panes never linger on the desktop underneath. Also closes
/// any quick-action cards. The classic charm bar and the switcher are left alone. Does not touch `fly`.
pub(crate) unsafe fn close_with_start() {
    close(Pane::Settings);
    qcards::close();
    close(Pane::Search);
    close(Pane::Action);
}

/// Keeps open charm panes above a (re)shown or reactivated 8.1 Start without owner coupling. Cheap: checks thread-local
/// flags first, so when no pane is open it makes zero Win32 calls.
pub(crate) unsafe fn lift_open_panes_above_start() {
    if crate::xstart::start_hwnd().is_null() {
        return;
    }
    if settings::is_open() {
        settings::lift_above_start();
    }
    if search::is_open() {
        search::lift_above_start();
    }
}

/// Closes every pane but `keep`.
pub unsafe fn close_all(keep: Option<Pane>) {
    for p in [Pane::Charms, Pane::Switcher, Pane::Search, Pane::Action, Pane::Settings] {
        if Some(p) != keep {
            close(p);
        }
    }
}

/// What a swipe or a corner does.
unsafe fn act(g: edge::Gesture) {
    if !config().on {
        return;
    }
    match g {
        edge::Gesture::Charms => open(Pane::Charms),
        edge::Gesture::SwitchList => open(Pane::Switcher),
        edge::Gesture::PrevApp => {
            if pane_allowed(Pane::Switcher) {
                close_all(None);
                switcher::previous();
            }
        }
    }
}

/// Shared outside-dismissal for mouse clicks (`WM_OUTSIDE_CLICK`) and touch tip-downs (`edge` raw input).
/// Bits: Charms=1, Switcher=2, Search=4, Action=8, Settings(+qcards)=16. Also closes a visible Charm bar / clock card or
/// SwitchList window even when its `open` flag got out of sync, so a stranded glass card can always be dismissed.
pub(crate) unsafe fn dismiss_outside(target: HWND) {
    let modal = settings::modal() || switcher::modal();
    let mut open_mask = 0u32;
    for (bit, open) in [
        (1u32, bar::is_open() || bar::any_visible()),
        (2, switcher::is_open() || switcher::any_visible()),
        (4, search::is_open()),
        (8, action::is_open()),
        (16, settings::is_open() || qcards::is_open()),
    ] {
        if open {
            open_mask |= bit;
        }
    }
    if open_mask == 0 {
        return;
    }
    // Tapping a key on the on-screen keyboard is never an outside tap. Raw touch INPUTSINK and the WH_MOUSE_LL hook
    // both land here with TabTip/InputApp's HWND (outside the pane rect): closing Search on finger-down hid the
    // pane's edit control and dismissed the keyboard on the very first typed key.
    if winrust_common::touch::is_keyboard_window(target) || winrust_common::touch::is_keyboard_window(GetAncestor(target, GA_ROOT)) {
        winrust_common::trace::log("switcher", "outside dismiss ignored: on-screen keyboard window");
        return;
    }
    let mut inside_mask = 0u32;
    let mut w = target;
    while !w.is_null() {
        if bar::owns(w) {
            inside_mask |= 1;
        }
        if switcher::owns(w) {
            inside_mask |= 2;
        }
        if search::owns(w) {
            inside_mask |= 4;
        }
        if action::owns(w) {
            inside_mask |= 8;
        }
        if settings::owns(w) {
            inside_mask |= 16;
        }
        w = GetWindow(GetAncestor(w, GA_ROOT), GW_OWNER);
    }
    let to_close = outside_close_mask(open_mask, inside_mask, modal);
    let cls_of = |w: HWND| { let mut b = [0u16; 64]; if w.is_null() { return String::new(); } let n = GetClassNameW(w, b.as_mut_ptr(), 64).max(0) as usize; String::from_utf16_lossy(&b[..n]) };
    let root = GetAncestor(target, GA_ROOT);
    winrust_common::trace::log("switcher", &format!("outside dismiss target=0x{:x} cls={} root=0x{:x} rcls={} open=0x{:x} inside=0x{:x} modal={} close=0x{:x}", target as isize, cls_of(target), root as isize, cls_of(root), open_mask, inside_mask, modal, to_close));
    if to_close & 1 != 0 {
        close(Pane::Charms);
    }
    if to_close & 2 != 0 {
        close(Pane::Switcher);
    }
    if to_close & 4 != 0 {
        close(Pane::Search);
    }
    if to_close & 8 != 0 {
        close(Pane::Action);
    }
    if to_close & 16 != 0 {
        close(Pane::Settings);
        qcards::close();
    }
}

unsafe extern "system" fn msg_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_INPUT => {
            // Fresh touch tip-downs outside open panes close them (raw input works even when touch->mouse promotion
            // is suppressed by the window under the finger). Never dismiss from a tap on our own edge capture strips.
            for (x, y) in edge::touch_tips_from_input(lp) {
                let target = WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y });
                if !target.is_null() {
                    let mut cls = [0u16; 64];
                    let n = GetClassNameW(target, cls.as_mut_ptr(), cls.len() as i32).max(0) as usize;
                    if String::from_utf16_lossy(&cls[..n]) != "winrust_edge_touch" {
                        dismiss_outside(target);
                    }
                }
            }
            if let Some(g) = edge::on_input(lp) {
                act(g);
            }
            DefWindowProcW(h, m, wp, lp) // the system frees the input
        }
        WM_TIMER if wp == edge::capture::TIMER => {
            thread_local! { static SUPPRESS_N: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
            if SUPPRESS_N.get() == 0 {
                unsafe {
                    unsafe extern "system" fn cb(h: HWND, _: windows_sys::Win32::Foundation::LPARAM) -> i32 {
                        if IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() { edge::suppress_native(h); }
                        1
                    }
                    EnumWindows(Some(cb), 0);
                }
            }
            SUPPRESS_N.set((SUPPRESS_N.get() + 1) % 8);
            edge::capture::refresh();
            0
        }
        WM_DESTROY => {
            edge::capture::stop(h);
            DefWindowProcW(h, m, wp, lp)
        }
        WM_CORNER => {
            // the hook thread only watches; the corners switch (charms.txt, the settings) is read here
            let settings = config();
            let pane = if wp == 0 { Pane::Charms } else { Pane::Switcher };
            let opt_on = if wp == 0 { crate::opt(crate::Opt::CharmsBar) != 0 } else { crate::opt(crate::Opt::CharmsSwitcher) != 0 };
            if settings.on && settings.corners && opt_on && open_pane().is_none() {
                open(pane);
            }
            0
        }
        WM_OUTSIDE_CLICK => {
            dismiss_outside(wp as HWND);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_choice() {
        assert_eq!(parse_config(""), Config { on: true, edges: true, corners: true });
        assert_eq!(parse_config("on=1\nedges=0\ncorners=0\n"), Config { on: true, edges: false, corners: false });
        assert_eq!(parse_config("on=0"), Config { on: false, edges: true, corners: true });
        // what the settings write (style::set_charms), and a hand edit with spaces
        assert_eq!(parse_config("on=1\r\nedges=1\r\ncorners=0\r\n"), Config { on: true, edges: true, corners: false });
        assert_eq!(parse_config(" edges = 0 \n"), Config { on: true, edges: false, corners: true });
    }
}

#[cfg(test)]
mod phase5_tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Graphics::{
            Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, BI_RGB, HDC, GetCurrentObject, OBJ_BRUSH, OBJ_FONT, OBJ_PEN},
            GdiPlus::{GdiplusStartup, GdiplusStartupInput},
        },
        System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS},
    };

    #[test]
    fn outside_close_mask_closes_all_unclicked_open_panes_and_respects_modal() {
        assert_eq!(outside_close_mask(31, 0, false), 31, "click outside every pane closes all five panes");
        assert_eq!(outside_close_mask(31, 16, false), 15, "click inside Settings keeps Settings only");
        assert_eq!(outside_close_mask(20, 4, false), 16, "click inside Search keeps Search, closes Settings");
        assert_eq!(outside_close_mask(16, 0, true), 0, "modal file picker never triggers outside dismissal");
        assert_eq!(outside_close_mask(0, 0, false), 0);
    }

    #[test]
    fn minute_clock_timer_delay_bounds_are_safe() {
        for _ in 0..16 {
            let ms = bar::ms_to_next_minute();
            assert!((150..=60_000).contains(&ms), "next-minute timer delay {ms} out of safe range");
        }
    }

    #[test]
    fn admin_tools_visibility_and_tiles_layout_keys_invalidate_cleanly() {
        let adm = r"C:\ProgramData\Microsoft\Windows\Start Menu\Administrative Tools\Device Manager.lnk";
        assert!(!settings::admin_tools_item_visible(false, adm, false), "admin shortcut hidden when toggle off");
        assert!(settings::admin_tools_item_visible(false, adm, true), "admin shortcut shown when toggle on");
        assert!(settings::admin_tools_item_visible(true, adm, false), "Desktop list never filtered by Apps admin-tools toggle");
        assert!(settings::admin_tools_item_visible(false, r"C:\Tools\notepad.exe", false), "ordinary app unaffected");

        assert_ne!(settings::apps_row_pitch(true), settings::apps_row_pitch(false), "more_apps toggling changes row pitch (AppsLay.key)");
        assert_eq!(settings::apps_row_pitch(true), 38);
        assert_eq!(settings::apps_row_pitch(false), 46);
        assert_ne!(settings::tile_grid(true), settings::tile_grid(false), "more_tiles toggling changes HomeLay step/gap key");
        assert_ne!(settings::tile_grid(true).0, settings::tile_grid(false).0);
        // The AppsLay cache key's high admin-tools bit and low pitch bits do not collide across the 4 combinations.
        let keys: std::collections::HashSet<u32> = [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .map(|(more_apps, admin_on)| (settings::apps_row_pitch(more_apps) as u32) | ((admin_on as u32) << 24))
            .collect();
        assert_eq!(keys.len(), 4, "AppsLay key bits unique for all 4 Tiles combinations");
    }

    #[test]
    fn phase4_painters_restore_dc_selected_objects_every_paint() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(GdiplusStartup(&mut gtok, &gin, null_mut()), 0);
            let (w, h) = (640i32, 1080i32);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let dc: HDC = CreateCompatibleDC(null_mut());
            assert!(!bmp.is_null() && !dc.is_null());
            let old = SelectObject(dc, bmp as _);
            let f0 = GetCurrentObject(dc, OBJ_FONT as u32);
            let p0 = GetCurrentObject(dc, OBJ_PEN as u32);
            let b0 = GetCurrentObject(dc, OBJ_BRUSH as u32);
            settings::set_en_preview_labels(true);
            let accent = 0x00B4_1746u32;
            for _ in 0..100 {
                bar::paint_bar_foreground(dc, h, 2);
                bar::paint_clock_content(dc, 630, 180, 1.5, "10:54", "Thursday", "December 24", 3, 78);
                qcards::paint_card_content(dc, 102, 354, 1.5, qcards::CardMode::Volume, 78, accent, 0);
                qcards::paint_card_content(dc, 102, 354, 1.5, qcards::CardMode::Brightness, -1, accent, 0);
                qcards::paint_card_content(dc, 294, 255, 1.5, qcards::CardMode::Power, 0, accent, 1);
                let rows = vec![(None, "Notepad".to_string(), "App".to_string())];
                search::paint_search_body_into(dc, 486, 1080, accent, search::SearchScope::Everywhere, true, 0, &rows, 0, -1, 0);
            }
            settings::set_en_preview_labels(false);
            assert_eq!(GetCurrentObject(dc, OBJ_FONT as u32), f0, "DC default font must be restored after paints");
            assert_eq!(GetCurrentObject(dc, OBJ_PEN as u32), p0, "DC pen must be restored");
            assert_eq!(GetCurrentObject(dc, OBJ_BRUSH as u32), b0, "DC brush must be restored");
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(bmp as _);
        }
    }

    #[test]
    #[ignore] // process-wide GR_GDIOBJECTS is perturbed by parallel tests: run explicitly with --ignored --test-threads=1
    fn phase4_painters_no_gdi_handle_leak_single_threaded() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(GdiplusStartup(&mut gtok, &gin, null_mut()), 0);

            let (w, h) = (640i32, 1080i32);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bmp.is_null() && !bits.is_null());
            let dc: HDC = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let old = SelectObject(dc, bmp as _);

            settings::set_en_preview_labels(true);
            let accent = 0x00B4_1746u32;
            let cases: Vec<(&str, Box<dyn Fn()>)> = vec![
                ("bar_foreground", Box::new(|| { draw::fill(dc, draw::rc(0, 0, w, h), 0x0018_1028); bar::paint_bar_foreground(dc, h, 2); })),
                ("clock_card", Box::new(|| { draw::fill(dc, draw::rc(0, 0, w, h), 0x0018_1028); bar::paint_clock_content(dc, 630, 180, 1.5, "10:54", "Thursday", "December 24", 3, 78); })),
                ("card_volume", Box::new(|| { draw::fill(dc, draw::rc(0, 0, 300, 360), 0x0018_1028); qcards::paint_card_content(dc, 102, 354, 1.5, qcards::CardMode::Volume, 78, accent, 0); })),
                ("card_bright_off", Box::new(|| { draw::fill(dc, draw::rc(0, 0, 300, 360), 0x0018_1028); qcards::paint_card_content(dc, 102, 354, 1.5, qcards::CardMode::Brightness, -1, accent, 0); })),
                ("card_power", Box::new(|| { draw::fill(dc, draw::rc(0, 0, 300, 360), 0x0018_1028); qcards::paint_card_content(dc, 294, 255, 1.5, qcards::CardMode::Power, 0, accent, 1); })),
                ("search_closed", Box::new(|| { draw::fill(dc, draw::rc(0, 0, 486, 1080), 0x0018_1028); let rows = vec![(None, "Notepad".to_string(), "App".to_string())]; search::paint_search_body_into(dc, 486, 1080, accent, search::SearchScope::Everywhere, false, -1, &rows, 0, -1, 0); })),
                ("search_open", Box::new(|| { draw::fill(dc, draw::rc(0, 0, 486, 1080), 0x0018_1028); let rows = vec![(None, "Notepad".to_string(), "App".to_string())]; search::paint_search_body_into(dc, 486, 1080, accent, search::SearchScope::Apps, true, 0, &rows, 0, -1, 0); })),
            ];

            let mut deltas = Vec::new();
            let mut bad = Vec::new();
            for (name, f) in &cases {
                // Warm up each case once, measure GDI objects before and after 50 iterations.
                f();
                windows_sys::Win32::Graphics::Gdi::GdiFlush();
                let g0 = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) as i32;
                for _ in 0..50 {
                    f();
                }
                windows_sys::Win32::Graphics::Gdi::GdiFlush();
                let g1 = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) as i32;
                deltas.push(format!("{name}:{g0}->{g1}(+{})", g1 - g0));
                if g1 - g0 > 2 {
                    bad.push(format!("{name} +{}", g1 - g0));
                }
            }
            settings::set_en_preview_labels(false);

            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(bmp as _);
            assert!(bad.is_empty(), "GDI leaks: {bad:?}; all deltas: {deltas:?}");
        }
    }
}
