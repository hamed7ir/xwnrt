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
//! - The action center: a pane on the right with notifications and quick actions; Settings routes to Settings or an
//!   open Windows 8.1 Start screen's own customization pane.
//! Everything runs on the bar's thread (its windows, the touch input, the timers only while something moves); the mouse
//! corners are watched by a small hook thread. What the charms need of the bar comes through `Host` (charms_host.rs),
//! so this folder knows nothing else of it. The choice: %ProgramData%\WinRust\charms.txt ("on=0|1", "edges=0|1",
//! "corners=0|1"; all on when it is missing).
#![allow(unsafe_op_in_unsafe_fn)]
mod action;
mod bar;
mod draw;
pub(crate) mod edge;
mod search;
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

/// The quick actions with a state of their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    Wifi,
    Bluetooth,
    Airplane,
    Saver,
    Night,
    Hotspot,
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
    /// A quick action's state (None: not on this device).
    pub quick: fn(Tile) -> Option<bool>,
    pub quick_set: fn(Tile, bool),
    pub quick_refresh: fn(),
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
}

/// A corner of the mouse (the hook thread posts it) or a swipe (the touch input).
pub(crate) const WM_CORNER: u32 = WM_APP + 0x31; // wp: 0 = right (charms), 1 = left (switcher)
pub(crate) const WM_OUTSIDE_CLICK: u32 = WM_APP + 0x32;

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
    edge::start(m);
    edge::capture::start(hi, m);
}

/// Opens a pane; the others close. Opening the one that is open closes it.
pub unsafe fn open(p: Pane) {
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
    }
    edge::capture::refresh();
}

/// Alt+Tab opens the same left switcher as the edge gesture, without toggling it closed on repeat presses.
pub(crate) unsafe fn alt_tab(back: bool) {
    close_all(Some(Pane::Switcher));
    switcher::alt_tab(back);
    edge::capture::refresh();
}

pub(crate) unsafe fn alt_done(cancel: bool) {
    switcher::alt_done(cancel);
}

pub(crate) unsafe fn alt_close() {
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
    } else {
        None
    }
}

unsafe fn close(p: Pane) {
    match p {
        Pane::Charms => bar::close(),
        Pane::Switcher => switcher::close(),
        Pane::Search => search::close(),
        Pane::Action => action::close(),
    }
}

/// Closes every pane but `keep`.
pub unsafe fn close_all(keep: Option<Pane>) {
    for p in [Pane::Charms, Pane::Switcher, Pane::Search, Pane::Action] {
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
            close_all(None);
            switcher::previous();
        }
    }
}

unsafe extern "system" fn msg_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_INPUT => {
            if let Some(g) = edge::on_input(lp) {
                act(g);
            }
            DefWindowProcW(h, m, wp, lp) // the system frees the input
        }
        WM_TIMER if wp == edge::capture::TIMER => {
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
            if settings.on && settings.corners && open_pane().is_none() {
                open(pane);
            }
            0
        }
        WM_OUTSIDE_CLICK => {
            let mut target = wp as HWND;
            let pane = open_pane();
            if pane == Some(Pane::Switcher) && switcher::modal() { return 0; }
            while !target.is_null() {
                if (pane == Some(Pane::Switcher) && switcher::owns(target)) ||
                    (pane == Some(Pane::Charms) && bar::owns(target)) { return 0; }
                target = GetWindow(GetAncestor(target, GA_ROOT), GW_OWNER);
            }
            if matches!(pane, Some(Pane::Switcher | Pane::Charms)) { close_all(None); }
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
