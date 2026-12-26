// Own flyouts instead of the stock Windows ones: Start (search + all apps + power), Wi-Fi, volume, battery
// (+ brightness), calendar. One popup window; what it shows depends on `Kind`.
use super::*;
use std::sync::Mutex;

// winrust-rt: the Start menu's models (Win11, Win10 tiles, Win8.1 full screen, Win7) and their shared core
#[path = "start.rs"]
pub(crate) mod start;
#[path = "start10.rs"]
mod start10;
#[path = "start11.rs"]
mod start11;
#[path = "start7.rs"]
mod start7;
#[path = "start81.rs"]
pub(crate) mod start81;
#[path = "start81dll.rs"]
pub(crate) mod start81dll;
#[path = "start_profile.rs"]
mod start_profile;
#[path = "livetile.rs"]
mod livetile; // winrust-rt: live tiles of the Windows 10 / 8.1 models
#[path = "uwptile.rs"]
pub(crate) mod uwptile; // winrust-rt: native UWP brand logo tiles + AUMID resolution helpers
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Quick,
    Wifi,
    Cal,
    Start,
    Menu, // right-click menu of the bar
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    VolSlide,
    BrightSlide,
    Mute,
    WifiSwitch,
    Tile(u8),
    WifiMore,
    Net(usize),
    NetOff, // the connected network's Disconnect action in its menu
    Ctx(u8), // an item of the Wi-Fi panel's right-click menu
    Settings(&'static str),
    Menu(u8),
    CalPrev,
    CalNext,
    CalToday,
    Note(u32), // dismiss this notification's cross
    NoteOpen(u32), // activate this notification's source app, leaving the notification in Windows
    NoteClear,
    Power(u8),  // 0 lock, 1 sleep, 2 restart, 3 shut down
    Media(u8),  // quick settings' player: 0 previous, 1 play / pause, 2 next
    Keyboard,   // the small on-screen keyboard icon: a manual show/hide toggle
    SearchField, // the Start search text area: automatic show-only field invocation
    // winrust-rt: the Start models (start.rs)
    Item(u8, usize), // an app: list (start::LIST_*), index in it
    AllApps,         // every app, A to Z
    Desktop,         // the 8.1 desktop tile: close Start to return to the previous desktop
    Back,            // back from every app to the model's home
    PowerMenu,       // the power choices open inside the panel
    Place(u8),       // start::PLACE_*: Documents, Pictures, This PC, Settings ...
    User,            // the user's name / picture: account settings
    Model(u16),      // a model's own action (start::model_act): a letter jump, a rail button, a group ...
    Nop,             // takes a click and does nothing (the power card's padding: nothing under it opens)
    Recent(u8),      // a recently opened file (start::Data::recent)
}

/// winrust-rt: a panel's corner radius in logical px (the Start models have their own; 0 = square).
fn panel_rad(k: Kind) -> i32 {
    if k == Kind::Start { start::corner() } else { 16 }
}

/// winrust-rt: how far a panel rises into place as it opens (the full-screen Start screen does not move).
fn rise(k: Kind) -> i32 {
    if k == Kind::Start && start::fullscreen() { 0 } else { sc(14) }
}

/// The manual keyboard icon: a real show/hide toggle. Text fields use `winrust_common::touch::field_focus` instead.
pub fn touch_keyboard() {
    winrust_common::touch::toggle();
}

struct Net {
    ssid: String,
    q: i32,
    secure: bool,
    profile: Option<String>,
    connected: bool,
    auth: i32,
    g: windows_sys::core::GUID, // the adapter that sees it
}

struct Conn {
    ssid: String,
    auth: i32,
    q: i32,
    rx: u32, // Mbps
    tx: u32,
    phy: &'static str,
}

fn auth_name(a: i32) -> &'static str {
    match a {
        1 => t!("Открытая", "Open", ja: "オープン", pt: "Aberta", zh: "开放"),
        2 => "WEP",
        3 => "WPA",
        4 => "WPA‑Personal",
        6 => "WPA2",
        7 => "WPA2‑Personal",
        8 => "WPA3",
        9 => "WPA3‑Personal",
        _ => t!("Защищено", "Secured", ja: "保護あり", pt: "Protegida", zh: "已加密"),
    }
}

fn phy_name(t: i32) -> &'static str {
    match t {
        7 => "Wi‑Fi 4",
        8 => "Wi‑Fi 5",
        10 => "Wi‑Fi 6",
        11 => "Wi‑Fi 7",
        4..=6 => "802.11a/b/g",
        _ => "Wi‑Fi",
    }
}

static APPS: Mutex<Vec<(String, Vec<u16>)>> = Mutex::new(Vec::new()); // Start menu shortcuts: (name, .lnk path)
pub static PREVIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false); // `--preview`: stays open without focus
// winrust-rt: `--preview ... --offscreen`: the panel opens far left of every screen (server tests take it with PrintWindow;
// the full-screen Start screen would cover the session's whole desktop)
pub static PREVIEW_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
// winrust-rt: moves on each time load_apps stores a new list (start::tick paints the open Start again then)
pub(crate) static APPS_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
// winrust-rt: how many entries load_apps stored (the A-Z list); what comes after them are rust-search finds for a query
pub(crate) static APPS_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// winrust-rt: how far left the preview panel sits (0 normally): FIN keeps the place it would have, the window is moved.
fn off_x() -> i32 {
    if PREVIEW_OFF.load(Relaxed) { unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) - 20000 } } else { 0 }
}
static BRIGHT: AtomicI32 = AtomicI32::new(-1); // -1 = no controllable display (desktop PC)

thread_local! {
    static FLY: Cell<Option<Kind>> = const { Cell::new(None) };
    static FH: Cell<HWND> = const { Cell::new(null_mut()) };
    static DEACT: Cell<(Option<Kind>, u64)> = const { Cell::new((None, 0)) }; // panel closed by losing focus, and when
    static KBTRIES: Cell<u32> = const { Cell::new(0) }; // winrust-rt: how often the panel looked at a keyboard that took its activation
    static CAL: Cell<(i32, i32)> = const { Cell::new((2026, 1)) };
    static NETS: RefCell<Vec<Net>> = const { RefCell::new(Vec::new()) };
    static CONN: RefCell<Option<Conn>> = const { RefCell::new(None) };
    static PASS: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static CONNECTING: RefCell<Option<(String, u64)>> = const { RefCell::new(None) }; // the network being joined and since when: its row animates
    static CTX: RefCell<Option<(String, i32, i32, u64)>> = const { RefCell::new(None) }; // Wi-Fi right-click menu: network (by name: the list reorders), x, y (px), opened at
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static SCROLL: Cell<usize> = const { Cell::new(0) };
    static SELALL: Cell<bool> = const { Cell::new(false) }; // Ctrl+A in the search: the next key replaces the query
    static ICONS: RefCell<HashMap<Vec<u16>, HICON>> = RefCell::new(HashMap::new()); // by path: the app list is reloaded and reordered
    static SEL: Cell<usize> = const { Cell::new(0) }; // Start: the row Enter opens (arrow keys move it)
    static OVER: Cell<Option<Act>> = const { Cell::new(None) };
    static DRAG: Cell<u8> = const { Cell::new(0) }; // 0 none, 1 volume slider, 2 brightness slider
    static MENU_X: Cell<i32> = const { Cell::new(0) };
    static CONFIRM: Cell<i32> = const { Cell::new(-1) };
    static FIN: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // where the open flyout rests
    static PFADE: Cell<u8> = const { Cell::new(255) }; // winrust-rt: the open panel's fade now (per-pixel glass)
    static GFADE: Cell<u8> = const { Cell::new(255) }; // winrust-rt: the closing panel's fade now
    static T0: Cell<u64> = const { Cell::new(0) }; // when it started opening
    static JUST: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) }; // the app pinned last and when: its row pulses
    static GHOST: Cell<(HWND, u64, (i32, i32))> = const { Cell::new((null_mut(), 0, (0, 0))) }; // the closing flyout: window, start, position
}

/// January..December in the UI language; Japanese and Chinese name the month by its number (see `month_title`).
fn month_name(m: i32) -> &'static str {
    [
        t!("Январь", "January", ja: "1月", pt: "Janeiro", zh: "1月"),
        t!("Февраль", "February", ja: "2月", pt: "Fevereiro", zh: "2月"),
        t!("Март", "March", ja: "3月", pt: "Março", zh: "3月"),
        t!("Апрель", "April", ja: "4月", pt: "Abril", zh: "4月"),
        t!("Май", "May", ja: "5月", pt: "Maio", zh: "5月"),
        t!("Июнь", "June", ja: "6月", pt: "Junho", zh: "6月"),
        t!("Июль", "July", ja: "7月", pt: "Julho", zh: "7月"),
        t!("Август", "August", ja: "8月", pt: "Agosto", zh: "8月"),
        t!("Сентябрь", "September", ja: "9月", pt: "Setembro", zh: "9月"),
        t!("Октябрь", "October", ja: "10月", pt: "Outubro", zh: "10月"),
        t!("Ноябрь", "November", ja: "11月", pt: "Novembro", zh: "11月"),
        t!("Декабрь", "December", ja: "12月", pt: "Dezembro", zh: "12月"),
    ][(m.clamp(1, 12) - 1) as usize]
}

/// The calendar header: "Сентябрь 2026", "2026年9月".
fn month_title(y: i32, m: i32) -> String {
    match winrust_common::lang!() {
        winrust_common::Lang::Ja | winrust_common::Lang::Zh => format!("{y}年{m}月"),
        _ => format!("{} {y}", month_name(m)),
    }
}

/// Weekday initials of the calendar's first row, Monday first.
fn weekday_initials() -> [&'static str; 7] {
    [
        t!("Пн", "Mo", ja: "月", pt: "seg", zh: "一"),
        t!("Вт", "Tu", ja: "火", pt: "ter", zh: "二"),
        t!("Ср", "We", ja: "水", pt: "qua", zh: "三"),
        t!("Чт", "Th", ja: "木", pt: "qui", zh: "四"),
        t!("Пт", "Fr", ja: "金", pt: "sex", zh: "五"),
        t!("Сб", "Sa", ja: "土", pt: "sáb", zh: "六"),
        t!("Вс", "Su", ja: "日", pt: "dom", zh: "日"),
    ]
}

// ---------- data ----------

/// Background: collects the Start menu shortcuts once.
pub fn load_apps(icon_px: i32) {
    fn walk(dir: &std::path::Path, depth: u8, out: &mut Vec<(String, Vec<u16>)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                walk(&p, depth + 1, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                if !name.to_lowercase().contains("uninstall") {
                    out.push((name, wide(&p.to_string_lossy())));
                }
            }
        }
    }
    let mut v = Vec::new();
    for (var, sub) in [("ProgramData", r"Microsoft\Windows\Start Menu\Programs"), ("APPDATA", r"Microsoft\Windows\Start Menu\Programs")] {
        if let Some(b) = std::env::var_os(var) {
            walk(&PathBuf::from(b).join(sub), 0, &mut v);
        }
    }
    // Store apps (Settings, Calculator, Terminal, Photos...) have no .lnk: the shell's Apps folder lists them
    let have: std::collections::HashSet<String> = v.iter().map(|a| a.0.to_lowercase()).collect();
    for (name, id) in apps_folder() {
        let ok = id.contains('!') || id.to_lowercase().ends_with(".exe") || id.starts_with("Microsoft.Windows."); // apps, not docs / web links
        if ok && !have.contains(&name.to_lowercase()) && !name.to_lowercase().contains("uninstall") {
            v.push((name, wide(&format!(r"shell:AppsFolder\{id}"))));
        }
    }
    // the classic panels Windows' own search finds and neither list above has (#307)
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    for (name, file) in [
        (t!("Программы и компоненты", "Programs and Features", ja: "プログラムと機能", pt: "Programas e Recursos", zh: "程序和功能"), "appwiz.cpl"),
        (t!("Диспетчер устройств", "Device Manager", ja: "デバイス マネージャー", pt: "Gerenciador de Dispositivos", zh: "设备管理器"), "devmgmt.msc"),
        (t!("Управление дисками", "Disk Management", ja: "ディスクの管理", pt: "Gerenciamento de Disco", zh: "磁盘管理"), "diskmgmt.msc"),
        (t!("Сетевые подключения", "Network Connections", ja: "ネットワーク接続", pt: "Conexões de Rede", zh: "网络连接"), "ncpa.cpl"),
        (t!("Свойства системы", "System Properties", ja: "システムのプロパティ", pt: "Propriedades do Sistema", zh: "系统属性"), "sysdm.cpl"),
    ] {
        v.push((name.to_string(), wide(&format!(r"{sys}\System32\{file}"))));
    }
    v.sort_by_key(|a| a.0.to_lowercase());
    v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    start::load_recent(&v); // winrust-rt: recent files and new apps for Start, read on this thread
    let changed = {
        let mut g = APPS.lock().unwrap();
        let base = APPS_BASE.load(Relaxed).min(g.len());
        // winrust-rt: an unchanged reload must not invalidate every Start layout and repaint the fullscreen 8.1 Apps view.
        if base == v.len() && g[..base] == v {
            false
        } else {
            APPS_BASE.store(v.len(), Relaxed); // under the lock, so a reader never sees the list and its length apart
            *g = v.clone();
            true
        }
    };
    if changed {
        APPS_GEN.fetch_add(1, Relaxed); // the open Start paints a genuinely new list (start::tick)
    }
    start::warm_apps(&v, icon_px);
}

/// (display name, app id) of everything in the shell's Apps folder (what the Windows Start menu lists).
pub fn apps_folder() -> Vec<(String, String)> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING},
    };
    let mut out = vec![];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // this runs on its own thread
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut items = [None];
            let mut got = 0u32;
            if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = items[0].take() else { break };
            let name = |k: SIGDN| {
                it.GetDisplayName(k).ok().map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
            };
            if let (Some(n), Some(id)) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_PARENTRELATIVEPARSING)) {
                out.push((n, id));
            }
        }
    }
    out
}

const EN_KEYS: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
const RU_KEYS: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";

/// The same keys typed in the other layout: "сркщьу" -> "chrome", "ntktuhfv" -> "телеграм".
fn flip_layout(q: &str) -> String {
    let (en, ru): (Vec<char>, Vec<char>) = (EN_KEYS.chars().collect(), RU_KEYS.chars().collect());
    q.chars().map(|c| en.iter().position(|&x| x == c).map(|i| ru[i]).or_else(|| ru.iter().position(|&x| x == c).map(|i| en[i])).unwrap_or(c)).collect()
}

/// How well an app name matches the query (both lower-case): 0 the name starts with it, 1 a word does, 2 the word
/// initials do ("vsc" = Visual Studio Code), 3 it is somewhere inside; None = no match.
fn score(name: &str, q: &str) -> Option<u8> {
    if q.is_empty() {
        return None;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if name.starts_with(q) {
        Some(0)
    } else if words.iter().any(|w| w.starts_with(q)) {
        Some(1)
    } else if q.chars().count() >= 2 && initials.starts_with(q) {
        Some(2)
    } else if name.contains(q) {
        Some(3)
    } else {
        None
    }
}

// ---------- apps pinned to the Start panel (empty at first; added from right-click menus) ----------

static PINNED: Mutex<Vec<String>> = Mutex::new(Vec::new()); // paths of .lnk / .exe files, in the order they were added
/// Bumped on every `PINNED` mutation so `Data::now()` can validate its cached snapshot without cloning the pin list.
static PINS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn pin_file() -> PathBuf {
    appdata_file("topbar-start.txt")
}

thread_local! {
    static OPEN_FIRST_HW: Cell<isize> = const { Cell::new(0) };
    static OPEN_FIRST_T0: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

fn pinned_load() {
    let next: Vec<String> = std::fs::read_to_string(pin_file()).map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    let mut cur = PINNED.lock().unwrap();
    if *cur != next {
        *cur = next;
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

fn wstr(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

pub fn start_pinned(path: &str) -> bool {
    PINNED.lock().unwrap().iter().any(|p| p.eq_ignore_ascii_case(path))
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

/// Adds the app to the Start panel unless it is already there (a drop on the Start button). true = it was added.
pub fn start_pin(path: &str) -> bool {
    if start_pinned(path) {
        return false;
    }
    start_toggle(path);
    JUST.set((path.to_string(), unsafe { now_ms() }));
    true
}

/// The open 8.1/popup Start window handle while it is Start (for charm panes to take as their Z-order owner). Never
/// used to activate or close Start; returns NULL when Start is not the open flyout or its window is gone.
pub(crate) fn start_hwnd() -> HWND {
    let h = FH.get();
    if FLY.get() == Some(Kind::Start) && !h.is_null() && unsafe { IsWindow(h) } != 0 { h } else { null_mut() }
}

/// The open Menu flyout window handle (for `wheelrouter`), NULL when Menu is not the open flyout.
pub(crate) fn menu_hwnd() -> HWND {
    let h = FH.get();
    if FLY.get() == Some(Kind::Menu) && !h.is_null() && unsafe { IsWindow(h) } != 0 { h } else { null_mut() }
}

pub fn is_open(k: Kind) -> bool {
    FLY.get() == Some(k)
}

/// Repaints both Start windows (full-screen flyout and Start-as-desktop) after an external Personalize change.
pub(crate) fn invalidate_starts() {
    unsafe {
        let fh = FH.get();
        if !fh.is_null() {
            InvalidateRect(fh, null(), 0);
        }
        let sd = SD_HWND.get();
        if !sd.is_null() {
            InvalidateRect(sd, null(), 0);
        }
    }
}

pub fn any_open() -> bool {
    FLY.get().is_some()
}

/// Short status line shown at the bottom of the open panel (Start: "Added to Start: ...").
pub fn note(s: &str) {
    NOTE.set(s.to_string());
}

/// Adds the app to the Start panel, or removes it when it is already there.
pub fn start_toggle(path: &str) {
    let added = {
        let mut p = PINNED.lock().unwrap();
        let added = match p.iter().position(|x| x.eq_ignore_ascii_case(path)) {
            Some(i) => {
                p.remove(i);
                false
            }
            None => {
                p.push(path.to_string());
                true
            }
        };
        PINS_GEN.fetch_add(1, Relaxed);
        added
    };
    // Never call back into start:: while holding the PINNED mutex (new_pin_added reads the pin list and moves the pin).
    if added {
        start::new_pin_added();
    }
    pins_save();
}

/// Adds the app at the given position in the Start pin order if it is not pinned yet.
pub fn start_pin_at(path: &str, at: usize) {
    let mut p = PINNED.lock().unwrap();
    if p.iter().any(|x| x.eq_ignore_ascii_case(path)) {
        return;
    }
    let at = at.min(p.len());
    p.insert(at, path.to_string());
    PINS_GEN.fetch_add(1, Relaxed);
    let _ = std::fs::write(pin_file(), p.join("\n"));
}

/// Index of a pinned path, or None.
pub fn pin_index(path: &str) -> Option<usize> {
    PINNED.lock().unwrap().iter().position(|p| p.eq_ignore_ascii_case(path))
}

/// winrust-rt: the pinned apps in pin order.
fn pins() -> Vec<String> {
    PINNED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// winrust-rt: pinned app `k` takes place `j` (a tile moved in Start); kept in memory until `pins_save`.
fn pins_move(k: usize, j: usize) {
    let mut p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if k != j && k < p.len() && j < p.len() {
        let x = p.remove(k);
        p.insert(j, x);
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

/// Reorders / retains `PINNED` by original indices `order` (each kept index appears once, in the order given).
fn pins_apply_order(order: &[usize]) {
    let mut p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if order.iter().any(|&i| i >= p.len()) {
        return;
    }
    let old = p.clone();
    let next: Vec<String> = order.iter().map(|&i| old[i].clone()).collect();
    if *p != next {
        *p = next;
        PINS_GEN.fetch_add(1, Relaxed);
    }
}

fn pins_save() {
    let p = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::write(pin_file(), p.join("\n"));
}

static EXE_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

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

/// The built-in panel through the video driver (`\\.\LCD`, what Windows' own slider talks to): needs no admin rights and no
/// PowerShell. IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS 0x230498 answers (policy, AC %, DC %); IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS
/// 0x23049C takes the same three bytes (policy 3: both). No panel (a desktop PC) = the open fails.
fn lcd_io(code: u32, input: Option<[u8; 3]>) -> Option<[u8; 3]> {
    use windows_sys::Win32::{
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::IO::DeviceIoControl,
    };
    unsafe {
        let h = CreateFileW(wide(r"\\.\LCD").as_ptr(), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let (mut out, mut n) = ([0u8; 3], 0u32);
        let ok = match input {
            Some(i) => DeviceIoControl(h, code, i.as_ptr().cast(), 3, null_mut(), 0, &mut n, null_mut()),
            None => DeviceIoControl(h, code, null(), 0, out.as_mut_ptr().cast(), 3, &mut n, null_mut()),
        } != 0;
        CloseHandle(h);
        ok.then_some(out)
    }
}

fn on_ac() -> bool {
    unsafe {
        let mut s: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS = zeroed();
        windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 1
    }
}

/// winrust-rt: which brightness route this device answers to: 0 = not known yet, 1 = `\\.\LCD` ioctl, 2 = WMI, 3 = the
/// power plan's display brightness (what Windows' own slider writes on many tablets). His Surface 2 (15035) accepts the
/// ioctl without the panel changing, so a route only counts once the panel's own level (WMI CurrentBrightness) moved;
/// where that level cannot be read, the first route that reports success is used.
static BRIGHT_ROUTE: AtomicI32 = AtomicI32::new(0);

fn panel_level() -> Option<i32> {
    crate::wmi::int(r"root\WMI", "SELECT CurrentBrightness FROM WmiMonitorBrightness", "CurrentBrightness")
}

/// The active power plan's display brightness: read (None) or write and apply (Some).
fn plan_brightness(set: Option<u8>) -> Option<i32> {
    use windows_sys::{
        core::GUID,
        Win32::{Foundation::LocalFree, System::Power::{PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex}},
    };
    const SUB: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99); // GUID_VIDEO_SUBGROUP
    const SET: GUID = GUID::from_u128(0xaded5e82_b909_4619_9949_f5d71dac0bcb); // display brightness
    unsafe {
        let mut scheme: *mut GUID = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut scheme) != 0 || scheme.is_null() {
            return None;
        }
        let r = match set {
            Some(b) => (PowerWriteACValueIndex(null_mut(), scheme, &SUB, &SET, b as u32) == 0
                && PowerWriteDCValueIndex(null_mut(), scheme, &SUB, &SET, b as u32) == 0
                && PowerSetActiveScheme(null_mut(), scheme) == 0)
                .then_some(b as i32),
            None => {
                let mut v = 0u32;
                let rc = if on_ac() { PowerReadACValueIndex(null_mut(), scheme, &SUB, &SET, &mut v) } else { PowerReadDCValueIndex(null_mut(), scheme, &SUB, &SET, &mut v) };
                (rc == 0 && v <= 100).then_some(v as i32)
            }
        };
        LocalFree(scheme as _);
        r
    }
}

/// %ProgramData%\WinRust\brightness.txt: the route found (collect.cmd picks it up).
fn note_route(r: i32, how: &str) {
    if let Some(d) = std::env::var_os("ProgramData") {
        let name = ["none", "lcd ioctl", "wmi", "power plan"][r.clamp(0, 3) as usize];
        let _ = std::fs::write(std::path::Path::new(&d).join(r"WinRust\brightness.txt"), format!("route: {name} ({how})\r\n"));
    }
}

fn read_brightness() {
    std::thread::spawn(|| {
        let ac = on_ac();
        let lcd = || lcd_io(0x23_0498, None).map(|b| if ac { b[1] } else { b[2] } as i32).filter(|v| *v <= 100);
        let v = match BRIGHT_ROUTE.load(Relaxed) {
            2 => panel_level(),
            3 => plan_brightness(None),
            _ => None,
        }
        .or_else(panel_level) // the panel's own level when WMI has it
        .or_else(lcd)
        .or_else(|| plan_brightness(None));
        BRIGHT.store(v.unwrap_or(-1), Relaxed);
    });
}

/// Pure latest-value-wins mailbox update (unit-tested without touching hardware).
fn mbox_put(slot: &mut Option<i32>, v: i32) {
    *slot = Some(v.clamp(0, 100));
}

static BRIGHT_MBOX: std::sync::OnceLock<std::sync::Arc<(std::sync::Mutex<Option<i32>>, std::sync::Condvar)>> = std::sync::OnceLock::new();

/// Enqueues brightness `v` on ONE persistent background worker (no per-frame thread spawn, no concurrent writes finishing
/// out of order, no values dropped during first-run route probing). Only the latest pending value is applied next.
fn set_brightness(v: i32) {
    if crate::quick::safe_server_mode() {
        return;
    }
    let cell = BRIGHT_MBOX.get_or_init(|| {
        let pair = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let wp = std::sync::Arc::clone(&pair);
        std::thread::spawn(move || {
            let (lock, cv) = &*wp;
            loop {
                let mut guard = lock.lock().unwrap();
                while guard.is_none() {
                    guard = cv.wait(guard).unwrap();
                }
                let v = guard.take().unwrap_or(50);
                drop(guard);
                brightness_write_once(v);
            }
        });
        pair
    });
    let (lock, cv) = &**cell;
    if let Ok(mut g) = lock.lock() {
        mbox_put(&mut g, v);
        cv.notify_one();
    }
}

/// Applies one brightness value synchronously on the single brightness worker thread (never call from UI / tests).
fn brightness_write_once(v: i32) {
    let b = v.clamp(0, 100) as u8;
    let apply = |r: i32, level: u8| match r {
        1 => lcd_io(0x23_049C, Some([3, level, level])).is_some(),
        2 => crate::wmi::set_brightness(level),
        3 => plan_brightness(Some(level)).is_some(),
        _ => false,
    };
    let known = BRIGHT_ROUTE.load(Relaxed);
    if known != 0 {
        if apply(known, b) {
            return;
        }
        BRIGHT_ROUTE.store(0, Relaxed); // route stopped answering: probe again below
    }
    let before = panel_level();
    let mut first_ok = 0;
    let mut found = 0;
    for r in 1..=3 {
        if !apply(r, b) {
            continue;
        }
        if first_ok == 0 {
            first_ok = r;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        match (before, panel_level()) {
            (Some(x), Some(y)) if y == x && x != b as i32 => continue, // reported success, the panel did not move
            (Some(_), Some(_)) => {
                found = r;
                note_route(r, "the panel level moved");
                break;
            }
            _ => {
                found = r;
                note_route(r, "no panel level to check, first route that answered");
                break;
            }
        }
    }
    if found == 0 && first_ok != 0 {
        found = first_ok;
        note_route(first_ok, "routes answered but the panel level never moved");
    } else if found == 0 {
        note_route(0, "no route answered");
    }
    BRIGHT_ROUTE.store(found, Relaxed);
    // Re-apply with this value; the worker loop immediately picks up any newer value queued during probing.
    apply(found, b);
}

#[cfg(test)]
mod brightness_mbox_tests {
    use super::mbox_put;

    #[test]
    fn mailbox_keeps_only_latest_value_and_clamps() {
        let mut slot = None;
        mbox_put(&mut slot, 10);
        mbox_put(&mut slot, 75);
        mbox_put(&mut slot, 220);
        assert_eq!(slot, Some(100), "intermediate values coalesced to latest, clamped to 100");
        assert_eq!(slot.take(), Some(100));
        assert_eq!(slot, None);
        mbox_put(&mut slot, -5);
        assert_eq!(slot, Some(0));
    }
}

/// Runs `f` for every Wi-Fi adapter with one open WLAN handle.
unsafe fn for_each_wlan(mut f: impl FnMut(HANDLE, &windows_sys::core::GUID)) {
    if !winrust_common::wlan_api() || crate::quick::safe_server_mode() {
        return;
    }
    let (mut h, mut ver) = (null_mut(), 0u32);
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return;
    }
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(h, null(), &mut list) == 0 {
        let l = &*list;
        for i in 0..l.dwNumberOfItems as usize {
            f(h, &(*l.InterfaceInfo.as_ptr().add(i)).InterfaceGuid);
        }
        WlanFreeMemory(list as *const _);
    }
    WlanCloseHandle(h, null());
}

/// Runs `f` with an open WLAN handle for the adapter `g`.
unsafe fn with_iface<T>(g: &windows_sys::core::GUID, f: impl FnOnce(HANDLE, &windows_sys::core::GUID) -> T) -> Option<T> {
    if !winrust_common::wlan_api() || crate::quick::safe_server_mode() {
        return None;
    }
    let (mut h, mut ver) = (null_mut(), 0u32);
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return None;
    }
    let r = f(h, g);
    WlanCloseHandle(h, null());
    Some(r)
}

/// The visible networks and the current connection of one adapter.
/// Windows 11 24H2 hides the networks around while location access is off for desktop apps (#279).
static NO_ACCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe fn read_one(h: HANDLE, g: &windows_sys::core::GUID) -> (Vec<Net>, Option<Conn>) {
    {
        let mut out: Vec<Net> = Vec::new();
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        let err = WlanGetAvailableNetworkList(h, g, WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES, null(), &mut list);
        NO_ACCESS.store(err == ERROR_ACCESS_DENIED, Relaxed);
        if err == 0 {
            let l = &*list;
            for i in 0..l.dwNumberOfItems as usize {
                let n = &*l.Network.as_ptr().add(i);
                let ssid = String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength as usize]).to_string();
                if ssid.is_empty() {
                    continue;
                }
                let pn = String::from_utf16_lossy(&n.strProfileName[..n.strProfileName.iter().position(|&c| c == 0).unwrap_or(0)]);
                let net = Net { ssid, q: n.wlanSignalQuality as i32, secure: n.bSecurityEnabled != 0, profile: (n.dwFlags & 2 != 0 && !pn.is_empty()).then_some(pn), connected: n.dwFlags & 1 != 0, auth: n.dot11DefaultAuthAlgorithm as i32, g: *g };
                match out.iter_mut().find(|o| o.ssid == net.ssid) {
                    Some(o) if net_order(&net) < net_order(o) => *o = net,
                    Some(_) => {}
                    None => out.push(net),
                }
            }
            WlanFreeMemory(list as *const _);
        }
        out.sort_by_key(|n| (!n.connected, -n.q));
        let (mut size, mut data) = (0u32, null_mut());
        let connection = (WlanQueryInterface(h, g, wlan_intf_opcode_current_connection, null(), &mut size, &mut data, null_mut()) == 0).then(|| {
            let at = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            let a = &at.wlanAssociationAttributes;
            let ssid = String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..a.dot11Ssid.uSSIDLength as usize]).to_string();
            let c = Conn { ssid, auth: at.wlanSecurityAttributes.dot11AuthAlgorithm as i32, q: a.wlanSignalQuality as i32, rx: a.ulRxRate / 1000, tx: a.ulTxRate / 1000, phy: phy_name(a.dot11PhyType as i32) };
            let end = at.strProfileName.iter().position(|&unit| unit == 0).unwrap_or(at.strProfileName.len());
            let profile = (end > 0).then(|| String::from_utf16_lossy(&at.strProfileName[..end]));
            WlanFreeMemory(data);
            (c, profile)
        });
        // the network we are on can be missing from the scan list (hidden / not rescanned yet): show it anyway
        if let Some((c, profile)) = &connection {
            match out.iter().position(|n| n.ssid == c.ssid) {
                Some(i) => {
                    out[i].connected = true;
                    if profile.is_some() { out[i].profile = profile.clone(); }
                    out.swap(0, i);
                }
                None => out.insert(0, Net { ssid: c.ssid.clone(), q: c.q, secure: c.auth != 1, profile: profile.clone(), connected: true, auth: c.auth, g: *g }),
            }
        }
        (out, connection.map(|(connection, _)| connection))
    }
}

static NET_READING: AtomicBool = AtomicBool::new(false);
fn net_order(net: &Net) -> (bool, bool, i32) { (!net.connected, net.profile.is_none(), -net.q) }
static NET_GEN: AtomicU32 = AtomicU32::new(0);
const NETS_MSG: u32 = WM_APP + 0x72;
const WM_START_ICONS: u32 = WM_APP + 0x73;
thread_local! {
    static ICON_REDRAW: Cell<bool> = const { Cell::new(false) };
}

/// Reads WLAN on a worker and posts the answer to the panel; no driver wait runs on its UI thread.
unsafe fn read_nets(scan: bool) {
    if NET_READING.swap(true, Relaxed) {
        return;
    }
    let generation = NET_GEN.fetch_add(1, Relaxed) + 1;
    let hw = FH.get() as usize;
    std::thread::spawn(move || {
        if scan {
            for_each_wlan(|h, g| _ = WlanScan(h, g, null(), null(), null()));
        }
        let data = Box::into_raw(Box::new(read_nets_worker()));
        NET_READING.store(false, Relaxed);
        if PostMessageW(hw as _, NETS_MSG, generation as usize, data as isize) == 0 {
            drop(Box::from_raw(data));
        }
    });
}

unsafe fn read_nets_worker() -> (Vec<Net>, Option<Conn>) {
    let mut nets: Vec<Net> = vec![];
    let mut conn: Option<Conn> = None;
    for_each_wlan(|h, g| {
        let (o, c) = read_one(h, g);
        for n in o {
            // one entry per network: the adapter that is connected to it, else the one with the better signal
            match nets.iter_mut().find(|x| x.ssid == n.ssid) {
                Some(x) if net_order(&n) < net_order(x) => *x = n,
                Some(_) => {}
                None => nets.push(n),
            }
        }
        if conn.is_none() {
            conn = c;
        }
    });
    // winrust-rt: signal strength changes must not move a row under the finger between down and up
    nets.sort_by_key(|n| (!n.connected, n.profile.is_none(), n.ssid.to_lowercase()));
    nets.truncate(7);
    (nets, conn)
}

unsafe fn apply_nets(nets: Vec<Net>, conn: Option<Conn>) {
    NETS.set(nets);
    CONN.set(conn);
    // the joining animation ends when the network shows up as connected, or gives up after 25 s
    let on = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
    if let Some((ssid, t0)) = CONNECTING.with_borrow(|c| c.clone()) {
        if on.as_deref() == Some(ssid.as_str()) {
            CONNECTING.set(None);
            NOTE.set(String::new());
        } else if now_ms().saturating_sub(t0) > 25_000 {
            CONNECTING.set(None);
            NOTE.set(tf!("Не удалось подключиться к «{ssid}»", "Could not connect to “{ssid}”", ja: "「{ssid}」に接続できませんでした", pt: "Não foi possível conectar a “{ssid}”", zh: "无法连接到“{ssid}”"));
        }
    }
}

unsafe fn start_connecting(ssid: &str) {
    CONNECTING.set(Some((ssid.to_string(), now_ms())));
    NOTE.set(String::new());
}

/// Deletes the saved profile of `ssid` (Windows drops the connection if it is the current one).
unsafe fn forget(ssid: &str) {
    let Some(p) = NETS.with_borrow(|n| n.iter().find(|n| n.ssid == ssid).and_then(|n| n.profile.clone())) else { return };
    let w = wide(&p);
    let mut ok = false;
    for_each_wlan(|h, g| ok |= WlanDeleteProfile(h, g, w.as_ptr(), null()) == 0);
    NOTE.set(if ok { tf!("Сеть «{ssid}» забыта", "Forgot “{ssid}”", ja: "「{ssid}」を削除しました", pt: "“{ssid}” esquecida", zh: "已忘记“{ssid}”") } else { tf!("Не удалось забыть «{ssid}»", "Could not forget “{ssid}”", ja: "「{ssid}」を削除できませんでした", pt: "Não foi possível esquecer “{ssid}”", zh: "无法忘记“{ssid}”") });
    read_nets(false);
}

unsafe fn wifi_connect(profile: &str, g: &windows_sys::core::GUID) {
    if crate::quick::safe_server_mode() {
        return;
    }
    let p = wide(profile);
    with_iface(g, |h, g| {
        let params = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: p.as_ptr(), pDot11Ssid: null_mut(), pDesiredBssidList: null_mut(), dot11BssType: dot11_BSS_type_any, dwFlags: 0 };
        WlanConnect(h, g, &params, null());
    });
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Saves a profile for a new network and connects. shortcut: only open and WPA/WPA2/WPA3 personal (password) networks; enterprise ones go to Windows settings.
pub(crate) fn build_profile_xml(ssid: &str, auth_code: i32, pass: &str, auto: bool) -> String {
    let (auth, key) = match auth_code {
        1 => ("open", String::new()),
        4 => ("WPAPSK", pass.into()),
        7 => ("WPA2PSK", pass.into()),
        _ => ("WPA3SAE", pass.into()),
    };
    let sec = if auth == "open" {
        "<authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>".to_string()
    } else {
        format!("<authEncryption><authentication>{auth}</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", esc(&key))
    };
    let name = esc(ssid);
    let mode = if auto { "auto" } else { "manual" };
    format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security>{sec}</security></MSM></WLANProfile>")
}

/// Pure `Connect automatically` checkbox toggle on an existing WLAN profile's XML (`<connectionMode>`).
pub(crate) fn profile_with_auto(xml: &str, auto: bool) -> String {
    let want = if auto { "auto" } else { "manual" };
    if let Some(s) = xml.find("<connectionMode>") {
        if let Some(e_rel) = xml[s..].find("</connectionMode>") {
            let inner = s + "<connectionMode>".len();
            return format!("{}{}{}", &xml[..inner], want, &xml[s + e_rel..]);
        }
    }
    let tag = format!("<connectionMode>{want}</connectionMode>");
    // XSD sequence: name, SSIDConfig, connectionType, connectionMode, MSM
    if let Some(end) = xml.find("</connectionType>") {
        let at = end + "</connectionType>".len();
        return format!("{}{}{}", &xml[..at], tag, &xml[at..]);
    }
    if let Some(msm) = xml.find("<MSM>") {
        return format!("{}{}{}", &xml[..msm], tag, &xml[msm..]);
    }
    if let Some(end) = xml.find("</SSIDConfig>") {
        let at = end + "</SSIDConfig>".len();
        return format!("{}{}{}", &xml[..at], tag, &xml[at..]);
    }
    format!("{xml}{tag}")
}

/// Pure reader of `<connectionMode>` (default `true` when absent, as Windows profiles default to auto-connect).
pub(crate) fn profile_auto_connect(xml: &str) -> bool {
    let Some(s) = xml.find("<connectionMode>") else { return true };
    let rest = &xml[s + "<connectionMode>".len()..];
    match rest.find("</connectionMode>") {
        Some(e) => rest[..e].trim() != "manual",
        None => true,
    }
}

unsafe fn wifi_join(n: &Net, pass: &str) {
    let xml = build_profile_xml(&n.ssid, n.auth, pass, true);
    let x = wide(&xml);
    let mut reason = 0u32;
    let ok = with_iface(&n.g, |h, g| WlanSetProfile(h, g, 0, x.as_ptr(), null(), 1, null_mut(), &mut reason) == 0).unwrap_or(false);
    if ok {
        wifi_connect(&n.ssid, &n.g);
        start_connecting(&n.ssid);
    } else {
        NOTE.set(t!("Не удалось сохранить сеть (неверный формат пароля?)", "Could not save the network (wrong password format?)", ja: "ネットワークを保存できませんでした (パスワードの形式が違いませんか?)", pt: "Não foi possível salvar a rede (formato de senha errado?)", zh: "无法保存网络（密码格式有误？）").into());
    }
}

// ---------- geometry ----------

const CAL_H: i32 = 340; // the month
const NOTES_H: i32 = 40 + 56 * crate::notif::ROWS as i32 + 8; // the notifications below it (#126)

/// The dismiss button of notification row `i`.
fn note_x(w: i32, i: i32) -> RECT {
    r(w - 48, CAL_H + 48 + 56 * i, w - 20, CAL_H + 76 + 56 * i)
}

fn size(k: Kind) -> (i32, i32) {
    match k {
        Kind::Quick => (360, 252 + 84 + (if crate::quick::media_supported() { MEDIA_H } else { 0 }) + 44 * sliders()),
        Kind::Cal => (330, CAL_H + NOTES_H),
        Kind::Wifi => (360, wifi_rows().2),
        Kind::Start => start::size(),
        Kind::Menu => (MW, menu_rows().1),
    }
}

/// Wi-Fi panel rows in logical px: (top, bottom) per network (the connected one is a taller card),
/// y of the "Other networks" label, and the panel height.
fn wifi_rows() -> (Vec<(i32, i32)>, Option<i32>, i32) {
    NETS.with_borrow(|n| {
        let (mut y, mut rows, mut label) = (64, vec![], None);
        for net in n.iter() {
            if net.connected {
                rows.push((y, y + 60));
                y += 74;
            } else {
                if label.is_none() {
                    label = Some(y);
                    y += 26;
                }
                rows.push((y, y + 46));
                y += 46;
            }
        }
        (rows, label, y + if n.is_empty() { 70 } else { 10 } + 44)
    })
}

/// Quick settings: how many slider rows (volume, plus brightness on a laptop).
const TILES: u8 = 9; // a 3x3 grid

// the tiles can be dragged into another order (#166)
thread_local! {
    static ORDER: Cell<Option<[u8; TILES as usize]>> = const { Cell::new(None) }; // tile ids by place, read on first use
    // the tile the button went down on, where it went down and where the pointer is now (client px)
    static TILE_GRAB: Cell<Option<(u8, (i32, i32), (i32, i32))>> = const { Cell::new(None) };
    static TILE_POS: Cell<[(f32, f32); TILES as usize]> = const { Cell::new([(0.0, 0.0); TILES as usize]) }; // where each is drawn, unscaled
    static TILE_T: Cell<u64> = const { Cell::new(0) }; // when they were last drawn
}

fn order_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"WinRust\tiles.txt")
}

/// The saved order; unknown and repeated ids are skipped and tiles it does not name follow in their usual order.
fn parse_order(s: &str) -> [u8; TILES as usize] {
    let mut v: Vec<u8> = vec![];
    for id in s.split_whitespace().filter_map(|w| w.parse().ok()).chain(0..TILES) {
        if id < TILES && !v.contains(&id) {
            v.push(id);
        }
    }
    std::array::from_fn(|i| v[i])
}

/// The dragged tile takes the target's place; the ones in between move up.
fn moved(mut o: [u8; TILES as usize], tile: u8, onto: u8) -> [u8; TILES as usize] {
    let at = |id: u8| o.iter().position(|&x| x == id);
    if let (Some(a), Some(b)) = (at(tile), at(onto)) {
        if a < b { o[a..=b].rotate_left(1) } else { o[b..=a].rotate_right(1) }
    }
    o
}

fn order() -> [u8; TILES as usize] {
    ORDER.get().unwrap_or_else(|| {
        let o = parse_order(&std::fs::read_to_string(order_file()).unwrap_or_default());
        ORDER.set(Some(o));
        o
    })
}

fn set_order(o: [u8; TILES as usize]) {
    ORDER.set(Some(o));
    let f = order_file();
    let _ = f.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(f, o.map(|i| i.to_string()).join(" "));
}

pub(crate) fn reset_tile_order() {
    set_order(std::array::from_fn(|i| i as u8));
}

/// Top left of grid place `p`, in unscaled pixels.
fn slot(p: usize) -> (i32, i32) {
    (16 + 112 * (p % 3) as i32, 16 + 84 * (p / 3) as i32)
}

/// Top left of a tile, in unscaled pixels.
fn tile_at(id: u8) -> (i32, i32) {
    slot(order().iter().position(|&x| x == id).unwrap_or(0))
}

/// The tile whose place is under client point `x, y`.
fn tile_under(x: i32, y: i32) -> Option<u8> {
    (0..TILES).find(|&i| {
        let (l, t) = tile_at(i);
        let rc = r(l, t, l + 104, t + 76);
        x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
    })
}

/// The pointer went far enough from where the button went down for a drag, not a click.
fn dragging(g: (u8, (i32, i32), (i32, i32))) -> bool {
    let (_, (dx, dy), (x, y)) = g;
    (x - dx).abs().max((y - dy).abs()) > sc(12)
}

/// One step of a glide toward `to`: frame-rate independent, about 90% of the way in 160 ms.
fn glide(from: f32, to: f32, dt: f32) -> f32 {
    if i18n::style::reduce_motion() || dt > 100.0 { to } else { to + (from - to) * (-dt / 70.0).exp() }
}

/// Where each tile is drawn this frame, unscaled: the dragged one under the pointer, the others gliding to the places
/// they would take if it were dropped now; after the drop it glides into its new place.
unsafe fn tiles_drawn() -> [(i32, i32); TILES as usize] {
    let now = now_ms();
    let dt = if i18n::style::reduce_motion() { 1000.0 } else { now.saturating_sub(TILE_T.replace(now)) as f32 }; // a long gap (the panel just opened) snaps them in place
    let grab = TILE_GRAB.get().filter(|&g| dragging(g));
    let o = match grab {
        Some((t, _, (x, y))) => tile_under(x, y).map_or(order(), |u| moved(order(), t, u)),
        None => order(),
    };
    let mut pos = TILE_POS.get();
    for (id, p) in pos.iter_mut().enumerate() {
        let to = match grab {
            Some((t, (dx, dy), (x, y))) if t as usize == id => {
                let (l, tp) = tile_at(t);
                let s = sc(100) as f32 / 100.0;
                (l as f32 + (x - dx) as f32 / s, tp as f32 + (y - dy) as f32 / s)
            }
            _ => {
                let (l, tp) = slot(o.iter().position(|&x| x as usize == id).unwrap_or(0));
                (l as f32, tp as f32)
            }
        };
        if grab.is_some_and(|g| g.0 as usize == id) {
            *p = to;
        } else {
            *p = (glide(p.0, to.0, dt), glide(p.1, to.1, dt));
            if (p.0 - to.0).abs() > 0.3 || (p.1 - to.1).abs() > 0.3 {
                BUSY.set(true);
            } else {
                *p = to;
            }
        }
    }
    TILE_POS.set(pos);
    pos.map(|(x, y)| (x.round() as i32, y.round() as i32))
}
const SL_TOP: i32 = 16 + 84 * 3 + 4; // the sliders' first row, under the tiles
const MEDIA_H: i32 = 68; // the player card (and its gap) under the sliders

/// The player card: under the sliders, above the footer.
fn media_card(w: i32) -> RECT {
    let t = SL_TOP + 44 * sliders() + 12;
    r(16, t, w - 16, t + MEDIA_H - 8)
}

fn sliders() -> i32 {
    if BRIGHT.load(Relaxed) >= 0 { 2 } else { 1 }
}

const CTX_W: i32 = 196; // right-click menu width, logical px
const CTX_ROW: i32 = 34;

/// The right-click menu's items for a network: (label, what it does: 0 connect, 1 disconnect, 2 forget, 3 known networks).
fn ctx_items(ssid: &str) -> Vec<(&'static str, u8)> {
    NETS.with_borrow(|n| {
        let Some(n) = n.iter().find(|n| n.ssid == ssid) else { return vec![] };
        let mut v = vec![if n.connected { (t!("Отключиться", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接"), 1) } else { (t!("Подключиться", "Connect", ja: "接続", pt: "Conectar", zh: "连接"), 0) }];
        if n.profile.is_some() {
            v.push((t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络"), 2));
        }
        v.push((t!("Известные сети…", "Known networks…", ja: "既知のネットワーク…", pt: "Redes conhecidas…", zh: "已知网络…"), 3));
        v
    })
}

fn ctx_rects() -> Vec<(RECT, Act)> {
    CTX.with_borrow(|c| match c {
        Some((ssid, x, y, _)) => (0..ctx_items(ssid).len() as i32).map(|j| (RECT { left: x + sc(6), top: y + sc(6 + CTX_ROW * j), right: x + sc(CTX_W - 6), bottom: y + sc(6 + CTX_ROW * (j + 1)) }, Act::Ctx(j as u8))).collect(),
        None => vec![],
    })
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}

/// The tile's corner button: Wi-Fi's network list, the settings pages of Bluetooth and the hotspot.
fn more(tile: u8) -> Option<Act> {
    match tile {
        0 => Some(Act::WifiMore),
        1 => Some(Act::Settings("ms-settings:bluetooth")),
        6 => Some(Act::Settings("ms-settings:network-mobilehotspot")),
        _ => None,
    }
}

fn rects(k: Kind) -> Vec<(RECT, Act)> {
    let (w, h) = size(k);
    match k {
        Kind::Quick => {
            // a 3x3 grid of tiles; Wi-Fi, Bluetooth and the hotspot have a round "more" button in the corner (found first: act_at searches backwards)
            let mut v = vec![];
            for i in 0..TILES {
                let (tl, tt) = tile_at(i);
                v.push((r(tl, tt, tl + 104, tt + 76), Act::Tile(i)));
                if let Some(a) = more(i) {
                    v.push((r(tl + 66, tt + 8, tl + 96, tt + 38), a));
                }
            }
            if crate::quick::media_supported() {
                let mc = media_card(w);
                for j in 0..3u8 {
                    let x = mc.right - sc(16 + 40 * (3 - j as i32));
                    v.push((RECT { left: x, top: mc.top + sc(10), right: x + sc(36), bottom: mc.bottom - sc(10) }, Act::Media(j)));
                }
            }
            let mut y = SL_TOP;
            if BRIGHT.load(Relaxed) >= 0 {
                v.push((r(64, y, w - 24, y + 40), Act::BrightSlide));
                y += 44;
            }
            v.push((r(24, y, 60, y + 40), Act::Mute));
            v.push((r(64, y, w - 24, y + 40), Act::VolSlide));
            v.push((r(w - 54, h - 50, w - 14, h - 10), Act::Settings("ms-settings:")));
            v
        }
        Kind::Cal => {
            let mut v = vec![(r(w - 84, 10, w - 52, 42), Act::CalPrev), (r(w - 48, 10, w - 16, 42), Act::CalNext), (r(16, 10, w - 100, 42), Act::CalToday)];
            if let Some(list) = crate::notif::LIST.lock().unwrap().as_ref().filter(|l| !l.is_empty()) {
                v.push((r(w - 110, CAL_H + 6, w - 16, CAL_H + 34), Act::NoteClear));
                v.extend(list.iter().take(crate::notif::ROWS).enumerate().flat_map(|(i, n)| {
                    let top = CAL_H + 40 + 56 * i as i32;
                    [(r(14, top, w - 46, top + 50), Act::NoteOpen(n.id)), (note_x(w, i as i32), Act::Note(n.id))]
                }));
            }
            v
        }
        Kind::Wifi => {
            let rows = wifi_rows().0;
            let mut v: Vec<_> = rows.iter().enumerate().map(|(i, &(t, b))| (r(12, t, w - 12, b), Act::Net(i))).collect();
            v.push((r(w - 58, 18, w - 16, 42), Act::WifiSwitch));
            v.push((r(12, h - 44, w - 12, h - 8), Act::Settings("ms-settings:network-wifi")));
            v.extend(ctx_rects()); // last: on top of the rows
            v
        }
        Kind::Menu => {
            let heads: Vec<bool> = MITEMS.with_borrow(|m| m.iter().map(|it| it.head).collect());
            let (rows, height) = menu_rows();
            let top = if MHEAD.with_borrow(|h| h.is_some()) { MHEAD_H + 5 } else { 0 };
            rows.into_iter().enumerate().filter(|(i, _)| !heads[*i]).filter_map(|(i, (t, b))| {
                (b > top && t < height).then(|| (r(6, t.max(top), w - 6, b.min(height)), Act::Menu(i as u8)))
            }).collect()
        }
        Kind::Start => start::hit_rects(), // winrust-rt: the model's paint lays it out (start.rs)
    }
}

fn act_at(k: Kind, x: i32, y: i32) -> Option<(RECT, Act)> {
    if k == Kind::Start { return start::hit(x, y); }
    rects(k).into_iter().rev().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

// ---------- open / close ----------

pub fn init(hi: HINSTANCE) {
    pinned_load();
    unsafe {
        let class = wide("topbar_fly");
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..zeroed() };
        RegisterClassW(&wc);
    }
}

/// One row of a menu flyout: a label (with a window's icon when it stands for a window), a dim keyboard hint on the right,
/// a dot when it is the current choice, red when it destroys something, a separator line above it when `sep`.
pub struct MItem {
    pub icon: HICON,
    pub label: String,
    pub hint: std::borrow::Cow<'static, str>,
    pub on: bool,
    pub danger: bool,
    pub sep: bool,
    pub head: bool,  // a section caption: small dim text, not clickable
    pub beta: bool,  // a red BETA at the right end
    pub swatch: u32, // a colour dot before the label (COLORREF), u32::MAX = none
}

impl MItem {
    pub fn head(label: impl Into<String>) -> Self {
        MItem { head: true, ..MItem::new(label) }
    }
    pub fn beta(mut self, on: bool) -> Self {
        self.beta = on;
        self
    }
    pub fn swatch(mut self, c: u32) -> Self {
        self.swatch = c;
        self
    }
    pub fn new(label: impl Into<String>) -> Self {
        MItem { icon: null_mut(), label: label.into(), hint: "".into(), on: false, danger: false, sep: false, head: false, beta: false, swatch: u32::MAX }
    }
    pub fn hint(mut self, h: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        self.hint = h.into();
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn sep(mut self) -> Self {
        self.sep = true;
        self
    }
}

type Pick = Box<dyn FnOnce(usize)>;
thread_local! {
    static MITEMS: RefCell<Vec<MItem>> = const { RefCell::new(Vec::new()) };
    static MHEAD: RefCell<Option<(HICON, &'static str, String, String)>> = const { RefCell::new(None) }; // icon (or a glyph when null), title, subtitle
    static MPICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static MKEYS: RefCell<(String, &'static [&'static str])> = const { RefCell::new((String::new(), &[])) };
    static MSCROLL: Cell<i32> = const { Cell::new(0) }; // logical px scrolled below the fixed menu header
    static MREM: Cell<f32> = const { Cell::new(0.0) }; // fractional px remainder so touchpad micro-deltas accumulate
    static MPAN: Cell<Option<(i32, i32, bool)>> = const { Cell::new(None) }; // start y, starting scroll, became a drag
}
const MW: i32 = 272; // menu width
const MROW: i32 = 38;
const MHEAD_H: i32 = 58;

/// Menu flyout above the bar, centered on screen x `cx`. `pick` gets the index of the chosen item (not called on cancel).
/// A right click while a menu is open replaces it.
pub fn menu(cx: i32, head: Option<(HICON, &'static str, String, String)>, items: Vec<MItem>, pick: impl FnOnce(usize) + 'static) {
    if is_open(Kind::Menu) {
        close_now();
    }
    MITEMS.set(items);
    MHEAD.set(head);
    MPICK.set(Some(Box::new(pick)));
    MKEYS.set((String::new(), &[]));
    MSCROLL.set(0);
    MREM.set(0.0);
    MPAN.set(None);
    MENU_X.set(if vert() { cx } else { cx - sc(MW) / 2 }); // along a side bar it holds the anchor y
    toggle(Kind::Menu);
}

/// Letters that pick an item of the menu just opened, by its index ("" = none, two letters = typed one after the other).
pub fn menu_keys(keys: &'static [&'static str]) {
    MKEYS.set((String::new(), keys));
}

/// (top, bottom) of each menu item in logical px, and the full content height.
fn menu_layout() -> (Vec<(i32, i32)>, i32) {
    let mut y = if MHEAD.with_borrow(|h| h.is_some()) { MHEAD_H + 9 } else { 6 };
    // a long menu on a small or scaled screen gets lower rows instead of running off it
    let row = MITEMS.with_borrow(|m| {
        let (heads, seps) = (m.iter().filter(|i| i.head).count() as i32, m.iter().filter(|i| i.sep).count() as i32);
        let room = (unsafe { GetSystemMetrics(SM_CYSCREEN) } - bar_h() - sc(24)) * 100 / sc(100).max(1);
        ((room - y - 6 - 28 * heads - 9 * seps) / (m.len() as i32 - heads).max(1)).clamp(22, MROW)
    });
    let rows = MITEMS.with_borrow(|m| {
        m.iter()
            .map(|it| {
                if it.sep {
                    y += 9;
                }
                let h = if it.head { 28 } else { row };
                y += h;
                (y - h, y)
            })
            .collect()
    });
    (rows, y + 6)
}

fn menu_max_h() -> i32 {
    (unsafe { GetSystemMetrics(SM_CYSCREEN) } - bar_h() - sc(24)) * 100 / sc(100).max(1)
}

/// The visible rows after touch / wheel scrolling, and the monitor-bounded panel height.
fn menu_rows() -> (Vec<(i32, i32)>, i32) {
    let (raw, total) = menu_layout();
    let max = (total - menu_max_h()).max(0);
    let scroll = MSCROLL.get().clamp(0, max);
    MSCROLL.set(scroll);
    (raw.into_iter().map(|(t, b)| (t - scroll, b - scroll)).collect(), total.min(menu_max_h()))
}

/// Right-click menu of an empty spot of the bar.
pub fn context_menu(x: i32) {
    let pu = crate::purge_installed();
    let mut items = vec![
        MItem::new(t!("Параметры Windows", "Windows Settings", ja: "Windows の設定", pt: "Configurações do Windows", zh: "Windows 设置")).hint("Win+I"),
        MItem::new(t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化")),
        MItem::new(t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器")).hint("Ctrl+Shift+Esc").sep(),
        MItem::new(t!("Чистильщик диска", "Disk Cleaner", ja: "ディスク クリーナー", pt: "Limpador de Disco", zh: "磁盘清理")),
        MItem::new(t!("Безопасное извлечение устройств", "Safely remove hardware", ja: "ハードウェアの安全な取り外し", pt: "Remover hardware com segurança", zh: "安全删除硬件")),
        MItem::new(t!("Настройки панели", "Bar settings", ja: "バーの設定", pt: "Configurações da barra", zh: "任务栏设置")),
        MItem::new(t!("Закрыть панель", "Close the bar", ja: "バーを閉じる", pt: "Fechar a barra", zh: "关闭任务栏")).danger().sep(),
    ];
    if pu {
        items.insert(6, MItem::new(t!("Удалить мусор Windows (необратимо)", "Remove Windows junk (irreversible)", ja: "Windows の不要なものを削除 (元に戻せません)", pt: "Remover lixo do Windows (irreversível)", zh: "删除 Windows 垃圾文件（不可恢复）")).danger());
    }
    menu(x, None, items, move |i| unsafe {
        let i = if pu && i == 6 { 99 } else { i };
        match i {
            0 => open(&wide("ms-settings:")),
            1 => open(&wide("ms-settings:personalization")),
            // with rtaskmgr-win32 installed this is our task manager; a full path because explorer.exe does not search PATH
            2 => open(&wide(&format!(r"{}\System32\taskmgr.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())))),
            3 => open_cleaner(),
            99 => crate::open_purge(),
            // Explorer's tray icon is gone with its taskbar; this is the dialog behind it (#303)
            4 => _ = Command::new("rundll32.exe").args(["shell32.dll,Control_RunDLL", "hotplug.dll"]).spawn(),
            5 => crate::style_menu(),
            _ => crate::close_bar(), // quits the bar, brings the Windows taskbar back
        }
    });
}

/// Starts the fade-out of the open flyout (it stays as a ghost window until the fade ends).
pub fn close() {
    let h = FH.replace(null_mut());
    let was = FLY.replace(None);
    if was == Some(Kind::Start) {
        unsafe { crate::charms::close_with_start(); } // panes opened over Start close with it (never stranded on the desktop)
    }
    crate::wheelrouter::refresh();
    if h.is_null() {
        return;
    }
    unsafe {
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
        KillTimer(h, 2);
        KillTimer(h, 9); // winrust-rt: a keyboard that was still being looked at
        SetTimer(h, 3, 15, None);
    }
}

/// Closes without the fade (another flyout replaces it, or a fullscreen app needs the screen).
pub fn close_now() {
    close();
    unsafe { kill_ghost() };
}

unsafe fn kill_ghost() {
    let (g, _, _) = GHOST.replace((null_mut(), 0, (0, 0)));
    if !g.is_null() {
        DestroyWindow(g);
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
            if FLY.get() == Some(Kind::Start) && start::fullscreen() && !i18n::glass::is_per_pixel(hw) {
                // Opaque fullscreen Start should present as a normal DWM-composed window, not via a layered LWA_ALPHA
                // surface (GDI BitBlt into an LWA_ALPHA layered window re-copies its layered bitmap and tears/judder).
                use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_LAYERED, SWP_FRAMECHANGED};
                SetLayeredWindowAttributes(hw, 0, 255, LWA_ALPHA);
                let ex = GetWindowLongW(hw, GWL_EXSTYLE);
                let lb = WS_EX_LAYERED as i32;
                if ex & lb != 0 {
                    SetWindowLongW(hw, GWL_EXSTYLE, ex & !lb);
                    SetWindowPos(hw, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
                    InvalidateRect(hw, null(), 0);
                }
            }
        }
    } else {
        KillTimer(hw, 3);
    }
}

/// winrust-rt: `--preview start:... --view all --query pa --power --personalize --focus 3 --act 2` (server tests): puts the Start that
/// just opened in that state, so each view can be pictured.
pub fn preview_state(args: &[String]) {
    let val = |k: &str| args.iter().skip_while(|a| a.as_str() != k).nth(1).cloned();
    if val("--view").as_deref() == Some("all") {
        start::set_view(start::View::AllApps);
    }
    if args.iter().any(|a| a == "--personalize") {
        unsafe { start::personalize() };
    }
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--act" && i + 1 < args.len() {
            if let Ok(n) = args[i + 1].parse::<u16>() {
                unsafe { start::model_act(n) };
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    if let Some(q) = val("--query") {
        QUERY.set(q);
        start::query_changed();
    }
    if args.iter().any(|a| a == "--power") {
        start::set_power_open(true);
    }
    if let Some(i) = val("--focus").and_then(|s| s.parse::<usize>().ok()) {
        start::preview_focus(i);
    }
    unsafe { InvalidateRect(FH.get(), null(), 0) };
}

/// toggle() for a click on the panel's own bar button. The click can deactivate the panel first (closing it), and a
/// plain toggle then opened it again with its animation (#140): a panel of this kind closed that way just now stays closed.
pub fn toggle_click(k: Kind) {
    if k == Kind::Start && i18n::style::start_as_desktop() {
        toggle_start_desktop();
        return;
    }
    let (dk, t) = DEACT.replace((None, 0));
    if dk == Some(k) && unsafe { now_ms() }.saturating_sub(t) < 400 {
        return;
    }
    toggle(k);
}

/// Moves the just opened panel next to another monitor's bar (`bar`, screen coordinates).
pub(crate) fn move_to_bar(k: Kind, bar: RECT, top: bool) {
    if !is_open(k) {
        return;
    }
    // winrust-rt: the full-screen Start screen covers that bar's monitor (moved and sized to it, laid out for it)
    if k == Kind::Start && start::fullscreen() {
        unsafe {
            let mon = MonitorFromRect(&bar, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..zeroed() };
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let m = mi.rcMonitor;
                start::set_screen(Some(m));
                FIN.set((m.left, m.top));
                SetWindowPos(FH.get(), null_mut(), m.left + off_x(), m.top, m.right - m.left, m.bottom - m.top, SWP_NOZORDER | SWP_NOACTIVATE);
                InvalidateRect(FH.get(), null(), 0);
            }
        }
        return;
    }
    let (w, h) = (sc(size(k).0), sc(size(k).1));
    let x = match k {
        // winrust-rt: the Windows 10 and 7 menus open at that bar's start, like at the Start button
        Kind::Start if matches!(start::model(), i18n::style::StartMenu::Win10 | i18n::style::StartMenu::Win7) => bar.left + sc(8),
        Kind::Start => (bar.left + bar.right - w) / 2,
        _ => bar.right - w - sc(8),
    };
    let y = if top { bar.bottom + sc(8) } else { bar.top - sc(8) - h };
    FIN.set((x, y));
    unsafe { SetWindowPos(FH.get(), null_mut(), x, y + sc(14), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

pub fn toggle(k: Kind) {
    if k == Kind::Start && i18n::style::start_as_desktop() {
        toggle_start_desktop();
        return;
    }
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
        match k {
            Kind::Quick => {
                read_brightness();
                crate::quick::refresh();
            }
            Kind::Cal => crate::notif::refresh(),
            Kind::Start => {
                ICON_REDRAW.set(false);
                crate::charms::settings::load_tiles_flags_from_disk();
                start::begin(); // winrust-rt: the chosen model, a fresh state (start.rs)
                pinned_load(); // the search card (rs-launcher) can add to this list from another process
                start::open_trace(&format!("open-begin-done ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
                std::thread::spawn(move || load_apps(sc(30))); // apps installed since the last open show up; only changes repaint
            }
            _ => {}
        }
        // winrust-rt: the full-screen Start screen takes the monitor's exact size
        let fullscreen_start = k == Kind::Start && start::fullscreen();
        let (w, h) = if fullscreen_start {
            let s = start::screen();
            (s.right - s.left, s.bottom - s.top)
        } else {
            (sc(size(k).0), sc(size(k).1))
        };
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let x = if vert() { side_x(w) } else { match k {
            Kind::Start => if i18n::style::start_left() || i18n::style::align_left() { sc(8) } else { (sw - w) / 2 },
            Kind::Menu => MENU_X.get().min(sw - w - sc(8)).max(sc(8)),
            _ => sw - w - sc(8),
        } };
        let class = wide("topbar_fly");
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
        // (the full-screen Start screen is opaque: a per-pixel picture of the whole screen is too slow on a Tegra)
        let pp = i18n::glass::per_pixel_now() && !(k == Kind::Start && start::fullscreen());
        i18n::glass::per_pixel(hw, pp);
        PFADE.set(0);
        if !pp && !fullscreen_start {
            SetLayeredWindowAttributes(hw, 0, 0, LWA_ALPHA); // starts invisible, anim_step fades it in
        }
        if !(k == Kind::Start && start::fullscreen()) {
            i18n::glass::apply(hw, card()); // winrust-rt: this Windows' glass behind the panel (not under the opaque 8.1 screen)
        }
        if k == Kind::Start {
            // accept file drops (an app dragged onto the panel is added to Start); the bar may be elevated, so lift UIPI for them
            DragAcceptFiles(hw, 1);
            for m in [WM_DROPFILES, 0x49 /* WM_COPYGLOBALDATA */, WM_COPYDATA] {
                ChangeWindowMessageFilterEx(hw, m, MSGFLT_ALLOW, null_mut());
            }
        }
        FIN.set((x, fy));
        i18n::glass::live_pin(hw, RECT { left: x, top: fy, right: x + w, bottom: fy + h }); // winrust-rt: before it shows
        T0.set(now_ms());
        if rr(panel_rad(k)) > 0 {
            SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(panel_rad(k)), rr(panel_rad(k))), 1);
        }
        FH.set(hw);
        FLY.set(Some(k));
        if matches!(k, Kind::Wifi | Kind::Quick) {
            read_nets(k == Kind::Wifi);
        }
        if k == Kind::Start {
            start::open_trace(&format!("open-pre-show ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
        }
        if k == Kind::Start {
            OPEN_FIRST_HW.set(hw as isize);
            OPEN_FIRST_T0.set(Some(open_t0));
        }
        if preview {
            ShowWindow(hw, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hw, SW_SHOW);
            if k == Kind::Start {
                start::open_trace(&format!("open-show-window ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
            }
            if fullscreen_start {
                UpdateWindow(hw); // draw the complete Start frame synchronously on first show
                start::open_trace(&format!("open-sync-paint ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
            }
            force_fg(hw);
        }
        if k == Kind::Start {
            start::open_trace(&format!("open-shown ms={:.1}", open_t0.elapsed().as_secs_f64() * 1000.0));
        }
        SetTimer(hw, 1, 1000, None);
        if !fullscreen_start {
            SetTimer(hw, 3, 16, None);
        }
        if k == Kind::Start {
            crate::charms::lift_open_panes_above_start();
        }
        crate::wheelrouter::refresh();
    }
}

// ---------- actions ----------

unsafe fn slide(a: Act, x: i32, rect: RECT) {
    let f = ((x - rect.left - sc(8)) as f32 / (rect.right - rect.left - sc(16)) as f32).clamp(0.0, 1.0);
    if a == Act::VolSlide {
        crate::status::set_volume_live((f * 100.0).round() as i32);
    } else {
        BRIGHT.store(((f * 100.0) as i32).max(1), Relaxed);
    }
}

/// Wi-Fi radio on/off (the Wi-Fi tile), software radio of every adapter (first PHY of each).
unsafe fn wifi_radio(on: bool) {
    crate::quick::set_wifi(on, move || unsafe { wifi_radio_wlan(on) });
}

/// The adapter's own software radio switch (the fallback): it cannot undo what Windows' radio manager switched off.
unsafe fn wifi_radio_wlan(on: bool) {
    if crate::quick::safe_server_mode() {
        return;
    }
    for_each_wlan(|h, g| {
        let s = WLAN_PHY_RADIO_STATE { dwPhyIndex: 0, dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off }, dot11HardwareRadioState: dot11_radio_state_on };
        WlanSetInterface(h, g, wlan_intf_opcode_radio_state, size_of::<WLAN_PHY_RADIO_STATE>() as u32, &s as *const _ as *const _, null());
    });
}

/// Shared topbar Quick tile executor (used by both the topbar Quick flyout and the Charm Settings quick grid).
/// Runtime only (toggles radios, launches Settings pages / DisplaySwitch, shows menu) — never called from unit tests.
/// Returns true when the host flyout/pane should close afterwards (live captions, DisplaySwitch, fallback Settings pages).
pub(crate) unsafe fn run_quick_tile(i: u8) -> bool {
    match i {
            0 => { wifi_radio(!charm_wifi_on()); false },
            5 => {
                keys(&[VK_LWIN, VK_CONTROL, b'L' as u16]); // live captions
                true
            }
            1 => match crate::quick::bluetooth() {
                Some(on) => { crate::quick::set(false, !on); false },
                None => {
                    // no answer from the radio list (still reading, or Windows hides it from us): do not sit silent, show Windows' page
                    crate::quick::refresh();
                    NOTE.set(t!("Нет данных о Bluetooth, открываю параметры", "No Bluetooth state, opening Settings", ja: "Bluetooth の状態を取得できません。設定を開きます", pt: "Sem estado do Bluetooth, abrindo as Configurações", zh: "无法获取蓝牙状态，正在打开设置").into());
                    open(&wide("ms-settings:bluetooth"));
                    true
                }
            },
            2 => { crate::quick::set(true, !crate::quick::airplane().unwrap_or(false)); false },
            3 => {
                let mut pt: POINT = zeroed();
                GetCursorPos(&mut pt);
                let (nar, mag) = (crate::quick::running("Narrator.exe"), crate::quick::running("Magnify.exe"));
                let (sticky, filter) = (crate::quick::sticky_keys(), crate::quick::filter_keys());
                let items = vec![
                    MItem::new(t!("Экранный диктор", "Narrator", ja: "ナレーター", pt: "Narrador", zh: "讲述人")).hint("Win+Ctrl+Enter").on(nar),
                    MItem::new(t!("Экранная лупа", "Magnifier", ja: "拡大鏡", pt: "Lupa", zh: "放大镜")).hint("Win +/Esc").on(mag),
                    MItem::new(t!("Залипание клавиш", "Sticky keys", ja: "固定キー機能", pt: "Teclas de Aderência", zh: "粘滞键")).on(sticky).sep(),
                    MItem::new(t!("Фильтрация ввода", "Filter keys", ja: "フィルター キー機能", pt: "Teclas de Filtro", zh: "筛选键")).on(filter),
                ];
                menu(pt.x, None, items, move |i| match i {
                    0 => keys(&[VK_LWIN, VK_CONTROL, VK_RETURN]),
                    1 => keys(if mag { &[VK_LWIN, VK_ESCAPE] } else { &[VK_LWIN, VK_OEM_PLUS] }),
                    2 => crate::quick::set_keys(false, !sticky),
                    _ => crate::quick::set_keys(true, !filter),
                });
                false
            }
            4 => { crate::quick::set_energy_saver(!crate::quick::energy_saver()); false },
            6 => match crate::quick::hotspot() {
                Some(on) => { crate::quick::set_hotspot(!on); false },
                None => {
                    NOTE.set(t!("Нет подключения к интернету для раздачи, открываю параметры", "No internet connection to share, opening Settings", ja: "共有できるインターネット接続がありません。設定を開きます", pt: "Sem conexão com a internet para compartilhar, abrindo as Configurações", zh: "没有可共享的互联网连接，正在打开设置").into());
                    open(&wide("ms-settings:network-mobilehotspot"));
                    true
                }
            },
            7 => {
                if crate::quick::set_night_light(!crate::quick::night_light().unwrap_or(false)) {
                    false
                } else {
                    open(&wide("ms-settings:nightlight")); // no state of its own yet (never set up) or an unknown layout
                    true
                }
            }
            8 => {
                let _ = std::process::Command::new("DisplaySwitch.exe").spawn(); // Win+P's own panel; it needs no Explorer
                true
            }
            _ => false,
    }
}

unsafe fn run_act(a: Act, rect: RECT, x: i32) {
    if start::item_launching() {
        return; // the short 8.1 launch owns the screen until the app is started
    }
    match a {
        Act::VolSlide | Act::BrightSlide => {
            DRAG.set(if a == Act::VolSlide { 1 } else { 2 });
            SetCapture(FH.get());
            slide(a, x, rect);
        }
        Act::WifiMore => toggle(Kind::Wifi),
        Act::WifiSwitch => wifi_radio(!charm_wifi_on()),
        Act::Tile(i) => {
            if run_quick_tile(i) {
                close();
            }
        }
        Act::Media(j) => {
            if crate::quick::MEDIA.lock().unwrap().is_some() {
                crate::quick::media(j);
            }
        }
        Act::Mute => toggle_mute(),
        Act::Menu(i) => {
            close();
            if let Some(pick) = MPICK.take() {
                pick(i as usize);
            }
        }
        Act::Settings(u) => {
            open(&wide(u));
            close();
        }
        Act::Keyboard => touch_keyboard(), // the panel stays open: the keys go to its search field
        Act::SearchField => winrust_common::touch::field_focus(),
        Act::CalPrev | Act::CalNext => {
            let (mut y, mut m) = CAL.get();
            m += if a == Act::CalNext { 1 } else { -1 };
            (y, m) = if m < 1 { (y - 1, 12) } else if m > 12 { (y + 1, 1) } else { (y, m) };
            CAL.set((y, m));
        }
        Act::Note(id) => crate::notif::dismiss(id),
        Act::NoteOpen(id) => {
            if crate::notif::open(id) {
                close();
            }
        }
        Act::NoteClear => crate::notif::clear(),
        Act::CalToday => {
            let mut t: SYSTEMTIME = zeroed();
            GetLocalTime(&mut t);
            CAL.set((t.wYear as i32, t.wMonth as i32));
        }
        Act::Net(i) => {
            let n = NETS.with_borrow(|n| n.get(i).map(|n| (n.connected, n.profile.clone(), n.auth, n.secure, n.ssid.clone(), n.g)));
            let Some((connected, profile, auth, secure, ssid, iface)) = n else { return };
            if connected {
                // winrust-rt: a touch tap opens the row's actions; the old invisible Disconnect target fired at once
                let (pw, ph) = (sc(size(Kind::Wifi).0), sc(size(Kind::Wifi).1));
                let mh = sc(12 + CTX_ROW * ctx_items(&ssid).len() as i32);
                CTX.set(Some((ssid, x.min(pw - sc(CTX_W) - sc(8)).max(sc(8)), rect.bottom.min(ph - mh - sc(8)).max(sc(8)), now_ms())));
            } else if let Some(p) = profile {
                wifi_connect(&p, &iface);
                start_connecting(&ssid);
            } else if !secure {
                NETS.with_borrow(|l| wifi_join(&l[i], ""));
            } else if matches!(auth, 4 | 7 | 8 | 9) {
                PASS.set(Some((i, String::new())));
                winrust_common::touch::field_focus();
            } else {
                open(&wide("ms-settings:network-wifi"));
                close();
            }
        }
        Act::NetOff => {
            for_each_wlan(|h, g| _ = WlanDisconnect(h, g, null()));
            NOTE.set(t!("Отключено", "Disconnected", ja: "切断", pt: "Desconectado", zh: "已断开").into());
        }
        Act::Ctx(j) => {
            let Some((ssid, ..)) = CTX.take() else { return };
            match ctx_items(&ssid).get(j as usize).map(|i| i.1) {
                Some(0) => {
                    if let Some(i) = NETS.with_borrow(|n| n.iter().position(|n| n.ssid == ssid)) {
                        run_act(Act::Net(i), rect, x);
                    }
                }
                Some(1) => run_act(Act::NetOff, rect, x),
                Some(2) => forget(&ssid),
                Some(3) => {
                    open(&wide("ms-settings:network-wifisettings"));
                    close();
                }
                _ => {}
            }
        }
        // winrust-rt: the Start models (start.rs)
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
                SetTimer(FH.get(), 2, 16, None);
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
                    std::thread::spawn(|| sleep_now());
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
    }
}

pub use winrust_common::power::sleep_now;

// ---- Windows 8.1 Settings charm bridges (runtime only except in-memory snapshots; never run side effects in tests) ----

pub(crate) const WM_CHARM_NETS: u32 = WM_APP + 0x79;
pub(crate) const WM_CHARM_NET_DETAIL: u32 = WM_APP + 0x7A;
/// (ssid, signal quality 0..100, connected, secure)
pub(crate) type CharmNet = (String, i32, bool, bool);

/// True when the 8.1 Start-as-desktop screen is enabled and currently shown.
pub(crate) fn start_desktop_visible() -> bool {
    i18n::style::start_as_desktop() && SD_VISIBLE.get() && unsafe { IsWindow(SD_HWND.get()) != 0 }
}

/// Pure in-memory snapshot of Wi-Fi networks already scanned into `NETS` (no driver calls).
pub(crate) fn charm_nets_snapshot() -> Vec<CharmNet> {
    NETS.with_borrow(|n| n.iter().map(|x| (x.ssid.clone(), x.q, x.connected, x.secure)).collect())
}

/// Reads the adapter's real software radio switch via WLAN API (runtime only; cached for 1s by `charm_wifi_on`).
fn wlan_software_radio_on() -> Option<bool> {
    let mut found: Option<bool> = None;
    unsafe {
        for_each_wlan(|h, g| {
            if found.is_some() { return; }
            let (mut size, mut data) = (0u32, null_mut());
            if WlanQueryInterface(h, g, wlan_intf_opcode_radio_state, null(), &mut size, &mut data, null_mut()) == 0 && !data.is_null() {
                if (size as usize) >= size_of::<WLAN_PHY_RADIO_STATE>() {
                    let r = &*(data as *const WLAN_PHY_RADIO_STATE);
                    found = Some(r.dot11SoftwareRadioState == dot11_radio_state_on);
                }
                WlanFreeMemory(data);
            }
        });
    }
    found
}

thread_local! {
    static WLAN_RADIO_CACHE: std::cell::Cell<(u64, i8)> = const { std::cell::Cell::new((0, -2)) };
}

/// Real Wi-Fi radio on/off state: Windows radio manager state (`quick::wifi`, kept optimistic during toggles) first,
/// else the adapter's WLAN software radio state (1s cache), and only as a last resort the old network-presence heuristic.
pub(crate) fn charm_wifi_on() -> bool {
    if let Some(on) = crate::quick::wifi() {
        return on;
    }
    let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    let cached = WLAN_RADIO_CACHE.with(|c| c.get());
    if cached.0 != 0 && now.saturating_sub(cached.0) < 1000 && cached.1 >= 0 {
        return cached.1 == 1;
    }
    if let Some(on) = wlan_software_radio_on() {
        WLAN_RADIO_CACHE.with(|c| c.set((now, on as i8)));
        return on;
    }
    !(WIFI.get() < 0 && NETS.with_borrow(|n| n.is_empty()))
}

/// Monotonic id attached to every `WM_CHARM_NETS` (`wp`): a receiver drops any list older than the last one it applied.
pub(crate) static CHARM_NET_GEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static NET_SCAN_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NET_PENDING: std::sync::Mutex<Option<(usize, usize)>> = std::sync::Mutex::new(None); // (gen, notify hwnd)

fn net_scan_loop() {
    unsafe {
        loop {
            let (sgen, target) = {
                let mut p = winrust_common::lock(&NET_PENDING);
                match p.take() { Some(v) => v, None => break }
            };
            for_each_wlan(|h, g| _ = WlanScan(h, g, null(), null(), null()));
            let (nets, _) = read_nets_worker();
            let list: Vec<CharmNet> = nets.into_iter().map(|x| (x.ssid, x.q, x.connected, x.secure)).collect();
            let raw = Box::into_raw(Box::new(list));
            if PostMessageW(target as HWND, WM_CHARM_NETS, sgen, raw as isize) == 0 {
                drop(Box::from_raw(raw));
            }
        }
    }
    NET_SCAN_BUSY.store(false, std::sync::atomic::Ordering::Release);
    // a request that raced with the final `take` must not be stranded
    if winrust_common::lock(&NET_PENDING).is_some() && !NET_SCAN_BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) {
        std::thread::spawn(net_scan_loop);
    }
}

/// Scans WLAN single-flight (at most one scan loop per process; queued requests coalesce to the newest generation) and
/// posts `Box<Vec<CharmNet>>` (`lp`, `wp` = monotonic generation) to `notify`. Runtime only.
pub(crate) fn charm_nets_refresh(notify: HWND) {
    if notify.is_null() || !winrust_common::wlan_api() {
        return;
    }
    let sgen = CHARM_NET_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    *winrust_common::lock(&NET_PENDING) = Some((sgen, notify as usize));
    if !NET_SCAN_BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) {
        std::thread::spawn(net_scan_loop);
    }
}

/// Flips the Wi-Fi radio via the existing radio-switch path. Runtime only.
pub(crate) unsafe fn charm_wifi_set_radio(on: bool) {
    wifi_radio(on);
}

/// Detail state of one Wi-Fi network for the Settings charm's Networks pane detail page.
/// Posted to the pane window via `WM_CHARM_NET_DETAIL` (`lp` = `Box<CharmNetDetail>`).
#[derive(Clone, Debug)]
pub(crate) struct CharmNetDetail {
    pub ssid: String,
    pub connected: bool,
    pub secure: bool,
    pub has_profile: bool,
    pub auto_connect: bool,
    pub q: i32,
    pub note: String,
}

unsafe fn wlan_profile_xml(h: HANDLE, g: &windows_sys::core::GUID, name: &str) -> Option<String> {
    let mut xml_ptr: *mut u16 = null_mut();
    let mut flags = 0u32;
    if WlanGetProfile(h, g, wide(name).as_ptr(), null(), &mut xml_ptr, &mut flags, null_mut()) != 0 || xml_ptr.is_null() {
        return None;
    }
    let mut n = 0usize;
    while n < 32768 && *xml_ptr.add(n) != 0 { n += 1; }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(xml_ptr, n));
    WlanFreeMemory(xml_ptr as *const _);
    Some(text)
}

/// Reads one network's state (connected, saved profile, auto-connect) on a worker thread. Read-only.
unsafe fn read_net_detail_worker(ssid: &str) -> CharmNetDetail {
    let mut out = CharmNetDetail {
        ssid: ssid.to_string(), connected: false, secure: true, has_profile: false, auto_connect: true, q: 0, note: String::new(),
    };
    let mut matched = false;
    for_each_wlan(|h, g| {
        let (nets, conn) = read_one(h, g);
        for n in &nets {
            if n.ssid == ssid && (!matched || n.connected) {
                out.secure = n.secure;
                out.connected = n.connected;
                out.q = n.q;
                matched = true;
            }
        }
        if let Some(c) = &conn {
            if c.ssid == ssid {
                out.connected = true;
                out.q = c.q;
                out.secure = c.auth != 1;
                matched = true;
            }
        }
        let pn = nets.iter().find(|n| n.ssid == ssid).and_then(|n| n.profile.clone()).unwrap_or_else(|| ssid.to_string());
        if let Some(xml) = wlan_profile_xml(h, g, &pn).or_else(|| wlan_profile_xml(h, g, ssid)) {
            out.has_profile = true;
            out.auto_connect = profile_auto_connect(&xml);
        }
    });
    out
}

unsafe fn post_net_detail(notify: HWND, detail: CharmNetDetail) {
    let raw = Box::into_raw(Box::new(detail));
    if PostMessageW(notify, WM_CHARM_NET_DETAIL, 1, raw as isize) == 0 {
        drop(Box::from_raw(raw));
    }
}

unsafe fn post_nets_to(notify: HWND) {
    // called ~900 ms after a connect/disconnect/forget: read what the driver already has without a redundant WlanScan
    let sgen = CHARM_NET_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (nets, _) = read_nets_worker();
    let list: Vec<CharmNet> = nets.into_iter().map(|x| (x.ssid, x.q, x.connected, x.secure)).collect();
    let raw = Box::into_raw(Box::new(list));
    if PostMessageW(notify, WM_CHARM_NETS, sgen, raw as isize) == 0 {
        drop(Box::from_raw(raw));
    }
}

/// Worker wrapper for network actions: refreshes detail and list after a short settle delay, never on server safe mode.
fn charm_net_spawn(notify: HWND, f: impl FnOnce() -> String + Send + 'static, ssid: String) {
    if notify.is_null() || !winrust_common::wlan_api() || crate::quick::safe_server_mode() {
        return;
    }
    let target = notify as usize;
    std::thread::spawn(move || unsafe {
        let note = f();
        std::thread::sleep(std::time::Duration::from_millis(900));
        let mut detail = read_net_detail_worker(&ssid);
        detail.note = note;
        let hwnd = target as HWND;
        post_net_detail(hwnd, detail);
        post_nets_to(hwnd);
    });
}

pub(crate) fn charm_net_query(ssid: &str, notify: HWND) {
    if notify.is_null() || !winrust_common::wlan_api() {
        return;
    }
    let target = notify as usize;
    let ssid = ssid.to_string();
    std::thread::spawn(move || unsafe {
        let detail = read_net_detail_worker(&ssid);
        post_net_detail(target as HWND, detail);
    });
}

unsafe fn set_profile_auto(g: &windows_sys::core::GUID, profile_name: &str, auto: bool) -> bool {
    let Some(xml) = with_iface(g, |h, gi| wlan_profile_xml(h, gi, profile_name)).flatten() else { return false };
    let next = profile_with_auto(&xml, auto);
    let w = wide(&next);
    with_iface(g, |h, gi| {
        let mut reason = 0u32;
        WlanSetProfile(h, gi, 0, w.as_ptr(), null(), 1, null_mut(), &mut reason) == 0
    }).unwrap_or(false)
}

unsafe fn do_charm_connect(ssid: &str, pass: &str, auto: bool) -> String {
    let (nets, _) = read_nets_worker();
    let n = nets.into_iter().find(|n| n.ssid == ssid);
    if let Some(net) = &n {
        if let Some(p) = &net.profile {
            if let Some(xml) = with_iface(&net.g, |h, gi| wlan_profile_xml(h, gi, p)).flatten() {
                if profile_auto_connect(&xml) != auto {
                    set_profile_auto(&net.g, p, auto);
                }
            }
            wifi_connect(p, &net.g);
            return t!("Подключение", "Connecting", ja: "接続中", pt: "A ligar", zh: "正在连接").to_string();
        }
    }
    let (auth, secure, iface) = match &n {
        Some(net) => (net.auth, net.secure, net.g),
        None => {
            let mut found: Option<windows_sys::core::GUID> = None;
            for_each_wlan(|_, g| if found.is_none() { found = Some(*g); });
            let Some(g) = found else { return String::new() };
            (if pass.is_empty() { 1 } else { 7 }, !pass.is_empty(), g)
        }
    };
    if secure && pass.trim().is_empty() {
        return t!("Введите пароль", "Enter the network security key", ja: "セキュリティ キーを入力してください", pt: "Introduza a chave de segurança", zh: "请输入网络安全密钥").to_string();
    }
    let xml = wide(&build_profile_xml(ssid, auth, pass, auto));
    let ok = with_iface(&iface, |h, gi| {
        let mut reason = 0u32;
        WlanSetProfile(h, gi, 0, xml.as_ptr(), null(), 1, null_mut(), &mut reason) == 0
    }).unwrap_or(false);
    if ok {
        wifi_connect(ssid, &iface);
        t!("Подключение", "Connecting", ja: "接続中", pt: "A ligar", zh: "正在连接").to_string()
    } else {
        t!("Не удалось сохранить сеть", "Could not save the network (check password)", ja: "ネットワークを保存できませんでした", pt: "Não foi possível guardar a rede", zh: "无法保存网络").to_string()
    }
}

/// Connects to `ssid` (saved profile or new profile from `pass`) on a worker; never touches radios directly.
pub(crate) fn charm_net_connect(ssid: &str, pass: &str, auto: bool, notify: HWND) {
    let (s, p) = (ssid.to_string(), pass.to_string());
    charm_net_spawn(notify, move || unsafe { do_charm_connect(&s, &p, auto) }, ssid.to_string());
}

pub(crate) fn charm_net_disconnect(ssid: &str, notify: HWND) {
    charm_net_spawn(notify, move || unsafe {
        for_each_wlan(|h, g| _ = WlanDisconnect(h, g, null()));
        t!("Отключено", "Disconnected", ja: "切断", pt: "Desligado", zh: "已断开").to_string()
    }, ssid.to_string());
}

pub(crate) fn charm_net_forget(ssid: &str, notify: HWND) {
    let s = ssid.to_string();
    charm_net_spawn(notify, move || unsafe {
        let w = wide(&s);
        for_each_wlan(|h, g| _ = WlanDeleteProfile(h, g, w.as_ptr(), null()));
        t!("Сеть забыта", "Forgot network", ja: "ネットワークを削除しました", pt: "Rede esquecida", zh: "已忘记此网络").to_string()
    }, ssid.to_string());
}

pub(crate) fn charm_net_set_auto(ssid: &str, auto: bool, notify: HWND) {
    let s = ssid.to_string();
    charm_net_spawn(notify, move || unsafe {
        let (nets, _) = read_nets_worker();
        if let Some(p) = nets.into_iter().find(|n| n.ssid == s).and_then(|n| n.profile) {
            for_each_wlan(|h, g| {
                let w = wide(&p);
                let mut xml_ptr: *mut u16 = null_mut();
                let mut flags = 0u32;
                if WlanGetProfile(h, g, w.as_ptr(), null(), &mut xml_ptr, &mut flags, null_mut()) == 0 && !xml_ptr.is_null() {
                    WlanFreeMemory(xml_ptr as *const _);
                    let xml2 = wlan_profile_xml(h, g, &p).unwrap_or_default();
                    let next = wide(&profile_with_auto(&xml2, auto));
                    let mut reason = 0u32;
                    WlanSetProfile(h, g, 0, next.as_ptr(), null(), 1, null_mut(), &mut reason);
                }
            });
        }
        String::new()
    }, ssid.to_string());
}

/// Executes one explicit 8.1 Power flyout choice immediately: 0 = Sleep, 1 = Shut down (`shutdown /s /t 0`), 2 = Restart
/// (`shutdown /r /t 0`). Runtime only — NEVER called from unit tests.
pub(crate) fn charm_power_exec(choice: u8) {
    match choice {
        0 => {
            std::thread::spawn(|| sleep_now());
        }
        1 => {
            let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/s", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
        }
        _ => {
            let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/r", "/t", "0"]).creation_flags(NO_WINDOW).spawn();
        }
    }
}

/// Cached brightness 0..100 or -1 when unknown/unsupported (pure atomic read).
pub(crate) fn charm_brightness_get() -> i32 {
    BRIGHT.load(Relaxed)
}

/// Starts a worker-thread brightness read (never blocks UI). Runtime only.
pub(crate) fn charm_brightness_refresh() {
    read_brightness();
}

/// Applies brightness via the existing route helper and updates the cached value for immediate label feedback.
/// Runtime only — never called in unit tests.
pub(crate) fn charm_brightness_set(v: i32) {
    let v = v.clamp(0, 100);
    BRIGHT.store(v, Relaxed);
    set_brightness(v);
}

/// Runtime-only Settings > Tiles > Clear button action; clears cached live-tile personal data. Never called in tests.
pub(crate) fn clear_tile_personal_info() {
    livetile::clear_personal_faces();
}


// ---------- painting ----------

/// A slider: a thick rounded track filled in the accent up to `frac`, and a white knob with a soft shadow.
unsafe fn track(dc: HDC, rc: RECT, frac: f32) {
    let (l, rr, m, th) = (rc.left + sc(10), rc.right - sc(10), (rc.top + rc.bottom) / 2, sc(3));
    fill(dc, RECT { left: l, top: m - th, right: rr, bottom: m + th }, mix(card(), pal().text, 0.12), 2 * th);
    let x = l + ((rr - l) as f32 * frac.clamp(0.0, 1.0)) as i32;
    fill(dc, RECT { left: l, top: m - th, right: x.max(l + 2 * th), bottom: m + th }, pal().accent, 2 * th);
    let kr = sc(10);
    fill(dc, RECT { left: x - kr - 1, top: m - kr, right: x + kr + 1, bottom: m + kr + sc(2) }, mix(card(), 0, 0.22), 2 * kr + 2);
    fill(dc, RECT { left: x - kr, top: m - kr, right: x + kr, bottom: m + kr }, if style().light() { rgb(255, 255, 255) } else { mix(pal().text, card(), 0.04) }, 2 * kr);
}

/// A raised rounded surface: a hairline edge (a soft shadow on the light style) around `base`.
unsafe fn surface(dc: HDC, rc: RECT, base: u32, rad: i32) {
    let light = style().light();
    if light {
        fill(dc, RECT { top: rc.top + sc(1), bottom: rc.bottom + sc(2), ..rc }, mix(pal().bg, pal().dim, 0.16), rad);
    }
    fill(dc, rc, if light { mix(pal().bg, pal().line, 0.9) } else { mix(base, pal().text, 0.07) }, rad);
    fill(dc, RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 }, base, rad - 2);
}

fn inset(rc: RECT, d: i32) -> RECT {
    RECT { left: rc.left + d, top: rc.top + d, right: rc.right - d, bottom: rc.bottom - d }
}

thread_local! {
    // winrust-rt: the closing panel is the opaque full-screen Start screen (its fade starts from opaque)
    static GHOST_FULL: Cell<bool> = const { Cell::new(false) };
}

thread_local! {
    // winrust-rt (12-07, Hamed: "the logic and efficency needs to be better"): what a panel's paint keeps for the next one.
    // The background layer (border, theme colour, our own blur, the style's backdrop) by everything it depends on: a
    // hover repaint copies it instead of stretching the blurred wallpaper again. And the memory DC + bitmap a panel
    // without per-pixel glass paints into.
    static BG: RefCell<Option<(u64, HDC, HBITMAP, HGDIOBJ)>> = const { RefCell::new(None) };
    static MEM: RefCell<Option<(HWND, i32, i32, HDC, HBITMAP, HGDIOBJ)>> = const { RefCell::new(None) };
    static FLY_FONTS: RefCell<Vec<((i32, u8), [HFONT; 9])>> = const { RefCell::new(Vec::new()) };
}

/// winrust-rt: lets go what paint() kept (the panel closed), and the big kept canvas pictures.
unsafe fn free_paint_cache() {
    if let Some((_, dc, bmp, old)) = BG.take() {
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
    }
    if let Some((_, _, _, dc, bmp, old)) = MEM.take() {
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
    }
    for (_, fonts) in FLY_FONTS.take() {
        for f in fonts {
            DeleteObject(f);
        }
    }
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
fn bg_key(hw: HWND, cr: RECT, prad: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (hw as usize, cr.right, cr.bottom, prad, FIN.get()).hash(&mut h);
    (i18n::glass::effective() as u8, i18n::glass::strength(), i18n::glass::accent_tint(), i18n::glass::panel_alpha(), i18n::glass::live_gen()).hash(&mut h);
    if i18n::glass::effective().own() {
        // our blur: the wallpaper's picture and time, and the glass level (its tint), as the bar's own layer key has them
        (format!("{:?}", winrust_common::wallpaper::stamp()), i18n::style::bar_opacity()).hash(&mut h);
    }
    let p = pal();
    (p.bg, p.text, p.dim, p.accent, style() as u8, sc(100)).hash(&mut h);
    h.finish()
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
    let cache_ready = canvas.is_none() && MEM.with_borrow(|m| m.as_ref().is_some_and(|m| m.0 == hw && m.1 == cr.right && m.2 == cr.bottom));
    let dc = match &canvas {
        Some(c) => c.dc,
        None => match MEM.with_borrow(|m| m.as_ref().filter(|m| m.0 == hw && m.1 == cr.right && m.2 == cr.bottom).map(|m| m.3)) {
            Some(d) => d,
            None => {
                if let Some((_, _, _, d, b, o)) = MEM.take() {
                    SelectObject(d, o);
                    DeleteObject(b as _);
                    DeleteDC(d);
                }
                let d = CreateCompatibleDC(wdc);
                let b = CreateCompatibleBitmap(wdc, cr.right, cr.bottom);
                let o = SelectObject(d, b as _);
                MEM.set(Some((hw, cr.right, cr.bottom, d, b, o)));
                d
            }
        },
    };
    let partial_dc = cache_ready && canvas.is_none() && k == Kind::Start && ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top;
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
    let paint_g = if k == Kind::Start { Some(unsafe { crate::begin_paint_graphics(dc) }) } else { None };
    let prad = panel_rad(k); // winrust-rt: the Start models have their own corners
    // winrust-rt: the background layer, copied from the last paint while nothing it depends on changed. The full-screen
    // Start screen has none: the 8.1 model draws (and keeps) its own background over the whole screen.
    if !(k == Kind::Start && start::fullscreen()) {
        let key = bg_key(hw, cr, prad);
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
        Kind::Quick => {
            let rs = rects(k);
            let q = WIFI.get();
            let ssid = NETS.with_borrow(|n| n.iter().find(|n| n.connected).map(|n| n.ssid.clone()));
            let wsub = match (q >= 0, ssid) {
                (true, Some(s)) => s,
                (true, None) => t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接").into(),
                _ if NETS.with_borrow(|n| n.is_empty()) => t!("Выключен", "Off", ja: "オフ", pt: "Desligado", zh: "关").into(),
                _ => t!("Не подключено", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").into(),
            };
            let (bt, air, acc, eco) = (crate::quick::bluetooth(), crate::quick::airplane(), crate::quick::accessibility_on(), crate::quick::energy_saver());
            let onoff = |b: Option<bool>| match b {
                Some(true) => t!("Вкл.", "On", ja: "オン", pt: "Ligado", zh: "开").to_string(),
                Some(false) => t!("Выкл.", "Off", ja: "オフ", pt: "Desligado", zh: "关").to_string(),
                None => t!("Нет", "None", ja: "なし", pt: "Nenhum", zh: "无").to_string(),
            };
            let (hot, night) = (crate::quick::hotspot(), crate::quick::night_light());
            let states = [q >= 0, bt == Some(true), air == Some(true), acc, eco, false, hot == Some(true), night == Some(true), false];
            let tiles = [
                ("\u{E701}", "Wi‑Fi".to_string(), wsub),
                ("\u{E702}", t!("Bluetooth", "Bluetooth", ja: "Bluetooth", pt: "Bluetooth", zh: "蓝牙").to_string(), onoff(bt)),
                ("\u{E709}", t!("Авиарежим", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式").to_string(), onoff(air)),
                ("\u{E776}", t!("Спец. возможности", "Accessibility", ja: "アクセシビリティ", pt: "Acessibilidade", zh: "辅助功能").to_string(), onoff(Some(acc))),
                ("\u{E945}", t!("Экономия энергии", "Energy saver", ja: "省エネ", pt: "Economia de energia", zh: "节能模式").to_string(), onoff(Some(eco))),
                ("\u{E7F0}", t!("Субтитры", "Live captions", ja: "ライブ キャプション", pt: "Legendas ao vivo", zh: "实时字幕").to_string(), String::new()),
                ("\u{E704}", t!("Точка доступа", "Mobile hotspot", ja: "モバイル ホットスポット", pt: "Hotspot móvel", zh: "移动热点").to_string(), onoff(hot)),
                ("\u{E708}", t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式").to_string(), onoff(night)),
                ("\u{E7F4}", t!("Проецировать", "Project", ja: "表示", pt: "Projetar", zh: "投影").to_string(), String::new()),
            ];
            let drawn = tiles_drawn();
            let lifted = TILE_GRAB.get().filter(|&g| dragging(g)).map(|g| g.0 as usize);
            // the dragged tile last, so it passes over the others
            let mut ids: Vec<usize> = (0..tiles.len()).filter(|&i| Some(i) != lifted).collect();
            ids.extend(lifted);
            for i in ids {
                let (glyph, label, sub) = &tiles[i];
                let (tl, tt) = drawn[i];
                let full = r(tl, tt, tl + 104, tt + 76);
                if lifted == Some(i) {
                    // lifted off the grid: a soft shadow under it
                    fill(dc, RECT { left: full.left - sc(2), top: full.top + sc(4), right: full.right + sc(2), bottom: full.bottom + sc(8) }, mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }), sc(20));
                }
                let on = states[i];
                let base = if on { mix(card, pal().accent, 0.12) } else { card };
                surface(dc, full, base, sc(18));
                g(Act::Tile(i as u8), inset(full, 1), base, mix(base, pal().text, 0.05), sc(16));
                // the round icon badge: lit in the accent when on
                let badge = r(tl + 12, tt + 12, tl + 44, tt + 44);
                fill(dc, badge, if on { pal().accent } else { mix(card, pal().text, 0.08) }, sc(32));
                let ink = if on { on_accent() } else { pal().text };
                if i == 0 {
                    // the same arcs as the bar: lit by the signal, a cross when not connected
                    wifi_glyph(dc, (badge.left + badge.right) / 2, (badge.top + badge.bottom) / 2 - sc(1), sc(15), if q >= 0 { arcs_lit(q) } else { 0 }, ink, mix(ink, if on { pal().accent } else { card }, 0.55), if q < 0 { 1 } else { 0 });
                } else {
                    SelectObject(dc, f_glyph);
                    text(dc, glyph, badge, ink, DT_CENTER);
                }
                if let Some(m) = more(i as u8) {
                    let mr = r(tl + 66, tt + 8, tl + 96, tt + 38);
                    g(m, mr, base, mix(base, pal().text, 0.1), sc(30));
                    SelectObject(dc, f_gs);
                    text(dc, "\u{E76C}", mr, pal().dim, DT_CENTER);
                }
                SelectObject(dc, f_label);
                text(dc, label.as_str(), r(tl + 12, tt + 46, tl + 102, tt + 62), pal().text, DT_LEFT);
                if !sub.is_empty() {
                    SelectObject(dc, f_small);
                    text(dc, sub, r(tl + 12, tt + 61, tl + 100, tt + 75), pal().dim, DT_LEFT);
                }
            }
            // sliders sit together on one card
            // winrust-rt: decided from this paint's rectangles, not from BRIGHT again: the brightness is read on its own
            // thread and can arrive between the two, which left the slider without its rectangle (unwrap on None: the bar
            // crashed on his Surface 2, ui kit 4, 12-06)
            let bright = rs.iter().find(|(_, a)| *a == Act::BrightSlide).map(|x| x.0);
            let n = if bright.is_some() { 2 } else { 1 };
            surface(dc, r(16, SL_TOP - 4, w - 16, SL_TOP + 4 + 44 * n), card, sc(18));
            let mut y = SL_TOP;
            if let Some(br) = bright {
                SelectObject(dc, f_glyph);
                text(dc, "\u{E706}", r(24, y, 60, y + 40), mix(pal().dim, pal().text, 0.5), DT_CENTER);
                track(dc, br, BRIGHT.load(Relaxed).max(0) as f32 / 100.0);
                y += 44;
            }
            g(Act::Mute, r(24, y + 2, 60, y + 38), card, mix(card, pal().text, 0.08), sc(36));
            SelectObject(dc, f_glyph);
            text(dc, if muted || vol == 0 { "\u{E74F}" } else { "\u{E767}" }, r(24, y, 60, y + 40), if muted { BAD } else { mix(pal().dim, pal().text, 0.5) }, DT_CENTER);
            track(dc, rs.iter().find(|(_, a)| *a == Act::VolSlide).unwrap().0, if muted { 0.0 } else { vol.max(0) as f32 / 100.0 });
            // the player: what plays now, previous / play-pause / next (only where Windows has media sessions)
            if crate::quick::media_supported() {
                let mc = media_card(w);
                surface(dc, mc, card, sc(18));
                let m = crate::quick::MEDIA.lock().unwrap().clone();
                let tr = RECT { left: mc.left + sc(14), top: mc.top + sc(9), right: mc.right - sc(16 + 40 * 3 + 4), bottom: mc.top + sc(29) };
                SelectObject(dc, f_semi);
                match &m {
                    Some(m) => {
                        text(dc, if m.title.is_empty() { t!("Без названия", "Untitled", ja: "タイトルなし", pt: "Sem título", zh: "无标题") } else { m.title.as_str() }, tr, pal().text, DT_LEFT | DT_END_ELLIPSIS);
                        SelectObject(dc, f_small);
                        text(dc, &m.artist, RECT { top: tr.bottom, bottom: tr.bottom + sc(18), ..tr }, pal().dim, DT_LEFT | DT_END_ELLIPSIS);
                    }
                    None => text(dc, t!("Ничего не воспроизводится", "Nothing playing", ja: "再生中のメディアはありません", pt: "Nada em reprodução", zh: "没有正在播放的内容"), RECT { bottom: mc.bottom - sc(9), ..tr }, pal().dim, DT_LEFT | DT_VCENTER | DT_SINGLELINE),
                }
                SelectObject(dc, f_glyph);
                for (rc, a) in rs.iter().filter(|(_, a)| matches!(a, Act::Media(_))) {
                    let Act::Media(j) = *a else { continue };
                    if m.is_some() {
                        g(*a, *rc, card, mix(card, pal().text, 0.08), sc(36));
                    }
                    let glyph = match j { 0 => "\u{E892}", 2 => "\u{E893}", _ if m.as_ref().is_some_and(|m| m.playing) => "\u{E769}", _ => "\u{E768}" };
                    text(dc, glyph, *rc, if m.is_some() { pal().text } else { pal().dim }, DT_CENTER);
                }
            }
            // footer: the battery in a pill, the settings gear in a circle
            let (pct, ac) = BAT.get();
            if pct >= 0 {
                let pill = r(16, h - 48, 102, h - 12);
                surface(dc, pill, card, sc(36));
                SelectObject(dc, f_glyph);
                text(dc, if ac { "\u{E83E}" } else { "\u{E83F}" }, r(26, h - 48, 50, h - 12), if ac { GOOD } else if pct <= 15 { BAD } else { pal().text }, DT_CENTER);
                SelectObject(dc, f_semi);
                text(dc, &format!("{pct}%"), r(54, h - 48, 98, h - 12), pal().text, DT_LEFT);
            }
            let gear = r(w - 54, h - 50, w - 14, h - 10);
            surface(dc, gear, card, sc(40));
            g(Act::Settings("ms-settings:"), inset(gear, 1), card, mix(card, pal().text, 0.08), sc(38));
            SelectObject(dc, f_glyph);
            text(dc, "\u{E713}", gear, pal().text, DT_CENTER);
        }
        Kind::Cal => {
            let (y, m) = CAL.get();
            SelectObject(dc, f_title);
            text(dc, &month_title(y, m), r(16, 10, w - 100, 42), pal().text, DT_LEFT);
            SelectObject(dc, f_glyph);
            text(dc, "\u{E70E}", r(w - 84, 10, w - 52, 42), pal().text, DT_CENTER);
            text(dc, "\u{E70D}", r(w - 48, 10, w - 16, 42), pal().text, DT_CENTER);
            SelectObject(dc, f_small);
            for (i, d) in weekday_initials().iter().enumerate() {
                text(dc, d, r(18 + 42 * i as i32, 54, 60 + 42 * i as i32, 78), pal().dim, DT_CENTER);
            }
            let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
            let yy = if m < 3 { y - 1 } else { y };
            let first = ((yy + yy / 4 - yy / 100 + yy / 400 + t[m as usize - 1] + 1) % 7 + 6) % 7; // Monday = 0
            let dim = match m {
                2 => if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 },
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            let mut now: SYSTEMTIME = zeroed();
            GetLocalTime(&mut now);
            SelectObject(dc, f_txt);
            for d in 1..=dim {
                let (col, row) = ((first + d - 1) % 7, (first + d - 1) / 7);
                let cell = r(18 + 42 * col, 84 + 40 * row, 60 + 42 * col, 120 + 40 * row);
                let today = now.wYear as i32 == y && now.wMonth as i32 == m && now.wDay as i32 == d;
                if today {
                    fill(dc, cell, pal().accent, sc(18));
                }
                text(dc, &d.to_string(), cell, if today { pal().bg } else { pal().text }, DT_CENTER);
            }
            // notifications
            fill(dc, r(16, CAL_H - 2, w - 16, CAL_H - 1), pal().line, 0);
            SelectObject(dc, f_semi);
            text(dc, t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知"), r(20, CAL_H + 6, w - 120, CAL_H + 34), pal().text, DT_LEFT);
            let list = crate::notif::LIST.lock().unwrap().clone();
            match list.as_deref() {
                Some([_, ..]) => {
                    let clear = r(w - 110, CAL_H + 6, w - 16, CAL_H + 34);
                    g(Act::NoteClear, clear, pal().bg, pal().hover, sc(8));
                    SelectObject(dc, f_small);
                    text(dc, t!("Очистить", "Clear all", ja: "すべて消去", pt: "Limpar tudo", zh: "全部清除"), clear, pal().dim, DT_CENTER);
                    for (i, n) in list.iter().flatten().take(crate::notif::ROWS).enumerate() {
                        let top = CAL_H + 40 + 56 * i as i32;
                        surface(dc, r(14, top, w - 14, top + 50), card, sc(10));
                        SelectObject(dc, f_label);
                        text(dc, &n.app, r(24, top + 6, w - 56, top + 24), pal().text, DT_LEFT);
                        SelectObject(dc, f_small);
                        text(dc, &n.text, r(24, top + 26, w - 56, top + 44), pal().dim, DT_LEFT);
                        let x = note_x(w, i as i32);
                        g(Act::Note(n.id), x, card, mix(card, pal().text, 0.12), sc(14));
                        SelectObject(dc, f_gs);
                        text(dc, "\u{E711}", x, pal().dim, DT_CENTER);
                    }
                }
                other => {
                    SelectObject(dc, f_small);
                    let msg = if other.is_some() { t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知") } else { t!("Windows не отдаёт уведомления", "Windows does not share notifications", ja: "Windows が通知を共有していません", pt: "O Windows não compartilha as notificações", zh: "Windows 未提供通知") };
                    text(dc, msg, r(16, CAL_H + 72, w - 16, CAL_H + 100), pal().dim, DT_CENTER);
                }
            }
        }
        Kind::Wifi => {
            let on = NETS.with_borrow(|n| !n.is_empty()) || WIFI.get() >= 0;
            let state = net();
            // header: the title, and a status line only when it says something the list does not
            let note = NOTE.with_borrow(|n| n.clone());
            let sub = if !note.is_empty() {
                Some((note, pal().dim))
            } else if NO_ACCESS.load(Relaxed) {
                Some((t!("Список сетей: включите геолокацию в Windows", "Turn on Windows location to see networks", ja: "一覧には Windows の位置情報が必要です", pt: "Ative a localização para ver as redes", zh: "请开启 Windows 定位以查看网络").into(), pal().dim))
            } else {
                match state {
                    Link::Wifi(_) => None,
                    Link::NoInternet(_) => Some((t!("Подключено, но интернета нет", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet").to_string(), WARN)),
                    Link::Cable => Some((t!("Интернет по кабелю", "Online over a cable", ja: "有線でオンライン", pt: "Online por cabo", zh: "有线联网").into(), pal().dim)),
                    Link::Offline if on => Some((t!("Не подключено", "Not connected", ja: "未接続", pt: "Não conectado", zh: "未连接").into(), pal().dim)),
                    Link::Offline => Some((t!("Выключен", "Turned off", ja: "オフ", pt: "Desligado", zh: "已关闭").into(), pal().dim)),
                }
            };
            SelectObject(dc, f_title);
            match &sub {
                Some((s, c)) => {
                    text(dc, "Wi‑Fi", r(18, 13, w - 76, 33), pal().text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, s, r(18, 33, w - 76, 51), *c, DT_LEFT);
                }
                None => text(dc, "Wi‑Fi", r(18, 18, w - 76, 42), pal().text, DT_LEFT),
            }
            // switch: the track fades to the accent, a white knob glides across
            let sw = r(w - 58, 18, w - 16, 42);
            let ts = ease(hv(1_500_000, on));
            let swh = sw.bottom - sw.top;
            fill(dc, sw, mix(mix(card, pal().text, 0.18), pal().accent, ts), swh);
            let kr = swh / 2 - sc(2);
            let kx = sw.left + swh / 2 + ((sw.right - sw.left - swh) as f32 * ts) as i32;
            let ky = (sw.top + sw.bottom) / 2;
            fill(dc, RECT { left: kx - kr, top: ky - kr, right: kx + kr, bottom: ky + kr }, rgb(255, 255, 255), 2 * kr);
            let rs = rects(k);
            let pass = PASS.with_borrow(|p| p.clone());
            if let Some((i, p)) = pass {
                let name = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone()).unwrap_or_default());
                SelectObject(dc, f_txt);
                text(dc, &tf!("Пароль для «{name}»", "Password for “{name}”", ja: "「{name}」のパスワード", pt: "Senha de “{name}”", zh: "“{name}”的密码"), r(18, 62, w - 18, 84), pal().text, DT_LEFT);
                fill(dc, r(16, 90, w - 16, 128), pal().accent, sc(10));
                fill(dc, r(18, 92, w - 18, 126), card, sc(8));
                let dots = "•".repeat(p.chars().count());
                text(dc, &dots, r(30, 90, w - 30, 128), pal().text, DT_LEFT);
                // a blinking caret after the dots
                if now_ms() / 530 % 2 == 0 {
                    let mut tr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let wd = wide(&dots);
                    DrawTextW(dc, wd.as_ptr(), -1, &mut tr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                    let cx = sc(30) + tr.right - tr.left + sc(2);
                    fill(dc, RECT { left: cx, top: sc(100), right: cx + sc(2), bottom: sc(118) }, pal().accent, 0);
                }
                BUSY.set(true);
                SelectObject(dc, f_small);
                text(dc, t!("Enter — подключиться · Esc — отмена", "Enter — connect · Esc — cancel", ja: "Enter — 接続 · Esc — キャンセル", pt: "Enter — conectar · Esc — cancelar", zh: "Enter — 连接 · Esc — 取消"), r(18, 136, w - 18, 156), pal().dim, DT_LEFT);
            } else {
                let (rows, label, _) = wifi_rows();
                let conn = CONN.with_borrow(|c| c.as_ref().map(|c| (c.q, c.phy, c.rx, c.tx)));
                let joining = CONNECTING.with_borrow(|c| c.as_ref().map(|c| c.0.clone()));
                let age = now_ms().saturating_sub(T0.get()) as f32;
                let now = now_ms();
                NETS.with_borrow(|nets| {
                    if nets.is_empty() {
                        SelectObject(dc, f_txt);
                        text(dc, if on { t!("Рядом нет сетей", "No networks nearby", ja: "近くにネットワークがありません", pt: "Nenhuma rede por perto", zh: "附近没有网络") } else { t!("Включите Wi‑Fi, чтобы увидеть сети", "Turn Wi‑Fi on to see networks", ja: "ネットワークを表示するには Wi‑Fi をオンにしてください", pt: "Ative o Wi‑Fi para ver as redes", zh: "开启 Wi‑Fi 以查看网络") }, r(18, 70, w - 18, 110), pal().dim, DT_LEFT);
                    }
                    if let Some(ly) = label {
                        SelectObject(dc, f_small);
                        text(dc, t!("Другие сети", "Other networks", ja: "その他のネットワーク", pt: "Outras redes", zh: "其他网络"), r(20, ly + 2, w - 16, ly + 22), pal().dim, DT_LEFT);
                    }
                    // the connected network on its own card, the others together on one, split by hairlines
                    let others: Vec<usize> = (0..nets.len()).filter(|&i| !nets[i].connected).collect();
                    if let (Some(&a), Some(&b)) = (others.first(), others.last()) {
                        surface(dc, r(12, rows[a].0, w - 12, rows[b].1), card, sc(14));
                    }
                    for (i, n) in nets.iter().enumerate() {
                        let rc = rs[i].0;
                        // rows fade in one after another when the panel opens
                        let t = ease(((age - 40.0 * i as f32) / 220.0).clamp(0.0, 1.0));
                        if t < 1.0 {
                            BUSY.set(true);
                        }
                        let ink = |c: u32| mix(card, c, t);
                        let busy = joining.as_deref() == Some(n.ssid.as_str());
                        if n.connected {
                            surface(dc, rc, card, sc(14));
                        } else if others.last() != Some(&i) {
                            fill(dc, RECT { left: rc.left + sc(48), top: rc.bottom - 1, right: rc.right - sc(14), bottom: rc.bottom }, mix(card, pal().text, 0.08), 0);
                        }
                        let open = hot(Act::Net(i));
                        g(Act::Net(i), RECT { left: rc.left + sc(4), top: rc.top + sc(4), right: rc.right - sc(4), bottom: rc.bottom - sc(4) }, card, mix(card, pal().text, 0.045), sc(10));
                        // signal arcs; while joining they sweep up one after another
                        let lit = if busy { BUSY.set(true); (now / 230 % 4) as i32 } else { arcs_lit(n.q) };
                        let online = !matches!(state, Link::NoInternet(_));
                        let cy = (rc.top + rc.bottom) / 2;
                        let arc = if n.connected || busy { pal().accent } else { pal().text };
                        wifi_glyph(dc, rc.left + sc(26), cy - sc(1), sc(16), lit, ink(arc), ink(mix(pal().dim, card, 0.55)), if n.connected && !online { 2 } else { 0 });
                        let saved = n.profile.is_some();
                        let (sub, sub_c) = if busy {
                            (format!("{}{}", t!("Подключение", "Connecting", ja: "接続中", pt: "Conectando", zh: "正在连接"), &"...."[..(now / 400 % 4) as usize]), pal().accent)
                        } else if n.connected {
                            let q = conn.map(|c| c.0).unwrap_or(n.q);
                            match conn {
                                _ if !online => (t!("Подключено, без интернета", "Connected, no internet", ja: "接続済み、インターネットなし", pt: "Conectado, sem internet", zh: "已连接，无 Internet").into(), WARN),
                                // under the pointer the line shows the link details instead
                                Some((_, _, rx, tx)) if open => (format!("↓{rx} ↑{tx} {} · {}", t!("Мбит/с", "Mbps", ja: "Mbps", pt: "Mbps", zh: "Mbps"), auth_name(n.auth)), pal().dim),
                                Some((_, phy, ..)) => (format!("{} · {phy} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接")), pal().dim),
                                None => (format!("{} · {q}%", t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接")), pal().dim),
                            }
                        } else if !n.secure {
                            (t!("Открытая сеть", "Open network", ja: "オープン ネットワーク", pt: "Rede aberta", zh: "开放网络").into(), WARN)
                        } else if saved {
                            (t!("Сохранена", "Saved", ja: "保存済み", pt: "Salva", zh: "已保存").into(), pal().dim)
                        } else {
                            (String::new(), pal().dim)
                        };
                        let right = rc.right - sc(118);
                        SelectObject(dc, if n.connected { f_semi } else { f_txt });
                        if sub.is_empty() {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), right, ..rc }, ink(pal().text), DT_LEFT);
                        } else {
                            text(dc, &n.ssid, RECT { left: rc.left + sc(48), top: cy - sc(19), right, bottom: cy + sc(1) }, ink(pal().text), DT_LEFT);
                            SelectObject(dc, f_small);
                            text(dc, &sub, RECT { left: rc.left + sc(48), top: cy, right, bottom: cy + sc(18) }, ink(sub_c), DT_LEFT);
                        }
                        if busy {
                            // an indeterminate bar sliding along the row's bottom edge
                            let (l, rr) = (rc.left + sc(48), rc.right - sc(16));
                            let span = rr - l;
                            let p = (now % 1300) as f32 / 1300.0;
                            let a = l + ((span as f32) * (ease(p) * 1.3 - 0.3)) as i32;
                            let b = a + span * 3 / 10;
                            fill(dc, RECT { left: l, top: rc.bottom - sc(5), right: rr, bottom: rc.bottom - sc(3) }, mix(card, pal().accent, 0.18), sc(2));
                            fill(dc, RECT { left: a.max(l), top: rc.bottom - sc(5), right: b.min(rr), bottom: rc.bottom - sc(3) }, pal().accent, sc(2));
                        }
                        if n.connected {
                            SelectObject(dc, f_glyph);
                            text(dc, "\u{E73E}", RECT { left: rc.right - sc(44), right: rc.right - sc(14), ..rc }, ink(pal().accent), DT_CENTER); // check mark
                        } else if open && !busy {
                            SelectObject(dc, f_semi);
                            let action = if saved || !n.secure { t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接") } else { t!("Ввести пароль", "Enter password", ja: "パスワードを入力", pt: "Digite a senha", zh: "输入密码") };
                            text(dc, action, RECT { left: rc.right - sc(130), right: rc.right - sc(16), ..rc }, pal().accent, DT_RIGHT);
                        } else if n.secure && !busy {
                            SelectObject(dc, f_gs);
                            text(dc, "\u{E72E}", RECT { left: rc.right - sc(42), right: rc.right - sc(14), ..rc }, ink(mix(pal().dim, card, 0.35)), DT_CENTER); // lock
                        }
                    }
                });
            }
            if let Some(&(lr, la)) = rs.iter().find(|(_, a)| matches!(a, Act::Settings(_))) {
                g(la, lr, pal().bg, mix(pal().bg, pal().text, 0.05), sc(10));
                SelectObject(dc, f_txt);
                text(dc, t!("Параметры сети", "Network settings", ja: "ネットワーク設定", pt: "Configurações de rede", zh: "网络设置"), RECT { left: lr.left + sc(8), ..lr }, pal().accent, DT_LEFT);
                SelectObject(dc, f_gs);
                text(dc, "\u{E76C}", RECT { left: lr.right - sc(34), ..lr }, pal().dim, DT_CENTER); // chevron right
            }
            // the right-click menu unfolds downward from where it was opened
            if let Some((ssid, mx, my, t0)) = CTX.with_borrow(|c| c.clone()) {
                let items = ctx_items(&ssid);
                let t = ease((now_ms().saturating_sub(t0) as f32 / 150.0).min(1.0));
                if t < 1.0 {
                    BUSY.set(true);
                }
                let full = sc(12 + CTX_ROW * items.len() as i32);
                let mr = RECT { left: mx, top: my, right: mx + sc(CTX_W), bottom: my + (full as f32 * (0.4 + 0.6 * t)) as i32 };
                fill(dc, RECT { left: mr.left - 1, top: mr.top + sc(2), right: mr.right + 1, bottom: mr.bottom + sc(4) }, mix(pal().bg, 0, if style().light() { 0.12 } else { 0.5 }), sc(14));
                surface(dc, mr, card, sc(12));
                for ((ir, a), (label, what)) in ctx_rects().iter().zip(&items) {
                    if ir.bottom > mr.bottom - sc(4) {
                        break; // still unfolding
                    }
                    g(*a, *ir, card, if *what == 2 { mix(card, BAD, 0.12) } else { mix(card, pal().text, 0.06) }, sc(8));
                    SelectObject(dc, f_txt);
                    text(dc, label, RECT { left: ir.left + sc(12), ..*ir }, if *what == 2 { BAD } else { pal().text }, DT_LEFT);
                }
            }
        }
        Kind::Menu => {
            // header: the app's icon on an accent-tinted tile, its name, and what is open
            MHEAD.with_borrow(|hd| {
                if let Some((ic, glyph, title, sub)) = hd {
                    let tile = r(14, 12, 48, 46);
                    fill(dc, tile, mix(pal().bg, pal().accent, 0.16), sc(10));
                    if !ic.is_null() {
                        DrawIconEx(dc, tile.left + sc(5), tile.top + sc(5), *ic, sc(24), sc(24), 0, null_mut(), DI_NORMAL);
                    } else {
                        SelectObject(dc, f_glyph); // no app icon (Style, Language): the menu's own symbol
                        text(dc, glyph, tile, pal().accent, DT_CENTER);
                    }
                    SelectObject(dc, f_title);
                    text(dc, title, r(60, 10, w - 14, 32), pal().text, DT_LEFT);
                    SelectObject(dc, f_small);
                    text(dc, sub, r(60, 30, w - 14, 48), pal().dim, DT_LEFT);
                    fill(dc, r(12, MHEAD_H + 4, w - 12, MHEAD_H + 5), pal().line, 0);
                }
            });
            let clip = SaveDC(dc);
            IntersectClipRect(dc, sc(6), if MHEAD.with_borrow(|h| h.is_some()) { sc(MHEAD_H + 5) } else { 0 }, cr.right, cr.bottom);
            let rs = rects(k);
            MITEMS.with_borrow(|items| {
                // section captions have no rect of their own (not clickable): drawn straight from the row layout
                SelectObject(dc, f_small);
                for (it, (t, b)) in items.iter().zip(menu_rows().0) {
                    if it.head {
                        if it.sep {
                            fill(dc, r(12, t - 5, w - 12, t - 4), pal().line, 0);
                        }
                        text(dc, &it.label, r(20, t + 8, w - 14, b), pal().dim, DT_LEFT);
                    }
                }
                for (rc, a) in rs.iter() {
                    let Act::Menu(i) = *a else { continue };
                    let it = &items[i as usize];
                    if it.sep {
                        fill(dc, RECT { left: rc.left + sc(6), top: rc.top - sc(5), right: rc.right - sc(6), bottom: rc.top - sc(5) + 1 }, pal().line, 0);
                    }
                    let col = if it.danger { BAD } else { pal().text };
                    g(*a, *rc, pal().bg, if it.danger { mix(pal().bg, BAD, 0.22) } else { pal().hover }, sc(8));
                    // plain text rows: a window's own icon is the only picture; the current choice gets an accent dot
                    let mut lx = rc.left + sc(14);
                    if !it.icon.is_null() {
                        DrawIconEx(dc, lx, (rc.top + rc.bottom) / 2 - sc(8), it.icon, sc(16), sc(16), 0, null_mut(), DI_NORMAL);
                        lx += sc(26);
                    }
                    if it.swatch != u32::MAX {
                        let (cy, d) = ((rc.top + rc.bottom) / 2, sc(9));
                        fill(dc, RECT { left: lx, top: cy - d, right: lx + 2 * d, bottom: cy + d }, pal().line, 2 * d); // ring: the dot shows on any background
                        fill(dc, RECT { left: lx + 1, top: cy - d + 1, right: lx + 2 * d - 1, bottom: cy + d - 1 }, it.swatch, 2 * d);
                        lx += sc(28);
                    }
                    let mut rx = rc.right - sc(14);
                    if it.on {
                        let (cy, d) = ((rc.top + rc.bottom) / 2, sc(4));
                        fill(dc, RECT { left: rx - 2 * d, top: cy - d, right: rx, bottom: cy + d }, pal().accent, 2 * d);
                        rx -= sc(18);
                    }
                    SelectObject(dc, f_small);
                    if it.beta {
                        text(dc, "BETA", RECT { left: lx, right: rx, ..*rc }, rgb(255, 59, 48), DT_RIGHT);
                    }
                    if !it.hint.is_empty() {
                        text(dc, &it.hint, RECT { left: lx, right: rx, ..*rc }, mix(pal().dim, pal().bg, 0.25), DT_RIGHT);
                    }
                    SelectObject(dc, f_txt);
                    text(dc, &it.label, RECT { left: lx, right: rx - match it.hint.chars().count() { 0 => 0, 1..=2 => sc(20), _ => sc(96) }, ..*rc }, if it.on { pal().accent } else { col }, DT_LEFT);
                }
            });
            RestoreDC(dc, clip);
            let total = menu_layout().1;
            if total > h {
                let thumb = (h * h / total).max(sc(28));
                let y = (h - thumb) * MSCROLL.get() / (total - h).max(1);
                fill(dc, r(w - 4, y, w - 2, y + thumb), pal().dim, sc(2));
            }
        }
        Kind::Start => {
            // winrust-rt: the chosen model paints itself and lays out its hit rects (start.rs)
            let fonts = start::Fonts::new(f_txt, f_small, f_glyph, f_title, f_big, f_semi, f_head, f_label);
            start::paint(dc, cr, &fonts);
            SelectObject(dc, f_txt); // a model's extra font may be selected: put a base font back before Fonts drops it
        }
    }

    drop(paint_g); // flush and release shared GDI+ graphics into `dc` before RestoreDC / present BitBlt
    if partial_dc {
        RestoreDC(dc, dirty_clip);
    }
    let present = (k == Kind::Start).then(|| start_profile::span(start_profile::Phase::Present)).flatten();
    match canvas.as_mut() {
        Some(c) => {
            c.matte(i18n::glass::panel_glass_alpha());
            let fade = if hw == GHOST.get().0 { GFADE.get() } else if hw == FH.get() { PFADE.get() } else { 255 };
            i18n::glass::present(wdc, c, fade);
        }
        None => {
            let out = if partial_dc { ps.rcPaint } else { cr };
            BitBlt(wdc, out.left, out.top, out.right - out.left, out.bottom - out.top, dc, out.left, out.top, SRCCOPY);
        }
    }
    SelectObject(dc, of);
    drop(canvas); // (the memory DC without per-pixel glass is kept in MEM for the next paint)
    if present.is_some() { GdiFlush(); }
    drop(present);
    if k == Kind::Start {
        if let Some(t0) = OPEN_FIRST_T0.get().filter(|_| OPEN_FIRST_HW.get() == hw as isize) {
            OPEN_FIRST_T0.set(None);
            start::open_trace(&format!(
                "open-first-presented total_ms={:.1} paint_ms={:.1}",
                t0.elapsed().as_secs_f64() * 1000.0,
                fly_paint_t0.elapsed().as_secs_f64() * 1000.0
            ));
        }
    }
    if BUSY.get() || start::touch_frame_pending() {
        // next animation frame; while scrolling use 10 ms (shorter than a 16.7 ms refresh) + DwmFlush to lock to vsync
        let period = if start::scroll_motion_active() { 10 } else { 16 };
        SetTimer(hw, 2, period, None);
    } else {
        KillTimer(hw, 2);
    }
    EndPaint(hw, &ps);
}

// ---------- 8.1 Start as the desktop (opt-in) ----------

thread_local! {
    static SD_HWND: Cell<HWND> = const { Cell::new(null_mut()) };
    static SD_VISIBLE: Cell<bool> = const { Cell::new(false) };
    static SD_CLASS: Cell<bool> = const { Cell::new(false) };
    static SD_MEM: RefCell<Option<(HWND, i32, i32, HDC, HBITMAP, HGDIOBJ)>> = const { RefCell::new(None) };
}

/// Releases the cached backbuffer of the 8.1 Start-as-desktop window (on close or size change).
fn clear_sd_mem() {
    if let Some((_, _, _, d, b, o)) = SD_MEM.take() {
        unsafe {
            SelectObject(d, o);
            DeleteObject(b as _);
            DeleteDC(d);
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

// Tracks whether WM_MOUSELEAVE was armed on this Start window.
thread_local! {
    static START_TRACK_LEAVE: Cell<bool> = const { Cell::new(false) };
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

/// Window HWND of the Start-as-desktop window (null when off); `start` uses it to target icon-worker notifications.
fn start_desktop_hwnd() -> HWND {
    SD_HWND.get()
}

/// Keeps the fullscreen 8.1 Start-as-desktop window in sync with `style::start_as_desktop()`.
/// Idempotent: `set_start_as_desktop` also broadcasts `style::msg()`, which lands here again.
pub fn sync_start_desktop() {
    let want = i18n::style::start_as_desktop();
    if !want {
        let h = SD_HWND.replace(null_mut());
        SD_VISIBLE.set(false);
        if !h.is_null() {
            unsafe { if IsWindow(h) != 0 { DestroyWindow(h); } };
        }
        if FLY.get().is_none() && FH.get().is_null() {
            start::end();
        }
        return;
    }
    if FLY.get().is_some() {
        close_now(); // a popup Start flyout and the Start desktop must not share Start's model at once
    }
    if i18n::style::start_menu() != i18n::style::StartMenu::Win81 {
        i18n::style::set_start_menu(i18n::style::StartMenu::Win81);
    }
    let mut h = SD_HWND.get();
    if h.is_null() || unsafe { IsWindow(h) } == 0 {
        unsafe {
            if !SD_CLASS.get() {
                SD_CLASS.set(true);
                let hi: HINSTANCE = GetModuleHandleW(null_mut());
                let class = wide("topbar_startdesk");
                let wc = WNDCLASSW { lpfnWndProc: Some(sd_proc), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..zeroed() };
                RegisterClassW(&wc);
            }
            start::begin();
            let s = start::screen();
            start::set_screen(Some(s));
            let hi: HINSTANCE = GetModuleHandleW(null_mut());
            let cls = wide("topbar_startdesk");
            let title = wide("8.1 Start Desktop");
            h = CreateWindowExW(WS_EX_TOOLWINDOW, cls.as_ptr(), title.as_ptr(), WS_POPUP, s.left, s.top, s.right - s.left, s.bottom - s.top, null_mut(), null_mut(), hi, std::ptr::null());
            if h.is_null() {
                start::end();
                return;
            }
            SD_HWND.set(h);
            pinned_load();
            std::thread::spawn(move || load_apps(sc(30)));
            SetTimer(h, 1, 1000, None);
        }
    }
    SD_VISIBLE.set(true);
    unsafe { sd_place(h); InvalidateRect(h, null(), 0) };
}

/// Reveals the icon desktop from Start-as-desktop (no-op when Start-as-desktop is off or already hidden). Used by the
/// 8.1 Desktop tile so it switches to the desktop cleanly without needing the Start button.
pub(crate) fn reveal_desktop() {
    if !i18n::style::start_as_desktop() {
        return;
    }
    let h = SD_HWND.get();
    if !h.is_null() && unsafe { IsWindow(h) } != 0 && SD_VISIBLE.get() {
        unsafe { crate::charms::close_with_start(); }
        unsafe { ShowWindow(h, SW_HIDE) };
        SD_VISIBLE.set(false);
    }
}

/// The Start button with Start-as-desktop on: hides the Start desktop to reveal the icon desktop, or brings it back.
fn toggle_start_desktop() {
    if !i18n::style::start_as_desktop() {
        return;
    }
    let h = SD_HWND.get();
    if h.is_null() || unsafe { IsWindow(h) } == 0 || !SD_VISIBLE.get() {
        sync_start_desktop();
        return;
    }
    unsafe { crate::charms::close_with_start(); }
    unsafe { ShowWindow(h, SW_HIDE) };
    SD_VISIBLE.set(false);
}

/// Sits over `rs-desktop` in Z-order (and above Explorer's desktop windows) but non-topmost: app windows open on top of it
/// and the topmost topbar stays above it. `rs-desktop` underneath keeps owning the shell desktop role.
unsafe fn sd_place(hw: HWND) {
    let s = start::screen();
    start::set_screen(Some(s));
    let pm = wide("Progman");
    let rs = wide("rs-desktop");
    let desk_hwnd = FindWindowW(pm.as_ptr(), rs.as_ptr());
    let insert_after = if !desk_hwnd.is_null() {
        let mut above = GetWindow(desk_hwnd, GW_HWNDPREV);
        let mut n = 0;
        while !above.is_null() && above == hw && n < 32 {
            above = GetWindow(above, GW_HWNDPREV);
            n += 1;
        }
        if above.is_null() { HWND_TOP } else { above }
    } else {
        HWND_TOP
    };
    SetWindowPos(hw, insert_after, s.left, s.top, s.right - s.left, s.bottom - s.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    if SD_VISIBLE.get() {
        ShowWindow(hw, SW_SHOWNOACTIVATE);
    }
}

unsafe fn sd_paint(hw: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hw, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(hw, &mut cr);
    let (w, h) = (cr.right.max(1), cr.bottom.max(1));
    let cache_ready = SD_MEM.with_borrow(|m| m.as_ref().is_some_and(|m| m.0 == hw && m.1 == w && m.2 == h));
    let mem = if cache_ready {
        SD_MEM.with_borrow(|m| m.as_ref().map(|m| m.3)).unwrap_or(null_mut())
    } else {
        clear_sd_mem();
        let d = CreateCompatibleDC(wdc);
        let b = CreateCompatibleBitmap(wdc, w, h);
        if d.is_null() || b.is_null() {
            if !b.is_null() { DeleteObject(b as _); }
            if !d.is_null() { DeleteDC(d); }
            BitBlt(wdc, 0, 0, w, h, null_mut(), 0, 0, SRCCOPY);
            EndPaint(hw, &ps);
            return;
        }
        let o = SelectObject(d, b as _);
        SD_MEM.set(Some((hw, w, h, d, b, o)));
        d
    };
    let dirty_clip = if cache_ready {
        let saved = SaveDC(mem);
        IntersectClipRect(mem, ps.rcPaint.left, ps.rcPaint.top, ps.rcPaint.right, ps.rcPaint.bottom);
        saved
    } else {
        0
    };
    SetBkMode(mem, TRANSPARENT as i32);
    BUSY.set(false);
    let [f_txt, f_small, f_glyph, f_title, f_big, f_semi, f_head, _f_gs, f_label] = paint_fonts();
    let of = SelectObject(mem, f_txt);
    {
        let _paint_g = crate::begin_paint_graphics(mem);
        let fonts = start::Fonts::new(f_txt, f_small, f_glyph, f_title, f_big, f_semi, f_head, f_label);
        start::paint(mem, cr, &fonts);
        SelectObject(mem, f_txt); // put a base font back before Fonts drops its own
    } // `_paint_g` dropped here: GDI+ flushed into `mem` before BitBlt below
    SelectObject(mem, of);
    if dirty_clip != 0 { RestoreDC(mem, dirty_clip); }
    let out = if cache_ready { ps.rcPaint } else { cr };
    BitBlt(wdc, out.left, out.top, out.right - out.left, out.bottom - out.top, mem, out.left, out.top, SRCCOPY);
    EndPaint(hw, &ps);
    if BUSY.get() || start::touch_frame_pending() {
        let period = if start::scroll_motion_active() { 10 } else { 16 };
        SetTimer(hw, 2, period, None);
    } else {
        KillTimer(hw, 2);
    }
}

unsafe extern "system" fn sd_proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    match msg {
        WM_PAINT => { sd_paint(hw); return 0; }
        m if m == i18n::style::msg() => { start81::reload_person_from_store(); return 0; }
        WM_ERASEBKGND => return 1,
        WM_CLOSE => { crate::charms::close_with_start(); ShowWindow(hw, SW_HIDE); SD_VISIBLE.set(false); return 0; }
        WM_DESTROY => {
            clear_sd_mem();
            for t in [1, 2, 7, 8] { KillTimer(hw, t); }
            if SD_HWND.get() == hw { SD_HWND.set(null_mut()); SD_VISIBLE.set(false); }
            return 0;
        }
        WM_DISPLAYCHANGE => {
            if i18n::style::start_as_desktop() { sd_place(hw); InvalidateRect(hw, null(), 0); }
            return 0;
        }
        WM_POINTERACTIVATE => return PA_NOACTIVATE as LRESULT,
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {
            use windows_sys::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_FLAG_CANCELED, POINTER_INFO};
            let id = (wp & 0xFFFF) as u32;
            let mut pi = POINTER_INFO::default();
            if GetPointerInfo(id, &mut pi) == 0 { return 0; }
            if pi.pointerType != PT_TOUCH { return DefWindowProcW(hw, msg, wp, lp); }
            let cancelled = pi.pointerFlags & POINTER_FLAG_CANCELED != 0;
            let mut pt = pi.ptPixelLocation;
            ScreenToClient(hw, &mut pt);
            match touch_pointer_step(msg, START_TOUCH_ID.get(), id, cancelled) {
                TouchStep::Press => start_pointer_press(hw, pt.x, pt.y, id, pi.pointerFlags),
                TouchStep::Drag => {
                    if start::pressing() {
                        let moved = start::drag(pt.x, pt.y);
                        if moved || start::vswiping() {
                            // Do not InvalidateRect per raw WM_POINTERUPDATE: timer 2 paints once per vsync.
                            SetTimer(hw, 2, 10, None);
                        }
                    }
                }
                TouchStep::Release => {
                    start_pointer_release_dispatch(hw, pt.x, pt.y, id);
                    InvalidateRect(hw, null(), 0);
                }
                TouchStep::Cancel => {
                    start_touch_cancel(hw, "pointer-canceled");
                    InvalidateRect(hw, null(), 0);
                }
                TouchStep::ClaimOnly | TouchStep::PassToDefault => {}
            }
            return 0;
        }
        WM_CANCELMODE => { start_touch_cancel(hw, "WM_CANCELMODE"); InvalidateRect(hw, null(), 0); return 0; }
        0x02CC /* WM_TABLET_QUERYSYSTEMGESTURESTATUS */ => return 1, // TABLET_DISABLE_PRESSANDHOLD
        WM_CAPTURECHANGED => {
            if START_TOUCH_ID.get().is_none() {
                KillTimer(hw, 7);
                start::cancel_press();
                InvalidateRect(hw, null(), 0);
            }
            return 0;
        }
        WM_TIMER if wp == 7 => {
            KillTimer(hw, 7);
            if start::hold() { InvalidateRect(hw, null(), 0); }
            return 0;
        }
        WM_TIMER if wp == 8 => {
            KillTimer(hw, 8);
            ICON_REDRAW.set(false);
            InvalidateRect(hw, null(), 0);
            return 0;
        }
        WM_TIMER if wp == 2 => {
            // Unlike the popup Start, the Start desktop never closes after a tile's launch animation.
            start::finish_animated_item();
            let touch_moved = start::touch_frame_pending();
            if start::scroll_motion_active() || touch_moved {
                start::dwm_flush(); // lock frame cadence to DWM vsync
            }
            if touch_moved {
                match start::touch_motion_dirty() {
                    Some(r) => { InvalidateRect(hw, &r, 0); }
                    None => { InvalidateRect(hw, null(), 0); }
                }
                start::clear_touch_frame_dirty();
            } else if BUSY.get() {
                if let Some(r) = start::take_fade_dirty_for_timer() {
                    InvalidateRect(hw, &r, 0);
                } else {
                    InvalidateRect(hw, null(), 0);
                }
            } else {
                KillTimer(hw, 2);
            }
            return 0;
        }
        WM_TIMER => {
            if start::tick() { InvalidateRect(hw, null(), 0); }
            return 0;
        }
        WM_START_ICONS => {
            start81::invalidate_scroll_reuse();
            if !ICON_REDRAW.get() && SetTimer(hw, 8, 32, None) != 0 { ICON_REDRAW.set(true); }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            if start::wheel_at((wp >> 16) as i16 as i32, false, pt.x, pt.y) {
                InvalidateRect(hw, null(), 0);
            }
            return 0;
        }
        WM_MOUSEHWHEEL => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            if start::wheel_at((wp >> 16) as i16 as i32, true, pt.x, pt.y) {
                InvalidateRect(hw, null(), 0);
            }
            return 0;
        }
        WM_KEYDOWN => {
            if start::key(wp as u32) { InvalidateRect(hw, null(), 0); }
            return 0;
        }
        WM_CHAR => {
            let c = wp as u32;
            if start::rename_char(c) {
            } else if c == 27 {
                // Esc on the Start desktop backs out of search / all-apps / power choices, never hiding the desktop itself
                if start::escape() {
                } else if QUERY.with_borrow(|q| !q.is_empty()) {
                    QUERY.set(String::new());
                    SCROLL.set(0);
                    SEL.set(0);
                    start::query_changed();
                }
            } else if !start::personalizing() && !start81::appbar_open() {
                if c == 13 {
                    if let Some(a) = start::focused() {
                        run_act(a, RECT { left: 0, top: 0, right: 0, bottom: 0 }, 0);
                    }
                } else {
                    let before = QUERY.with_borrow(|q| q.clone());
                    QUERY.with_borrow_mut(|q| {
                        let all = SELALL.replace(false);
                        if c == 1 {
                            SELALL.set(!q.is_empty());
                        } else if c == 127 {
                            if all { q.clear() } else { let t = q.trim_end().len(); q.truncate(q[..t].rfind(' ').map_or(0, |i| i + 1)); }
                        } else if c == 8 {
                            if all { q.clear() } else { q.pop(); }
                        } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                            if all { q.clear(); }
                            q.push(ch);
                        }
                    });
                    if QUERY.with_borrow(|q| *q != before) {
                        SCROLL.set(0);
                        SEL.set(0);
                        start::query_changed();
                    }
                }
            }
            InvalidateRect(hw, null(), 0);
            return 0;
        }
        WM_MOUSEMOVE => {
            arm_start_leave_tracking(hw);
            if start::pressing() {
                if wp & 0x0001 == 0 {
                    start::cancel_press();
                } else if start::drag(x, y) {
                    invalidate_drag(hw);
                }
            }
            let o = start::hit(x, y).map(|a| a.1);
            let old = OVER.replace(o);
            if old != o {
                invalidate_hover_pair(hw, old, o);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            START_TRACK_LEAVE.set(false);
            let old = OVER.take();
            if old.is_some() {
                invalidate_hover_pair(hw, old, None);
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            if START_TOUCH_ID.get().is_some() { return 0; }
            let touch = start_touch_input();
            start::press(x, y, touch);
            SetCapture(hw);
            SetTimer(hw, 7, start::HOLD_MS as u32, None);
            return 0;
        }
        WM_LBUTTONUP => {
            if START_TOUCH_ID.get().is_some() { return 0; }
            KillTimer(hw, 7);
            let hit = start::release(x, y);
            ReleaseCapture();
            match hit {
                Some(start::Released::Click(rc, a)) => { if !start81::tap_intercept(a, rc) { run_act(a, rc, x); } }
                Some(start::Released::Menu(a)) => { start_context(hw, a, x, y); }
                Some(start::Released::BarHoldDone) => {}
                None => { start81::outside_tap_if_win81(); }
            }
            InvalidateRect(hw, null(), 0);
            return 0;
        }
        WM_RBUTTONUP => {
            if START_TOUCH_ID.get().is_some() { return 0; }
            if let Some((_, a)) = act_at(Kind::Start, x, y) {
                start_context(hw, a, x, y);
            } else {
                start_context(hw, Act::Model(start::M_EMPTY_SPACE), x, y);
            }
            InvalidateRect(hw, null(), 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hw, msg, wp, lp)
}

// ---------- window proc ----------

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

thread_local! {
    static START_TOUCH_ID: Cell<Option<u32>> = const { Cell::new(None) };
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

unsafe fn start_pointer_press(hw: HWND, x: i32, y: i32, id: u32, flags: u32) {
    if start::item_launching() {
        return; // launch transition already owns the screen; PT_TOUCH stays claimed by the caller's return 0
    }
    START_TOUCH_ID.set(Some(id));
    start::press(x, y, true);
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

unsafe extern "system" fn proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp == 3 {
        anim_step(hw); // also for the fading-out ghost window
        return 0;
    }
    if hw != FH.get() {
        return DefWindowProcW(hw, msg, wp, lp); // ghost or a window still being created
    }
    if msg == i18n::style::msg() {
        start81::reload_person_from_store();
        return 0;
    }
    if msg == NETS_MSG {
        let (nets, conn): (Vec<Net>, Option<Conn>) = *Box::from_raw(lp as *mut (Vec<Net>, Option<Conn>));
        if wp == NET_GEN.load(Relaxed) as usize && matches!(FLY.get(), Some(Kind::Wifi | Kind::Quick)) {
            apply_nets(nets, conn);
            if FLY.get() == Some(Kind::Wifi) {
                let (w, h) = (sc(size(Kind::Wifi).0), sc(size(Kind::Wifi).1));
                let (x, _) = FIN.get();
                let y = pop_y(h);
                FIN.set((x, y));
                SetWindowPos(hw, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(16), rr(16)), 1);
            }
            InvalidateRect(hw, null(), 0);
        }
        return 0;
    }
    let Some(k) = FLY.get() else { return DefWindowProcW(hw, msg, wp, lp) };
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    if k == Kind::Start {
        raw_start_input(hw, msg, wp, lp, x, y);
    }
    match msg {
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
                            SetTimer(hw, 2, 10, None); // timer 2 renders the latest finger offset once per vsync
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
            if k == Kind::Start && start::finish_animated_item() {
                close();
                return 0;
            }
            if k == Kind::Start {
                let touch_moved = start::touch_frame_pending();
                if start::scroll_motion_active() || touch_moved {
                    start::dwm_flush(); // lock frame cadence to DWM vsync
                }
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
                    KillTimer(hw, 2);
                }
            } else {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_MOUSELEAVE if k == Kind::Start => {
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
            if k == Kind::Cal {
                crate::notif::refresh();
            }
            if k == Kind::Wifi && PASS.with_borrow(|p| p.is_none()) {
                read_nets(false);
                let (w, h) = (sc(size(k).0), sc(size(k).1));
                let mut cur: RECT = std::mem::zeroed();
                GetWindowRect(hw, &mut cur);
                if cur.right - cur.left != w || cur.bottom - cur.top != h {
                    // the panel hangs above the bar: keep its bottom edge where it is and grow / shrink upward
                    let (x, _) = FIN.get();
                    let y = pop_y(h);
                    FIN.set((x, y));
                    SetWindowPos(hw, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    SetWindowRgn(hw, CreateRoundRectRgn(0, 0, w + 1, h + 1, rr(16), rr(16)), 1);
                }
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
            if let Some((y0, start, moved)) = MPAN.get() {
                let dy = y - y0;
                if moved || dy.abs() >= sc(8) {
                    MPAN.set(Some((y0, start, true)));
                    MSCROLL.set(start - dy * 100 / sc(100).max(1));
                    menu_rows(); // clamp to the content's reach
                    InvalidateRect(hw, null(), 0);
                    return 0;
                }
            }
            if k == Kind::Start && start::pressing() {
                // Touch presses run on WM_POINTER* (no MK_LBUTTON in wp), so Windows' compatibility WM_MOUSEMOVE must
                // never cancel/drag them (on-device log: cancel-press ~78 ms after touch-down -> hold ignored=no-press).
                match start::mouse_move_press_action(START_TOUCH_ID.get().is_some(), start::press_is_touch(), wp & 0x0001 != 0) {
                    1 => start::cancel_press(),
                    2 if start::drag(x, y) => {
                        start_fit(hw); // (the Windows 10 panel's edge is being dragged: its new size)
                        invalidate_drag(hw); // lifted tile inside its cell repaints only old+new sprite rects
                    }
                    _ => {}
                }
            }
            if let Some((t, down, _)) = TILE_GRAB.get() {
                if wp & 0x0001 == 0 {
                    TILE_GRAB.set(None);
                } else {
                    TILE_GRAB.set(Some((t, down, (x, y))));
                }
                InvalidateRect(hw, null(), 0);
            }
            if DRAG.get() != 0 {
                if wp & 0x0001 == 0 {
                    DRAG.set(0);
                    InvalidateRect(hw, null(), 0);
                } else {
                    let want = if DRAG.get() == 1 { Act::VolSlide } else { Act::BrightSlide };
                    if let Some((rc, a)) = rects(k).into_iter().find(|(_, a)| *a == want) {
                        slide(a, x, rc);
                    }
                }
            }
            if k == Kind::Start {
                arm_start_leave_tracking(hw);
            }
            let o = act_at(k, x, y).map(|a| a.1);
            let old = OVER.replace(o);
            if old != o || DRAG.get() != 0 {
                if k == Kind::Start && DRAG.get() == 0 {
                    invalidate_hover_pair(hw, old, o);
                } else {
                    InvalidateRect(hw, null(), 0);
                }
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
        WM_LBUTTONDOWN => {
            if k == Kind::Menu {
                MPAN.set(Some((y, MSCROLL.get(), false)));
                SetCapture(hw);
                return 0;
            }
            let hit = act_at(k, x, y);
            if CTX.with_borrow(|c| c.is_some()) && !matches!(hit, Some((_, Act::Ctx(_)))) {
                CTX.set(None); // a click beside the open menu only closes it
            } else if let Some((rc, a)) = hit {
                // a tile acts when the button comes up: until then it may be a drag
                if let Act::Tile(i) = a {
                    if k == Kind::Quick && !i18n::style::quick_reorder() {
                        run_act(a, rc, x);
                    } else {
                        TILE_GRAB.set(Some((i, (x, y), (x, y))));
                        SetCapture(hw);
                    }
                } else {
                    run_act(a, rc, x);
                }
            }
            if FLY.get().is_some() {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_RBUTTONUP => {
            match (k, act_at(k, x, y)) {
                (Kind::Start, Some((_, a))) => {
                    if start_context(hw, a, x, y) {
                        return 0;
                    }
                }
                (Kind::Start, None) => {
                    if start_context(hw, Act::Model(start::M_EMPTY_SPACE), x, y) {
                        return 0;
                    }
                }
                (Kind::Wifi, Some((_, Act::Net(_) | Act::NetOff))) if PASS.with_borrow(|p| p.is_none()) => {
                    let i = if let Some((_, Act::Net(i))) = act_at(k, x, y) { i } else { NETS.with_borrow(|n| n.iter().position(|n| n.connected)).unwrap_or(0) };
                    if let Some(ssid) = NETS.with_borrow(|n| n.get(i).map(|n| n.ssid.clone())) {
                        // keep the menu inside the panel
                        let (pw, ph) = (sc(size(k).0), sc(size(k).1));
                        let mh = sc(12 + CTX_ROW * ctx_items(&ssid).len() as i32);
                        CTX.set(Some((ssid, x.min(pw - sc(CTX_W) - sc(8)).max(sc(8)), y.min(ph - mh - sc(8)).max(sc(8)), now_ms())));
                    }
                }
                _ => {}
            }
            InvalidateRect(hw, null(), 0);
        }
        WM_LBUTTONUP => {
            if let Some((_, _, moved)) = MPAN.take() {
                ReleaseCapture();
                if !moved {
                    if let Some((rc, a)) = act_at(k, x, y) {
                        run_act(a, rc, x);
                    }
                }
                InvalidateRect(hw, null(), 0);
                return 0;
            }
            if let Some(g) = TILE_GRAB.take() {
                ReleaseCapture();
                match tile_under(x, y) {
                    // winrust-rt: a drop back on the same tile is a tap, including a small touch drag
                    Some(i) if i == g.0 => {
                        let (l, t) = tile_at(i);
                        run_act(Act::Tile(i), r(l, t, l + 104, t + 76), x);
                    }
                    Some(i) => set_order(moved(order(), g.0, i)),
                    _ => {}
                }
                if FLY.get().is_some() {
                    InvalidateRect(hw, null(), 0);
                }
            }
            let d = DRAG.replace(0);
            if d != 0 {
                ReleaseCapture();
                if d == 2 {
                    set_brightness(BRIGHT.load(Relaxed));
                }
            }
        }
        WM_MOUSEWHEEL => {
            let up = (wp >> 16) as i16 > 0;
            let repaint = match k {
                Kind::Quick => { add_volume(if up { 2 } else { -2 }); true }
                Kind::Menu => {
                    // Proportional to delta: touchpads emit tiny deltas, and a bool up/down made every micro-tick jump 76 px.
                    let delta = (wp >> 16) as i16 as i32;
                    let mut mrem = MREM.get() - (delta as f32 / 120.0) * (2 * MROW) as f32;
                    let whole = mrem.trunc() as i32;
                    mrem -= whole as f32;
                    MREM.set(mrem);
                    if whole != 0 {
                        MSCROLL.set(MSCROLL.get() + whole);
                        menu_rows(); // clamp
                    }
                    whole != 0 // sub-pixel touchpad micro-ticks change only the remainder: no repaint needed
                }
                Kind::Start => {
                    // Some touchpad drivers do not fill wheel coordinates reliably; the pointer's screen position is enough.
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    ScreenToClient(hw, &mut pt);
                    // Repaint only when the wheel actually moved a glide or switched view (not on locked/accumulating ticks).
                    start::wheel_at((wp >> 16) as i16 as i32, false, pt.x, pt.y)
                }
                _ => false, // wheel over a flyout with no wheel target must not repaint the whole panel
            };
            if repaint {
                InvalidateRect(hw, null(), 0);
            }
        }
        WM_MOUSEHWHEEL if k == Kind::Start => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hw, &mut pt);
            if start::wheel_at((wp >> 16) as i16 as i32, true, pt.x, pt.y) {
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
            } else if k == Kind::Wifi && PASS.with_borrow(|p| p.is_some()) {
                if c == 13 {
                    if let Some((i, p)) = PASS.take() {
                        NETS.with_borrow(|n| wifi_join(&n[i], &p));
                    }
                } else if let Some(p) = PASS.with_borrow_mut(|p| p.as_mut().map(|p| &mut p.1 as *mut String)) {
                    let p = &mut *p;
                    if c == 8 {
                        p.pop();
                    } else if let Some(ch) = char::from_u32(c).filter(|_| c >= 32) {
                        p.push(ch);
                    }
                }
            } else if k == Kind::Menu {
                let ch: String = char::from_u32(c).into_iter().flat_map(char::to_lowercase).collect();
                let hit = MKEYS.with_borrow_mut(|(typed, keys)| {
                    typed.push_str(&if ch.is_ascii() { ch } else { flip_layout(&ch) });
                    let hit = keys.iter().position(|k| *k == typed.as_str());
                    if !keys.iter().any(|k| k.starts_with(typed.as_str())) {
                        typed.clear();
                    }
                    hit
                });
                if let Some(i) = hit {
                    close();
                    if let Some(pick) = MPICK.take() {
                        pick(i);
                    }
                    return 0;
                }
            } else if k == Kind::Start && start::personalizing() && c != 13 {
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

/// Start's press classification: Windows' current input-source API first, with the legacy touch/pen signature as a
/// fallback. Keeping the calculation separate also covers synthetic input in the regression tests.
fn start_touch_source(have_source: bool, device_type: i32, extra_info: usize) -> bool {
    use windows_sys::Win32::UI::Input::{IMDT_PEN, IMDT_TOUCH};
    (have_source && matches!(device_type, IMDT_TOUCH | IMDT_PEN)) || (extra_info as u32 & 0xFFFF_FF00) == 0xFF51_5700
}

fn start_touch_input() -> bool {
    use windows_sys::Win32::UI::Input::{GetCurrentInputMessageSource, INPUT_MESSAGE_SOURCE};
    unsafe {
        let mut source = INPUT_MESSAGE_SOURCE::default();
        let have = GetCurrentInputMessageSource(&mut source) != 0;
        start_touch_source(have, source.deviceType, GetMessageExtraInfo() as usize)
    }
}

#[cfg(test)]
mod tile_glide_tests {
    #[test]
    fn glides_reach_their_place() {
        let mut x = 0.0;
        for _ in 0..10 {
            x = super::glide(x, 100.0, 16.0);
        }
        assert!(x > 85.0 && x < 100.0, "{x}");
        assert_eq!(super::glide(0.0, 100.0, 500.0), 100.0); // the panel just opened: no glide
    }
}

#[cfg(test)]
mod tests {
    use super::{flip_layout, score, init, is_open, toggle, close_now, Kind, FLY, FH, GetModuleHandleW, SetProcessDPIAware, null, null_mut, DestroyWindow, IsWindow};

    #[test]
    fn start_touch_pointer_router_claims_touch_and_routes_one_contact() {
        use super::{touch_pointer_step, TouchStep};
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CANCELMODE, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE};
        // First finger press -> Press; its updates -> Drag; its up -> Release; later up -> ClaimOnly (no double release).
        assert_eq!(touch_pointer_step(WM_POINTERDOWN, None, 11, false), TouchStep::Press);
        assert_eq!(touch_pointer_step(WM_POINTERDOWN, Some(11), 11, true), TouchStep::ClaimOnly);
        assert_eq!(touch_pointer_step(WM_POINTERDOWN, Some(11), 22, false), TouchStep::ClaimOnly, "second finger never starts a second press");
        assert_eq!(touch_pointer_step(WM_POINTERUPDATE, Some(11), 11, false), TouchStep::Drag);
        assert_eq!(touch_pointer_step(WM_POINTERUPDATE, Some(11), 22, false), TouchStep::ClaimOnly);
        assert_eq!(touch_pointer_step(WM_POINTERUP, Some(11), 11, false), TouchStep::Release);
        assert_eq!(touch_pointer_step(WM_POINTERUP, None, 11, false), TouchStep::ClaimOnly);
        assert_eq!(touch_pointer_step(WM_POINTERUP, Some(11), 22, false), TouchStep::ClaimOnly);
        // OS cancellation and capture loss cancel only the owning contact; other ids are merely claimed.
        assert_eq!(touch_pointer_step(WM_POINTERUPDATE, Some(11), 11, true), TouchStep::Cancel);
        assert_eq!(touch_pointer_step(WM_POINTERCAPTURECHANGED, Some(11), 11, false), TouchStep::Cancel);
        assert_eq!(touch_pointer_step(WM_POINTERCAPTURECHANGED, Some(11), 22, false), TouchStep::ClaimOnly);
        assert_eq!(touch_pointer_step(WM_CANCELMODE, Some(11), 0, false), TouchStep::PassToDefault, "WM_CANCELMODE is handled by its own arm");
    }

    #[test]
    fn start_touch_accepts_current_input_and_the_legacy_fallback() {
        use super::start_touch_source;
        use windows_sys::Win32::UI::Input::{IMDT_KEYBOARD, IMDT_MOUSE, IMDT_PEN, IMDT_TOUCH, IMDT_UNAVAILABLE};
        assert!(start_touch_source(true, IMDT_TOUCH, 0));
        assert!(start_touch_source(true, IMDT_PEN, 0));
        assert!(!start_touch_source(true, IMDT_MOUSE, 0));
        assert!(!start_touch_source(true, IMDT_KEYBOARD, 0));
        assert!(!start_touch_source(false, IMDT_UNAVAILABLE, 0));
        assert!(start_touch_source(false, IMDT_UNAVAILABLE, 0xFF51_5701));
        assert!(start_touch_source(true, IMDT_MOUSE, 0xFF51_5701), "the fallback also covers synthetic touch");
        assert!(!start_touch_source(false, IMDT_UNAVAILABLE, 0x0051_5701));
    }

    #[test]
    fn layout_flip_both_ways() {
        assert_eq!(flip_layout("сркщьу"), "chrome");
        assert_eq!(flip_layout("ntktuhfv"), "телеграм");
        assert_eq!(flip_layout("vs code"), "мы сщву");
    }

    /// The Win button always opens Start: a press right after a close is not dropped, and a state left saying "open" with no
    /// window behind it (CreateWindowExW failed) does not turn the button into a close-only no-op.
    #[test]
    fn win_button_always_opens_start() {
        unsafe {
            SetProcessDPIAware();
            init(GetModuleHandleW(null()));
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "the first press opens Start");
            toggle(Kind::Start);
            assert!(!is_open(Kind::Start), "the second press closes it");
            toggle(Kind::Start);
            assert!(is_open(Kind::Start), "a press right after the close opens it again");
            let live = FH.get();
            assert!(!live.is_null() && IsWindow(live) != 0);
            DestroyWindow(live);
            close_now();
            // the window is gone but the state still says "open" (what a failed creation or a kill behind our back leaves)
            FLY.set(Some(Kind::Start));
            FH.set(null_mut());
            toggle(Kind::Start);
            assert!(is_open(Kind::Start) && IsWindow(FH.get()) != 0, "the press opens a real panel");
            close_now();
        }
    }

    #[test]
    fn ranking() {
        assert_eq!(score("visual studio code", "vis"), Some(0));
        assert_eq!(score("visual studio code", "cod"), Some(1));
        assert_eq!(score("visual studio code", "vsc"), Some(2));
        assert_eq!(score("calculator", "cul"), Some(3));
        assert_eq!(score("calculator", "xyz"), None);
        assert_eq!(score("calculator", ""), None);
        assert_eq!(score("v", "v"), Some(0)); // one-letter initials do not count, the prefix does
    }
}

#[cfg(test)]
mod tile_tests {
    use super::*;

    #[test]
    fn saved_order_survives_junk_and_moves() {
        assert_eq!(parse_order(""), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(parse_order("2 2 99 x 0"), [2, 0, 1, 3, 4, 5, 6, 7, 8]);
        let o = parse_order("");
        assert_eq!(moved(o, 0, 2), [1, 2, 0, 3, 4, 5, 6, 7, 8]);
        assert_eq!(moved(o, 8, 0), [8, 0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(moved(o, 4, 4), o);
    }
}

#[cfg(test)]
mod profile_auto_tests {
    use super::*;

    #[test]
    fn profile_xml_auto_matches_wifi_join_shape_and_honours_checkbox() {
        let auto_xml = build_profile_xml("Home & Net", 7, "s3cr3t\"pass", true);
        assert!(auto_xml.contains("<connectionMode>auto</connectionMode>"));
        assert!(auto_xml.contains("<name>Home &amp; Net</name>"));
        assert!(auto_xml.contains("<keyMaterial>s3cr3t&quot;pass</keyMaterial>"));
        assert!(profile_auto_connect(&auto_xml));
        let manual = profile_with_auto(&auto_xml, false);
        assert!(manual.contains("<connectionMode>manual</connectionMode>"));
        assert!(!profile_auto_connect(&manual));
        let back = profile_with_auto(&manual, true);
        assert_eq!(back, auto_xml, "round-trip must restore exact XML");
        let open_manual = build_profile_xml("Cafe", 1, "", false);
        assert!(open_manual.contains("<connectionMode>manual</connectionMode>"));
        assert!(open_manual.contains("<encryption>none</encryption>"));
        assert!(!open_manual.contains("sharedKey"));
        // Schema order preserved when inserting missing element
        let no_mode = auto_xml.replace("<connectionMode>auto</connectionMode>", "");
        assert!(profile_auto_connect(&no_mode), "absent connectionMode defaults to auto");
        assert_eq!(profile_auto_connect(&profile_with_auto(&no_mode, false)), false);
        assert!(profile_with_auto(&no_mode, false).contains("</connectionType><connectionMode>manual</connectionMode><MSM>"));
    }
}
