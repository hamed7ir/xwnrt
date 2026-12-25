//! The quick-settings tiles that have a state of their own: Bluetooth and airplane mode (Windows.Devices.Radios), energy saver
//! (the "best power efficiency" power mode), accessibility (sticky keys, filter keys, and whether Narrator / Magnifier run).
//! Radio calls wait, so they run in a thread; the flyout reads the cached answer when it repaints.
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering::Relaxed};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows_sys::{
    Win32::{
        System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::GUID,
};

// -1: no such radio, 0 off, 1 on, -2 not read yet
static BT: AtomicI8 = AtomicI8::new(-2);
static AIR: AtomicI8 = AtomicI8::new(-2);
static WIFI_RADIO: AtomicI8 = AtomicI8::new(-2);
// Wi-Fi / BT states remembered on entering airplane mode (-2 not read yet, 0 off, 1 on) so leaving airplane restores them.
static AIR_WAS_WIFI: AtomicI8 = AtomicI8::new(-2);
static AIR_WAS_BT: AtomicI8 = AtomicI8::new(-2);
static BUSY: AtomicBool = AtomicBool::new(false);
static ACC: AtomicI8 = AtomicI8::new(-2);
static ECO: AtomicI8 = AtomicI8::new(-2);
static NIGHT: AtomicI8 = AtomicI8::new(-2);
static WIFI_TOGGLE_BUSY: AtomicBool = AtomicBool::new(false);

fn radios() -> Vec<Radio> {
    // the worker threads run WinRT calls: without COM on the thread they fail at once and no radio is ever found
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    Radio::GetRadiosAsync().and_then(|a| a.join()).map(|v| v.into_iter().collect()).unwrap_or_default()
}

/// Reads the radios again (one thread at a time).
pub fn refresh() {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let rs = radios();
        let on = |r: &Radio| r.State().is_ok_and(|s| s == RadioState::On);
        let bt: Vec<_> = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::Bluetooth)).collect();
        BT.store(if bt.is_empty() { -1 } else { bt.iter().any(|r| on(r)) as i8 }, Relaxed);
        AIR.store(if rs.is_empty() { -1 } else { rs.iter().all(|r| !on(r)) as i8 }, Relaxed);
        let wf: Vec<_> = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::WiFi)).collect();
        if !WIFI_TOGGLE_BUSY.load(Relaxed) {
            WIFI_RADIO.store(if wf.is_empty() { -1 } else { wf.iter().any(|r| on(r)) as i8 }, Relaxed);
        }
        read_hotspot();
        read_media();
        ACC.store(accessibility_state() as i8, Relaxed);
        ECO.store(energy_saver_state() as i8, Relaxed);
        NIGHT.store(match night_light_state() { Some(v) => v as i8, None => -1 }, Relaxed);
        BUSY.store(false, Relaxed);
    });
}

pub fn bluetooth() -> Option<bool> {
    match BT.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn wifi() -> Option<bool> {
    match WIFI_RADIO.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn airplane() -> Option<bool> {
    match AIR.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// True when launched with `WINRUST_SAFE_SERVER=1` (server polish testing): ALL radio/network/hotspot setters
/// and brightness writes are no-ops so a test click can NEVER cut server connectivity or change display settings.
pub fn safe_server_mode() -> bool {
    std::env::var_os("WINRUST_SAFE_SERVER").is_some()
}

/// Pure decision: what leaving airplane mode does to Wi-Fi (or BT) given the state remembered before airplane mode.
pub(crate) fn airplane_restore_wifi(remembered: i8) -> bool {
    remembered != 0
}

/// Switches Bluetooth, or airplane mode (everything off; leaving it restores Wi-Fi and Bluetooth to what they were).
pub fn set(air: bool, on: bool) {
    if safe_server_mode() {
        return;
    }
    if air {
        AIR.store(on as i8, Relaxed); // the tile follows the click at once; refresh() corrects it
        if on {
            // Optimistic pre-cache so a second quick click still remembers the right pre-airplane state.
            let (w, b) = (WIFI_RADIO.load(Relaxed), BT.load(Relaxed));
            if w >= 0 { AIR_WAS_WIFI.store(w, Relaxed); }
            if b >= 0 { AIR_WAS_BT.store(b, Relaxed); }
            WIFI_RADIO.store(0, Relaxed);
            BT.store(0, Relaxed);
        }
    } else {
        BT.store(on as i8, Relaxed);
    }
    std::thread::spawn(move || {
        let rs = radios();
        let (was_wifi, was_bt) = if air && on {
            let is_on = |r: &Radio| r.State().is_ok_and(|s| s == RadioState::On);
            let wf = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::WiFi)).any(|r| is_on(r));
            let bt = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::Bluetooth)).any(|r| is_on(r));
            AIR_WAS_WIFI.store(wf as i8, Relaxed);
            AIR_WAS_BT.store(bt as i8, Relaxed);
            (wf, bt)
        } else {
            (airplane_restore_wifi(AIR_WAS_WIFI.load(Relaxed)), airplane_restore_wifi(AIR_WAS_BT.load(Relaxed)))
        };
        for r in rs {
            let kind = r.Kind().ok();
            if air {
                if on {
                    let _ = r.SetStateAsync(RadioState::Off).and_then(|a| a.join());
                } else {
                    // Do not force Wi-Fi (or BT) on when it was off before airplane mode.
                    let want = match kind {
                        Some(RadioKind::WiFi) => Some(was_wifi),
                        Some(RadioKind::Bluetooth) => Some(was_bt),
                        _ => None,
                    };
                    if let Some(restore) = want {
                        let state = if restore { RadioState::On } else { RadioState::Off };
                        let _ = r.SetStateAsync(state).and_then(|a| a.join());
                    }
                }
            } else if kind == Some(RadioKind::Bluetooth) {
                let state = if on { RadioState::On } else { RadioState::Off };
                let _ = r.SetStateAsync(state).and_then(|a| a.join());
            }
        }
        BUSY.store(false, Relaxed);
        refresh();
    });
}

/// Switches Wi-Fi through Windows' radio manager, like Settings does: the WLAN API alone cannot turn on a radio that airplane
/// mode or Settings switched off ("Wi-Fi is locked"). `fallback` runs when there is no Wi-Fi radio to ask or it refuses.
pub fn set_wifi(on: bool, fallback: impl FnOnce() + Send + 'static) {
    if safe_server_mode() {
        return;
    }
    WIFI_RADIO.store(on as i8, Relaxed); // optimistic: switch thumb follows the click at once
    WIFI_TOGGLE_BUSY.store(true, Relaxed);
    std::thread::spawn(move || {
        let state = if on { RadioState::On } else { RadioState::Off };
        let done = radios().iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::WiFi)).fold(None, |acc: Option<bool>, r| {
            let ok = r.SetStateAsync(state).and_then(|a| a.join()).is_ok_and(|s| s == windows::Devices::Radios::RadioAccessStatus::Allowed);
            Some(acc.unwrap_or(true) && ok)
        });
        if done != Some(true) {
            fallback();
        }
        if AIR.load(Relaxed) == 1 {
            AIR_WAS_WIFI.store(on as i8, Relaxed);
        }
        WIFI_TOGGLE_BUSY.store(false, Relaxed);
        refresh();
    });
}
// ---- energy saver ----

const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const BALANCED: GUID = GUID::from_u128(0);

/// An export of powrprof.dll that its import library does not list, so it is looked up at run time.
/// winrust-rt: the overlay ("power mode") exports exist on 15035, a pre-release of 1703 where the power mode did not ship
/// yet; calling them there (GUID by value) crashed the bar when the energy saver tile was tapped. Used from 16299 on.
fn powrprof_module() -> Option<usize> {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    static DLL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    if winrust_common::glass::build() < 16299 {
        return None;
    }
    // Loaded once from System32 and kept loaded because powrprof_cached keeps the export pointers for the process lifetime
    // (the old code called LoadLibraryW on every read and never FreeLibrary'd, leaking a reference per poll).
    let handle = *DLL.get_or_init(|| unsafe {
        let dll: Vec<u16> = "powrprof.dll".encode_utf16().chain([0]).collect();
        LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) as usize
    });
    (handle != 0).then_some(handle)
}

fn powrprof_cached(slot: &std::sync::OnceLock<Option<usize>>, name: &[u8]) -> Option<usize> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    if winrust_common::glass::build() < 16299 {
        return None;
    }
    *slot.get_or_init(|| {
        let module = powrprof_module()?;
        unsafe { GetProcAddress(module as _, name.as_ptr()).map(|f| f as usize) }
    })
}

fn powrprof(name: &[u8]) -> Option<usize> {
    static GET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    static SET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    match name {
        b"PowerGetActualOverlayScheme\0" => powrprof_cached(&GET, name),
        b"PowerSetActiveOverlayScheme\0" => powrprof_cached(&SET, name),
        _ => None,
    }
}

/// The power mode in force (None where Windows has no such setting).
fn overlay() -> Option<GUID> {
    let f = powrprof(b"PowerGetActualOverlayScheme\0")?;
    let mut g = BALANCED;
    (unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(*mut GUID) -> u32>(f)(&mut g) } == 0).then_some(g)
}

/// On while the power mode is "best power efficiency" or Windows' battery saver is on.
fn energy_saver_state() -> bool {
    let eco = overlay().is_some_and(|g| (g.data1, g.data2, g.data3, g.data4) == (EFFICIENCY.data1, EFFICIENCY.data2, EFFICIENCY.data3, EFFICIENCY.data4));
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    eco || (unsafe { GetSystemPowerStatus(&mut s) } != 0 && s.SystemStatusFlag == 1)
}

/// Last state read by refresh(); painting never loads the power library.
pub fn energy_saver() -> bool {
    ECO.load(Relaxed) == 1
}

pub fn set_energy_saver(on: bool) {
    if powrprof(b"PowerSetActiveOverlayScheme\0").is_none() {
        // winrust-rt: overlay schemes arrived after 15035; open the battery-saver page this build does have
        unsafe { crate::open(&crate::wide("ms-settings:batterysaver")) };
        crate::fly::close();
        return;
    }
    ECO.store(on as i8, Relaxed);
    std::thread::spawn(move || {
        if let Some(f) = powrprof(b"PowerSetActiveOverlayScheme\0") {
            unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(GUID) -> u32>(f)(if on { EFFICIENCY } else { BALANCED }) };
        }
        refresh();
    });
}

// ---- accessibility ----

const SKF_ON: u32 = 1; // STICKYKEYS / FILTERKEYS: the feature is on

pub fn sticky_keys() -> bool {
    let mut k = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, dwFlags: 0 };
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, 0) != 0 && k.dwFlags & SKF_ON != 0 }
}

pub fn filter_keys() -> bool {
    let mut k = FILTERKEYS { cbSize: size_of::<FILTERKEYS>() as u32, dwFlags: 0, iWaitMSec: 0, iDelayMSec: 0, iRepeatMSec: 0, iBounceMSec: 0 };
    unsafe { SystemParametersInfoW(SPI_GETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, 0) != 0 && k.dwFlags & SKF_ON != 0 }
}

/// Switches sticky keys (`filter` false) or filter keys; the setting is kept for the user.
pub fn set_keys(filter: bool, on: bool) {
    unsafe {
        if filter {
            let mut k = FILTERKEYS { cbSize: size_of::<FILTERKEYS>() as u32, dwFlags: 0, iWaitMSec: 0, iDelayMSec: 0, iRepeatMSec: 0, iBounceMSec: 0 };
            SystemParametersInfoW(SPI_GETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, 0);
            k.dwFlags = if on { k.dwFlags | SKF_ON } else { k.dwFlags & !SKF_ON };
            SystemParametersInfoW(SPI_SETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        } else {
            let mut k = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, dwFlags: 0 };
            SystemParametersInfoW(SPI_GETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, 0);
            k.dwFlags = if on { k.dwFlags | SKF_ON } else { k.dwFlags & !SKF_ON };
            SystemParametersInfoW(SPI_SETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        }
    }
}

/// Whether a program of that exe name is running (Narrator.exe, Magnify.exe).
pub fn running(exe: &str) -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Diagnostics::ToolHelp::*};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok && !found {
            let n = &e.szExeFile[..e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len())];
            found = String::from_utf16_lossy(n).eq_ignore_ascii_case(exe);
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// Anything of the accessibility group is on (lights the tile).
fn accessibility_state() -> bool {
    sticky_keys() || filter_keys() || running("Narrator.exe") || running("Magnify.exe")
}

/// Last state read by refresh(); painting never enumerates processes.
pub fn accessibility_on() -> bool {
    ACC.load(Relaxed) == 1
}

// ---- mobile hotspot (#176) ----

// -1: no internet connection to share (or no hotspot), 0 off, 1 on, -2 not read yet
static HOT: AtomicI8 = AtomicI8::new(-2);

fn tethering() -> Option<windows::Networking::NetworkOperators::NetworkOperatorTetheringManager> {
    use windows::Networking::{Connectivity::NetworkInformation, NetworkOperators::NetworkOperatorTetheringManager};
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let p = NetworkInformation::GetInternetConnectionProfile().ok()?;
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&p).ok()
}

fn read_hotspot() {
    use windows::Networking::NetworkOperators::TetheringOperationalState;
    let s = tethering().and_then(|m| m.TetheringOperationalState().ok());
    HOT.store(match s { Some(TetheringOperationalState::On | TetheringOperationalState::InTransition) => 1, Some(TetheringOperationalState::Off) => 0, _ => -1 }, Relaxed);
}

pub fn hotspot() -> Option<bool> {
    match HOT.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Starts or stops sharing the internet connection over Wi-Fi (the network name and password are the ones set in Windows).
pub fn set_hotspot(on: bool) {
    if safe_server_mode() {
        return;
    }
    HOT.store(on as i8, Relaxed);
    std::thread::spawn(move || {
        if let Some(m) = tethering() {
            let _ = if on { m.StartTetheringAsync().and_then(|a| a.join()).map(|_| ()) } else { m.StopTetheringAsync().and_then(|a| a.join()).map(|_| ()) };
        }
        read_hotspot();
    });
}

// ---- night light (#166) ----
// Windows keeps it in a CloudStore blob; byte 18 is 0x15 when on, 0x13 when off, and "on" carries two more bytes (10 00) at 23.
// shortcut: the blob layout is undocumented (the same as the community toggles use); if Windows changes it the tile shows None.

const NL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";

fn nl_read() -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::*;
    let (key, val): (Vec<u16>, Vec<u16>) = (NL_KEY.encode_utf16().chain([0]).collect(), "Data".encode_utf16().chain([0]).collect());
    let mut buf = vec![0u8; 256];
    let mut len = buf.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len) };
    (r == 0).then(|| {
        buf.truncate(len as usize);
        buf
    })
}

/// The night-light state the blob says (None: no blob or a layout we do not know).
pub fn night_light_of(d: &[u8]) -> Option<bool> {
    match d.get(18)? {
        0x15 => Some(true),
        0x13 => Some(false),
        _ => None,
    }
}

/// The blob switched to `on`, with its change counter bumped so Windows applies it; None when it is already so or unknown.
pub fn night_light_blob(d: &[u8], on: bool) -> Option<Vec<u8>> {
    if night_light_of(d)? == on || d.len() < 25 {
        return None;
    }
    let mut v = d.to_vec();
    v[18] = if on { 0x15 } else { 0x13 };
    if on {
        v.splice(23..23, [0x10, 0x00]);
    } else {
        v.drain(23..25);
    }
    if let Some(b) = v[10..15].iter_mut().find(|b| **b != 0xff) {
        *b += 1;
    }
    Some(v)
}

/// Without Explorer Windows' own night light stops working after sleep (#225): then the tile switches WinRust Settings'
/// filter, the same one as on its Display page.
fn own_filter() -> Option<std::path::PathBuf> {
    let exe = std::path::PathBuf::from(std::env::var_os("ProgramFiles")?).join(r"rust-settings\rust-settings.exe");
    (!super::EXPLORER_UP.load(std::sync::atomic::Ordering::Relaxed) && exe.is_file()).then_some(exe)
}

fn night_light_state() -> Option<bool> {
    let windows = nl_read().as_deref().and_then(night_light_of);
    if own_filter().is_none() {
        return windows;
    }
    let own = winrust_common::reg::get_dword(r"HKCU\Software\WinRust\NightLight", "Kelvin").unwrap_or(0) > 0;
    Some(own || windows == Some(true))
}

/// Last state read by refresh(); painting never reads the registry or checks the Settings exe.
pub fn night_light() -> Option<bool> {
    match NIGHT.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn set_night_light(on: bool) -> bool {
    let ok = match own_filter() {
        Some(exe) => {
            if !on {
                set_windows_night_light(false); // whichever of the two was on
            }
            std::process::Command::new(exe).args(["--nightset", if on { "4800" } else { "0" }]).spawn().is_ok()
        }
        None => set_windows_night_light(on),
    };
    if ok {
        NIGHT.store(on as i8, Relaxed);
        refresh();
    }
    ok
}

fn set_windows_night_light(on: bool) -> bool {
    use windows_sys::Win32::System::Registry::*;
    let Some(v) = nl_read().and_then(|d| night_light_blob(&d, on)) else { return false };
    let (key, val): (Vec<u16>, Vec<u16>) = (NL_KEY.encode_utf16().chain([0]).collect(), "Data".encode_utf16().chain([0]).collect());
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), REG_BINARY, v.as_ptr() as _, v.len() as u32) == 0 }
}

// ---- media (#166): what plays now, through Windows' media sessions (the same source as the volume flyout's player) ----

#[derive(Clone, Default)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

pub static MEDIA: std::sync::Mutex<Option<Media>> = std::sync::Mutex::new(None);
static MEDIA_API: AtomicBool = AtomicBool::new(true);

/// False after Windows refuses the media-session manager (15035 has no such API); the card then takes no room.
pub fn media_supported() -> bool {
    MEDIA_API.load(Relaxed)
}

fn session_manager() -> Option<windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as M;
    if !MEDIA_API.load(Relaxed) { return None; } // 15035 refused once: never re-run the blocking RequestAsync on polls
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let request = M::RequestAsync();
    match request.and_then(|a| a.join()) {
        Ok(m) => {
            MEDIA_API.store(true, Relaxed);
            Some(m)
        }
        Err(_) => {
            MEDIA_API.store(false, Relaxed);
            None
        }
    }
}

fn read_media_with(mgr: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager) {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as S;
    let m = mgr.GetCurrentSession().ok().and_then(|s| {
        let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|st| st == S::Playing);
        Some(Media { title: p.Title().map(|t| t.to_string()).unwrap_or_default(), artist: p.Artist().map(|t| t.to_string()).unwrap_or_default(), playing })
    });
    *winrust_common::lock(&MEDIA) = m;
}

fn read_media() {
    if let Some(mgr) = session_manager() { read_media_with(&mgr); }
}

/// 0 previous, 1 play / pause, 2 next.
pub fn media(cmd: u8) {
    if let Some(m) = MEDIA.lock().unwrap().as_mut().filter(|_| cmd == 1) {
        m.playing = !m.playing; // the button follows the click at once
    }
    std::thread::spawn(move || {
        let mgr = session_manager();
        if let Some(s) = mgr.as_ref().and_then(|m| m.GetCurrentSession().ok()) {
            let _ = match cmd {
                0 => s.TrySkipPreviousAsync().and_then(|a| a.join()),
                2 => s.TrySkipNextAsync().and_then(|a| a.join()),
                _ => s.TryTogglePlayPauseAsync().and_then(|a| a.join()),
            };
            std::thread::sleep(std::time::Duration::from_millis(300)); // the player needs a moment to report the new track
        }
        // reuse the manager we already opened on this thread instead of RequestAsync a second time
        if let Some(mgr) = &mgr { read_media_with(mgr); }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn powrprof_export_lookup_is_cached() {
        use super::powrprof;
        assert_eq!(powrprof(b"UnknownOverlayExport\0"), None);
        assert_eq!(powrprof(b"PowerGetActualOverlayScheme\0"), powrprof(b"PowerGetActualOverlayScheme\0"));
        assert_eq!(powrprof(b"PowerSetActiveOverlayScheme\0"), powrprof(b"PowerSetActiveOverlayScheme\0"));
    }

    #[test]
    fn night_light_blob_round_trip() {
        let mut off = vec![0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06, 0x10, 0x20, 0x30, 0x40, 0x50, 0x00, 0x2A, 0x2B, 0x0E, 0x10, 0x43, 0x42, 0x01, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14, 0x00, 0x00];
        off[18] = 0x13;
        assert_eq!(super::night_light_of(&off), Some(false));
        let on = super::night_light_blob(&off, true).unwrap();
        assert_eq!((super::night_light_of(&on), on.len(), &on[23..25], on[10]), (Some(true), off.len() + 2, &[0x10u8, 0x00][..], 0x11));
        assert!(super::night_light_blob(&on, true).is_none()); // already on
        let back = super::night_light_blob(&on, false).unwrap();
        assert_eq!((super::night_light_of(&back), back.len(), back[11]), (Some(false), off.len(), 0x20)); // the counter moved on: [10] is 0x12
        assert_eq!(back[10], 0x12);
        assert_eq!(super::night_light_of(&[0u8; 5]), None);
    }
}
