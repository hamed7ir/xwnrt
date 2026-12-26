//! winrust-rt: how the charms are called up. Touch: the digitizer's own reports (raw input, HID usage page 0x0D usage
//! 0x04, also while another window is in front; nothing is taken away from the apps), parsed with the HidP functions, so
//! every touch is seen however the app under the finger handles it; a swipe in from an edge is told by `Tracker`.
//! Mouse: a small hook thread watches the two free corners (away from the bar's edge).
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ptr::null_mut,
    sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Devices::HumanInterfaceDevice::{HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_Input, PHIDP_PREPARSED_DATA},
    Foundation::{HANDLE, HWND, LPARAM, LRESULT, NTSTATUS, POINT, RECT, WPARAM},
    Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
    UI::{Input::*, WindowsAndMessaging::*},
};

pub(super) mod capture;

/// hid.dll's report parser, looked up at run time: the bar must start even on a Windows whose hid.dll lacked one of
/// these (only the touch swipes are off then). Not in the collected 15035 export list, so not checked by the kit.
struct Hid {
    caps: unsafe extern "system" fn(PHIDP_PREPARSED_DATA, *mut HIDP_CAPS) -> NTSTATUS,
    value_caps: unsafe extern "system" fn(HIDP_REPORT_TYPE, *mut HIDP_VALUE_CAPS, *mut u16, PHIDP_PREPARSED_DATA) -> NTSTATUS,
    usages: unsafe extern "system" fn(HIDP_REPORT_TYPE, u16, u16, *mut u16, *mut u32, PHIDP_PREPARSED_DATA, *mut u8, u32) -> NTSTATUS,
    value: unsafe extern "system" fn(HIDP_REPORT_TYPE, u16, u16, u16, *mut u32, PHIDP_PREPARSED_DATA, *const u8, u32) -> NTSTATUS,
}

fn hid() -> Option<&'static Hid> {
    static H: std::sync::OnceLock<Option<Hid>> = std::sync::OnceLock::new();
    H.get_or_init(|| unsafe {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let m = LoadLibraryW(super::draw::wide("hid.dll").as_ptr());
        if m.is_null() {
            return None;
        }
        let f = |n: &[u8]| GetProcAddress(m, n.as_ptr());
        Some(Hid {
            caps: std::mem::transmute(f(b"HidP_GetCaps\0")?),
            value_caps: std::mem::transmute(f(b"HidP_GetValueCaps\0")?),
            usages: std::mem::transmute(f(b"HidP_GetUsages\0")?),
            value: std::mem::transmute(f(b"HidP_GetUsageValue\0")?),
        })
    })
    .as_ref()
}

/// Ask Windows not to consume edge gestures for this app window. The property applies while that window is active;
/// WinRust continues to receive the digitizer through raw input. One COM call per window, never a machine policy.
pub unsafe fn suppress_native(h: HWND) {
    use windows::Win32::{
        Foundation::{HWND as WHWND, PROPERTYKEY},
        System::Com::StructuredStorage::PROPVARIANT,
        UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
    };
    thread_local! { static SEEN: RefCell<HashSet<isize>> = RefCell::new(HashSet::new()); }
    if h.is_null() || SEEN.with_borrow(|seen| seen.contains(&(h as isize))) { return; }
    SEEN.with_borrow_mut(|seen| seen.insert(h as isize));
    let store: windows::core::Result<IPropertyStore> = SHGetPropertyStoreForWindow(WHWND(h as _));
    if let Ok(store) = store {
        let key = PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x32ce38b2_2c9a_41b1_9bc5_b3784394aa44), pid: 2 };
        let value = PROPVARIANT::from(true);
        if store.SetValue(&key, &value).is_ok() { let _ = store.Commit(); }
    }
}

/// What a swipe or a corner asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gesture {
    Charms,
    SwitchList,
    PrevApp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Left,
    Right,
}

/// A swipe starts this close to an edge (a share of the screen's width; a finger coming in from the bezel touches down
/// at the very edge).
const START: f32 = 0.02;
/// The charm bar opens on release after this far in from the right.
const CHARMS_IN: f32 = 0.035;
/// From the left: this far in = the app switcher (strip of open apps) when the finger lifts.
const LEFT_IN: f32 = 0.05;
/// A finger not reported for this long has gone (some digitizers drop a lifted finger instead of reporting it up).
const LOST_MS: u64 = 300;
/// A left-edge swipe that covers the distance faster than this is "previous app" instead of the app switcher.
const FAST_MS: u64 = 250;

/// True when a fast left-edge swipe should switch to the previous app (off by default).
fn fast_prev() -> bool {
    winrust_common::style::fast_edge_prev()
}

struct Contact {
    id: u32,
    side: Side,
    start: f32,
    far: f32,
    start_ms: u64,
    done: bool, // its gesture fired, or a second finger made it no swipe
    seen: u64,
}

/// Tells an edge swipe from the contacts the digitizer reports (x = 0 at the left edge .. 1 at the right one).
#[derive(Default)]
pub struct Tracker {
    c: Option<Contact>,
}

impl Tracker {
    fn left_active(&self) -> bool {
        self.c.as_ref().is_some_and(|c| c.side == Side::Left && !c.done)
    }

    /// One finger of one report: its id, whether it touches, where it is (`x` across the screen), the time (ms).
    pub fn feed(&mut self, id: u32, tip: bool, x: f32, now: u64) -> Option<Gesture> {
        if self.c.as_ref().is_some_and(|c| now.saturating_sub(c.seen) > LOST_MS) {
            self.c = None;
        }
        let Some(c) = self.c.as_mut() else {
            if tip {
                let side = if x <= START {
                    Some(Side::Left)
                } else if x >= 1.0 - START {
                    Some(Side::Right)
                } else {
                    None
                };
                self.c = side.map(|side| Contact { id, side, start: x, far: 0.0, start_ms: now, done: false, seen: now });
            }
            return None;
        };
        if c.id != id {
            if tip {
                c.done = true; // a second finger: a pinch or a scroll, not an edge swipe
            }
            return None;
        }
        c.seen = now;
        let inward = match c.side {
            Side::Left => x - c.start,
            Side::Right => c.start - x,
        };
        if !tip {
            let g = if c.done {
                None
            } else {
                match c.side {
                    Side::Left if c.far >= LEFT_IN => {
                        if fast_prev() && now.saturating_sub(c.start_ms) <= FAST_MS {
                            Some(Gesture::PrevApp)
                        } else {
                            Some(Gesture::SwitchList)
                        }
                    }
                    Side::Right if c.far >= CHARMS_IN => Some(Gesture::Charms),
                    _ => None,
                }
            };
            self.c = None;
            return g;
        }
        c.far = c.far.max(inward);
        None
    }
}

// ---------------------------------------------------------------- the touch digitizer (raw input)

/// One finger's place in a device's reports: its link collection and the logical ranges of X and Y.
struct Finger {
    link: u16,
    x: (i32, i32),
    y: (i32, i32),
}

struct Dev {
    pp: Vec<u8>, // the preparsed data
    fingers: Vec<Finger>,
    usage_page: u16,
    usage: u16,
}

thread_local! {
    static DEVS: RefCell<HashMap<isize, Option<Dev>>> = RefCell::new(HashMap::new());
    static INPUT_SEEN: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static TRACK: RefCell<Tracker> = RefCell::new(Tracker::default());
    static TIP_DOWN: RefCell<HashSet<(usize, u32)>> = RefCell::new(HashSet::new());
    static ORIENT: RefCell<(u32, u64)> = const { RefCell::new((0, 0)) };
}

/// Starts listening: touch reports to `msg` (when the user wants the edges) and the mouse corners.
pub unsafe fn start(msg: HWND) {
    let mut devices = vec![RAWINPUTDEVICE { usUsagePage: 0x0D, usUsage: 0x04, dwFlags: RIDEV_INPUTSINK, hwndTarget: msg }];
    if winrust_common::trace::enabled("switcher") {
        devices.push(RAWINPUTDEVICE { usUsagePage: 0x0D, usUsage: 0x05, dwFlags: RIDEV_INPUTSINK, hwndTarget: msg });
    }
    let registered = RegisterRawInputDevices(devices.as_ptr(), devices.len() as u32, size_of::<RAWINPUTDEVICE>() as u32);
    winrust_common::trace::log("switcher", &format!("raw input registered={registered} devices={} error={}", devices.len(), windows_sys::Win32::Foundation::GetLastError()));
    TARGET.store(msg as isize, Relaxed);
    corner_side();
    std::thread::spawn(|| unsafe { corner_thread() });
}

unsafe fn trace_device(h: HANDLE) {
    if !winrust_common::trace::enabled("switcher") { return; }
    let mut n = 0u32;
    GetRawInputDeviceInfoW(h, RIDI_DEVICENAME, null_mut(), &mut n);
    let name = if n > 0 && n <= 4096 {
        let mut buf = vec![0u16; n as usize];
        let got = GetRawInputDeviceInfoW(h, RIDI_DEVICENAME, buf.as_mut_ptr().cast(), &mut n);
        if got == u32::MAX { String::new() } else {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        }
    } else { String::new() };
    let mut info = RID_DEVICE_INFO { cbSize: size_of::<RID_DEVICE_INFO>() as u32, ..std::mem::zeroed() };
    let mut size = info.cbSize;
    let info_ok = GetRawInputDeviceInfoW(h, RIDI_DEVICEINFO, (&mut info as *mut RID_DEVICE_INFO).cast(), &mut size);
    let hid = info.Anonymous.hid;
    winrust_common::trace::log("switcher", &format!(
        "input device=0x{:x} name={name:?} info_result={info_ok} type={} usage_page=0x{:04x} usage=0x{:04x} vendor=0x{:x} product=0x{:x}",
        h as isize, info.dwType, hid.usUsagePage, hid.usUsage, hid.dwVendorId, hid.dwProductId
    ));
}

/// A device's preparsed data and where each finger sits in its reports (read once per device).
unsafe fn load(h: HANDLE) -> Option<Dev> {
    let mut n = 0u32;
    GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, null_mut(), &mut n);
    if n == 0 || n > 1 << 20 {
        return None;
    }
    let mut pp = vec![0u8; n as usize];
    if GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, pp.as_mut_ptr().cast(), &mut n) == u32::MAX {
        return None;
    }
    let hid = hid()?;
    let ppd = pp.as_ptr() as PHIDP_PREPARSED_DATA;
    let mut caps: HIDP_CAPS = std::mem::zeroed();
    if (hid.caps)(ppd, &mut caps) != HIDP_STATUS_SUCCESS {
        return None;
    }
    let mut count = caps.NumberInputValueCaps;
    let mut vc = vec![HIDP_VALUE_CAPS::default(); count as usize];
    if count == 0 || (hid.value_caps)(HidP_Input, vc.as_mut_ptr(), &mut count, ppd) != HIDP_STATUS_SUCCESS {
        return None;
    }
    // X and Y (generic desktop 0x30 / 0x31) by link collection: one per finger
    let mut xs: HashMap<u16, (i32, i32)> = HashMap::new();
    let mut ys: HashMap<u16, (i32, i32)> = HashMap::new();
    for c in &vc[..count as usize] {
        if c.UsagePage != 0x01 || c.IsRange {
            continue;
        }
        let usage = c.Anonymous.NotRange.Usage;
        let range = (c.LogicalMin, c.LogicalMax);
        match usage {
            0x30 => _ = xs.insert(c.LinkCollection, range),
            0x31 => _ = ys.insert(c.LinkCollection, range),
            _ => {}
        }
    }
    let mut fingers: Vec<Finger> = xs.into_iter().filter_map(|(link, x)| ys.get(&link).map(|&y| Finger { link, x, y })).collect();
    fingers.sort_by_key(|f| f.link);
    winrust_common::trace::log("switcher", &format!("HID caps device=0x{:x} usage_page=0x{:04x} usage=0x{:04x} fingers={} links={}", h as isize, caps.UsagePage, caps.Usage, fingers.len(), caps.NumberLinkCollectionNodes));
    (!fingers.is_empty()).then_some(Dev { pp, fingers, usage_page: caps.UsagePage, usage: caps.Usage })
}

/// The display's turn (DMDO_*), looked at no more than every two seconds.
unsafe fn orientation() -> u32 {
    let now = super::now_ms();
    ORIENT.with_borrow_mut(|o| {
        if now.saturating_sub(o.1) > 2000 {
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = size_of::<DEVMODEW>() as u16;
            o.0 = if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 { dm.Anonymous1.Anonymous2.dmDisplayOrientation } else { 0 };
            o.1 = now;
        }
        o.0
    })
}

/// The digitizer's (u, v) (0..1, in the panel's own landscape) to the screen's x (0..1) as the display is turned now.
fn screen_x(u: f32, v: f32, orient: u32) -> f32 {
    match orient {
        1 => v,       // DMDO_90
        2 => 1.0 - u, // DMDO_180
        3 => 1.0 - v, // DMDO_270
        _ => u,
    }
}

/// The digitizer's (u, v) (0..1) to the screen's (x, y) (0..1) as the display is turned now; matches `screen_x`.
fn screen_uv(u: f32, v: f32, orient: u32) -> (f32, f32) {
    match orient {
        1 => (v, 1.0 - u),       // DMDO_90
        2 => (1.0 - u, 1.0 - v), // DMDO_180
        3 => (1.0 - v, u),       // DMDO_270
        _ => (u, v),
    }
}

/// New touch tip-downs in physical screen pixels from a `WM_INPUT`, independent of the edge-gesture settings and of
/// edge capture strips: raw input sees every touch contact on the digitizer, so tapping outside an open charm pane
/// closes it even when Windows does not promote touch to a mouse click (or promotes it on a window that swallows it).
pub unsafe fn touch_tips_from_input(lp: LPARAM) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut size = 0u32;
    GetRawInputData(lp as HRAWINPUT, RID_INPUT, null_mut(), &mut size, size_of::<RAWINPUTHEADER>() as u32);
    if size == 0 || size > 1 << 16 {
        return out;
    }
    let mut buf = vec![0u8; size as usize];
    if GetRawInputData(lp as HRAWINPUT, RID_INPUT, buf.as_mut_ptr().cast(), &mut size, size_of::<RAWINPUTHEADER>() as u32) == u32::MAX {
        return out;
    }
    let raw = &*(buf.as_ptr() as *const RAWINPUT);
    if raw.header.dwType != RIM_TYPEHID {
        return out;
    }
    let dev = raw.header.hDevice as isize;
    let (each, count) = (raw.data.hid.dwSizeHid as usize, raw.data.hid.dwCount as usize);
    let data_at = std::ptr::addr_of!(raw.data.hid.bRawData) as usize - buf.as_ptr() as usize;
    if each == 0 || count == 0 || data_at + each * count > buf.len() {
        return out;
    }
    let Some(hid) = hid() else { return out };
    let orient = orientation();
    let sw = GetSystemMetrics(SM_CXSCREEN).max(1) as f32;
    let sh = GetSystemMetrics(SM_CYSCREEN).max(1) as f32;
    DEVS.with_borrow_mut(|devs| {
        let Some(d) = devs.entry(dev).or_insert_with(|| load(dev as HANDLE)).as_ref() else { return };
        if d.usage_page != 0x0D || d.usage != 0x04 {
            return; // touchscreens only (not pen)
        }
        let ppd = d.pp.as_ptr() as PHIDP_PREPARSED_DATA;
        let mut now_down: HashSet<u32> = HashSet::new();
        let mut candidates: Vec<(u32, f32, f32)> = Vec::new();
        for r in 0..count {
            let report = buf.as_ptr().add(data_at + r * each) as *mut u8;
            for f in &d.fingers {
                let mut usages = [0u16; 16];
                let mut n = usages.len() as u32;
                let tip = (hid.usages)(HidP_Input, 0x0D, f.link, usages.as_mut_ptr(), &mut n, ppd, report, each as u32) == HIDP_STATUS_SUCCESS && usages[..n as usize].contains(&0x42);
                if !tip {
                    continue;
                }
                let (mut x, mut y, mut cid) = (0u32, 0u32, f.link as u32);
                if (hid.value)(HidP_Input, 0x01, f.link, 0x30, &mut x, ppd, report, each as u32) != HIDP_STATUS_SUCCESS
                    || (hid.value)(HidP_Input, 0x01, f.link, 0x31, &mut y, ppd, report, each as u32) != HIDP_STATUS_SUCCESS
                {
                    continue;
                }
                _ = (hid.value)(HidP_Input, 0x0D, f.link, 0x51, &mut cid, ppd, report, each as u32);
                let norm = |v: u32, (lo, hi): (i32, i32)| if hi > lo { ((v as i32 - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0) } else { 0.0 };
                let (sx, sy) = screen_uv(norm(x, f.x), norm(y, f.y), orient);
                now_down.insert(cid);
                candidates.push((cid, sx, sy));
            }
        }
        let dev_key = dev as usize;
        let prev: HashSet<u32> = TIP_DOWN.with_borrow_mut(|m| {
            let prev: HashSet<u32> = m.iter().filter(|(dv, _)| *dv == dev_key).map(|(_, id)| *id).collect();
            m.retain(|(dv, _)| *dv != dev_key);
            for cid in &now_down {
                m.insert((dev_key, *cid));
            }
            prev
        });
        for (cid, sx, sy) in candidates {
            if !prev.contains(&cid) {
                let px = (sx * (sw - 1.0)).round() as i32;
                let py = (sy * (sh - 1.0)).round() as i32;
                out.push((px, py));
            }
        }
    });
    out
}

/// A WM_INPUT: every finger of every report it carries goes through the tracker. The gesture it ends, if any.
pub unsafe fn on_input(lp: LPARAM) -> Option<super::edge::Gesture> {
    let cfg = super::config();
    if !cfg.on || !cfg.edges || capture::active() {
        return None;
    }
    let mut size = 0u32;
    GetRawInputData(lp as HRAWINPUT, RID_INPUT, null_mut(), &mut size, size_of::<RAWINPUTHEADER>() as u32);
    if size == 0 || size > 1 << 16 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if GetRawInputData(lp as HRAWINPUT, RID_INPUT, buf.as_mut_ptr().cast(), &mut size, size_of::<RAWINPUTHEADER>() as u32) == u32::MAX {
        return None;
    }
    let raw = &*(buf.as_ptr() as *const RAWINPUT);
    if raw.header.dwType != RIM_TYPEHID {
        return None;
    }
    let dev = raw.header.hDevice as isize;
    let (each, count) = (raw.data.hid.dwSizeHid as usize, raw.data.hid.dwCount as usize);
    if INPUT_SEEN.with_borrow_mut(|seen| seen.insert(dev)) {
        trace_device(dev as HANDLE);
    }
    if winrust_common::trace::enabled("switcher-full") {
        winrust_common::trace::log("switcher-full", &format!("WM_INPUT device=0x{dev:x} type={} report_size={each} reports={count}", raw.header.dwType));
    }
    let data_at = std::ptr::addr_of!(raw.data.hid.bRawData) as usize - buf.as_ptr() as usize;
    if each == 0 || data_at + each * count > buf.len() {
        return None;
    }
    let Some(hid) = hid() else { return None };
    let orient = orientation();
    let now = super::now_ms();
    DEVS.with_borrow_mut(|devs| {
        let d = devs.entry(dev).or_insert_with(|| load(dev as HANDLE)).as_ref()?;
        if d.usage_page != 0x0D || d.usage != 0x04 {
            winrust_common::trace::log("switcher", &format!("observed non-touchscreen device=0x{dev:x} usage_page=0x{:04x} usage=0x{:04x}", d.usage_page, d.usage));
            return None;
        }
        let ppd = d.pp.as_ptr() as PHIDP_PREPARSED_DATA;
        let mut found = None;
        for r in 0..count {
            let report = buf.as_ptr().add(data_at + r * each) as *mut u8;
            for f in &d.fingers {
                let mut usages = [0u16; 16];
                let mut n = usages.len() as u32;
                let tip = (hid.usages)(HidP_Input, 0x0D, f.link, usages.as_mut_ptr(), &mut n, ppd, report, each as u32) == HIDP_STATUS_SUCCESS && usages[..n as usize].contains(&0x42);
                let (mut x, mut y, mut id) = (0u32, 0u32, f.link as u32);
                if (hid.value)(HidP_Input, 0x01, f.link, 0x30, &mut x, ppd, report, each as u32) != HIDP_STATUS_SUCCESS
                    || (hid.value)(HidP_Input, 0x01, f.link, 0x31, &mut y, ppd, report, each as u32) != HIDP_STATUS_SUCCESS
                {
                    continue;
                }
                let mut cid = 0u32;
                if (hid.value)(HidP_Input, 0x0D, f.link, 0x51, &mut cid, ppd, report, each as u32) == HIDP_STATUS_SUCCESS {
                    id = cid;
                }
                let norm = |v: u32, (lo, hi): (i32, i32)| if hi > lo { ((v as i32 - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0) } else { 0.0 };
                let sx = screen_x(norm(x, f.x), norm(y, f.y), orient);
                let (gesture, left_active) = TRACK.with_borrow_mut(|t| {
                    let gesture = t.feed(id, tip, sx, now);
                    (gesture, t.left_active())
                });
                super::switcher::edge_contact(left_active || gesture == Some(Gesture::SwitchList));
                if winrust_common::trace::enabled("switcher-full") {
                    winrust_common::trace::log("switcher-full", &format!("touch device=0x{dev:x} id={id} tip={tip} x={sx:.5} now={now} gesture={gesture:?}"));
                }
                if let Some(g) = gesture {
                    found = Some(g);
                }
            }
        }
        found
    })
}

// ---------------------------------------------------------------- the mouse corners (a hook thread)

static TARGET: AtomicIsize = AtomicIsize::new(0);
static TOP: AtomicBool = AtomicBool::new(false); // the corners are at the top (the bar is at the bottom)
static IN: AtomicU8 = AtomicU8::new(0); // 0 none, 1 the right corner, 2 the left one

/// Which corners are free: the bottom ones, unless the bar sits at the bottom. Again when the style changes.
pub fn corner_side() {
    TOP.store(winrust_common::style::side() == winrust_common::style::Side::Bottom, Relaxed);
}

unsafe extern "system" fn ll_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && matches!(wp as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
        let pointer = &*(lp as *const MSLLHOOKSTRUCT);
        let window = WindowFromPoint(pointer.pt);
        PostMessageW(TARGET.load(Relaxed) as HWND, super::WM_OUTSIDE_CLICK, window as usize, 0);
    }
    if code >= 0 && wp as u32 == WM_MOUSEMOVE {
        let m = &*(lp as *const MSLLHOOKSTRUCT);
        // touch and pen make mouse moves too (marked MI_WP_SIGNATURE): the edges handle those
        if m.dwExtraInfo & 0xFFFF_FF00 != 0xFF51_5700 {
            let c = corner_at(m.pt);
            let was = IN.swap(c, Relaxed);
            if c != 0 && c != was {
                PostMessageW(TARGET.load(Relaxed) as HWND, super::WM_CORNER, (c - 1) as usize, 0);
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

fn corner_in_rect(p: POINT, r: RECT, top: bool) -> u8 {
    let edge_y = if top { p.y >= r.top && p.y <= r.top + 1 } else { p.y >= r.bottom - 2 && p.y < r.bottom };
    if !edge_y {
        0
    } else if p.x >= r.right - 2 && p.x < r.right {
        1
    } else if p.x >= r.left && p.x <= r.left + 1 {
        2
    } else {
        0
    }
}

/// 1 / 2 when `p` is in the right / left free corner of the monitor under the pointer (its last two pixels).
unsafe fn corner_at(p: POINT) -> u8 {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    let m = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    if m.is_null() || GetMonitorInfoW(m, &mut mi) == 0 { return 0; }
    corner_in_rect(p, mi.rcMonitor, TOP.load(Relaxed))
}

unsafe fn corner_thread() {
    let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse), windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()), 0);
    if hook.is_null() {
        return;
    }
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        DispatchMessageW(&msg);
    }
    UnhookWindowsHookEx(hook);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swipe(t: &mut Tracker, id: u32, xs: &[f32], lift: bool) -> Vec<Gesture> {
        let mut out = vec![];
        let mut now = 1000;
        for &x in xs {
            now += 10;
            out.extend(t.feed(id, true, x, now));
        }
        if lift {
            out.extend(t.feed(id, false, *xs.last().unwrap(), now + 10));
        }
        out
    }

    #[test]
    fn screen_uv_matches_screen_x_and_rotates_corners() {
        for orient in 0..=3u32 {
            for (u, v) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.25, 0.75)] {
                let (sx, sy) = screen_uv(u, v, orient);
                assert!((sx - screen_x(u, v, orient)).abs() < 1e-6);
                assert!((0.0..=1.0).contains(&sy), "orient {orient} sy in 0..1");
            }
        }
        assert_eq!(screen_uv(1.0, 0.5, 0), (1.0, 0.5)); // right edge stays right edge upright
        assert_eq!(screen_uv(0.0, 0.0, 2), (1.0, 1.0)); // 180 deg flips both
    }

    #[test]
    fn corners_use_the_monitor_under_the_pointer() {
        let second = RECT { left: -1920, top: -200, right: 0, bottom: 880 };
        assert_eq!(corner_in_rect(POINT { x: -1, y: -200 }, second, true), 1);
        assert_eq!(corner_in_rect(POINT { x: -1920, y: 879 }, second, false), 2);
        assert_eq!(corner_in_rect(POINT { x: -960, y: -200 }, second, true), 0);
        assert_eq!(corner_in_rect(POINT { x: -1, y: 300 }, second, true), 0);
    }

    #[test]
    fn right_swipe_shows_the_charms() {
        let mut t = Tracker::default();
        assert_eq!(swipe(&mut t, 1, &[0.999, 0.99, 0.975, 0.95, 0.9], true), vec![Gesture::Charms]);
    }

    #[test]
    fn left_swipe_is_the_switcher() {
        let mut t = Tracker::default();
        assert_eq!(swipe(&mut t, 1, &[0.001, 0.02, 0.06, 0.08], true), vec![Gesture::SwitchList]);
    }

    #[test]
    fn fast_left_swipe_is_the_previous_app() {
        let mut t = Tracker::default();
        let mut now = 1000;
        for &x in &[0.001f32, 0.03, 0.055, 0.08] {
            now += 5; // 20 ms total, under FAST_MS
            assert!(t.feed(1, true, x, now).is_none());
        }
        assert_eq!(t.feed(1, false, 0.08, now + 5), Some(Gesture::PrevApp));
    }

    #[test]
    fn not_from_an_edge_or_too_short_or_two_fingers_is_nothing() {
        let mut t = Tracker::default();
        assert!(swipe(&mut t, 1, &[0.5, 0.4, 0.2], true).is_empty(), "the middle of the screen");
        assert!(swipe(&mut t, 2, &[0.0, 0.02], true).is_empty(), "too short");
        assert!(t.feed(3, true, 0.995, 2000).is_none());
        assert!(t.feed(4, true, 0.5, 2005).is_none(), "a second finger");
        assert!(t.feed(3, true, 0.9, 2010).is_none(), "no charms during a two-finger gesture");
        assert!(t.feed(3, false, 0.9, 2020).is_none());
    }

    #[test]
    fn a_finger_the_digitizer_forgot_does_not_block_the_next_swipe() {
        let mut t = Tracker::default();
        assert!(t.feed(1, true, 0.999, 1000).is_none());
        // no "up" ever comes for finger 1; a new swipe 1 s later works
        assert_eq!(t.feed(2, true, 0.999, 2000), None);
        assert_eq!(t.feed(2, true, 0.95, 2010), None);
        assert_eq!(t.feed(2, false, 0.95, 2020), Some(Gesture::Charms));
    }

    #[test]
    fn a_turned_screen_maps_the_digitizer() {
        assert_eq!(screen_x(0.1, 0.7, 0), 0.1);
        assert_eq!(screen_x(0.1, 0.7, 1), 0.7);
        assert!((screen_x(0.1, 0.7, 2) - 0.9).abs() < 1e-6);
        assert!((screen_x(0.1, 0.7, 3) - 0.3).abs() < 1e-6);
    }
}
