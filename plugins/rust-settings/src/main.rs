#![windows_subsystem = "windows"]
// rust-settings [page]   A small Settings window that does not need Explorer or the Store Settings app.
// Pages: Display (resolution, refresh rate, scale, orientation, HDR, night light, arrangement of several displays by dragging), Sound (output/input
// device, volume, mute, volume per app), Power & storage (battery, power plan, drives, disk cleanup), Network (adapters, Wi-Fi on every adapter:
// radio, connect with a password or 802.1X user name/password, hidden networks, disconnect/forget on right click; mobile hotspot; VPN; proxy), Bluetooth (radio,
// airplane mode, paired and nearby devices), Apps (installed programs, uninstall), Windows Update (check, install), Personalization, Right-click menu, About.
// `page` is a name or an ms-settings: address; anything unknown opens the first page. Esc closes, Up/Down change the page.
// A new resolution or refresh rate is temporary until confirmed: Enter keeps it, Esc or 15 s without a key goes back.
// Safety: only documented Win32/WinRT calls (the one undocumented piece is the default-device switch of the sound panel, see audio.rs);
// written are the HKCU values in `pages()`, the proxy values, the display mode and layout, the audio volume/mute/default device,
// Wi-Fi profiles through the WLAN API (a password typed here goes only into the profile Windows stores), the night-light setting;
// started: a program's own uninstaller after a second click, and this exe again for the night-light filter. No shell, no strings run as commands.
// Display: resolution, refresh rate, scale (undocumented DisplayConfig type -4, the one Windows' Settings uses), orientation, HDR.
// Several displays: pick the display the rows act on, extend/duplicate/one screen only (confirmed like a resolution), make main.
// shortcut: night light is a colour filter of our own (a gamma ramp kept by a helper process), not Windows' schedule-driven one (an undocumented per-build blob).
#[macro_use]
extern crate winrust_common;
mod audio;
mod bt;
mod client_frame;
mod display;
mod ext;
mod hotspot;
mod menu;
mod net;
mod power;
mod sys;
mod wifi;
mod wu;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use sys::wide;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    NetworkManagement::WiFi::wlan_notification_acm_connection_complete,
    System::{
        LibraryLoader::GetModuleHandleW,
        Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
        SystemInformation::*,
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const STORAGE_SENSE: &str = r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy";
const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

enum Row {
    /// On when the DWORD equals `on_when`; a missing value counts as `default`.
    Toggle { label: String, key: &'static str, name: &'static str, on_when: u32, default: u32 },
    Info(String, String),
    /// A click does `Op`; the value shown is read live.
    Cycle(String, fn() -> String, Op),
    /// The volume of the speakers, the microphone or one app.
    Slider(String, audio::Src),
    /// A row that does `Cmd` on a click; the value is shown dim on the right.
    Item(String, String, Cmd),
    /// One of the four slots of the display-arrangement picture; every slot draws its own quarter of it.
    Arrange(u8),
    /// A network adapter; a click shows or hides its details (the Info rows after it) when `bool` is set.
    Adapter(net::Adapter, bool),
    /// A section title above a group of rows (not clickable).
    Header(String),
    /// A switch whose state is read live (None: no such device, drawn disabled); a click does `Op`.
    Switch(String, fn() -> Option<bool>, Op),
    /// A visible Wi-Fi network and its status text: a click connects (asking for a password when it has no profile),
    /// a right click disconnects or forgets a saved one.
    Wifi(wifi::Net, String),
    /// A right-click menu extension: its switch blocks or unblocks the CLSID.
    Menu(menu::Entry),
}

#[derive(Clone, Copy)]
enum Op {
    Res,
    Hz,
    Mute,
    MicMute,
    Orient,
    Scale,
    Hdr,
    Monitor,  // which display the rows below act on
    Topology, // extend / duplicate / one screen only
    Primary,  // make the selected display the main one
    Screen,
    Sleep,
    Plan,
    Radio,  // Wi-Fi on/off
    Hidden, // asks for the name of a hidden network
    Nop, // a live value that does nothing when clicked
    OutDev, // playback device
    InDev,  // recording device
    Night,  // night-light strength
    Proxy,  // asks for the proxy address
    Pac,    // asks for the proxy script address
    Bt,     // Bluetooth radio
    Air,    // airplane mode
    Hot,    // mobile hotspot on/off
    HotName, // asks for the hotspot's network name
    HotPass, // asks for the hotspot's password
    UiLang, // the language of every WinRust program
    StartMenu, // winrust-rt: how Start looks (Windows 11, 10 tiles, 8.1 full screen, 7)
    StartTileGlass, // winrust-rt: see-through Start tiles (Windows 10 / 8.1 models)
    StartTileRound, // winrust-rt: rounded Start tiles (Windows 10 / 8.1 models)
    TileNames, // winrust-rt: show app names on Start tiles (topbar-tile-names.txt, default on)
    Start81SeeThrough, // winrust-rt: 8.1 Start shows the live desktop behind the tiles
    StartLaunchAnimation, // winrust-rt: selected 8.1 tile expands and turns before the app opens
    StartLaunchMaximized, // winrust-rt: apps launched from Start open maximized, independently of the animation
    Charms,        // winrust-rt: the charms on / off
    CharmsEdges,   // winrust-rt: swipes in from the screen edges open them
    CharmsCorners, // winrust-rt: the mouse in the free corners opens them
    FastEdgePrev, // winrust-rt: fast left-edge swipe switches to the previous app
    ReduceMotion,
    QuickReorder,
    ConfirmBluetoothPin,
    TrayRestore,
    TouchBack,     // independent touch-only Back button beside Start
    TouchAllFields, // field invocation even with an attached keyboard
    NativeDesktop,
    // winrust-rt: the glass of every WinRust window (common glass.rs)
    Glass,      // which glass
    BlurLevel,  // how strong WinRust's own blur is
    GlassLevel, // how much the glass's colour covers it (the bar's opacity setting)
    GlassAccent, // the glass takes the accent colour
    GlassPart(u8), // one part's glass on / off (glass::PARTS index)
    // WinRust bar / shell switches persisted as the topbar's own %APPDATA% flags or style registry values:
    BarBell,
    QuickCharmPane,
    SearchCharmBtn,
    StockTaskViewBtn,
    StockAltTabBtn,
    WarmShell,
    StartDesktop,
}

/// Pure parse of a topbar numeric text flag (`0`/`1`/`2`), falling back to `default` when missing or invalid.
fn parse_opt_val(raw: Option<&str>, default: u32) -> u32 {
    raw.and_then(|s| s.trim().parse().ok()).unwrap_or(default)
}

fn topbar_flag_on(file_name: &str, default: u32) -> bool {
    let path = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(file_name);
    let raw = std::fs::read_to_string(path).ok();
    parse_opt_val(raw.as_deref(), default) != 0
}

/// Writes a topbar flag file in the exact same format as `topbar::set_opt` (default removes the file) and broadcasts
/// `style::msg()` so the running topbar reloads its cached Opt values and repaints live (never called in unit tests).
fn set_topbar_flag(file_name: &str, val: u32, default: u32) {
    let path = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(file_name);
    let _ = if val == default { std::fs::remove_file(path) } else { std::fs::write(path, val.to_string()) };
    unsafe { PostMessageW(HWND_BROADCAST, winrust_common::style::msg(), 0, 0) };
}

fn bar_bell_on() -> Option<bool> { Some(!topbar_flag_on("topbar-no-bell.txt", 0)) }
fn quick_charm_pane_on() -> Option<bool> { Some(topbar_flag_on("topbar-quick-charm-settings.txt", 1)) }
fn search_charm_btn_on() -> Option<bool> { Some(topbar_flag_on("topbar-search-charm.txt", 1)) }
fn stock_taskview_btn_on() -> Option<bool> { Some(topbar_flag_on("topbar-stock-taskview.txt", 0)) }
fn stock_alttab_btn_on() -> Option<bool> { Some(topbar_flag_on("topbar-stock-alttab.txt", 0)) }
fn warm_shell_on() -> Option<bool> { Some(winrust_common::style::warm_shell()) }
fn start_desktop_on() -> Option<bool> { Some(winrust_common::style::start_as_desktop()) }

/// The languages the drop-down offers, in the order it shows them.
const LANGS: [winrust_common::Lang; 6] = [winrust_common::Lang::En, winrust_common::Lang::Ru, winrust_common::Lang::Ja, winrust_common::Lang::Pt, winrust_common::Lang::Zh, winrust_common::Lang::Cs];

fn lang_text() -> String {
    lang!().name().to_string()
}

fn start_menu_text() -> String {
    winrust_common::style::start_menu().label().to_string()
}

fn start_tile_glass_on() -> Option<bool> {
    Some(winrust_common::style::start_tile_glass())
}

fn start_tile_round_on() -> Option<bool> {
    Some(winrust_common::style::start_tile_round())
}

fn tile_names_on() -> Option<bool> {
    Some(topbar_flag_on("topbar-tile-names.txt", 1))
}

fn charms_on() -> Option<bool> {
    Some(winrust_common::style::charms().0)
}

fn charms_edges_on() -> Option<bool> {
    let (on, edges, _) = winrust_common::style::charms();
    on.then_some(edges) // drawn disabled while the charms are off
}

fn charms_corners_on() -> Option<bool> {
    let (on, _, corners) = winrust_common::style::charms();
    on.then_some(corners)
}

fn start81_see_through_on() -> Option<bool> {
    Some(winrust_common::style::start81_see_through())
}

fn start_launch_animation_on() -> Option<bool> {
    Some(winrust_common::style::start_opt("launch-animation"))
}

fn start_launch_maximized_on() -> Option<bool> {
    Some(winrust_common::style::start_opt("launch-maximized"))
}

fn fast_edge_prev_on() -> Option<bool> {
    Some(winrust_common::style::fast_edge_prev())
}
fn reduce_motion_on() -> Option<bool> { Some(winrust_common::style::reduce_motion()) }
fn quick_reorder_on() -> Option<bool> { Some(winrust_common::style::quick_reorder()) }
fn confirm_bluetooth_pin_on() -> Option<bool> { Some(winrust_common::style::confirm_bluetooth_pin()) }
fn tray_restore_on() -> Option<bool> { Some(winrust_common::style::tray_restore()) }
fn touch_back_on() -> Option<bool> { Some(winrust_common::touch::back_button()) }
fn touch_all_fields_on() -> Option<bool> { Some(winrust_common::touch::all_fields()) }
fn native_desktop_on() -> Option<bool> { Some(winrust_common::style::native_desktop()) }

/// winrust-rt: the glass rows (Hamed: "the app should allow users to choose between the available blurs ... maybe
/// someone wants less blur or different blur"). The levels are the bar's opacity setting, shared with the topbar.
const LEVELS: [u8; 5] = [100, 85, 70, 55, 40];

fn glass_text() -> String {
    winrust_common::glass::glass().label().to_string()
}

fn strength_text() -> String {
    winrust_common::glass::strength_label(winrust_common::glass::strength()).to_string()
}

fn level_text() -> String {
    format!("{} %", winrust_common::style::bar_opacity())
}

// the switches' live values, one per glass part (Row::Switch takes plain functions)
macro_rules! part_on_fns {
    ($($f:ident = $p:ident),* $(,)?) => {
        $(fn $f() -> Option<bool> {
            Some(winrust_common::glass::part_on(winrust_common::glass::Part::$p))
        })*
    };
}
part_on_fns!(
    glass_on_taskbar = Taskbar,
    glass_on_panels = Panels,
    glass_on_menus = Menus,
    glass_on_explorer = Explorer,
    glass_on_settings = Settings,
    glass_on_taskmgr = TaskManager,
    glass_on_photos = Photos,
    glass_on_diskusage = DiskUsage,
    glass_on_search = Search,
);

/// The switch row of glass part `i` (glass::PARTS order).
fn part_row(i: usize, on: fn() -> Option<bool>) -> Row {
    Row::Switch(winrust_common::glass::PARTS[i].label().into(), on, Op::GlassPart(i as u8))
}

fn glass_accent_on() -> Option<bool> {
    Some(winrust_common::glass::accent_tint())
}

/// Puts the chosen glass on this window (again): after it is made, on the style message, on a settings change, and when
/// the prompt's edit box comes or goes (a real control: under Windows' blur the window is solid meanwhile, glass.rs).
unsafe fn reglass(hwnd: HWND) {
    let prompt = APP.with(|c| c.try_borrow().is_ok_and(|a| a.edit != 0));
    winrust_common::trace::log("settings", &format!("reglass> prompt={prompt}"));
    trace_glass(hwnd, "before reglass");
    let look = unsafe { winrust_common::glass::window_look(hwnd, theme().bg, prompt) };
    winrust_common::trace::log("settings", &format!("reglass look={look:?}"));
    trace_glass(hwnd, "after reglass");
    // (a settings change can arrive while a COM call inside a borrow pumps messages: never panic on the borrow)
    APP.with(|c| {
        if let Ok(mut a) = c.try_borrow_mut() {
            a.own_glass = look == winrust_common::glass::Look::Own;
            a.pp_glass = look == winrust_common::glass::Look::Glass;
        }
    });
    unsafe { winrust_common::glass::live_capture(hwnd) }; // the live blur: what is below this window now (else nothing)
    unsafe { InvalidateRect(hwnd, null(), 0) };
    winrust_common::trace::log("settings", "reglass< invalidated all");
}

#[derive(Clone)]
enum Cmd {
    Vpn(ext::Vpn),
    CleanTemp,
    EmptyBin,
    Uninstall(String),
    BtPair(String),
    BtUnpair(String),
    BtScan,
    AppsSort,
    BtFiles(&'static str), // fsquirt.exe -send / -receive
    Check,
    Install,
    Wallpaper,
}

const CONFIRM_SECS: u32 = 15;
const WM_MOUSELEAVE: u32 = 0x02A3; // not in windows-sys' enabled modules

struct Page {
    title: String,
    rows: Vec<Row>,
}

#[derive(Default)]
struct App {
    pages: Vec<Page>,
    page: usize,
    dpi: i32,
    fonts: [isize; 6], // see refresh_fonts
    mono: bool,        // the fonts are the monospace ones of the terminal/tiling styles
    pending: u32,      // seconds left to confirm a display change; 0 = nothing to confirm
    drag: Option<audio::Src>, // a volume slider is being dragged
    scroll: i32,       // how far the rows are scrolled up, logical px
    hover: Option<usize>, // the clickable row under the pointer
    prompt: Option<Prompt>, // the bottom bar asks for a Wi-Fi password or a hidden network's name
    edit: isize,            // its text field (HWND), 0 when no prompt
    brush: isize,           // the field's background brush
    msg: Option<String>,    // a Wi-Fi status shown in the bottom bar
    connecting: Option<(String, String, bool)>, // (SSID, profile, profile made just now): waiting for the result
    ticks: u32,             // network refreshes since start: every 8th also scans
    pick: Option<Pick>,     // an open drop-down list of values
    pan: Option<Pan>,       // a touch press that may scroll instead of click
    arr: Option<ArrDrag>,   // a display of the arrangement picture is being dragged
    layout: Vec<display::Mon>, // the displays as the picture shows them
    armed: Option<String>,  // the row (by label) whose destructive action waits for a second click
    apps: Option<Vec<ext::App>>, // the installed programs, read when the page opens
    own_glass: bool,        // winrust-rt: WinRust's own blur: the window paints the blurred wallpaper behind its content
    pp_glass: bool,         // winrust-rt: Windows' blur or clear glass: the window paints per pixel (solid text)
}

/// A display being dragged in the arrangement picture (desktop pixels).
struct ArrDrag {
    idx: usize,
    grab: (i32, i32), // pointer minus the display's corner
    cur: (i32, i32),  // where the corner is now
    moved: bool,
}

/// A drop-down list under a row: the values to choose from, the current one, and its animation.
struct Pick {
    op: Op,
    row: usize,
    items: Vec<String>,
    cur: Option<usize>,
    hover: Option<usize>,
    top: usize, // first visible item when the list is longer than PICK_MAX
    t0: std::time::Instant,
}

const PICK_ROW: i32 = 36;
const PICK_MAX: usize = 8;

struct Pan {
    pick: bool,
    x: i32,
    y: i32,
    scroll: i32,
    moved: bool,
}

enum Prompt {
    Ssid,
    /// The proxy address (false) or the proxy script address (true).
    Proxy(bool),
    /// An 802.1X network: first the user name, then the password.
    EapUser(wifi::Net),
    EapPass(wifi::Net, String),
    /// The network and whether it is a hidden one (then an empty password means an open network).
    Key(wifi::Net, bool),
    /// The mobile hotspot's network name / password.
    HotName,
    HotPass,
}
thread_local! { static APP: RefCell<App> = RefCell::new(App::default()) }

fn is_on(val: Option<u32>, on_when: u32, default: u32) -> bool {
    val.unwrap_or(default) == on_when
}

fn row_at(y: i32, top: i32, h: i32, n: usize) -> Option<usize> {
    if y < top {
        return None;
    }
    let i = ((y - top) / h) as usize;
    (i < n).then_some(i)
}

fn os_name(product: &str, build: u32) -> String {
    // the registry still says "Windows 10" on Windows 11
    if build >= 22000 { product.replace("Windows 10", "Windows 11") } else { product.to_string() }
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
}

/// Words that select each page, in the order of `pages()`.
const PAGE_KEYS: [&[&str]; 10] = [&["display"], &["sound"], &["power", "battery", "storage"], &["network", "wifi", "ethernet"], &["bluetooth", "airplane"], &["apps"], &["update"], &["personal", "color", "theme"], &["contextmenu", "rightclick"], &["about"]];

/// The page a name or an ms-settings: address points at; the first page when nothing matches.
fn page_for(arg: &str) -> usize {
    let a = arg.to_ascii_lowercase();
    PAGE_KEYS.iter().position(|ks| ks.iter().any(|k| a.contains(k))).unwrap_or(0)
}

fn res_text() -> String {
    display::current().map_or("?".into(), |m| format!("{} x {}", m.w, m.h))
}

fn hz_text() -> String {
    display::current().map_or("?".into(), |m| format!("{} Hz", m.hz))
}

fn monitor_text() -> String {
    match display::monitor_info() {
        Some((n, total, name, _)) if total > 1 => format!("{n}/{total} · {name}"),
        Some((_, _, name, _)) => name,
        None => "?".into(),
    }
}

fn topo_text() -> String {
    if display::connected() < 2 {
        return t!("Один экран", "Single display", ja: "単一ディスプレイ", pt: "Tela única", zh: "单显示器").into();
    }
    display::topology().map_or("?".into(), |t| topo_name(t).into())
}

fn topo_name(t: display::Topo) -> &'static str {
    use display::Topo::*;
    match t {
        Extend => t!("Расширить", "Extend", ja: "拡張", pt: "Estender", zh: "扩展"),
        Duplicate => t!("Повторять", "Duplicate", ja: "複製", pt: "Duplicar", zh: "复制"),
        PcOnly => t!("Только этот ПК", "PC screen only", ja: "PC 画面のみ", pt: "Somente a tela do PC", zh: "仅电脑屏幕"),
        SecondOnly => t!("Только второй экран", "Second screen only", ja: "2 番目の画面のみ", pt: "Somente a segunda tela", zh: "仅第二屏幕"),
    }
}

fn primary_text() -> String {
    match display::monitor_info() {
        Some((_, _, _, true)) => t!("Этот дисплей основной", "This is the main display", ja: "これがメイン ディスプレイです", pt: "Esta é a tela principal", zh: "这是主显示器").into(),
        Some(_) => t!("Сделать основным", "Make main", ja: "メインにする", pt: "Tornar principal", zh: "设为主显示器").into(),
        None => "?".into(),
    }
}

fn scale_text() -> String {
    display::scale().map_or("?".into(), |p| format!("{p}%"))
}

/// The HDR switch: None (drawn disabled) when the display cannot do HDR.
fn hdr_on() -> Option<bool> {
    display::hdr()
}

fn orient_text() -> String {
    display::orientation().and_then(|o| orient_names().get(o as usize).copied()).unwrap_or("?").into()
}

fn orient_names() -> [&'static str; 4] {
    [t!("Альбомная", "Landscape", ja: "横", pt: "Paisagem", zh: "横向"), t!("Книжная", "Portrait", ja: "縦", pt: "Retrato", zh: "纵向"), t!("Альбомная (перевёрнутая)", "Landscape (flipped)", ja: "横 (反転)", pt: "Paisagem (invertida)", zh: "横向（翻转）"), t!("Книжная (перевёрнутая)", "Portrait (flipped)", ja: "縦 (反転)", pt: "Retrato (invertido)", zh: "纵向（翻转）")]
}

/// Rows whose value is picked from a list (the others act on a click). Screen modes need a second screen.
fn listed(op: Op) -> bool {
    matches!(op, Op::Res | Op::Hz | Op::Orient | Op::Scale | Op::Monitor | Op::Plan | Op::Screen | Op::Sleep | Op::OutDev | Op::InDev | Op::Night | Op::UiLang | Op::Glass | Op::BlurLevel | Op::GlassLevel | Op::StartMenu)
        || (matches!(op, Op::Topology) && display::connected() > 1)
}

/// The values a list offers and the index of the current one. None when there is nothing to choose.
fn choices(op: Op) -> Option<(Vec<String>, Option<usize>)> {
    let list = match op {
        Op::UiLang => (LANGS.iter().map(|l| l.name().to_string()).collect(), LANGS.iter().position(|l| *l == lang!())),
        Op::StartMenu => {
            let m = winrust_common::style::START_MENUS;
            (m.iter().map(|x| x.label().to_string()).collect(), m.iter().position(|&x| x == winrust_common::style::start_menu()))
        }
        Op::Glass => {
            let o = winrust_common::glass::options();
            (o.iter().map(|g| g.label().to_string()).collect(), o.iter().position(|&g| g == winrust_common::glass::glass()))
        }
        Op::BlurLevel => {
            let s = winrust_common::glass::STRENGTHS;
            (s.iter().map(|&v| winrust_common::glass::strength_label(v).to_string()).collect(), s.iter().position(|&v| v == winrust_common::glass::strength()))
        }
        Op::GlassLevel => (LEVELS.iter().map(|v| format!("{v} %")).collect(), LEVELS.iter().position(|&v| v == winrust_common::style::bar_opacity())),
        Op::Res => {
            let (modes, c) = (display::modes(), display::current()?);
            let r = display::resolutions(&modes);
            (r.iter().map(|(w, h)| format!("{w} x {h}")).collect(), r.iter().position(|&x| x == (c.w, c.h)))
        }
        Op::Hz => {
            let (modes, c) = (display::modes(), display::current()?);
            let r = display::rates_at(&modes, c);
            (r.iter().map(|h| format!("{h} Hz")).collect(), r.iter().position(|&h| h == c.hz))
        }
        Op::Orient => (orient_names().iter().map(|s| s.to_string()).collect(), display::orientation().map(|o| o as usize)),
        Op::Scale => {
            let (v, i) = display::scales()?;
            (v.iter().map(|p| format!("{p}%")).collect(), Some(i))
        }
        Op::Monitor => (display::monitor_names(), Some(display::selected_index())),
        Op::Topology if display::connected() > 1 => {
            let cur = display::topology();
            (display::Topo::ALL.iter().map(|&t| topo_name(t).to_string()).collect(), display::Topo::ALL.iter().position(|&t| Some(t) == cur))
        }
        Op::OutDev | Op::InDev => {
            let d = audio::devices(matches!(op, Op::InDev));
            (d.iter().map(|d| d.name.clone()).collect(), d.iter().position(|d| d.default))
        }
        Op::Night => (night_labels(), ext::NIGHT_STEPS.iter().position(|&k| k == ext::night_kelvin())),
        Op::Plan => power::plans(),
        Op::Screen => power::timeouts(power::Timeout::Screen),
        Op::Sleep => power::timeouts(power::Timeout::Sleep),
        _ => return None,
    };
    (!list.0.is_empty()).then_some(list)
}

/// Applies entry `i` of `choices(op)`. Display modes are temporary until confirmed (the 15 s countdown in the bottom bar).
unsafe fn choose(hwnd: HWND, op: Op, i: usize) {
    let confirm = || unsafe {
        APP.with_borrow_mut(|a| a.pending = CONFIRM_SECS);
        SetTimer(hwnd, 1, 1000, None);
    };
    let (modes, cur) = (display::modes(), display::current());
    match (op, cur) {
        (Op::Res, Some(c)) => {
            if let Some(&(w, h)) = display::resolutions(&modes).get(i) {
                let m = display::with_res(&modes, c, w, h);
                if m != c && display::apply(m, false) {
                    confirm();
                }
            }
        }
        (Op::Hz, Some(c)) => {
            if let Some(&hz) = display::rates_at(&modes, c).get(i) {
                if hz != c.hz && display::apply(display::Mode { hz, ..c }, false) {
                    confirm();
                }
            }
        }
        (Op::Orient, _) if display::orientation() != Some(i as u32) && display::set_orientation(i as u32, false) => confirm(),
        (Op::Scale, _) => drop(display::set_scale_index(i)),
        (Op::Monitor, _) => display::select_monitor(i),
        // winrust-rt: each of these tells every WinRust window (the style message), this one included
        (Op::Glass, _) => {
            if let Some(&g) = winrust_common::glass::options().get(i) {
                winrust_common::glass::set_glass(g);
            }
        }
        (Op::BlurLevel, _) => {
            if let Some(&s) = winrust_common::glass::STRENGTHS.get(i) {
                winrust_common::glass::set_strength(s);
            }
        }
        (Op::GlassLevel, _) => {
            if let Some(&v) = LEVELS.get(i) {
                winrust_common::style::set_bar_opacity(v);
                unsafe { PostMessageW(HWND_BROADCAST, winrust_common::style::msg(), 0, 0) };
            }
        }
        (Op::StartMenu, _) => {
            if let Some(&m) = winrust_common::style::START_MENUS.get(i) {
                winrust_common::style::set_start_menu(m); // tells the topbar: the next Start opens in it
            }
        }
        (Op::UiLang, _) => {
            if let Some(&l) = LANGS.get(i) {
                if l != lang!() {
                    let written = winrust_common::set_lang(l);
                    // the titles and rows of this window are read again right away; the other programs follow the broadcast
                    let pg = pages(); // read outside APP's borrow: the STA queries can run the window procedure again
                    APP.with_borrow_mut(|a| a.pages = pg);
                    unsafe { refresh_page(hwnd) };
                    note(if written {
                        t!(
                            "Язык изменён во всех программах WinRust.",
                            "Language changed in every WinRust program.",
                            ja: "すべての WinRust プログラムの言語を変更しました。",
                            pt: "Idioma alterado em todos os programas da WinRust.",
                            zh: "所有 WinRust 程序的语言都已切换。"
                        )
                    } else {
                        t!(
                            "Язык переключён только в этом окне: %ProgramData%\\WinRust\\lang.txt защищён от записи. Запустите установщик от имени администратора, чтобы он применился везде.",
                            "Only this window switched: %ProgramData%\\WinRust\\lang.txt could not be written. Run the installer as administrator to apply the language everywhere.",
                            ja: "このウィンドウだけが切り替わりました: %ProgramData%\\WinRust\\lang.txt に書き込めません。すべてに反映するにはインストーラーを管理者として実行してください。",
                            pt: "Somente esta janela mudou: não foi possível gravar %ProgramData%\\WinRust\\lang.txt. Execute o instalador como administrador para aplicar o idioma em todos.",
                            zh: "只有这个窗口切换了：无法写入 %ProgramData%\\WinRust\\lang.txt。请以管理员身份运行安装程序，才能让所有程序都生效。"
                        )
                    }.to_string());
                }
            }
        }
        (Op::Topology, _) => {
            if display::Topo::ALL.get(i).is_some_and(|&t| display::set_topology_to(t)) {
                confirm();
            }
        }
        (Op::OutDev | Op::InDev, _) => {
            if let Some(d) = audio::devices(matches!(op, Op::InDev)).get(i) {
                audio::set_default(&d.id);
            }
        }
        (Op::Night, _) => ext::set_night(ext::NIGHT_STEPS.get(i).copied().unwrap_or(0)),
        (Op::Plan, _) => power::set_plan(i),
        (Op::Screen, _) => power::set_timeout(power::Timeout::Screen, i),
        (Op::Sleep, _) => power::set_timeout(power::Timeout::Sleep, i),
        _ => {}
    }
}

unsafe fn open_pick(hwnd: HWND, op: Op, row: usize) {
    let Some((items, cur)) = choices(op) else { return };
    let top = cur.unwrap_or(0).saturating_sub(PICK_MAX / 2).min(items.len().saturating_sub(PICK_MAX));
    APP.with_borrow_mut(|a| a.pick = Some(Pick { op, row, items, cur, hover: cur, top, t0: std::time::Instant::now() }));
    unsafe { SetTimer(hwnd, 4, 15, None) }; // animation frames
}

/// Where the open list sits (device px), how many items show, and whether it opens downward from its row.
fn pick_geom(a: &App, cw: i32, ch: i32) -> Option<(RECT, usize, bool)> {
    let pk = a.pick.as_ref()?;
    let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
    let (cl, cr) = col(cw, a.dpi);
    let scroll = a.scroll.min(max_scroll(a.pages.get(a.page).map_or(0, |pg| pg.rows.len()), ch * 96 / a.dpi.max(1)));
    let row_top = p(ROWS_TOP + ROW_H * pk.row as i32 - scroll);
    let n = pk.items.len().min(PICK_MAX);
    let (w, h) = (p(280).min(cr - cl), p(12 + PICK_ROW * n as i32));
    let left = cr - w - p(6);
    let down = row_top + p(ROW_H) + h + p(12) <= ch || row_top - h < p(12);
    let top = if down { row_top + p(ROW_H) - p(2) } else { row_top - h + p(2) };
    Some((RECT { left, top, right: left + w, bottom: top + h }, n, down))
}

/// The list item under (x, y), as an index into its items.
fn pick_item(a: &App, cw: i32, ch: i32, x: i32, y: i32) -> Option<usize> {
    let (r, n, _) = pick_geom(a, cw, ch)?;
    let row = a.dpi * PICK_ROW / 96;
    let pad = a.dpi * 6 / 96;
    (x >= r.left && x < r.right && y >= r.top + pad && y < r.top + pad + row * n as i32).then(|| a.pick.as_ref().unwrap().top + ((y - r.top - pad) / row) as usize)
}

fn night_labels() -> Vec<String> {
    ext::NIGHT_STEPS
        .iter()
        .map(|&k| match k {
            0 => t!("Выкл.", "Off", ja: "オフ", pt: "Desligado", zh: "关").to_string(),
            5500 => tf!("Слабый · {} K", "Low · {} K", ja: "弱 · {} K", pt: "Fraco · {} K", zh: "弱 · {} K", k),
            4800 => tf!("Средний · {} K", "Medium · {} K", ja: "中 · {} K", pt: "Médio · {} K", zh: "中 · {} K", k),
            4200 => tf!("Сильный · {} K", "Strong · {} K", ja: "強 · {} K", pt: "Forte · {} K", zh: "强 · {} K", k),
            _ => tf!("Максимальный · {} K", "Maximum · {} K", ja: "最大 · {} K", pt: "Máximo · {} K", zh: "最高 · {} K", k),
        })
        .collect()
}

fn out_dev_text() -> String {
    audio::default_name(false)
}

fn in_dev_text() -> String {
    audio::default_name(true)
}

fn bt_on() -> Option<bool> {
    bt::state().bt
}

fn air_on() -> Option<bool> {
    bt::state().air
}

fn hot_on() -> Option<bool> {
    hotspot::state().on
}

fn hot_name() -> String {
    hotspot::state().ssid
}

fn hot_pass() -> String {
    hotspot::state().pass
}

fn screen_text() -> String {
    power::timeout_text(power::Timeout::Screen)
}

fn sleep_text() -> String {
    power::timeout_text(power::Timeout::Sleep)
}

const NET_PAGE: usize = 3;
const BT_PAGE: usize = 4;
const APPS_PAGE: usize = 5;
const WU_PAGE: usize = 6;
const MENU_PAGE: usize = 8;

thread_local! { static EXPANDED: RefCell<Option<String>> = const { RefCell::new(None) } } // the adapter whose details show
thread_local! { static RADIO: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) } }

/// The Wi-Fi switch: None (drawn disabled) without an adapter or with the hardware switch off.
fn radio_on() -> Option<bool> {
    RADIO.get().filter(|r| r.1).map(|r| r.0)
}

fn sound_muted() -> Option<bool> {
    audio::muted(false)
}

fn mic_muted() -> Option<bool> {
    audio::muted(true)
}

/// Lit bars (1..=4) for a WLAN signal quality (0..=100).
fn bars(q: u32) -> u32 {
    match q {
        0..=19 => 1,
        20..=44 => 2,
        45..=69 => 3,
        _ => 4,
    }
}

fn wifi_note(n: &wifi::Net) -> String {
    use wifi::Sec::*;
    match (n.connected, &n.profile, n.sec) {
        (true, ..) => t!("Подключено  ·  правый клик: отключить, забыть", "Connected  ·  right click: disconnect, forget", ja: "接続済み  ·  右クリック: 切断、削除", pt: "Conectado  ·  botão direito: desconectar, esquecer", zh: "已连接  ·  右键：断开、忘记").into(),
        (_, Some(_), _) => t!("Сохранена", "Saved", ja: "保存済み", pt: "Salva", zh: "已保存").into(),
        (_, _, None) if n.eap.is_some() => t!("Корпоративная (802.1X)  ·  имя и пароль", "Enterprise (802.1X)  ·  user name and password", ja: "エンタープライズ (802.1X)  ·  ユーザー名とパスワード", pt: "Empresarial (802.1X)  ·  nome de usuário e senha", zh: "企业级 (802.1X)  ·  用户名和密码").into(),
        (_, _, None) => t!("Корпоративная, сертификатом: не поддерживается", "Enterprise with certificates: not supported", ja: "証明書を使うエンタープライズ: 非対応", pt: "Empresarial com certificados: sem suporte", zh: "证书认证的企业级网络：不支持").into(),
        (_, _, Some(Open | Owe)) => t!("Открытая сеть", "Open network", ja: "オープン ネットワーク", pt: "Rede aberta", zh: "开放网络").into(),
        (_, _, Some(s)) => {
            let kind = match s {
                Wep { .. } => "WEP",
                Wpa { .. } => "WPA",
                Wpa3 => "WPA3",
                _ => "WPA2",
            };
            tf!("Защищена  ·  {}", "Secured  ·  {}", ja: "セキュリティ保護あり  ·  {}", pt: "Protegida  ·  {}", zh: "已加密  ·  {}", kind)
        }
    }
}

/// Adapters with their addresses, Wi-Fi on/off, the visible networks, then the system pages for VPN and proxy.
fn network_rows() -> Vec<Row> {
    let mut rows = vec![];
    let adapters = net::adapters();
    if !adapters.is_empty() {
        rows.push(Row::Header(t!("Подключения", "Connections", ja: "接続", pt: "Conexões", zh: "连接").into()));
    }
    for a in adapters {
        let open = EXPANDED.with_borrow(|e| e.as_deref() == Some(a.name.as_str()));
        let details = if open { a.details() } else { vec![] };
        rows.push(Row::Adapter(a, open));
        rows.extend(details.into_iter().map(|(l, v)| Row::Info(l, v)));
    }
    let radio = wifi::radio();
    RADIO.set(radio);
    if let Some((_, hw)) = radio {
        rows.push(Row::Header("Wi-Fi".into()));
        let label = if hw { "Wi-Fi".into() } else { t!("Wi-Fi выключен кнопкой на устройстве", "Wi-Fi is off by the hardware switch", ja: "Wi-Fi がハードウェア スイッチでオフになっています", pt: "O Wi-Fi está desligado pela chave de hardware", zh: "Wi-Fi 已被硬件开关关闭").into() };
        rows.push(Row::Switch(label, radio_on, Op::Radio));
        for n in wifi::list().into_iter().take(12) {
            let note = wifi_note(&n);
            rows.push(Row::Wifi(n, note));
        }
        if wifi::DENIED.load(std::sync::atomic::Ordering::Relaxed) {
            rows.push(Row::Info(t!("Список сетей скрыт Windows", "Windows hides the networks", ja: "Windows がネットワークを非表示にしています", pt: "O Windows oculta as redes", zh: "Windows 隐藏了网络列表").into(), t!("включите геолокацию для приложений", "turn on location for desktop apps", ja: "アプリの位置情報を有効にしてください", pt: "ative a localização para aplicativos", zh: "请为桌面应用开启定位").into()));
        }
        if radio.is_some_and(|r| r.0 && r.1) {
            rows.push(Row::Cycle(t!("Другая сеть…", "Other network…", ja: "その他のネットワーク…", pt: "Outra rede…", zh: "其他网络…").into(), String::new, Op::Hidden));
        }
    }
    rows.push(Row::Header(t!("Мобильная точка доступа", "Mobile hotspot", ja: "モバイル ホットスポット", pt: "Hotspot móvel", zh: "移动热点").into()));
    let hs = hotspot::state();
    let label = if hs.on.is_some() { t!("Раздавать интернет по Wi-Fi", "Share the internet over Wi-Fi", ja: "Wi-Fi でインターネットを共有", pt: "Compartilhar a internet por Wi-Fi", zh: "通过 Wi-Fi 共享网络") } else { t!("Точка доступа: нет подключения к интернету для раздачи", "Hotspot: no internet connection to share", ja: "ホットスポット: 共有できるインターネット接続がありません", pt: "Hotspot: sem conexão com a internet para compartilhar", zh: "移动热点：没有可共享的互联网连接") };
    rows.push(Row::Switch(label.into(), hot_on, Op::Hot));
    if hs.on.is_some() {
        rows.push(Row::Cycle(t!("Имя сети", "Network name", ja: "ネットワーク名", pt: "Nome da rede", zh: "网络名称").into(), hot_name, Op::HotName));
        rows.push(Row::Cycle(t!("Пароль сети", "Network password", ja: "ネットワーク パスワード", pt: "Senha da rede", zh: "网络密码").into(), hot_pass, Op::HotPass));
    }
    if !hs.note.is_empty() {
        rows.push(Row::Info(t!("Последняя ошибка", "Last error", ja: "最後のエラー", pt: "Último erro", zh: "上次错误").into(), hs.note));
    }
    rows.push(Row::Header("VPN".into()));
    let vpns = ext::vpns();
    if vpns.is_empty() {
        rows.push(Row::Info(t!("VPN-подключения", "VPN connections", ja: "VPN 接続", pt: "Conexões VPN", zh: "VPN 连接").into(), t!("не настроены", "none set up", ja: "未設定", pt: "nenhuma configurada", zh: "尚未设置").into()));
    }
    for v in vpns {
        let state = if v.on { t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接") } else { t!("Отключено", "Disconnected", ja: "切断", pt: "Desconectado", zh: "已断开") };
        rows.push(Row::Item(v.name.clone(), state.into(), Cmd::Vpn(v)));
    }
    rows.push(Row::Header(t!("Прокси-сервер", "Proxy", ja: "プロキシ", pt: "Proxy", zh: "代理").into()));
    rows.push(toggle_row(t!("Использовать прокси-сервер", "Use a proxy server", ja: "プロキシ サーバーを使う", pt: "Usar um servidor proxy", zh: "使用代理服务器"), ext::INET, "ProxyEnable", 1, 0));
    rows.push(Row::Cycle(t!("Адрес прокси-сервера", "Proxy address", ja: "プロキシ アドレス", pt: "Endereço do proxy", zh: "代理地址").into(), ext::proxy_text, Op::Proxy));
    rows.push(Row::Cycle(t!("Скрипт настройки (PAC)", "Setup script (PAC)", ja: "セットアップ スクリプト (PAC)", pt: "Script de configuração (PAC)", zh: "设置脚本 (PAC)").into(), ext::pac_text, Op::Pac));
    rows
}

fn toggle_row(label: &str, key: &'static str, name: &'static str, on_when: u32, default: u32) -> Row {
    Row::Toggle { label: label.into(), key, name, on_when, default }
}

fn display_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let mut rows = vec![head(t!("Дисплеи", "Displays", ja: "ディスプレイ", pt: "Telas", zh: "显示器"))];
    if display::layout().len() > 1 {
        rows.extend((0..4).map(Row::Arrange));
    }
    rows.extend([
        Row::Cycle(t!("Дисплей", "Display", ja: "ディスプレイ", pt: "Tela", zh: "显示器").into(), monitor_text, Op::Monitor),
        Row::Cycle(t!("Несколько экранов", "Multiple displays", ja: "複数のディスプレイ", pt: "Várias telas", zh: "多显示器").into(), topo_text, Op::Topology),
        Row::Cycle(t!("Основной дисплей", "Main display", ja: "メイン ディスプレイ", pt: "Tela principal", zh: "主显示器").into(), primary_text, Op::Primary),
        head(t!("Выбранный дисплей", "Selected display", ja: "選択したディスプレイ", pt: "Tela selecionada", zh: "所选显示器")),
        Row::Cycle(t!("Разрешение", "Resolution", ja: "解像度", pt: "Resolução", zh: "分辨率").into(), res_text, Op::Res),
        Row::Cycle(t!("Частота обновления", "Refresh rate", ja: "リフレッシュ レート", pt: "Taxa de atualização", zh: "刷新率").into(), hz_text, Op::Hz),
        Row::Cycle(t!("Масштаб", "Scale", ja: "拡大縮小", pt: "Escala", zh: "缩放").into(), scale_text, Op::Scale),
        Row::Cycle(t!("Ориентация", "Orientation", ja: "向き", pt: "Orientação", zh: "方向").into(), orient_text, Op::Orient),
        Row::Switch(t!("HDR", "HDR", ja: "HDR", pt: "HDR", zh: "HDR").into(), hdr_on, Op::Hdr),
        head(t!("Цвет", "Colour", ja: "色", pt: "Cor", zh: "颜色")),
        Row::Cycle(t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式").into(), ext::night_text, Op::Night),
    ]);
    rows
}

fn sound_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let mut rows = vec![
        head(t!("Вывод", "Output", ja: "出力", pt: "Saída", zh: "输出")),
        Row::Cycle(t!("Устройство вывода", "Output device", ja: "出力デバイス", pt: "Dispositivo de saída", zh: "输出设备").into(), out_dev_text, Op::OutDev),
        Row::Slider(t!("Громкость", "Volume", ja: "音量", pt: "Volume", zh: "音量").into(), audio::Src::Out),
        Row::Switch(t!("Без звука", "Mute", ja: "ミュート", pt: "Silenciar", zh: "静音").into(), sound_muted, Op::Mute),
        head(t!("Ввод", "Input", ja: "入力", pt: "Entrada", zh: "输入")),
        Row::Cycle(t!("Устройство ввода", "Input device", ja: "入力デバイス", pt: "Dispositivo de entrada", zh: "输入设备").into(), in_dev_text, Op::InDev),
        Row::Slider(t!("Микрофон", "Microphone", ja: "マイク", pt: "Microfone", zh: "麦克风").into(), audio::Src::Mic),
        Row::Switch(t!("Микрофон выключен", "Microphone muted", ja: "マイクをミュート中", pt: "Microfone silenciado", zh: "麦克风已静音").into(), mic_muted, Op::MicMute),
        head(t!("Громкость приложений", "Volume per app", ja: "アプリごとの音量", pt: "Volume por app", zh: "应用音量")),
    ];
    let apps = audio::apps();
    if apps.is_empty() {
        rows.push(Row::Info(t!("Приложения со звуком", "Apps with sound", ja: "音を出しているアプリ", pt: "Apps com som", zh: "正在发声的应用").into(), t!("сейчас нет", "none right now", ja: "現在なし", pt: "nenhum no momento", zh: "当前没有").into()));
    }
    rows.extend(apps.into_iter().map(|(pid, name)| Row::Slider(name, audio::Src::App(pid))));
    rows
}

fn power_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let bin = ext::bin_bytes();
    [
        vec![
            head(t!("Питание", "Power", ja: "電源", pt: "Energia", zh: "电源")),
            Row::Cycle(t!("Батарея", "Battery", ja: "バッテリー", pt: "Bateria", zh: "电池").into(), power::battery_text, Op::Nop),
            Row::Cycle(t!("Схема питания", "Power plan", ja: "電源プラン", pt: "Plano de energia", zh: "电源计划").into(), power::plan_text, Op::Plan),
            Row::Cycle(t!("Отключать экран через", "Turn screen off after", ja: "ディスプレイの電源を切るまでの時間", pt: "Desligar a tela após", zh: "在此时间后关闭屏幕").into(), screen_text, Op::Screen),
            Row::Cycle(t!("Переходить в сон через", "Sleep after", ja: "スリープするまでの時間", pt: "Suspender após", zh: "在此时间后进入睡眠").into(), sleep_text, Op::Sleep),
            head(t!("Хранилище", "Storage", ja: "ストレージ", pt: "Armazenamento", zh: "存储")),
            toggle_row(t!("Контроль памяти (автоочистка)", "Storage Sense (auto cleanup)", ja: "ストレージ センサー (自動クリーンアップ)", pt: "Sensor de Armazenamento (limpeza automática)", zh: "存储感知（自动清理）"), STORAGE_SENSE, "01", 1, 0),
        ],
        power::drives().into_iter().map(|(l, free, total)| Row::Info(tf!("Диск {}:", "Drive {}:", ja: "ドライブ {}:", pt: "Unidade {}:", zh: "驱动器 {}:", l), tf!("{} свободно из {}", "{} free of {}", ja: "{} 空き / {}", pt: "{} livres de {}", zh: "{} 可用，共 {}", power::size(free), power::size(total)))).collect(),
        vec![
            head(t!("Очистка диска", "Disk cleanup", ja: "ディスク クリーンアップ", pt: "Limpeza de disco", zh: "磁盘清理")),
            Row::Item(t!("Временные файлы (старше суток)", "Temporary files (older than a day)", ja: "一時ファイル (1 日以上前)", pt: "Arquivos temporários (com mais de um dia)", zh: "临时文件（超过一天）").into(), ext::temp_text(), Cmd::CleanTemp),
            Row::Item(t!("Корзина", "Recycle Bin", ja: "ごみ箱", pt: "Lixeira", zh: "回收站").into(), if bin == 0 { t!("пуста", "empty", ja: "空", pt: "vazia", zh: "空").into() } else { power::size(bin) }, Cmd::EmptyBin),
        ],
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn bt_rows() -> Vec<Row> {
    let s = bt::state();
    let head = |x: &str| Row::Header(x.into());
    let label = if s.bt.is_some() { "Bluetooth".into() } else { t!("Bluetooth: адаптера нет", "Bluetooth: no adapter", ja: "Bluetooth: アダプターなし", pt: "Bluetooth: sem adaptador", zh: "蓝牙：没有适配器").into() };
    let mut rows = vec![head("Bluetooth"), Row::Switch(label, bt_on, Op::Bt), Row::Switch(t!("Режим «в самолёте»", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式").into(), air_on, Op::Air)];
    if s.bt == Some(true) {
        rows.push(head(t!("Сопряжённые устройства", "Paired devices", ja: "ペアリング済みデバイス", pt: "Dispositivos pareados", zh: "已配对设备")));
        if s.paired.is_empty() {
            rows.push(Row::Info(t!("Устройства", "Devices", ja: "デバイス", pt: "Dispositivos", zh: "设备").into(), t!("нет", "none", ja: "なし", pt: "nenhum", zh: "无").into()));
        }
        for d in &s.paired {
            let st = if d.connected { t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接") } else { t!("Сопряжено", "Paired", ja: "ペアリング済み", pt: "Pareado", zh: "已配对") };
            rows.push(Row::Item(d.name.clone(), st.into(), Cmd::BtUnpair(d.id.clone())));
        }
        rows.push(head(t!("Устройства поблизости", "Nearby devices", ja: "近くのデバイス", pt: "Dispositivos próximos", zh: "附近的设备")));
        rows.push(Row::Item(t!("Найти устройства", "Find devices", ja: "デバイスを検索", pt: "Procurar dispositivos", zh: "查找设备").into(), if s.scanning { t!("поиск…", "searching…", ja: "検索中…", pt: "procurando…", zh: "正在搜索…").into() } else { String::new() }, Cmd::BtScan));
        for d in s.nearby.iter().filter(|d| !s.paired.iter().any(|p| p.id == d.id)) {
            rows.push(Row::Item(d.name.clone(), t!("Сопрячь", "Pair", ja: "ペアリング", pt: "Parear", zh: "配对").into(), Cmd::BtPair(d.id.clone())));
        }
        // Explorer's tray icon for this is gone without Explorer (#341)
        rows.push(head(t!("Передача файлов", "File transfer", ja: "ファイル転送", pt: "Transferência de arquivos", zh: "文件传输")));
        rows.push(Row::Item(t!("Отправить файлы", "Send files", ja: "ファイルを送信", pt: "Enviar arquivos", zh: "发送文件").into(), String::new(), Cmd::BtFiles("-send")));
        rows.push(Row::Item(t!("Получить файлы", "Receive files", ja: "ファイルを受信", pt: "Receber arquivos", zh: "接收文件").into(), String::new(), Cmd::BtFiles("-receive")));
    }
    rows
}

static BY_DATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Version, size and install date, whatever of them the program registered (#357).
fn app_info(a: &ext::App) -> String {
    let size = if a.kb == 0 { String::new() } else { format!("{:.1} MB", a.kb as f64 / 1024.0) };
    let d = &a.date;
    let date = if d.len() == 8 && d.bytes().all(|c| c.is_ascii_digit()) { format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]) } else { String::new() };
    [a.version.clone(), size, date].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn apps_rows(list: &[ext::App]) -> Vec<Row> {
    let mut rows = vec![Row::Header(tf!("Установленные программы: {}", "Installed programs: {}", ja: "インストール済みのプログラム: {}", pt: "Programas instalados: {}", zh: "已安装程序：{}", list.len()))];
    let by_date = BY_DATE.load(std::sync::atomic::Ordering::Relaxed);
    let order = if by_date { t!("по дате установки", "install date", ja: "インストール日", pt: "data de instalação", zh: "安装日期") } else { t!("по имени", "name", ja: "名前", pt: "nome", zh: "名称") };
    rows.push(Row::Item(t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式").into(), order.into(), Cmd::AppsSort));
    let mut list: Vec<&ext::App> = list.iter().collect();
    if by_date {
        list.sort_by(|a, b| b.date.cmp(&a.date)); // newest first, undated last
    }
    rows.extend(list.into_iter().take(400).map(|a| Row::Item(a.name.clone(), app_info(a), Cmd::Uninstall(a.uninstall.clone()))));
    rows
}

fn wu_rows() -> Vec<Row> {
    let s = wu::state();
    let status = match (&s.busy, &s.found) {
        (Some(b), _) => b.clone(),
        (_, None) => t!("Ещё не проверялось", "Not checked yet", ja: "まだ確認していません", pt: "Ainda não verificado", zh: "尚未检查").into(),
        (_, Some(f)) if f.is_empty() => t!("Всё установлено", "Up to date", ja: "最新の状態です", pt: "Atualizado", zh: "已是最新").into(),
        (_, Some(f)) => tf!("Доступно обновлений: {}", "Updates available: {}", ja: "利用可能な更新プログラム: {}", pt: "Atualizações disponíveis: {}", zh: "可用更新：{}", f.len()),
    };
    let mut rows = vec![Row::Header(t!("Центр обновления Windows", "Windows Update", ja: "Windows Update", pt: "Windows Update", zh: "Windows 更新").into()), Row::Info(t!("Состояние", "Status", ja: "状態", pt: "Status", zh: "状态").into(), status)];
    if !s.note.is_empty() {
        rows.push(Row::Info(t!("Результат", "Result", ja: "結果", pt: "Resultado", zh: "结果").into(), s.note.clone()));
    }
    for title in s.found.iter().flatten().take(30) {
        rows.push(Row::Info(t!("Обновление", "Update", ja: "更新", pt: "Atualizar", zh: "更新").into(), title.clone()));
    }
    if s.busy.is_none() {
        rows.push(Row::Item(t!("Проверить наличие обновлений", "Check for updates", ja: "更新プログラムのチェック", pt: "Verificar atualizações", zh: "检查更新").into(), String::new(), Cmd::Check));
        if s.found.as_ref().is_some_and(|f| !f.is_empty()) {
            rows.push(Row::Item(t!("Скачать и установить", "Download and install", ja: "ダウンロードしてインストール", pt: "Baixar e instalar", zh: "下载并安装").into(), t!("нужны права администратора", "needs administrator rights", ja: "管理者権限が必要です", pt: "requer direitos de administrador", zh: "需要管理员权限").into(), Cmd::Install));
        }
    }
    rows
}

fn menu_rows() -> Vec<Row> {
    let list = menu::entries();
    let mut rows = vec![
        Row::Header(t!("Пункты программ в меню правой кнопки", "What programs add to the right-click menu", ja: "プログラムが右クリック メニューに追加する項目", pt: "O que os programas adicionam ao menu do botão direito", zh: "程序添加到右键菜单的项目").into()),
        Row::Info(t!("Когда подействует", "Takes effect", ja: "反映されるタイミング", pt: "Quando vale", zh: "生效时间").into(), t!("после перезапуска проводника или входа", "after the file manager restarts or you sign in again", ja: "ファイル マネージャーの再起動か再サインイン後", pt: "após reiniciar o gerenciador de arquivos ou entrar de novo", zh: "重启文件管理器或重新登录后").into()),
    ];
    rows.extend(list.into_iter().map(Row::Menu));
    rows
}

/// The rows of the pages that change by themselves; the others are built once.
fn dynamic(page: usize, apps: &mut Option<Vec<ext::App>>) -> Option<Vec<Row>> {
    match page {
        0 => Some(display_rows()),
        1 => Some(sound_rows()),
        2 => Some(power_rows()),
        NET_PAGE => Some(network_rows()),
        BT_PAGE => Some(bt_rows()),
        APPS_PAGE => Some(apps_rows(apps.get_or_insert_with(ext::programs))),
        WU_PAGE => Some(wu_rows()),
        MENU_PAGE => Some(menu_rows()),
        _ => None,
    }
}

fn pages() -> Vec<Page> {
    let reg = |n| sys::string(HKEY_LOCAL_MACHINE, NT, n).unwrap_or_default();
    let build: u32 = reg("CurrentBuild").parse().unwrap_or(0);
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let ram = if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 { gb(mem.ullTotalPhys) } else { "?".into() };
    let head = |s: &str| Row::Header(s.into());
    vec![
        Page { title: t!("Экран", "Display", ja: "ディスプレイ", pt: "Tela", zh: "显示器").into(), rows: display_rows() },
        Page { title: t!("Звук", "Sound", ja: "サウンド", pt: "Som", zh: "声音").into(), rows: sound_rows() },
        Page { title: t!("Питание и диски", "Power & storage", ja: "電源とストレージ", pt: "Energia e armazenamento", zh: "电源和存储").into(), rows: power_rows() },
        Page { title: t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络").into(), rows: network_rows() },
        Page { title: "Bluetooth".into(), rows: bt_rows() },
        Page { title: t!("Приложения", "Apps", ja: "アプリ", pt: "Apps", zh: "应用").into(), rows: vec![] }, // read when the page opens
        Page { title: t!("Центр обновления", "Windows Update", ja: "Windows Update", pt: "Windows Update", zh: "Windows 更新").into(), rows: wu_rows() },
        Page {
            title: t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化").into(),
            rows: vec![
                Row::Cycle(t!("Язык интерфейса", "Interface language", ja: "表示言語", pt: "Idioma da interface", zh: "界面语言").into(), lang_text, Op::UiLang),
                Row::Cycle(t!("Меню «Пуск»", "Start menu", ja: "スタート メニュー", pt: "Menu Iniciar", zh: "开始菜单").into(), start_menu_text, Op::StartMenu), // winrust-rt
                Row::Switch(t!("Стеклянные плитки «Пуска» (Windows 10 и 8.1)", "Glass Start tiles (Windows 10 and 8.1)", ja: "ガラスのスタート タイル (Windows 10 と 8.1)", pt: "Blocos de vidro no Iniciar (Windows 10 e 8.1)", zh: "玻璃“开始”磁贴（Windows 10 和 8.1）").into(), start_tile_glass_on, Op::StartTileGlass), // winrust-rt
                Row::Switch(t!("Скруглённые плитки «Пуска»", "Rounded Start tiles", ja: "角の丸いスタート タイル", pt: "Blocos arredondados no Iniciar", zh: "圆角“开始”磁贴").into(), start_tile_round_on, Op::StartTileRound), // winrust-rt
                Row::Switch(t!("Названия на плитках «Пуска»", "Show app names on Start tiles", ja: "スタート タイルにアプリ名を表示", pt: "Mostrar nomes nos mosaicos do Iniciar", zh: "在“开始”磁贴上显示应用名称").into(), tile_names_on, Op::TileNames), // winrust-rt
                Row::Switch(t!("Рабочий стол за плитками Windows 8.1", "Desktop behind Windows 8.1 tiles", ja: "Windows 8.1 タイルの背後にデスクトップ", pt: "Área de trabalho atrás dos blocos do Windows 8.1", zh: "Windows 8.1 磁贴后方显示桌面").into(), start81_see_through_on, Op::Start81SeeThrough), // winrust-rt
                Row::Switch(t!("Анимация запуска плитки Windows 8.1", "Windows 8.1 tile launch animation", ja: "Windows 8.1 タイルの起動アニメーション", pt: "Animação de abertura do bloco do Windows 8.1", zh: "Windows 8.1 磁贴启动动画").into(), start_launch_animation_on, Op::StartLaunchAnimation),
                Row::Switch(t!("Открывать приложения из «Пуска» развёрнутыми", "Launch Start apps maximized", ja: "スタートから起動したアプリを最大化", pt: "Abrir aplicativos do Iniciar maximizados", zh: "最大化启动“开始”菜单中的应用").into(), start_launch_maximized_on, Op::StartLaunchMaximized),
                Row::Switch(t!("Чудо-кнопки (как в Windows 8.1)", "Charms (like Windows 8.1)", ja: "チャーム (Windows 8.1 風)", pt: "Botões (como no Windows 8.1)", zh: "超级按钮（如同 Windows 8.1）").into(), charms_on, Op::Charms), // winrust-rt
                Row::Switch(t!("Открывать чудо-кнопки жестом от края экрана", "Swipe in from the screen edges", ja: "画面の端からスワイプ", pt: "Deslizar a partir das bordas da tela", zh: "从屏幕边缘轻扫").into(), charms_edges_on, Op::CharmsEdges), // winrust-rt
                Row::Switch(t!("Открывать чудо-кнопки мышью в углах экрана", "Mouse in the screen corners", ja: "画面の隅にマウスを移動", pt: "Mouse nos cantos da tela", zh: "将鼠标移到屏幕角落").into(), charms_corners_on, Op::CharmsCorners), // winrust-rt
                Row::Switch(t!("Быстрый свайп слева — предыдущее приложение", "Fast left swipe switches to previous app", ja: "左の高速スワイプで前のアプリへ", pt: "Deslize rápido da esquerda: app anterior", zh: "左侧快速轻扫切换到上一个应用").into(), fast_edge_prev_on, Op::FastEdgePrev), // winrust-rt
                Row::Switch(t!("Уменьшить анимацию", "Reduced motion", ja: "アニメーションを減らす", pt: "Movimento reduzido", zh: "减少动画").into(), reduce_motion_on, Op::ReduceMotion),
                Row::Switch(t!("Перетаскивать плитки быстрых настроек", "Reorder quick-settings tiles by dragging", ja: "クイック設定のタイルをドラッグで並べ替える", pt: "Reordenar blocos das configurações rápidas", zh: "拖动重新排列快速设置磁贴").into(), quick_reorder_on, Op::QuickReorder),
                Row::Switch(t!("Подтверждать код Bluetooth", "Confirm Bluetooth pairing codes", ja: "Bluetooth のコードを確認", pt: "Confirmar códigos Bluetooth", zh: "确认 Bluetooth 配对代码").into(), confirm_bluetooth_pin_on, Op::ConfirmBluetoothPin),
                Row::Switch(t!("Кнопка закреплённого приложения открывает его из трея", "Pinned buttons restore apps hidden in the tray", ja: "ピン留めボタンでトレイのアプリを復元", pt: "Botões fixados restauram apps na bandeja", zh: "固定按钮恢复隐藏在托盘中的应用").into(), tray_restore_on, Op::TrayRestore),
                Row::Switch(t!("Кнопка «Назад» на панели задач (сенсорный режим)", "Taskbar Back button (touch-only mode)", ja: "タスク バーの戻るボタン (タッチ専用モード)", pt: "Botão Voltar na barra de tarefas (modo somente toque)", zh: "任务栏“后退”按钮（纯触摸模式）").into(), touch_back_on, Op::TouchBack),
                Row::Switch(t!("Сенсорная клавиатура во всех текстовых полях (даже с подключённой клавиатурой)", "Touch keyboard in all text fields (even with a keyboard attached)", ja: "すべてのテキスト フィールドでタッチ キーボードを表示 (キーボード接続時も)", pt: "Teclado virtual em todos os campos de texto (mesmo com teclado conectado)", zh: "在所有文本字段中显示触摸键盘（即使连接了键盘）").into(), touch_all_fields_on, Op::TouchAllFields),
                Row::Switch(t!("Рабочий стол Windows и быстрый запуск Store (после входа)", "Windows desktop and faster Store apps (next sign-in)", ja: "Windows デスクトップと Store の高速起動 (次回サインイン)", pt: "Área de trabalho do Windows e apps Store mais rápidos (próxima entrada)", zh: "Windows 桌面和更快的应用商店启动（下次登录）").into(), native_desktop_on, Op::NativeDesktop),
                Row::Header(t!("Кнопки панели и переключатели WinRust", "Taskbar buttons & WinRust switches", ja: "タスクバーのボタンと WinRust スイッチ", pt: "Botões da barra e switches WinRust", zh: "任务栏按钮与 WinRust 开关").into()),
                Row::Switch(t!("Колокольчик на панели (вкл.)", "Notification bell on the bar (default on)", ja: "Notification bell on the bar (default on)", pt: "Notification bell on the bar (default on)", zh: "Notification bell on the bar (default on)").into(), bar_bell_on, Op::BarBell),
                Row::Switch(t!("Быстрый доступ: панель Параметры", "Quick access opens Charm Settings pane", ja: "Quick access opens Charm Settings pane", pt: "Quick access opens Charm Settings pane", zh: "Quick access opens Charm Settings pane").into(), quick_charm_pane_on, Op::QuickCharmPane),
                Row::Switch(t!("Поиск открывает Charm поиска", "Search button opens Search charm", ja: "Search button opens Search charm", pt: "Search button opens Search charm", zh: "Search button opens Search charm").into(), search_charm_btn_on, Op::SearchCharmBtn),
                Row::Switch(t!("Кнопка Task View — Windows", "Task View button uses Windows (off: WinRust)", ja: "Task View button uses Windows (off: WinRust)", pt: "Task View button uses Windows (off: WinRust)", zh: "Task View button uses Windows (off: WinRust)").into(), stock_taskview_btn_on, Op::StockTaskViewBtn),
                Row::Switch(t!("Alt+Tab — Windows (выкл.: WinRust)", "Alt+Tab uses Windows switcher (off: WinRust)", ja: "Alt+Tab uses Windows switcher (off: WinRust)", pt: "Alt+Tab uses Windows switcher (off: WinRust)", zh: "Alt+Tab uses Windows switcher (off: WinRust)").into(), stock_alttab_btn_on, Op::StockAltTabBtn),
                Row::Switch(t!("Тёплая оболочка Kit 77 (след. вход)", "Kit 77 warm Explorer shell (next sign-in)", ja: "Kit 77 warm Explorer shell (next sign-in)", pt: "Kit 77 warm Explorer shell (next sign-in)", zh: "Kit 77 warm Explorer shell (next sign-in)").into(), warm_shell_on, Op::WarmShell),
                Row::Switch(t!("Пуск 8.1 как рабочий стол", "Use 8.1 Start as the desktop", ja: "Use 8.1 Start as the desktop", pt: "Use 8.1 Start as the desktop", zh: "Use 8.1 Start as the desktop").into(), start_desktop_on, Op::StartDesktop),
                head(t!("Фон рабочего стола", "Desktop background", ja: "デスクトップの背景", pt: "Plano de fundo", zh: "桌面背景")),
                Row::Item(t!("Выбрать картинку…", "Choose a picture…", ja: "画像を選択…", pt: "Escolher imagem…", zh: "选择图片…").into(), sys::wallpaper_name(), Cmd::Wallpaper),
                head(t!("Оформление", "Appearance", ja: "外観", pt: "Aparência", zh: "外观")),
                toggle_row(t!("Тёмная тема для приложений", "Dark theme for apps", ja: "アプリのダーク テーマ", pt: "Tema escuro para apps", zh: "应用深色主题"), PERSONALIZE, "AppsUseLightTheme", 0, 1),
                toggle_row(t!("Тёмная тема для системы", "Dark theme for the system", ja: "システムのダーク テーマ", pt: "Tema escuro para o sistema", zh: "系统深色主题"), PERSONALIZE, "SystemUsesLightTheme", 0, 1),
                toggle_row(t!("Эффекты прозрачности", "Transparency effects", ja: "透明効果", pt: "Efeitos de transparência", zh: "透明效果"), PERSONALIZE, "EnableTransparency", 1, 1),
                toggle_row(t!("Акцентный цвет на заголовках окон", "Accent color on title bars", ja: "タイトル バーにアクセント カラーを表示", pt: "Cor de destaque nas barras de título", zh: "标题栏上的强调色"), r"Software\Microsoft\Windows\DWM", "ColorPrevalence", 1, 0),
                // winrust-rt: the glass of the bar, its panels and menus and the WinRust windows (common glass.rs)
                head(t!("Стекло и размытие", "Glass and blur", ja: "ガラスとぼかし", pt: "Vidro e desfoque", zh: "玻璃与模糊")),
                Row::Cycle(t!("Стекло", "Glass", ja: "ガラス", pt: "Vidro", zh: "玻璃效果").into(), glass_text, Op::Glass),
                Row::Cycle(t!("Сила размытия WinRust", "WinRust blur strength", ja: "WinRust のぼかしの強さ", pt: "Força do desfoque WinRust", zh: "WinRust 模糊强度").into(), strength_text, Op::BlurLevel),
                Row::Cycle(t!("Плотность цвета стекла", "Glass tint", ja: "ガラスの色の濃さ", pt: "Cor do vidro", zh: "玻璃颜色浓度").into(), level_text, Op::GlassLevel),
                Row::Switch(t!("Стекло цвета акцента", "Glass in the accent color", ja: "ガラスをアクセント カラーに", pt: "Vidro na cor de destaque", zh: "玻璃使用强调色").into(), glass_accent_on, Op::GlassAccent),
                // one switch per part (Hamed: "people disable blurs for explorer and settings and other parts or apps
                // separately"); this replaces the single "glass in app windows too" switch
                head(t!("Где показывать стекло", "Where the glass shows", ja: "ガラスを使う場所", pt: "Onde o vidro aparece", zh: "在哪里显示玻璃效果")),
                part_row(0, glass_on_taskbar),
                part_row(1, glass_on_panels),
                part_row(2, glass_on_menus),
                part_row(3, glass_on_explorer),
                part_row(4, glass_on_settings),
                part_row(5, glass_on_taskmgr),
                part_row(6, glass_on_photos),
                part_row(7, glass_on_diskusage),
                part_row(8, glass_on_search),
            ],
        },
        Page { title: t!("Меню правой кнопки", "Right-click menu", ja: "右クリック メニュー", pt: "Menu do botão direito", zh: "右键菜单").into(), rows: menu_rows() },
        Page {
            title: t!("О системе", "About", ja: "バージョン情報", pt: "Sobre", zh: "关于").into(),
            rows: vec![
                head(t!("Устройство", "Device", ja: "デバイス", pt: "Dispositivo", zh: "设备")),
                Row::Info(t!("Имя компьютера", "Computer name", ja: "コンピューター名", pt: "Nome do computador", zh: "计算机名").into(), std::env::var("COMPUTERNAME").unwrap_or_default()),
                Row::Info(t!("Оперативная память", "Memory", ja: "メモリ", pt: "Memória", zh: "内存").into(), ram),
                head("Windows"),
                Row::Info(t!("Выпуск", "Edition", ja: "エディション", pt: "Edição", zh: "发行版").into(), os_name(&reg("ProductName"), build)),
                Row::Info(t!("Версия", "Version", ja: "バージョン", pt: "Versão", zh: "版本").into(), reg("DisplayVersion")),
                Row::Info(t!("Сборка", "Build", ja: "ビルド", pt: "Compilação", zh: "内部版本").into(), reg("CurrentBuild")),
            ],
        },
    ]
}

/// `a` -> `b` by `t` (0..1), per channel.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| ((a >> s & 255) as f32 * (1.0 - t) + (b >> s & 255) as f32 * t) as u32;
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// The colours of the shared WinRust style (the topbar settings window picks it), derived once per paint: quiet surfaces a few
/// percent lighter than the background, hairline separators, one accent.
struct Theme {
    bg: u32,
    side: u32,
    card: u32,
    sep: u32,
    hover: u32,
    sel: u32,
    accent: u32,
    fg: u32,
    dim: u32,
    off: u32,
    square: bool,
}

fn theme() -> Theme {
    let p = winrust_common::style::pal();
    let up = |t: f32| mix(p.bg, p.text, t);
    let card = winrust_common::style::card();
    Theme { bg: p.bg, side: up(0.03), card, sep: up(0.1), hover: mix(card, p.text, 0.045), sel: up(0.1), accent: p.accent, fg: p.text, dim: p.dim, off: up(0.2), square: winrust_common::style::style().square() }
}

use winrust_common::style::rgb;

/// Icon and tile colour of each page, in the order of `pages()` (the coloured squares of macOS' System Settings).
const ICONS: [(&str, u32); 10] = [
    ("\u{E7F4}", rgb(10, 132, 255)),
    ("\u{E767}", rgb(255, 55, 95)),
    ("\u{E7E8}", rgb(48, 209, 88)),
    ("\u{E774}", rgb(50, 173, 230)),
    ("\u{E702}", rgb(0, 122, 255)),
    ("\u{E71D}", rgb(255, 159, 10)),
    ("\u{E895}", rgb(52, 199, 89)),
    ("\u{E771}", rgb(191, 90, 242)),
    ("\u{E8FD}", rgb(255, 159, 10)),
    ("\u{E946}", rgb(142, 142, 147)),
];

/// Fills `r`; `d` is the corner diameter (0 = square corners). Rounded shapes go through GDI+ for smooth edges;
/// a GDI+ graphics per call keeps the order with the GDI text in between and follows the DC's clip.
unsafe fn shape(dc: HDC, r: RECT, color: u32, d: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    unsafe {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        if d <= 0 {
            let b = CreateSolidBrush(color);
            FillRect(dc, &r, b);
            DeleteObject(b as _);
            return;
        }
        let mut g = null_mut();
        if GdipCreateFromHDC(dc, &mut g) != Ok {
            return;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        let (x, y, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        let d = (d as f32).min(w).min(h);
        let mut path = null_mut();
        GdipCreatePath(FillModeAlternate, &mut path);
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        let mut br = null_mut();
        GdipCreateSolidFill(0xFF00_0000 | (color & 255) << 16 | (color >> 8 & 255) << 8 | (color >> 16 & 255), &mut br);
        GdipFillPath(g, br as *mut GpBrush, path);
        GdipDeleteBrush(br as *mut GpBrush);
        GdipDeletePath(path);
        GdipDeleteGraphics(g);
    }
}

unsafe fn text(dc: HDC, font: isize, s: &str, mut r: RECT, color: u32, flags: u32) {
    unsafe {
        SelectObject(dc, font as _);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, color);
        DrawTextW(dc, wide(s).as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
    }
}

/// Width of one line of `s` in `font` (device px).
unsafe fn text_width(dc: HDC, font: isize, s: &str) -> i32 {
    unsafe {
        SelectObject(dc, font as _);
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        DrawTextW(dc, wide(s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        r.right
    }
}

const SIDE: i32 = 248;
const ROW_H: i32 = 52;
const ROWS_TOP: i32 = 84;
const NAV_TOP: i32 = 14;
const NAV_H: i32 = 40;
const COL_MAX: i32 = 760;

/// Left and right edge of the content column (device px): at most `COL_MAX` wide, centred in the space beside the sidebar.
fn col(cw: i32, dpi: i32) -> (i32, i32) {
    let p = |v: i32| v * dpi / 96;
    let avail = cw - p(SIDE);
    let w = (avail - p(64)).min(p(COL_MAX)).max(p(200));
    let l = p(SIDE) + ((avail - w) / 2).max(p(16));
    (l, l + w)
}

/// Left and right end of the volume slider's bar for a client width `cw`.
fn track(cw: i32, dpi: i32) -> (i32, i32) {
    let p = |v: i32| v * dpi / 96;
    let (_, r) = col(cw, dpi);
    (r - p(18 + 220), r - p(18))
}

/// The volume (0..=1) a click or drag at `x` means.
fn slider_value(x: i32, l: i32, r: i32) -> f32 {
    (((x - l) as f32 / (r - l).max(1) as f32).clamp(0.0, 1.0) * 100.0).round() / 100.0
}

/// Desktop pixels <-> device pixels of the arrangement picture.
struct Map {
    s: f32,
    cx: f32,
    cy: f32,
    ox: f32,
    oy: f32,
}

impl Map {
    fn dev(&self, x: i32, y: i32) -> (i32, i32) {
        ((self.ox + (x as f32 - self.cx) * self.s) as i32, (self.oy + (y as f32 - self.cy) * self.s) as i32)
    }
    fn desk(&self, x: i32, y: i32) -> (i32, i32) {
        (((x as f32 - self.ox) / self.s + self.cx) as i32, ((y as f32 - self.oy) / self.s + self.cy) as i32)
    }
}

/// Fits the displays into `bx`, with room around them to drag a display to the other side.
fn arr_map(mons: &[display::Mon], bx: RECT) -> Map {
    let l = mons.iter().map(|m| m.x).min().unwrap_or(0);
    let t = mons.iter().map(|m| m.y).min().unwrap_or(0);
    let r = mons.iter().map(|m| m.x + m.w).max().unwrap_or(1);
    let b = mons.iter().map(|m| m.y + m.h).max().unwrap_or(1);
    let (w, h) = (((r - l) as f32 * 1.8).max(1.0), ((b - t) as f32 * 1.8).max(1.0));
    let s = ((bx.right - bx.left) as f32 / w).min((bx.bottom - bx.top) as f32 / h).max(0.0001);
    Map { s, cx: (l + r) as f32 / 2.0, cy: (t + b) as f32 / 2.0, ox: (bx.left + bx.right) as f32 / 2.0, oy: (bx.top + bx.bottom) as f32 / 2.0 }
}

/// The picture's rectangle on screen (device px), from the page's first arrangement slot.
fn arr_box(a: &App, cw: i32) -> Option<RECT> {
    let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
    let i = a.pages.get(a.page)?.rows.iter().position(|r| matches!(r, Row::Arrange(0)))?;
    let (cl, cr) = col(cw, a.dpi);
    let top = p(ROWS_TOP + ROW_H * i as i32 - a.scroll);
    Some(RECT { left: cl + p(16), top: top + p(10), right: cr - p(16), bottom: top + p(ROW_H * 4) - p(10) })
}

/// The most the rows of `rows` rows can be scrolled in a client area `ch` px high (logical px).
fn max_scroll(rows: usize, ch: i32) -> i32 {
    (ROWS_TOP + ROW_H * rows as i32 + 84 - ch).max(0)
}

/// Older builds draw the Settings frame in the client area.
unsafe fn frame(hwnd: HWND) {
    if !client_frame::enabled() {
        unsafe { winrust_common::frame::set(hwnd) };
    }
}

/// (Re)creates the fonts when the style's face (Segoe UI Variable / Consolas) differs from the one in use.
/// 0 body, 1 page title, 2 icons, 3 small text, 4 section headers, 5 small icons.
fn refresh_fonts() {
    let mono = winrust_common::style::style().mono();
    APP.with_borrow_mut(|a| {
        if a.fonts[0] != 0 && a.mono == mono {
            return;
        }
        let font = |h: f32, w: i32, face: &str| unsafe { CreateFontW(-((h * a.dpi as f32 / 96.0).round() as i32), 0, 0, 0, w, 0, 0, 0, 1, 0, 0, 5, 0, wide(face).as_ptr()) as isize };
        let (face, icons) = (winrust_common::style::ui_face(), winrust_common::style::icon_face());
        let new = [font(14.5, 400, face), font(28.0, 600, face), font(16.0, 400, icons), font(12.0, 400, face), font(12.5, 600, face), font(13.0, 400, icons)];
        for f in a.fonts.into_iter().filter(|&f| f != 0) {
            unsafe { DeleteObject(f as _) };
        }
        (a.fonts, a.mono) = (new, mono);
    });
}

fn trace_glass(hwnd: HWND, label: &str) {
    if !winrust_common::trace::enabled("settings") { return; }
    unsafe {
        use windows_sys::Win32::Graphics::Dwm::*;
        let mut policy = -1i32;
        let policy_hr = DwmGetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY as u32, (&mut policy as *mut i32).cast(), size_of::<i32>() as u32);
        let mut composed = 0;
        let composed_hr = DwmIsCompositionEnabled(&mut composed);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let prop = |name: &str| !GetPropW(hwnd, wide(name).as_ptr()).is_null();
        winrust_common::trace::log("settings", &format!(
            "glass {label} hwnd=0x{:x} ex=0x{ex:08x} nc_policy={policy} nc_hr=0x{:08x} composed={composed} composed_hr=0x{:08x} per_pixel={} glass_prop={} bands_prop={} active=0x{:x} foreground=0x{:x}",
            hwnd as isize, policy_hr as u32, composed_hr as u32, prop("WinRustPerPixel"), prop("WinRustGlass"), prop("WinRustGlassBands"), GetActiveWindow() as isize, GetForegroundWindow() as isize
        ));
    }
}

fn trace_pixels(label: &str, dc: HDC, width: i32, caption: i32) {
    if !winrust_common::trace::enabled("settings") { return; }
    let y = (caption / 2).max(0);
    let samples = [8.min((width - 1).max(0)), width / 2, (width - 9).max(0)].map(|x| unsafe { GetPixel(dc, x, y) });
    winrust_common::trace::log("settings", &format!("pixels {label} x=8,{},{},y={y} values={samples:08x?}", width / 2, (width - 9).max(0)));
}

unsafe fn paint_caption_only(hwnd: HWND, dc: HDC, width: i32, full_height: i32, caption: i32, per_pixel: bool) {
    unsafe {
    let mut canvas = if per_pixel { winrust_common::glass::Canvas::new(dc, width, caption) } else { None };
    let (mem, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, width, caption)),
    };
    let old = if bmp.is_null() { null_mut() } else { SelectObject(mem, bmp) };
    let t = theme();
    shape(mem, RECT { left: 0, top: 0, right: width, bottom: caption }, winrust_common::style::mix(t.bg, t.fg, 0.06), 0);
    if let Some(c) = canvas.as_mut() { c.snapshot(); }
    client_frame::paint(hwnd, mem, width, full_height, APP.with_borrow(|a| a.fonts[3]));
    match canvas.as_mut() {
        Some(c) => {
            c.matte(winrust_common::glass::window_glass_alpha());
            winrust_common::glass::present(dc, c, 255);
        }
        None => {
            let result = BitBlt(dc, 0, 0, width, caption, mem, 0, 0, SRCCOPY);
            winrust_common::trace::log("settings", &format!("caption BitBlt result={result} error={}", windows_sys::Win32::Foundation::GetLastError()));
            SelectObject(mem, old);
            DeleteObject(bmp as _);
            DeleteDC(mem);
        }
    }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        refresh_fonts();
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let rc = client_frame::body(hwnd);
        let (cw, ch) = (rc.right, rc.bottom);
        let caption = client_frame::height();
        let full_height = ch + caption;
        let (pp, edit, dpi) = APP.with_borrow(|a| (a.pp_glass, a.edit, a.dpi));
        let caption_only = caption != 0 && ps.rcPaint.bottom <= caption;
        winrust_common::trace::log("settings", &format!("paint> caller={} clip={},{},{},{} client={cw}x{ch} caption={caption} pp={pp} f_erase={}", if caption_only { "caption-only" } else { "full-body" }, ps.rcPaint.left, ps.rcPaint.top, ps.rcPaint.right, ps.rcPaint.bottom, ps.fErase));
        trace_glass(hwnd, if caption_only { "caption before" } else { "full before" });
        trace_pixels("before", dc, cw, caption);
        if caption_only {
            paint_caption_only(hwnd, dc, cw, full_height, caption, pp);
            trace_pixels("caption after present", dc, cw, caption);
            EndPaint(hwnd, &ps);
            winrust_common::trace::log("settings", "paint< caption-only");
            return;
        }
        // winrust-rt: Windows' blur or clear glass: painted per pixel (glass.rs Canvas): glass behind, text, cards and the
        // prompt's edit box solid (that box is a real control: no glass around it)
        let bands = if edit != 0 {
            let (b, _) = bar(cw, ch, dpi);
            [b.left, b.top + caption, cw - b.right, ch - b.bottom]
        } else {
            [-1; 4]
        };
        if pp {
            winrust_common::glass::bands(hwnd, bands);
        }
        let mut canvas = if pp { winrust_common::glass::Canvas::new(dc, cw, full_height) } else { None };
        let (mem, bmp) = match &canvas { Some(c) => (c.dc, null_mut()), None => (CreateCompatibleDC(dc), CreateCompatibleBitmap(dc, cw, full_height)) };
        let old = if bmp.is_null() { null_mut() } else { SelectObject(mem, bmp) };
        let t = theme();
        if caption != 0 && canvas.is_some() {
            shape(mem, RECT { left: 0, top: 0, right: cw, bottom: caption }, winrust_common::style::mix(t.bg, t.fg, 0.06), 0);
        }
        SetViewportOrgEx(mem, 0, caption, null_mut());
        APP.with_borrow(|a| {
            let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
            let rd = |v: i32| if t.square { 0 } else { p(v) };
            let inset = |r: RECT, n: i32| RECT { left: r.left + n, top: r.top + n, right: r.right - n, bottom: r.bottom - n };
            let [body, title, icon, small, section, icon_s] = a.fonts;
            // a switch at the right end of `inner`: None is drawn disabled
            let switch = |inner: RECT, r: RECT, on: Option<bool>| {
                let (w, h) = (p(42), p(24));
                let (l, tp) = (inner.right - w, r.top + (r.bottom - r.top - h) / 2);
                let lit = on == Some(true);
                let track = if lit { t.accent } else if on.is_none() { mix(t.card, t.off, 0.5) } else { t.off };
                shape(mem, RECT { left: l, top: tp, right: l + w, bottom: tp + h }, track, rd(h));
                let k = h - p(4);
                let kx = if lit { l + w - k - p(2) } else { l + p(2) };
                shape(mem, RECT { left: kx, top: tp + p(2), right: kx + k, bottom: tp + p(2) + k }, if on.is_none() { mix(t.fg, t.card, 0.5) } else { rgb(255, 255, 255) }, rd(k));
            };
            // winrust-rt: WinRust's own blur (common glass.rs): the blurred wallpaper under the window instead of the
            // flat colours; the cards stay solid on it
            let own = a.own_glass && {
                let mut o = POINT { x: 0, y: caption };
                ClientToScreen(hwnd, &mut o);
                winrust_common::glass::paint_own(mem, RECT { left: o.x, top: o.y, right: o.x + cw, bottom: o.y + ch }, t.bg, winrust_common::style::style().light())
            };
            if !own {
                shape(mem, rc, t.bg, 0);
            }
            // sidebar: one surface with the title bar, a hairline to the content
            winrust_common::style::backdrop(mem, RECT { left: p(SIDE), ..rc }, a.dpi as f32 / 96.0);
            if own {
                winrust_common::glass::veil(mem, RECT { left: 0, top: 0, right: p(SIDE), bottom: ch }, t.side, 90);
            } else {
                shape(mem, RECT { left: 0, top: 0, right: p(SIDE), bottom: ch }, t.side, 0);
            }
            shape(mem, RECT { left: p(SIDE), top: 0, right: p(SIDE) + 1, bottom: ch }, t.sep, 0);
            if let Some(c) = canvas.as_mut() {
                c.snapshot(); // what is still this background at the end is glass
            }
            for (i, pg) in a.pages.iter().enumerate() {
                let r = RECT { left: p(10), top: p(NAV_TOP + NAV_H * i as i32), right: p(SIDE - 10), bottom: p(NAV_TOP + NAV_H * (i as i32 + 1) - 2) };
                let sel = i == a.page;
                if sel {
                    shape(mem, r, t.sel, rd(8));
                }
                let (glyph, tile) = ICONS.get(i).copied().unwrap_or(("", t.dim));
                let s = p(26);
                let tr = RECT { left: r.left + p(8), top: (r.top + r.bottom - s) / 2, right: r.left + p(8) + s, bottom: (r.top + r.bottom + s) / 2 };
                if t.square {
                    text(mem, icon_s, glyph, tr, if sel { t.accent } else { t.dim }, DT_CENTER);
                } else {
                    shape(mem, tr, tile, p(14));
                    text(mem, icon_s, glyph, tr, rgb(255, 255, 255), DT_CENTER);
                }
                text(mem, body, &pg.title, RECT { left: tr.right + p(12), ..r }, if sel { t.fg } else { mix(t.dim, t.fg, 0.55) }, DT_LEFT);
            }
            let Some(pg) = a.pages.get(a.page) else { return };
            let (cl, cr) = col(cw, a.dpi);
            text(mem, title, &pg.title, RECT { left: cl + p(4), top: p(18), right: cr, bottom: p(70) }, t.fg, DT_LEFT);
            // rows scroll under the title: nothing is drawn above their top edge
            let saved = SaveDC(mem);
            IntersectClipRect(mem, p(SIDE) + 1, p(ROWS_TOP - 8), cw, ch);
            let scroll = a.scroll.min(max_scroll(pg.rows.len(), ch * 96 / a.dpi.max(1)));
            let n = pg.rows.len();
            let is_head = |i: usize| matches!(pg.rows.get(i), Some(Row::Header(_)));
            for (i, row) in pg.rows.iter().enumerate() {
                let y = p(ROWS_TOP + ROW_H * i as i32 - scroll);
                let r = RECT { left: cl, top: y, right: cr, bottom: y + p(ROW_H) };
                if r.bottom < 0 || r.top > ch {
                    continue;
                }
                if let Row::Header(s) = row {
                    text(mem, section, s, RECT { left: cl + p(16), top: r.bottom - p(30), right: cr, bottom: r.bottom - p(8) }, t.dim, DT_LEFT);
                    continue;
                }
                // grouped card: rounded at the top of a group and at its bottom, hairlines between its rows
                let (first, last) = (i == 0 || is_head(i - 1), i + 1 == n || is_head(i + 1));
                // each row paints only its own slot: a rounded half where the group starts or ends, a square half elsewhere
                let (rad, mid) = (rd(12), (r.top + r.bottom) / 2);
                shape(mem, RECT { bottom: mid + 1, ..r }, t.card, if first { rad * 2 } else { 0 });
                shape(mem, RECT { top: mid, ..r }, t.card, if last { rad * 2 } else { 0 });
                if first {
                    shape(mem, RECT { top: r.top + rad, bottom: mid + 1, ..r }, t.card, 0); // squares the bottom corners of the top half
                }
                if last {
                    shape(mem, RECT { top: mid, bottom: r.bottom - rad, ..r }, t.card, 0);
                }
                if !first {
                    shape(mem, RECT { left: r.left + p(16), top: r.top, right: r.right - p(16), bottom: r.top + 1 }, t.sep, 0);
                }
                if a.hover == Some(i) {
                    shape(mem, inset(r, p(4)), t.hover, rd(9) * 2);
                }
                let inner = RECT { left: r.left + p(16), right: r.right - p(16), ..r };
                match row {
                    Row::Header(_) => {}
                    Row::Menu(e) => {
                        text(mem, body, &e.name, RECT { right: inner.right - p(60), ..inner }, t.fg, DT_LEFT);
                        switch(inner, r, Some(e.on));
                    }
                    Row::Toggle { label, key, name, on_when, default } => {
                        text(mem, body, label, inner, t.fg, DT_LEFT);
                        switch(inner, r, Some(is_on(sys::dword(HKEY_CURRENT_USER, key, name), *on_when, *default)));
                    }
                    Row::Switch(label, value, _) => {
                        let v = value();
                        text(mem, body, label, inner, if v.is_some() { t.fg } else { t.dim }, DT_LEFT);
                        switch(inner, r, v);
                    }
                    Row::Info(label, value) => {
                        // the label keeps what it needs (up to half the row), the value gets the rest
                        let lw = text_width(mem, body, label).min((inner.right - inner.left) / 2);
                        text(mem, body, label, RECT { right: inner.left + lw, ..inner }, t.fg, DT_LEFT);
                        text(mem, body, value, RECT { left: inner.left + lw + p(16), ..inner }, t.dim, DT_RIGHT);
                    }
                    Row::Cycle(label, value, op) => {
                        text(mem, body, label, inner, if matches!(op, Op::Hidden) { t.accent } else { t.fg }, DT_LEFT);
                        let chev = !matches!(op, Op::Nop | Op::Hidden) && (listed(*op) || !matches!(op, Op::Topology));
                        let vr = RECT { right: inner.right - if chev { p(22) } else { 0 }, ..inner };
                        let open = a.pick.as_ref().is_some_and(|pk| pk.row == i);
                        text(mem, body, &value(), vr, if open { t.accent } else { t.dim }, DT_RIGHT);
                        if chev {
                            // a list opens (chevron down, up while open); other rows act on a click
                            let g = if !listed(*op) { "\u{E76C}" } else if open { "\u{E70E}" } else { "\u{E70D}" };
                            text(mem, icon_s, g, inner, if open { t.accent } else { t.dim }, DT_RIGHT);
                        }
                    }
                    Row::Adapter(ad, open) => {
                        let lit = ad.up && ad.internet != Some(false);
                        let glyph = if ad.wifi { "\u{E701}" } else { "\u{E839}" };
                        text(mem, icon, glyph, RECT { right: inner.left + p(22), ..inner }, if lit { t.accent } else { t.dim }, DT_CENTER);
                        let tl = inner.left + p(34);
                        let st = ad.status();
                        let sw = text_width(mem, small, &st);
                        let right = inner.right - p(22) - sw - p(18);
                        text(mem, body, &ad.name, RECT { left: tl, top: r.top + p(7), right, bottom: r.top + p(29) }, t.fg, DT_LEFT);
                        text(mem, small, &ad.summary(), RECT { left: tl, top: r.top + p(27), right, bottom: r.bottom - p(7) }, t.dim, DT_LEFT);
                        let sr = RECT { right: inner.right - p(22), ..inner };
                        text(mem, small, &st, sr, t.dim, DT_RIGHT);
                        let dot = p(7);
                        let (dx, cy) = (sr.right - sw - p(8) - dot, (r.top + r.bottom) / 2);
                        let dc = match (ad.up, ad.internet) {
                            (false, _) => t.off,
                            (_, Some(true)) => winrust_common::style::GOOD,
                            (_, Some(false)) => winrust_common::style::WARN,
                            _ => t.accent,
                        };
                        shape(mem, RECT { left: dx, top: cy - dot / 2, right: dx + dot, bottom: cy - dot / 2 + dot }, dc, rd(dot));
                        text(mem, icon_s, if *open { "\u{E70D}" } else { "\u{E76C}" }, inner, t.dim, DT_RIGHT);
                    }
                    Row::Wifi(nw, note) => {
                        let busy = a.connecting.as_ref().is_some_and(|c| c.0 == nw.ssid);
                        // signal: four rising bars, the lit ones in the text colour (accent when connected)
                        let (bw, gap, bh) = (p(3), p(2), p(14));
                        let (bx, by) = (inner.left + p(2), (r.top + r.bottom + bh) / 2);
                        for k in 0..4 {
                            let h = bh * (k + 1) / 4;
                            let lit = (k as u32) < bars(nw.quality);
                            let c = if !lit { t.off } else if nw.connected { t.accent } else { t.fg };
                            let x = bx + k * (bw + gap);
                            shape(mem, RECT { left: x, top: by - h, right: x + bw, bottom: by }, c, rd(2));
                        }
                        let tl = inner.left + p(34);
                        text(mem, body, &nw.ssid, RECT { left: tl, top: r.top + p(7), right: inner.right - p(52), bottom: r.top + p(29) }, t.fg, DT_LEFT);
                        let sub = if busy { t!("Подключение…", "Connecting…", ja: "接続中…", pt: "Conectando…", zh: "正在连接…").into() } else { note.clone() };
                        text(mem, small, &sub, RECT { left: tl, top: r.top + p(27), right: inner.right - p(52), bottom: r.bottom - p(7) }, if busy || nw.connected { t.accent } else { t.dim }, DT_LEFT);
                        if nw.connected {
                            text(mem, icon_s, "\u{E73E}", inner, t.accent, DT_RIGHT);
                        } else if nw.sec.is_none_or(|s| s.needs_key()) && nw.profile.is_none() {
                            text(mem, icon_s, "\u{E72E}", inner, t.dim, DT_RIGHT);
                        }
                    }
                    Row::Item(label, value, cmd) => {
                        let armed = a.armed.as_deref() == Some(label.as_str());
                        let lw = text_width(mem, body, label).min((inner.right - inner.left) * 3 / 5);
                        text(mem, body, label, RECT { right: inner.left + lw, ..inner }, if armed { winrust_common::style::BAD } else { t.fg }, DT_LEFT);
                        let value = if armed { t!("Нажмите ещё раз", "Click again", ja: "もう一度クリック", pt: "Clique de novo", zh: "再次点击").to_string() } else { value.clone() };
                        let ink = if armed { winrust_common::style::BAD } else if matches!(cmd, Cmd::Vpn(v) if v.on) || value == t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接") { t.accent } else { t.dim };
                        text(mem, body, &value, RECT { left: inner.left + lw + p(16), right: inner.right - p(22), ..inner }, ink, DT_RIGHT);
                        text(mem, icon_s, "\u{E76C}", inner, t.dim, DT_RIGHT);
                    }
                    Row::Arrange(k) => {
                        // the whole picture is drawn in every slot, clipped to it: scrolling shows the right part of it
                        let top = r.top - p(ROW_H * *k as i32);
                        let bx = RECT { left: r.left + p(16), top: top + p(10), right: r.right - p(16), bottom: top + p(ROW_H * 4) - p(10) };
                        let sv = SaveDC(mem);
                        IntersectClipRect(mem, r.left, r.top, r.right, r.bottom);
                        shape(mem, RECT { left: r.left, top, right: r.right, bottom: top + p(ROW_H * 4) }, t.card, 0);
                        let map = arr_map(&a.layout, bx);
                        let sel = display::selected_index();
                        for (j, m) in a.layout.iter().enumerate() {
                            let (x, y) = match &a.arr {
                                Some(d) if d.idx == j => d.cur,
                                _ => (m.x, m.y),
                            };
                            let (x0, y0) = map.dev(x, y);
                            let (x1, y1) = map.dev(x + m.w, y + m.h);
                            let mr = RECT { left: x0, top: y0, right: x1, bottom: y1 };
                            let dragging = a.arr.as_ref().is_some_and(|d| d.idx == j);
                            shape(mem, mr, if j == sel { t.accent } else { t.off }, rd(6));
                            shape(mem, inset(mr, p(2)), if j == sel { mix(t.accent, t.bg, if dragging { 0.0 } else { 0.25 }) } else { mix(t.card, t.fg, 0.1) }, rd(5));
                            text(mem, title, &(j + 1).to_string(), mr, if j == sel { rgb(255, 255, 255) } else { t.fg }, DT_CENTER);
                            if m.primary {
                                shape(mem, RECT { left: x0 + (x1 - x0) / 2 - p(14), top: y1 - p(10), right: x0 + (x1 - x0) / 2 + p(14), bottom: y1 - p(6) }, if j == sel { rgb(255, 255, 255) } else { t.dim }, rd(4));
                            }
                        }
                        RestoreDC(mem, sv);
                    }
                    Row::Slider(label, src) => {
                        text(mem, body, label, inner, t.fg, DT_LEFT);
                        let (l, rt) = track(cw, a.dpi);
                        let v = audio::volume(*src);
                        let (cy, h) = ((r.top + r.bottom) / 2, p(4));
                        shape(mem, RECT { left: l, top: cy - h / 2, right: rt, bottom: cy + h / 2 }, t.off, rd(h));
                        let x = l + ((rt - l) as f32 * v.unwrap_or(0.0)) as i32;
                        shape(mem, RECT { left: l, top: cy - h / 2, right: x, bottom: cy + h / 2 }, t.accent, rd(h));
                        if v.is_some() {
                            shape(mem, RECT { left: x - p(11), top: cy - p(11), right: x + p(11), bottom: cy + p(11) }, t.sep, rd(22));
                            shape(mem, RECT { left: x - p(10), top: cy - p(10), right: x + p(10), bottom: cy + p(10) }, rgb(255, 255, 255), rd(20));
                        }
                        let pct = v.map_or("—".into(), |v| format!("{}%", (v * 100.0).round() as u32));
                        text(mem, body, &pct, RECT { right: l - p(16), ..inner }, t.dim, DT_RIGHT);
                    }
                }
            }
            RestoreDC(mem, saved);
            // the floating bar at the bottom: a display change to confirm, a prompt, or a Wi-Fi message
            let (r, e) = bar(cw, ch, a.dpi);
            let rad = rd(14) * 2;
            if a.pending > 0 {
                shape(mem, r, t.accent, rad);
                let msg = tf!("Оставить этот режим? Enter: оставить, Esc или {} с: вернуть", "Keep this mode? Enter keeps it, Esc or {} s goes back", ja: "このモードを維持しますか? Enter で維持、Esc または {} 秒後に元に戻ります", pt: "Manter este modo? Enter mantém, Esc ou {} s volta ao anterior", zh: "保留此模式？按 Enter 保留，按 Esc 或 {} s 后还原", a.pending);
                text(mem, body, &msg, RECT { left: r.left + p(18), right: r.right - p(18), ..r }, rgb(255, 255, 255), DT_LEFT);
            } else if let Some(pr) = &a.prompt {
                shape(mem, r, t.sep, rad);
                shape(mem, inset(r, 1), t.card, rad);
                shape(mem, inset(e, -p(2)), t.accent, rd(8) * 2);
                shape(mem, e, t.bg, rd(6) * 2);
                let ask = match pr {
                    Prompt::HotName => t!("Имя сети точки доступа (до 32 байт)", "Hotspot network name (up to 32 bytes)", ja: "ホットスポットのネットワーク名 (32 バイトまで)", pt: "Nome da rede do hotspot (até 32 bytes)", zh: "热点网络名称（最多 32 字节）").into(),
                    Prompt::HotPass => t!("Новый пароль точки доступа (8–63 символа, латиница)", "New hotspot password (8–63 ASCII characters)", ja: "ホットスポットの新しいパスワード (ASCII 8 ～ 63 文字)", pt: "Nova senha do hotspot (8–63 caracteres ASCII)", zh: "新的热点密码（8–63 个 ASCII 字符）").into(),
                    Prompt::Ssid => t!("Имя скрытой сети", "Hidden network name", ja: "非表示のネットワーク名", pt: "Nome da rede oculta", zh: "隐藏网络名称").into(),
                    Prompt::Proxy(false) => t!("Прокси: адрес:порт (пусто: убрать)", "Proxy: host:port (empty: remove)", ja: "プロキシ: ホスト:ポート (空欄で削除)", pt: "Proxy: host:porta (vazio: remover)", zh: "代理：主机:端口（留空：移除）").into(),
                    Prompt::Proxy(true) => t!("Адрес скрипта PAC (пусто: убрать)", "PAC script address (empty: remove)", ja: "PAC スクリプトのアドレス (空欄で削除)", pt: "Endereço do script PAC (vazio: remover)", zh: "PAC 脚本地址（留空：移除）").into(),
                    Prompt::EapUser(n) => tf!("Имя пользователя для «{}» (домен\\имя)", "User name for \"{}\" (domain\\name)", ja: "「{}」のユーザー名 (ドメイン\\名前)", pt: "Nome de usuário para \"{}\" (domínio\\nome)", zh: "“{}”的用户名（域\\用户名）", n.ssid),
                    Prompt::EapPass(n, _) => tf!("Пароль «{}»", "Password for \"{}\"", ja: "「{}」のパスワード", pt: "Senha de \"{}\"", zh: "“{}”的密码", n.ssid),
                    Prompt::Key(n, true) => tf!("Пароль «{}» (пусто: открытая)", "Password for \"{}\" (empty: open)", ja: "「{}」のパスワード (空欄: オープン)", pt: "Senha de \"{}\" (vazio: aberta)", zh: "“{}”的密码（留空：开放网络）", n.ssid),
                    Prompt::Key(n, false) => tf!("Пароль «{}»", "Password for \"{}\"", ja: "「{}」のパスワード", pt: "Senha de \"{}\"", zh: "“{}”的密码", n.ssid),
                };
                let label = a.msg.clone().unwrap_or(ask);
                text(mem, body, &label, RECT { left: r.left + p(18), right: e.left - p(14), ..r }, if a.msg.is_some() { winrust_common::style::BAD } else { t.fg }, DT_LEFT);
            } else if let Some(m) = &a.msg {
                shape(mem, r, t.sep, rad);
                shape(mem, inset(r, 1), t.card, rad);
                let dot = p(8);
                let cy = (r.top + r.bottom) / 2;
                shape(mem, RECT { left: r.left + p(18), top: cy - dot / 2, right: r.left + p(18) + dot, bottom: cy + dot / 2 }, if a.connecting.is_some() { t.accent } else { t.dim }, rd(dot));
                text(mem, body, m, RECT { left: r.left + p(36), right: r.right - p(18), ..r }, t.fg, DT_LEFT);
            }
            // the open drop-down list: unfolds away from its row, items fade in, the current value has a check mark
            if let (Some((pr, n, down)), Some(pk)) = (pick_geom(a, cw, ch), a.pick.as_ref()) {
                let k = (pk.t0.elapsed().as_secs_f32() / 0.18).min(1.0);
                let k = k * k * (3.0 - 2.0 * k);
                let hh = ((pr.bottom - pr.top) as f32 * (0.35 + 0.65 * k)) as i32;
                let r = if down { RECT { bottom: pr.top + hh, ..pr } } else { RECT { top: pr.bottom - hh, ..pr } };
                let rad = rd(12) * 2;
                let light = winrust_common::style::style().light();
                shape(mem, RECT { left: r.left - p(2), top: r.top + p(4), right: r.right + p(2), bottom: r.bottom + p(10) }, mix(t.bg, 0, if light { 0.08 } else { 0.35 }), rad + p(8));
                shape(mem, r, t.sep, rad);
                shape(mem, inset(r, 1), t.card, rad);
                let saved = SaveDC(mem);
                IntersectClipRect(mem, r.left, r.top + p(2), r.right, r.bottom - p(2));
                let off = if down { 0 } else { r.top - pr.top }; // unfolding upward: the items ride with the top edge
                for j in 0..n {
                    let idx = pk.top + j;
                    let ir = RECT { left: pr.left + p(6), top: pr.top + off + p(6 + PICK_ROW * j as i32), right: pr.right - p(6), bottom: pr.top + off + p(6 + PICK_ROW * (j as i32 + 1)) };
                    let ink = |c: u32| mix(t.card, c, k);
                    if pk.hover == Some(idx) {
                        shape(mem, ir, ink(t.hover), rd(8) * 2);
                    }
                    let sel = pk.cur == Some(idx);
                    text(mem, body, &pk.items[idx], RECT { left: ir.left + p(12), right: ir.right - p(36), ..ir }, ink(if sel { t.accent } else { t.fg }), DT_LEFT);
                    if sel {
                        text(mem, icon_s, "\u{E73E}", RECT { right: ir.right - p(12), ..ir }, ink(t.accent), DT_RIGHT);
                    }
                }
                // a thin scroll thumb when not everything fits
                let total = pk.items.len();
                if total > n {
                    let (th, tt) = (r.bottom - r.top - p(16), r.top + p(8));
                    let (a0, a1) = (tt + th * pk.top as i32 / total as i32, tt + th * (pk.top + n) as i32 / total as i32);
                    shape(mem, RECT { left: r.right - p(6), top: a0, right: r.right - p(3), bottom: a1 }, mix(t.card, t.dim, 0.6 * k), rd(3) * 2);
                }
                RestoreDC(mem, saved);
            }
        });
        SetViewportOrgEx(mem, 0, 0, null_mut());
        if caption != 0 && ps.rcPaint.top < caption {
            client_frame::paint(hwnd, mem, cw, full_height, APP.with_borrow(|a| a.fonts[3]));
        }
        match canvas.as_mut() {
            Some(c) => {
                c.matte_bands(winrust_common::glass::window_glass_alpha(), bands);
                winrust_common::glass::present(dc, c, 255);
            }
            None => {
                let result = BitBlt(dc, 0, 0, cw, full_height, mem, 0, 0, SRCCOPY);
                winrust_common::trace::log("settings", &format!("full-body BitBlt result={result} error={}", windows_sys::Win32::Foundation::GetLastError()));
            }
        }
        trace_pixels("full after present", dc, cw, caption);
        if !bmp.is_null() {
            SelectObject(mem, old);
            DeleteObject(bmp as _);
            DeleteDC(mem);
        }
        drop(canvas);
        EndPaint(hwnd, &ps);
        winrust_common::trace::log("settings", "paint< full-body");
    }
}

enum Act {
    Menu(String, bool),
    Page(usize),
    Flip(&'static str, &'static str, u32),
    Do(Op),
    Pick(Op, usize), // open the list of values of the row at this index
    Volume(f32, audio::Src),
    Cmd(Cmd),
    Arr(i32, i32),
    Wifi(wifi::Net),
    Adapter(String),
}

/// The row under client y (device px), None above the rows or past the last one.
fn row_at_scrolled(a: &App, y: i32) -> Option<usize> {
    let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
    if y < p(ROWS_TOP - 8) {
        return None;
    }
    let rows = &a.pages.get(a.page)?.rows;
    row_at(y + p(a.scroll), p(ROWS_TOP), p(ROW_H), rows.len())
}

fn click(x: i32, y: i32, cw: i32) -> Option<Act> {
    APP.with_borrow(|a| {
        let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
        if x < p(SIDE) {
            return row_at(y, p(NAV_TOP), p(NAV_H), a.pages.len()).map(Act::Page);
        }
        let rows = &a.pages.get(a.page)?.rows;
        match rows.get(row_at_scrolled(a, y)?)? {
            Row::Cycle(_, _, op) if listed(*op) => Some(Act::Pick(*op, row_at_scrolled(a, y)?)),
            Row::Cycle(_, _, op) => Some(Act::Do(*op)),
            Row::Slider(_, src) => {
                let (l, r) = track(cw, a.dpi);
                (x >= l - p(12) && x <= r + p(12)).then(|| Act::Volume(slider_value(x, l, r), *src))
            }
            Row::Item(_, _, cmd) => Some(Act::Cmd(cmd.clone())),
            Row::Arrange(_) => Some(Act::Arr(x, y)),
            Row::Toggle { key, name, on_when, default, .. } => {
                let on = is_on(sys::dword(HKEY_CURRENT_USER, key, name), *on_when, *default);
                Some(Act::Flip(key, name, if on { 1 - on_when } else { *on_when }))
            }
            Row::Wifi(n, _) => Some(Act::Wifi(n.clone())),
            Row::Menu(e) => Some(Act::Menu(e.clsid.clone(), !e.on)),
            Row::Adapter(ad, _) => Some(Act::Adapter(ad.name.clone())),
            Row::Switch(_, _, op) => Some(Act::Do(*op)),
            Row::Info(..) | Row::Header(_) => None,
        }
    })
}

/// Ends the confirmation of a display change: `keep` saves the mode, otherwise the saved one comes back.
unsafe fn finish_confirm(hwnd: HWND, keep: bool) {
    unsafe {
        KillTimer(hwnd, 1);
        APP.with_borrow_mut(|a| a.pending = 0);
        match (keep, display::current()) {
            (true, Some(m)) => {
                display::apply(m, true);
            }
            _ => display::revert(),
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

/// The rows that act on a click (the others open a list, see `choose`).
unsafe fn display_or_mute(_hwnd: HWND, op: Op) {
    match op {
        Op::Mute => audio::set_mute(false, !audio::muted(false).unwrap_or(false)),
        Op::MicMute => audio::set_mute(true, !audio::muted(true).unwrap_or(false)),
        Op::Primary => drop(display::make_primary()),
        Op::Hdr => {
            if let Some(on) = display::hdr() {
                display::set_hdr(!on);
            }
        }
        Op::Bt => {
            if let Some(on) = bt::state().bt {
                bt::set_bluetooth(!on, ping);
            }
        }
        Op::Air => {
            if let Some(on) = bt::state().air {
                bt::set_airplane(!on, ping);
            }
        }
        Op::Hot => {
            if let Some(on) = hotspot::state().on {
                hotspot::set(!on, ping);
            }
        }
        Op::HotName => unsafe { open_prompt(_hwnd, Prompt::HotName) },
        Op::HotPass => unsafe { open_prompt(_hwnd, Prompt::HotPass) },
        Op::Proxy => unsafe { open_prompt(_hwnd, Prompt::Proxy(false)) },
        Op::Pac => unsafe { open_prompt(_hwnd, Prompt::Proxy(true)) },
        Op::GlassAccent => winrust_common::glass::set_accent_tint(!winrust_common::glass::accent_tint()), // winrust-rt
        Op::StartTileGlass => winrust_common::style::set_start_tile_glass(!winrust_common::style::start_tile_glass()), // winrust-rt
        Op::StartTileRound => winrust_common::style::set_start_tile_round(!winrust_common::style::start_tile_round()), // winrust-rt
        Op::Start81SeeThrough => winrust_common::style::set_start81_see_through(!winrust_common::style::start81_see_through()), // winrust-rt
        Op::StartLaunchAnimation => winrust_common::style::set_start_opt("launch-animation", !winrust_common::style::start_opt("launch-animation")),
        Op::StartLaunchMaximized => winrust_common::style::set_start_opt("launch-maximized", !winrust_common::style::start_opt("launch-maximized")),
        Op::Charms | Op::CharmsEdges | Op::CharmsCorners => {
            // winrust-rt: the charms' switches (charms.txt)
            let (on, edges, corners) = winrust_common::style::charms();
            match op {
                Op::Charms => winrust_common::style::set_charms(!on, edges, corners),
                Op::CharmsEdges if on => winrust_common::style::set_charms(on, !edges, corners),
                Op::CharmsCorners if on => winrust_common::style::set_charms(on, edges, !corners),
                _ => {}
            }
        }
        Op::FastEdgePrev => winrust_common::style::set_fast_edge_prev(!winrust_common::style::fast_edge_prev()), // winrust-rt
        Op::ReduceMotion => winrust_common::style::set_reduce_motion(!winrust_common::style::reduce_motion()),
        Op::QuickReorder => winrust_common::style::set_quick_reorder(!winrust_common::style::quick_reorder()),
        Op::ConfirmBluetoothPin => winrust_common::style::set_confirm_bluetooth_pin(!winrust_common::style::confirm_bluetooth_pin()),
        Op::TrayRestore => winrust_common::style::set_tray_restore(!winrust_common::style::tray_restore()),
        Op::TouchBack => winrust_common::touch::set_back_button(!winrust_common::touch::back_button()),
        Op::TouchAllFields => winrust_common::touch::set_all_fields(!winrust_common::touch::all_fields()),
        Op::NativeDesktop => winrust_common::style::set_native_desktop(!winrust_common::style::native_desktop()),
        Op::BarBell => {
            let cur = topbar_flag_on("topbar-no-bell.txt", 0);
            set_topbar_flag("topbar-no-bell.txt", if cur { 0 } else { 1 }, 0); // bell ON means NoBell = 0
        }
        Op::QuickCharmPane => {
            let cur = topbar_flag_on("topbar-quick-charm-settings.txt", 1);
            set_topbar_flag("topbar-quick-charm-settings.txt", if cur { 0 } else { 1 }, 1);
        }
        Op::TileNames => {
            let cur = topbar_flag_on("topbar-tile-names.txt", 1);
            set_topbar_flag("topbar-tile-names.txt", if cur { 0 } else { 1 }, 1);
        }
        Op::SearchCharmBtn => {
            let cur = topbar_flag_on("topbar-search-charm.txt", 1);
            set_topbar_flag("topbar-search-charm.txt", if cur { 0 } else { 1 }, 1); // default 1 removes file
        }
        Op::StockTaskViewBtn => {
            let cur = topbar_flag_on("topbar-stock-taskview.txt", 0);
            set_topbar_flag("topbar-stock-taskview.txt", if cur { 0 } else { 1 }, 0);
        }
        Op::StockAltTabBtn => {
            let cur = topbar_flag_on("topbar-stock-alttab.txt", 0);
            set_topbar_flag("topbar-stock-alttab.txt", if cur { 0 } else { 1 }, 0);
        }
        Op::WarmShell => winrust_common::style::set_warm_shell(!winrust_common::style::warm_shell()),
        Op::StartDesktop => winrust_common::style::set_start_as_desktop(!winrust_common::style::start_as_desktop()),
        Op::GlassPart(i) => {
            if let Some(&p) = winrust_common::glass::PARTS.get(i as usize) {
                winrust_common::glass::set_part_on(p, !winrust_common::glass::part_on(p));
            }
        }
        _ => {}
    }
}

static MAIN: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const WM_NOTE: u32 = 0x8000 + 3; // WM_APP + 3: lParam is a Box<String> for the bottom bar
const WM_REFRESH: u32 = 0x8000 + 4; // WM_APP + 4: a thread finished, read the page again

/// Asks the window (from any thread) to read the page again.
fn ping() {
    unsafe { PostMessageW(MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND, WM_REFRESH, 0, 0) };
}

/// Shows `s` in the bottom bar and reads the page again (from any thread).
fn note(s: String) {
    let b = Box::into_raw(Box::new(s));
    if unsafe { PostMessageW(MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND, WM_NOTE, 0, b as isize) } == 0 {
        drop(unsafe { Box::from_raw(b) });
    }
}

/// Reads the rows of the page on screen again (not while a list is open or something is being dragged). The rows are read
/// outside the borrow of the state: the Win32/COM calls that read them can run the window procedure (STA message pumping).
unsafe fn refresh_page(hwnd: HWND) {
    unsafe {
        let (page, busy, mut apps) = APP.with_borrow_mut(|a| (a.page, a.pick.is_some() || a.drag.is_some() || a.arr.is_some(), a.apps.take()));
        let (rows, layout) = if busy { (None, None) } else { (dynamic(page, &mut apps), (page == 0).then(display::layout)) };
        APP.with_borrow_mut(|a| {
            a.apps = apps;
            if let Some(l) = layout {
                a.layout = l;
            }
            if let Some(rows) = rows {
                if let Some(p) = a.pages.get_mut(page) {
                    p.rows = rows;
                }
                a.hover = a.hover.filter(|&i| a.pages.get(a.page).is_some_and(|p| i < p.rows.len()));
            }
        });
        clamp_scroll(hwnd, 0);
        InvalidateRect(hwnd, null(), 0);
    }
}

/// Opens page `i` (the pages that change by themselves are read fresh).
unsafe fn goto(hwnd: HWND, i: usize) {
    unsafe {
        close_prompt(hwnd);
        APP.with_borrow_mut(|a| {
            (a.pick, a.armed) = (None, None);
            (a.page, a.scroll, a.hover) = (i, 0, None);
            if i == APPS_PAGE {
                a.apps = None; // read the programs again
            }
        });
        match i {
            NET_PAGE => {
                wifi::scan();
                hotspot::refresh(ping);
            }
            BT_PAGE => bt::refresh(ping),
            2 => {
                if ext::TEMP_BYTES.load(std::sync::atomic::Ordering::Relaxed) == u64::MAX {
                    ext::measure_temp(ping);
                }
            }
            _ => {}
        }
        refresh_page(hwnd);
    }
}

fn once_more(label: &str) -> bool {
    APP.with_borrow_mut(|a| {
        let again = a.armed.as_deref() == Some(label);
        a.armed = if again { None } else { Some(label.to_string()) };
        again
    })
}

/// What a click on an `Item` row does.
unsafe fn run_cmd(hwnd: HWND, label: &str, cmd: Cmd) {
    unsafe {
        let say = |m: String| APP.with_borrow_mut(|a| a.msg = Some(m));
        match cmd {
            // destructive ones need a second click on the same row
            Cmd::Uninstall(c) => {
                if once_more(label) {
                    say(if ext::uninstall(&c) { tf!("Запущено удаление «{}»", "Uninstalling \"{}\"", ja: "「{}」をアンインストールしています", pt: "Desinstalando \"{}\"", zh: "正在卸载“{}”", label) } else { tf!("Не удалось запустить удаление «{}»", "Could not start uninstalling \"{}\"", ja: "「{}」のアンインストールを開始できませんでした", pt: "Não foi possível iniciar a desinstalação de \"{}\"", zh: "无法开始卸载“{}”", label) });
                }
            }
            Cmd::BtUnpair(id) => {
                if once_more(label) {
                    bt::unpair(id, ping);
                }
            }
            c => {
                APP.with_borrow_mut(|a| a.armed = None);
                match c {
                    Cmd::Vpn(v) => {
                        let name = v.name.clone();
                        if v.on {
                            std::thread::spawn(move || {
                                ext::hang_up(&name);
                                note(tf!("VPN «{}» отключён", "VPN \"{}\" disconnected", ja: "VPN「{}」を切断しました", pt: "VPN \"{}\" desconectada", zh: "VPN“{}”已断开", name));
                            });
                        } else {
                            say(tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", name));
                            std::thread::spawn(move || note(ext::dial(&name, v.pbk.as_deref()).map_or_else(|e| e, |_| tf!("VPN «{}» подключён", "VPN \"{}\" connected", ja: "VPN「{}」に接続しました", pt: "VPN \"{}\" conectada", zh: "VPN“{}”已连接", name))));
                        }
                    }
                    Cmd::CleanTemp => {
                        say(t!("Очистка…", "Cleaning…", ja: "クリーンアップ中…", pt: "Limpando…", zh: "正在清理…").into());
                        ext::clean_temp(note);
                    }
                    Cmd::Wallpaper => {
                        if sys::pick_wallpaper(hwnd).is_ok() {
                            let name = sys::wallpaper_name();
                            APP.with_borrow_mut(|a| {
                                if let Some(p) = a.pages.get_mut(7) {
                                    for row in &mut p.rows {
                                        if let Row::Item(l, _, Cmd::Wallpaper) = row {
                                            *l = name.clone();
                                        }
                                    }
                                }
                            });
                            say(t!("Обои изменены", "Wallpaper changed", ja: "壁紙を変更しました", pt: "Plano de fundo alterado", zh: "壁纸已更改").into());
                        }
                    }
                    Cmd::EmptyBin => {
                        if ext::empty_bin(hwnd) {
                            say(t!("Корзина очищена", "Recycle Bin emptied", ja: "ごみ箱を空にしました", pt: "Lixeira esvaziada", zh: "回收站已清空").into());
                        }
                    }
                    Cmd::BtPair(id) => {
                        say(t!("Сопряжение…", "Pairing…", ja: "ペアリング中…", pt: "Pareando…", zh: "正在配对…").into());
                        bt::pair(id, ping);
                    }
                    Cmd::BtScan => {
                        bt::scan(ping);
                        ping();
                    }
                    Cmd::BtFiles(arg) => {
                        if std::process::Command::new("fsquirt.exe").arg(arg).spawn().is_err() {
                            say(t!("Мастер передачи файлов Bluetooth (fsquirt.exe) не найден", "The Bluetooth file transfer wizard (fsquirt.exe) was not found", ja: "Bluetooth ファイル転送ウィザード (fsquirt.exe) が見つかりません", pt: "O assistente de transferência de arquivos Bluetooth (fsquirt.exe) não foi encontrado", zh: "找不到蓝牙文件传输向导（fsquirt.exe）").into());
                        }
                    }
                    Cmd::Check => {
                        wu::check(ping);
                        ping();
                    }
                    Cmd::AppsSort => {
                        BY_DATE.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
                        ping();
                    }
                    Cmd::Install => {
                        wu::install(ping);
                        ping();
                    }
                    Cmd::Uninstall(_) | Cmd::BtUnpair(_) => {}
                }
            }
        }
        refresh_page(hwnd);
    }
}

thread_local! {
    static SET_WHEEL_REM: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static PICK_WHEEL_REM: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

fn pick_wheel_items(delta: i32) -> i32 {
    // Each notch = 1 item; fractional touchpad deltas accumulate instead of jumping 1 item on every micro-tick.
    let mut rem = PICK_WHEEL_REM.get();
    rem -= (delta as f32) * (1.0 / 120.0);
    let whole = rem.trunc() as i32;
    rem -= whole as f32;
    PICK_WHEEL_REM.set(rem);
    whole
}

unsafe fn page_wheel_px(delta: i32) -> i32 {
    let mut rem = SET_WHEEL_REM.get();
    let whole = winrust_common::scroll::wheel_scroll_px(&mut rem, delta, ROW_H as f32);
    SET_WHEEL_REM.set(rem);
    whole
}

/// Scrolls the rows by `by` logical px, keeping them inside their range (also after a resize).
unsafe fn clamp_scroll(hwnd: HWND, by: i32) {
    unsafe {
        let rc = client_frame::body(hwnd);
        APP.with_borrow_mut(|a| {
            let n = a.pages.get(a.page).map_or(0, |p| p.rows.len());
            a.scroll = (a.scroll + by).clamp(0, max_scroll(n, rc.bottom * 96 / a.dpi.max(1)));
        });
    }
}

/// The floating bar at the bottom of the content column and, inside it, the text field of a prompt (device px).
fn bar(cw: i32, ch: i32, dpi: i32) -> (RECT, RECT) {
    let p = |v: i32| v * dpi / 96;
    let (cl, cr) = col(cw, dpi);
    let w = (cr - cl).min(p(620));
    let l = cl + (cr - cl - w) / 2;
    let r = RECT { left: l, top: ch - p(78), right: l + w, bottom: ch - p(24) };
    let e = RECT { left: r.left + w * 11 / 20, top: r.top + p(12), right: r.right - p(12), bottom: r.bottom - p(12) };
    (r, e)
}

const WM_EDIT_KEY: u32 = 0x8000 + 2; // WM_APP + 2: Enter or Esc in the prompt's field (wParam = the key)
const EM_LIMITTEXT: u32 = 0xC5;
const EM_SETSEL: u32 = 0xB1;
const EM_SETMARGINS: u32 = 0xD3;
static EDIT_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The field's own procedure, which keeps Enter and Esc (a single-line edit only beeps at them) for the window.
unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_SETFOCUS {
            winrust_common::touch::field_focus();
        }
        match msg {
            WM_KEYDOWN if wp == VK_RETURN as usize || wp == VK_ESCAPE as usize => {
                PostMessageW(GetParent(h), WM_EDIT_KEY, wp, 0); // posted: the field is destroyed there
                0
            }
            WM_CHAR if wp == 13 || wp == 27 => 0,
            _ => CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(EDIT_PROC.load(std::sync::atomic::Ordering::Relaxed)), h, msg, wp, lp),
        }
    }
}

unsafe fn close_prompt(hwnd: HWND) {
    unsafe {
        let ed = APP.with_borrow_mut(|a| {
            a.prompt = None;
            std::mem::take(&mut a.edit)
        });
        if ed != 0 {
            SetWindowTextW(ed as HWND, wide("").as_ptr());
            DestroyWindow(ed as HWND);
            SetFocus(hwnd);
            reglass(hwnd); // winrust-rt: no edit box now: the glass may come back
        }
    }
}

/// Shows the prompt with an empty text field (hidden characters for a password).
unsafe fn open_prompt(hwnd: HWND, pr: Prompt) {
    unsafe {
        close_prompt(hwnd);
        let key = matches!(pr, Prompt::Key(..) | Prompt::EapPass(..) | Prompt::HotPass);
        let limit = match pr {
            Prompt::Ssid => 32,
            Prompt::Proxy(_) => 300,
            Prompt::EapUser(_) => 64,
            Prompt::HotName => 32,
            Prompt::HotPass => 63,
            _ => 128,
        };
        let rc = client_frame::body(hwnd);
        let (dpi, font) = APP.with_borrow(|a| (a.dpi, a.fonts[0]));
        let (_, e) = bar(rc.right, rc.bottom, dpi);
        let style = WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32 | if key { ES_PASSWORD as u32 } else { 0 };
        let ed = CreateWindowExW(0, wide("EDIT").as_ptr(), null(), style, e.left, e.top + client_frame::height(), e.right - e.left, e.bottom - e.top, hwnd, null_mut(), GetModuleHandleW(null()), null());
        if ed.is_null() {
            return;
        }
        SendMessageW(ed, WM_SETFONT, font as usize, 0);
        SendMessageW(ed, EM_LIMITTEXT, limit, 0);
        SendMessageW(ed, EM_SETMARGINS, 3, (6 * dpi / 96 * 0x10001) as isize); // left and right
        EDIT_PROC.store(SetWindowLongPtrW(ed, GWLP_WNDPROC, edit_proc as *const () as isize), std::sync::atomic::Ordering::Relaxed);
        SetFocus(ed);
        APP.with_borrow_mut(|a| (a.prompt, a.edit, a.msg) = (Some(pr), ed as isize, None));
        reglass(hwnd); // winrust-rt: an edit box now: solid under Windows' blur
        InvalidateRect(hwnd, null(), 0);
    }
}

/// The field's text; the buffer it passed through is wiped (it may be a password).
unsafe fn edit_text(ed: isize) -> String {
    unsafe {
        let mut buf = vec![0u16; 320];
        let n = GetWindowTextW(ed as HWND, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let s = String::from_utf16_lossy(&buf[..n]);
        buf.fill(0);
        s
    }
}

/// A connection was started: the bottom bar says so until its result comes (or 30 s pass).
unsafe fn start_wait(hwnd: HWND, ssid: String, profile: String, new: bool) {
    unsafe {
        APP.with_borrow_mut(|a| {
            a.msg = Some(tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", ssid));
            a.connecting = Some((ssid, profile, new));
        });
        SetTimer(hwnd, 3, 30_000, None);
    }
}

/// A new network: saves its profile and connects, or shows why not.
unsafe fn add_network(hwnd: HWND, n: &wifi::Net, sec: wifi::Sec, key: &str, hidden: bool) -> bool {
    unsafe {
        match wifi::add_and_connect(&n.ssid, &n.raw, sec, key, hidden, Some(&n.iface)) {
            Ok(p) => {
                close_prompt(hwnd);
                start_wait(hwnd, n.ssid.clone(), p, true);
                true
            }
            Err(e) => {
                APP.with_borrow_mut(|a| a.msg = Some(e));
                false
            }
        }
    }
}

/// Enter in the prompt: the hidden network's name leads to its password; a password saves the network and connects.
unsafe fn submit_prompt(hwnd: HWND) {
    unsafe {
        let ed = APP.with_borrow(|a| a.edit);
        let mut s = edit_text(ed);
        match APP.with_borrow_mut(|a| a.prompt.take()) {
            Some(Prompt::Ssid) if s.trim().is_empty() || s.len() > 32 => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Ssid), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节").into())));
            }
            Some(Prompt::Ssid) => {
                let n = wifi::Net { raw: s.as_bytes().to_vec(), ssid: s.clone(), quality: 0, connected: false, profile: None, sec: Some(wifi::Sec::Wpa2 { tkip: false }), eap: None, iface: std::mem::zeroed() };
                open_prompt(hwnd, Prompt::Key(n, true));
            }
            Some(Prompt::Proxy(pac)) => {
                let v = s.trim().to_string();
                if if pac { ext::valid_pac(&v) } else { ext::valid_proxy(&v) } {
                    ext::set_proxy(pac, &v);
                    close_prompt(hwnd);
                    refresh_page(hwnd);
                } else {
                    APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Proxy(pac)), Some(t!("Неверный адрес", "Not a valid address", ja: "無効なアドレスです", pt: "Endereço inválido", zh: "地址无效").into())));
                }
            }
            Some(Prompt::HotName) if !hotspot::valid_ssid(&s) => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::HotName), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节").into())));
            }
            Some(Prompt::HotPass) if !hotspot::valid_pass(&s) => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::HotPass), Some(t!("Пароль: от 8 до 63 символов латиницей", "Password: 8 to 63 ASCII characters", ja: "パスワード: ASCII 8 ～ 63 文字", pt: "Senha: de 8 a 63 caracteres ASCII", zh: "密码：8 到 63 个 ASCII 字符").into())));
                SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
            }
            Some(Prompt::HotName) => {
                close_prompt(hwnd);
                hotspot::configure(Some(s.trim().to_string()), None, ping);
            }
            Some(Prompt::HotPass) => {
                close_prompt(hwnd);
                hotspot::configure(None, Some(s.clone()), ping);
            }
            Some(Prompt::EapUser(n)) if s.trim().is_empty() => APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::EapUser(n)), Some(t!("Введите имя пользователя", "Enter the user name", ja: "ユーザー名を入力してください", pt: "Digite o nome de usuário", zh: "输入用户名").into()))),
            Some(Prompt::EapUser(n)) => open_prompt(hwnd, Prompt::EapPass(n, s.trim().to_string())),
            Some(Prompt::EapPass(n, user)) => match wifi::add_eap_and_connect(&n.ssid, &n.raw, n.eap.unwrap_or("WPA2"), &user, &s, false, Some(&n.iface)) {
                Ok(profile) => {
                    close_prompt(hwnd);
                    start_wait(hwnd, n.ssid.clone(), profile, true);
                }
                Err(e) => {
                    APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::EapPass(n, user)), Some(e)));
                    SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
                }
            },
            Some(Prompt::Key(n, hidden)) => {
                let sec = if hidden && s.is_empty() { wifi::Sec::Open } else { n.sec.unwrap_or(wifi::Sec::Wpa2 { tkip: false }) };
                if !add_network(hwnd, &n, sec, &s, hidden) {
                    APP.with_borrow_mut(|a| a.prompt = Some(Prompt::Key(n, hidden)));
                    SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
                }
            }
            None => {}
        }
        s.as_bytes_mut().fill(0);
        InvalidateRect(hwnd, null(), 0);
    }
}

/// A click on a Wi-Fi network.
unsafe fn wifi_click(hwnd: HWND, n: wifi::Net) {
    unsafe {
        close_prompt(hwnd);
        match (&n.profile, n.sec) {
            _ if n.connected => APP.with_borrow_mut(|a| a.msg = Some(t!("Отключить или забыть: правая кнопка мыши", "Disconnect or forget: right click", ja: "切断または削除: 右クリック", pt: "Desconectar ou esquecer: botão direito", zh: "断开或忘记：右键").into())),
            (Some(p), _) => {
                if wifi::connect(p, &n.iface) {
                    start_wait(hwnd, n.ssid.clone(), p.clone(), false);
                }
            }
            (None, Some(s)) if !s.needs_key() => drop(add_network(hwnd, &n, s, "", false)),
            (None, Some(_)) => open_prompt(hwnd, Prompt::Key(n, false)),
            (None, None) if n.eap.is_some() => open_prompt(hwnd, Prompt::EapUser(n)),
            (None, None) => APP.with_borrow_mut(|a| a.msg = Some(t!("Эта сеть входит сертификатом: такие сети не поддерживаются", "This network signs in with a certificate: not supported", ja: "このネットワークは証明書でサインインします: 非対応です", pt: "Esta rede entra com um certificado: sem suporte", zh: "此网络使用证书登录：不支持").into())),
        }
        SetTimer(hwnd, 2, 1500, None); // look again soon: the list changes as the connection goes
    }
}

/// Right click on a saved network: disconnect / connect, forget.
unsafe fn wifi_menu(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let hit = APP.with_borrow(|a| {
            (x >= a.dpi * SIDE / 96).then(|| row_at_scrolled(a, y)).flatten().and_then(|i| match a.pages.get(a.page)?.rows.get(i)? {
                Row::Wifi(n, _) if n.profile.is_some() => Some(n.clone()),
                _ => None,
            })
        });
        let Some(n) = hit else { return };
        let Some(profile) = n.profile.clone() else { return };
        let (on, off, forget) = (wide(t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接")), wide(t!("Отключить", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接")), wide(t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络")));
        let m = CreatePopupMenu();
        AppendMenuW(m, MF_STRING, 1, if n.connected { off.as_ptr() } else { on.as_ptr() });
        AppendMenuW(m, MF_STRING, 2, forget.as_ptr());
        let mut pt = POINT { x, y: y + client_frame::height() };
        ClientToScreen(hwnd, &mut pt);
        let cmd = winrust_common::menu::track(hwnd, m, pt.x, pt.y) as i32; // the shared WinRust menu
        DestroyMenu(m);
        match cmd {
            1 if n.connected => drop(wifi::disconnect()),
            1 => wifi_click(hwnd, n),
            2 => drop(wifi::forget(&profile)),
            _ => return,
        }
        SetTimer(hwnd, 2, 1500, None);
        InvalidateRect(hwnd, null(), 0);
    }
}

fn touch_press() -> bool {
    unsafe { GetMessageExtraInfo() as usize & 0xFFFF_FF00 == 0xFF51_5700 }
}

unsafe fn do_click(hwnd: HWND, x: i32, y: i32, cw: i32) {
    unsafe {
    let rc = RECT { left: 0, top: 0, right: cw, bottom: 0 };
    match click(x, y, cw) {
        Some(Act::Do(Op::Radio)) => {
            wifi::set_radio(!RADIO.get().is_some_and(|r| r.0));
            SetTimer(hwnd, 2, 1500, None);
        }
        Some(Act::Do(Op::Hidden)) => open_prompt(hwnd, Prompt::Ssid),
        Some(Act::Do(op)) => {
            display_or_mute(hwnd, op);
            if matches!(op, Op::BarBell | Op::QuickCharmPane | Op::SearchCharmBtn | Op::StockTaskViewBtn | Op::StockAltTabBtn | Op::WarmShell | Op::StartDesktop) {
                refresh_page(hwnd);
            }
        }
        Some(Act::Pick(op, row)) => open_pick(hwnd, op, row),
        Some(Act::Menu(clsid, on)) => {
            menu::set(&clsid, on);
            refresh_page(hwnd);
        }
        Some(Act::Volume(v, src)) => {
            audio::set_volume(src, v);
            SetCapture(hwnd);
            APP.with_borrow_mut(|a| a.drag = Some(src));
        }
        Some(Act::Cmd(cmd)) => {
            let label = APP.with_borrow(|a| row_at_scrolled(a, y).and_then(|i| match a.pages.get(a.page)?.rows.get(i)? {
                Row::Item(l, ..) => Some(l.clone()),
                _ => None,
            }));
            run_cmd(hwnd, &label.unwrap_or_default(), cmd);
        }
        Some(Act::Arr(x, y)) => {
            let started = APP.with_borrow_mut(|a| {
                let bx = arr_box(a, rc.right)?;
                let (px, py) = arr_map(&a.layout, bx).desk(x, y);
                let i = a.layout.iter().position(|m| px >= m.x && px < m.x + m.w && py >= m.y && py < m.y + m.h)?;
                let m = a.layout[i];
                a.arr = Some(ArrDrag { idx: i, grab: (px - m.x, py - m.y), cur: (m.x, m.y), moved: false });
                Some(())
            });
            if started.is_some() {
                SetCapture(hwnd);
            }
        }
        Some(Act::Page(i)) => goto(hwnd, i),
        Some(Act::Flip(k, n, v)) => {
            if sys::set_hkcu_dword(k, n, v) {
                if k == PERSONALIZE {
                    sys::announce_theme();
                } else if k == ext::INET {
                    ext::proxy_changed();
                }
            }
        }
        Some(Act::Wifi(n)) => wifi_click(hwnd, n),
        Some(Act::Adapter(name)) => {
            EXPANDED.with_borrow_mut(|e| *e = if e.as_deref() == Some(name.as_str()) { None } else { Some(name) });
            refresh_page(hwnd);
        }
        None => {}
    }
    InvalidateRect(hwnd, null(), 0);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if matches!(msg, WM_PAINT | WM_NCPAINT | WM_NCACTIVATE | WM_PRINTCLIENT | WM_SETTINGCHANGE | WM_STYLECHANGED | WM_DWMCOMPOSITIONCHANGED | WM_MOUSEMOVE | WM_NCMOUSEMOVE) {
            let mut clip = RECT::default();
            let clip_ok = GetUpdateRect(hwnd, &mut clip, 0);
            winrust_common::trace::log("settings", &format!("app> {} hwnd=0x{:x} wp=0x{wp:x} lp=0x{lp:x} update_ok={clip_ok} update={},{},{},{}", winrust_common::trace::message_name(msg), hwnd as isize, clip.left, clip.top, clip.right, clip.bottom));
        }
        let body_y = || (lp >> 16) as i16 as i32 - client_frame::height();
        if msg == winrust_common::style::msg() {
            winrust_common::style::reload(); // the style changed in the topbar menu: repaint in it
            frame(hwnd);
            reglass(hwnd); // winrust-rt: and the glass (it may be what changed)
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        match msg {
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            // winrust-rt: WinRust's own blur shows the wallpaper under the window: moved, it shows another part. The live
            // blur captures the screen for it, so that waits for the end of the move (WM_EXITSIZEMOVE).
            WM_MOVE => {
                let live = winrust_common::glass::effective() == winrust_common::glass::Glass::Live;
                if !live && APP.with(|c| c.try_borrow().is_ok_and(|a| a.own_glass)) {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_EXITSIZEMOVE => {
                if APP.with(|c| c.try_borrow().is_ok_and(|a| a.own_glass)) {
                    winrust_common::glass::live_capture(hwnd); // the live blur: what is below it at its new place
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_SIZE | WM_SETTINGCHANGE => {
                if msg == WM_SETTINGCHANGE {
                    reglass(hwnd); // winrust-rt: Windows' transparency switch or the wallpaper changed
                }
                clamp_scroll(hwnd, 0);
                let (ed, dpi) = APP.with_borrow(|a| (a.edit, a.dpi));
                if ed != 0 {
                    let rc = client_frame::body(hwnd);
                    let (_, e) = bar(rc.right, rc.bottom, dpi);
                    MoveWindow(ed as HWND, e.left, e.top + client_frame::height(), e.right - e.left, e.bottom - e.top, 1);
                }
                InvalidateRect(hwnd, null(), 0); // a changed theme repaints in it
                0
            }
            WM_CTLCOLOREDIT => {
                let t = theme();
                SetTextColor(wp as HDC, t.fg);
                SetBkColor(wp as HDC, t.bg);
                let b = CreateSolidBrush(t.bg);
                let old = APP.with_borrow_mut(|a| std::mem::replace(&mut a.brush, b as isize));
                if old != 0 {
                    DeleteObject(old as _);
                }
                b as LRESULT
            }
            WM_EDIT_KEY => {
                if wp == VK_RETURN as usize {
                    submit_prompt(hwnd);
                } else {
                    close_prompt(hwnd);
                    APP.with_borrow_mut(|a| a.msg = None);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            wifi::WM_WIFI => {
                if wp as i32 == wlan_notification_acm_connection_complete && lp != 0 {
                    let (reason, profile) = *Box::from_raw(lp as *mut (u32, String));
                    // only the connection this window started: Windows also reports its own automatic ones
                    if let Some((ssid, prof, new)) = APP.with_borrow_mut(|a| a.connecting.take_if(|c| c.1 == profile)) {
                        KillTimer(hwnd, 3);
                        let m = (reason != 0).then(|| {
                            if new {
                                wifi::forget(&prof); // a wrong password is not kept: the next click asks again
                            }
                            tf!("Не удалось подключиться к «{}»: {}", "Could not connect to \"{}\": {}", ja: "「{}」に接続できませんでした: {}", pt: "Não foi possível conectar a \"{}\": {}", zh: "无法连接到“{}”：{}", ssid, wifi::reason_text(reason))
                        });
                        APP.with_borrow_mut(|a| a.msg = m);
                    }
                }
                if APP.with_borrow(|a| a.page == NET_PAGE) {
                    refresh_page(hwnd);
                }
                0
            }
            WM_NOTE => {
                let m = *Box::from_raw(lp as *mut String);
                APP.with_borrow_mut(|a| a.msg = Some(m));
                refresh_page(hwnd);
                0
            }
            WM_REFRESH => {
                if let Some(m) = bt::take_note() {
                    APP.with_borrow_mut(|a| a.msg = Some(m));
                }
                refresh_page(hwnd);
                0
            }
            WM_TIMER if wp == 3 => {
                KillTimer(hwnd, 3);
                if let Some((ssid, ..)) = APP.with_borrow_mut(|a| a.connecting.take()) {
                    APP.with_borrow_mut(|a| a.msg = Some(tf!("«{}» не ответила за 30 с", "\"{}\" did not answer in 30 s", ja: "「{}」が 30 秒以内に応答しませんでした", pt: "\"{}\" não respondeu em 30 s", zh: "“{}”在 30 s 内未响应", ssid)));
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_TIMER if wp == 4 => {
                if APP.with_borrow(|a| a.pick.as_ref().is_none_or(|pk| pk.t0.elapsed().as_millis() > 220)) {
                    KillTimer(hwnd, 4);
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_MOUSEWHEEL if APP.with_borrow(|a| a.pick.is_some()) => {
                // The wheel scrolls an open list instead of the page (proportional, fractional remainder kept).
                let whole = pick_wheel_items((wp >> 16) as u16 as i16 as i32);
                if whole != 0 {
                    APP.with_borrow_mut(|a| {
                        if let Some(pk) = a.pick.as_mut() {
                            let max = pk.items.len().saturating_sub(PICK_MAX) as i32;
                            pk.top = (pk.top as i32 + whole).clamp(0, max.max(0)) as usize;
                        }
                    });
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let by = page_wheel_px((wp >> 16) as u16 as i16 as i32);
                if by != 0 {
                    let before = APP.with_borrow(|a| a.scroll);
                    clamp_scroll(hwnd, by);
                    if APP.with_borrow(|a| a.scroll) != before {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                0
            }
            WM_TIMER if wp == 2 => {
                if IsIconic(hwnd) != 0 {
                    SetTimer(hwnd, 2, 4000, None);
                    return 0; // no COM, WLAN, RAS or audio refresh while the window is minimised
                }
                let (page, n) = APP.with_borrow_mut(|a| {
                    a.ticks += 1;
                    (a.page, a.ticks)
                });
                if page == NET_PAGE && n % 8 == 0 {
                    wifi::scan(); // about every 30 s; the result arrives as an event
                }
                if page == BT_PAGE {
                    bt::refresh(ping);
                }
                if page != APPS_PAGE {
                    refresh_page(hwnd); // the pages whose values change by themselves
                }
                SetTimer(hwnd, 2, 4000, None);
                0
            }
            WM_TIMER => {
                // the countdown of an unconfirmed display change: at 0 it goes back by itself
                if APP.with_borrow_mut(|a| (a.pending > 0).then(|| a.pending -= 1).is_some_and(|_| a.pending == 0)) {
                    finish_confirm(hwnd, false);
                } else {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, body_y());
                let panning = APP.with_borrow_mut(|a| {
                    let Some(p) = a.pan.as_mut() else { return false };
                    if !p.moved && (x - p.x).abs() + (y - p.y).abs() < a.dpi * 10 / 96 {
                        return false;
                    }
                    let became = !p.moved;
                    p.moved = true;
                    let before_scroll = a.scroll;
                    let before_top = a.pick.as_ref().map_or(0, |pk| pk.top);
                    if p.pick {
                        if let Some(pk) = a.pick.as_mut() {
                            let max = pk.items.len().saturating_sub(PICK_MAX) as i32;
                            pk.top = ((p.scroll - (y - p.y) * 96 / a.dpi.max(1)) / PICK_ROW).clamp(0, max) as usize;
                        }
                    } else {
                        let rc = client_frame::body(hwnd);
                        let n = a.pages.get(a.page).map_or(0, |pg| pg.rows.len());
                        a.scroll = (p.scroll - (y - p.y) * 96 / a.dpi.max(1)).clamp(0, max_scroll(n, rc.bottom * 96 / a.dpi.max(1)));
                    }
                    became || a.scroll != before_scroll || a.pick.as_ref().map_or(0, |pk| pk.top) != before_top
                });
                if panning {
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
                if let Some(src) = APP.with_borrow(|a| a.drag) {
                    let (rc, dpi) = (client_frame::body(hwnd), APP.with_borrow(|a| a.dpi));
                    let (l, r) = track(rc.right, dpi);
                    audio::set_volume(src, slider_value((lp & 0xFFFF) as i16 as i32, l, r));
                    InvalidateRect(hwnd, null(), 0);
                }
                if APP.with_borrow(|a| a.arr.is_some()) {
                    let rc = client_frame::body(hwnd);
                    APP.with_borrow_mut(|a| {
                        let Some(bx) = arr_box(a, rc.right) else { return };
                        let (px, py) = arr_map(&a.layout, bx).desk(x, y);
                        if let Some(d) = a.arr.as_mut() {
                            d.cur = (px - d.grab.0, py - d.grab.1);
                            let m = a.layout[d.idx];
                            d.moved |= (d.cur.0 - m.x).abs() + (d.cur.1 - m.y).abs() > 60;
                        }
                    });
                    InvalidateRect(hwnd, null(), 0);
                }
                let mut te = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut te);
                let rc = client_frame::body(hwnd);
                let over = APP.with_borrow_mut(|a| {
                    let it = pick_item(a, rc.right, rc.bottom, x, y);
                    let pk = a.pick.as_mut()?;
                    let old = pk.hover;
                    pk.hover = it.or(old);
                    Some(old != pk.hover)
                });
                if over.is_some() {
                    if over == Some(true) {
                        InvalidateRect(hwnd, null(), 0);
                    }
                    return 0; // rows under an open list do not light up
                }
                let changed = APP.with_borrow_mut(|a| {
                    let side = a.dpi * SIDE / 96;
                    let now = a.pages.get(a.page).and_then(|pg| (x >= side).then(|| row_at_scrolled(a, y)).flatten().filter(|&i| !matches!(pg.rows[i], Row::Info(..) | Row::Header(_) | Row::Arrange(_))));
                    std::mem::replace(&mut a.hover, now) != now
                });
                if changed {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_CAPTURECHANGED => {
                APP.with_borrow_mut(|a| a.pan = None);
                0
            }
            WM_MOUSELEAVE => {
                if APP.with_borrow_mut(|a| a.hover.take().is_some()) {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let pan = APP.with_borrow_mut(|a| a.pan.take());
                if let Some(p) = pan {
                    ReleaseCapture();
                    if p.moved {
                        return 0;
                    }
                    if p.pick {
                        let picked = APP.with_borrow_mut(|a| {
                            let rc = client_frame::body(hwnd);
                            let it = pick_item(a, rc.right, rc.bottom, p.x, p.y);
                            a.pick.take().map(|pk| it.map(|i| (pk.op, i)))
                        });
                        if let Some(Some((op, i))) = picked {
                            choose(hwnd, op, i);
                        }
                    } else {
                        let rc = client_frame::body(hwnd);
                        do_click(hwnd, p.x, p.y, rc.right);
                    }
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
                ReleaseCapture();
                let dropped = APP.with_borrow_mut(|a| {
                    a.drag = None;
                    a.arr.take().map(|d| (d, a.layout.clone()))
                });
                if let Some((d, mons)) = dropped {
                    let m = mons[d.idx];
                    if d.moved {
                        // flush against the nearest edge of another display; Windows refuses gaps and overlaps
                        let others: Vec<_> = mons.iter().enumerate().filter(|(j, _)| *j != d.idx).map(|(_, m)| *m).collect();
                        let (x, y) = display::snap(d.cur.0, d.cur.1, m.w, m.h, &others);
                        if (x, y) != (m.x, m.y) && !display::move_monitor(d.idx, x, y) {
                            APP.with_borrow_mut(|a| a.msg = Some(t!("Windows не приняла такое расположение", "Windows did not accept that arrangement", ja: "Windows がその配置を受け付けませんでした", pt: "O Windows não aceitou essa disposição", zh: "Windows 未接受该排列").into()));
                        }
                    } else {
                        display::select_monitor(d.idx); // a click picks the display the rows below act on
                    }
                    refresh_page(hwnd);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let rc = client_frame::body(hwnd);
                // an open list takes the click: an item is chosen, anywhere else only closes it
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, body_y());
                if touch_press() && APP.with_borrow(|a| a.pick.is_some()) {
                    let scroll = APP.with_borrow(|a| a.pick.as_ref().map_or(0, |pk| pk.top as i32 * PICK_ROW));
                    APP.with_borrow_mut(|a| a.pan = Some(Pan { pick: true, x, y, scroll, moved: false }));
                    SetCapture(hwnd);
                    return 0;
                }
                if let Some(picked) = APP.with_borrow_mut(|a| {
                    let it = pick_item(a, rc.right, rc.bottom, x, y);
                    a.pick.take().map(|pk| it.map(|i| (pk.op, i)))
                }) {
                    if let Some((op, i)) = picked {
                        choose(hwnd, op, i);
                    }
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
                // a visible floating bar owns its clicks; do not activate the row covered by it
                let on_bar = APP.with_borrow(|a| {
                    if a.pending == 0 && a.prompt.is_none() && a.msg.is_none() {
                        return false;
                    }
                    let (r, _) = bar(rc.right, rc.bottom, a.dpi);
                    x >= r.left && x < r.right && y >= r.top && y < r.bottom
                });
                if on_bar {
                    return 0;
                }
                // a finished Wi-Fi message goes with the next click; a prompt or a running connection keeps its own
                APP.with_borrow_mut(|a| {
                    if a.prompt.is_none() && a.connecting.is_none() {
                        a.msg = None;
                    }
                });
                let direct_drag = matches!(click(x, y, rc.right), Some(Act::Volume(..) | Act::Arr(..)));
                if touch_press() && !direct_drag {
                    let scroll = APP.with_borrow(|a| a.scroll);
                    APP.with_borrow_mut(|a| a.pan = Some(Pan { pick: false, x, y, scroll, moved: false }));
                    SetCapture(hwnd);
                    return 0;
                }
                do_click(hwnd, x, y, rc.right);
                0
            }
            WM_RBUTTONUP => {
                wifi_menu(hwnd, (lp & 0xFFFF) as i16 as i32, body_y());
                0
            }
            WM_KEYDOWN => {
                match wp as u16 {
                    VK_ESCAPE | VK_UP | VK_DOWN | VK_RETURN if APP.with_borrow(|a| a.pick.is_some()) => {
                        // keys in an open list: arrows move, Enter chooses, Esc closes
                        let key = wp as u16;
                        let go = APP.with_borrow_mut(|a| {
                            let pk = a.pick.as_mut()?;
                            let n = pk.items.len();
                            match key {
                                VK_UP | VK_DOWN => {
                                    let h = pk.hover.map_or(0, |h| if key == VK_UP { h.saturating_sub(1) } else { (h + 1).min(n - 1) });
                                    pk.hover = Some(h);
                                    pk.top = pk.top.min(h).max((h + 1).saturating_sub(PICK_MAX));
                                    None
                                }
                                VK_RETURN => a.pick.take().and_then(|pk| pk.hover.map(|h| (pk.op, h))),
                                _ => {
                                    a.pick = None;
                                    None
                                }
                            }
                        });
                        if let Some((op, i)) = go {
                            choose(hwnd, op, i);
                        }
                        InvalidateRect(hwnd, null(), 0);
                    }
                    VK_ESCAPE => {
                        if APP.with_borrow(|a| a.pending > 0) {
                            finish_confirm(hwnd, false);
                        } else if APP.with_borrow(|a| a.prompt.is_some()) {
                            close_prompt(hwnd);
                            InvalidateRect(hwnd, null(), 0);
                        } else {
                            DestroyWindow(hwnd);
                        }
                    }
                    VK_RETURN if APP.with_borrow(|a| a.pending > 0) => finish_confirm(hwnd, true),
                    k @ (VK_UP | VK_DOWN) => {
                        let to = APP.with_borrow(|a| if k == VK_UP { a.page.saturating_sub(1) } else { (a.page + 1).min(a.pages.len() - 1) });
                        goto(hwnd, to);
                        InvalidateRect(hwnd, null(), 0);
                    }
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                if APP.with_borrow(|a| a.pending > 0) {
                    display::revert(); // an unconfirmed mode must not strand the user with a blank screen
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn main() {
    winrust_common::pgo::init(); // winrust-rt: periodic PGO profile flush on instrumented builds
    let preview = std::env::args().nth(1).as_deref() == Some("--offscreen-frame");
    winrust_common::trace::start("settings");
    winrust_common::crash::install("rust-settings"); // winrust-rt: crash-rust-settings.log on a panic
    winrust_common::glass::set_app(winrust_common::glass::Part::Settings); // winrust-rt: its glass switch
    winrust_common::scrollbars::install(); // winrust-rt: dark scrollbars on every list or tree this thread makes (Windows before 1809)
    if std::env::args().nth(1).as_deref() == Some("--nightlight") {
        return ext::night_helper(); // the colour filter's background process, see ext.rs
    }
    // the bar's quick settings tile switches the same filter as the Display page
    if let [_, cmd, k] = &std::env::args().collect::<Vec<_>>()[..] && cmd == "--nightset" {
        return ext::set_night(k.parse().unwrap_or(0));
    }
    if !preview { audio::init(); }
    unsafe {
        let (mut token, mut input): (usize, windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput) = (0, std::mem::zeroed());
        input.GdiplusVersion = 1;
        windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut token, &input, null_mut()); // for the smooth rounded shapes
        SetProcessDPIAware();
        let dpi = winrust_common::dpi::system();
        if preview || winrust_common::glass::build() < 17763 {
            client_frame::enable(dpi);
        }
        let start = std::env::args().nth(1).map_or(0, |a| page_for(&a));
        let (pg, lay) = (pages(), display::layout()); // read before the borrow: COM calls inside can run the window procedure
        APP.with_borrow_mut(|a| (a.pages, a.page, a.dpi, a.layout) = (pg, start, dpi, lay));
        refresh_fonts();
        let (inst, class) = (GetModuleHandleW(null()), wide("WinRustSettings"));
        let wc = WNDCLASSW { style: 0, lpfnWndProc: Some(proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: LoadIconW(inst, 1 as _), hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: null_mut(), lpszMenuName: null(), lpszClassName: class.as_ptr() };
        RegisterClassW(&wc);
        let (ex, x) = if preview { (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, -20000) } else { (0, CW_USEDEFAULT) };
        let hwnd = CreateWindowExW(ex, class.as_ptr(), wide(t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置")).as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, if preview { 0 } else { CW_USEDEFAULT }, 940 * dpi / 96, 620 * dpi / 96, null_mut(), null_mut(), inst, null());
        if hwnd.is_null() { return; }
        if client_frame::enabled() { client_frame::init(hwnd); } else { frame(hwnd); }
        MAIN.store(hwnd as isize, std::sync::atomic::Ordering::Relaxed);
        if preview {
            if winrust_common::trace::enabled("settings") { reglass(hwnd); }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            reglass(hwnd);
            ShowWindow(hwnd, SW_SHOW);
            wifi::watch(hwnd);
            goto(hwnd, start); // reads the page fresh and starts what it needs (a Wi-Fi scan, the Bluetooth lists)
            SetTimer(hwnd, 2, 4000, None);
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_state_follows_value_and_default() {
        assert!(is_on(Some(0), 0, 1)); // dark theme: value 0 is "on"
        assert!(!is_on(Some(1), 0, 1));
        assert!(!is_on(None, 0, 1)); // no value: light theme
        assert!(!is_on(None, 1, 0)); // accent on title bars is off by default
    }

    #[test]
    fn rows_are_hit_by_position() {
        assert_eq!(row_at(10, 76, 52, 3), None); // above the first row
        assert_eq!(row_at(76, 76, 52, 3), Some(0));
        assert_eq!(row_at(76 + 52 * 2 + 51, 76, 52, 3), Some(2));
        assert_eq!(row_at(76 + 52 * 3, 76, 52, 3), None); // below the last row
    }

    #[test]
    fn short_pages_do_not_scroll_and_long_ones_stop_at_the_end() {
        assert_eq!(max_scroll(3, 620), 0);
        assert_eq!(max_scroll(20, 620), ROWS_TOP + ROW_H * 20 + 84 - 620);
    }

    #[test]
    fn every_page_has_its_keys() {
        assert_eq!(pages().len(), PAGE_KEYS.len());
        assert_eq!(page_for("ms-settings:network-status"), 3);
    }

    #[test]
    fn the_arrangement_picture_maps_both_ways_and_keeps_displays_inside() {
        let mons = [display::Mon { x: 0, y: 0, w: 1920, h: 1080, primary: true }, display::Mon { x: 1920, y: 0, w: 1280, h: 1024, primary: false }];
        let bx = RECT { left: 100, top: 20, right: 500, bottom: 180 };
        let m = arr_map(&mons, bx);
        let (x0, y0) = m.dev(0, 0);
        let (x1, y1) = m.dev(3200, 1080);
        assert!(x0 >= bx.left && y0 >= bx.top && x1 <= bx.right && y1 <= bx.bottom);
        let (bx2, by2) = m.dev(1920, 500);
        assert!((m.desk(bx2, by2).0 - 1920).abs() <= 8 && (m.desk(bx2, by2).1 - 500).abs() <= 8); // round trip within a few pixels
    }

    #[test]
    fn slider_maps_position_to_whole_percent() {
        assert_eq!(slider_value(100, 100, 300), 0.0);
        assert_eq!(slider_value(200, 100, 300), 0.5);
        assert_eq!(slider_value(900, 100, 300), 1.0); // dragged past the end
        assert_eq!(slider_value(-5, 100, 300), 0.0);
    }

    #[test]
    fn names_and_pages() {
        assert_eq!(os_name("Windows 10 Pro", 26100), "Windows 11 Pro");
        assert_eq!(os_name("Windows 10 Pro", 19045), "Windows 10 Pro");
        assert_eq!(gb(16 << 30), "16.0 GB");
        assert_eq!((page_for("ms-settings:about"), page_for("more"), page_for("ms-settings:display"), page_for("")), (9, 0, 0, 0));
        assert_eq!((page_for("ms-settings:sound"), page_for("ms-settings:personalization-colors")), (1, 7));
        assert_eq!((page_for("bluetooth"), page_for("apps"), page_for("update"), page_for("network")), (BT_PAGE, APPS_PAGE, WU_PAGE, NET_PAGE));
        assert_eq!((page_for("ms-settings:powersleep"), page_for("ms-settings:storagesense")), (2, 2));
    }


    #[test]
    fn topbar_flag_parse_and_personalization_switches_are_wired() {
        assert_eq!(parse_opt_val(Some("1"), 0), 1);
        assert_eq!(parse_opt_val(Some(" 0 "), 1), 0);
        assert_eq!(parse_opt_val(Some("oops"), 1), 1);
        assert_eq!(parse_opt_val(None, 1), 1);
        assert_eq!(parse_opt_val(Some("99"), 0), 99);

        let target_ops = [Op::BarBell, Op::QuickCharmPane, Op::SearchCharmBtn, Op::StockTaskViewBtn, Op::StockAltTabBtn, Op::WarmShell, Op::StartDesktop];
        let pers = &pages()[7].rows;
        for op in target_ops {
            let hits = pers.iter().filter(|r| matches!(r, Row::Switch(_, _, o) if std::mem::discriminant(o) == std::mem::discriminant(&op))).count();
            assert_eq!(hits, 1, "expected exactly one switch row for this Op in Personalization");
            for r in pers.iter().filter(|r| matches!(r, Row::Switch(_, _, o) if std::mem::discriminant(o) == std::mem::discriminant(&op))) {
                let Row::Switch(label, getter, _) = r else { unreachable!() };
                assert!(!label.is_empty());
                let _ = getter; // never invoked in tests (no file/registry/network side effects)
            }
        }
    }

    #[test]
    fn capture_rust_settings_switches_preview() {
        let Some(dir) = std::env::var_os("WINRUST_K89C_SHOT_DIR").map(std::path::PathBuf::from) else { return };
        unsafe {
            use std::ffi::c_void;
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);

            let t = theme();
            let (w, h) = (1280i32, 980i32);
            let screen = GetDC(std::ptr::null_mut());
            let mut bmi: windows_sys::Win32::Graphics::Gdi::BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = 0;
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let dc = CreateCompatibleDC(screen);
            let old = SelectObject(dc, hbmp as _);
            ReleaseDC(std::ptr::null_mut(), screen);

            shape(dc, RECT { left: 0, top: 0, right: w, bottom: h }, t.bg, 0);
            shape(dc, RECT { left: 0, top: 0, right: 248, bottom: h }, t.side, 0);
            shape(dc, RECT { left: 248, top: 0, right: 249, bottom: h }, t.sep, 0);

            let dpi = 144i32;
            let p = |v: i32| (v as f64 * (dpi as f64 / 96.0)) as i32;
            let rd = |v: i32| p(v);
            let fname = winrust_common::style::ui_face();
            let fws: &str = &fname;
            let fwide: Vec<u16> = fws.encode_utf16().chain(std::iter::once(0)).collect();
            let mkfont = |px: f32, weight: i32| CreateFontW(-((px * 1.5).round() as i32), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, fwide.as_ptr()) as isize;
            let body = mkfont(14.5, 400);
            let title = mkfont(28.0, 600);
            let section = mkfont(12.5, 600);

            text(dc, title, "Personalization", RECT { left: 248 + p(40), top: p(18), right: w - p(30), bottom: p(70) }, t.fg, DT_LEFT);

            // Sidebar header hint card
            text(dc, section, "WinRust Settings", RECT { left: p(20), top: p(20), right: p(230), bottom: p(48) }, t.dim, DT_LEFT);
            shape(dc, RECT { left: p(10), top: p(64), right: p(238), bottom: p(108) }, t.sel, rd(8));
            text(dc, body, "Personalization (selected)", RECT { left: p(24), top: p(64), right: p(234), bottom: p(108) }, t.fg, DT_LEFT);

            // Draw the actual switch rows added to Personalization from pages()[7], with deterministic default states.
            let target = |op: Op| -> Option<bool> {
                match op {
                    Op::BarBell => Some(true),
                    Op::QuickCharmPane => Some(true),
                    Op::SearchCharmBtn => Some(true),
                    Op::StockTaskViewBtn => Some(false),
                    Op::StockAltTabBtn => Some(false),
                    Op::WarmShell => Some(true),
                    Op::StartDesktop => Some(false),
                    _ => None,
                }
            };
            let en_labels = [
                (Op::BarBell, "Notification bell on the bar (default: on)"),
                (Op::QuickCharmPane, "Quick access opens Charm Settings pane"),
                (Op::SearchCharmBtn, "Search button opens Search charm"),
                (Op::StockTaskViewBtn, "Task View button uses Windows (off: WinRust)"),
                (Op::StockAltTabBtn, "Alt+Tab uses Windows switcher (off: WinRust)"),
                (Op::WarmShell, "Kit 77 warm Explorer shell (next sign-in)"),
                (Op::StartDesktop, "Use 8.1 Start as the desktop"),
            ];
            let mut picked: Vec<(String, Option<bool>)> = Vec::new();
            for (op_e, en_lbl) in en_labels {
                let found = pages()[7].rows.iter().any(|r| matches!(r, Row::Switch(_, _, op) if std::mem::discriminant(op) == std::mem::discriminant(&op_e)));
                assert!(found, "switch must exist in Personalization");
                picked.push((en_lbl.to_string(), target(op_e)));
            }
            assert_eq!(picked.len(), 7);

            // Grouped card like rust-settings `paint` body loop:
            let (cl, cr) = col(w, dpi);
            let (cl, cr) = (cl.max(p(320)), cr.min(w - p(40)));
            let mut y = p(88i32);
            text(dc, section, "Taskbar buttons & WinRust switches", RECT { left: cl + p(16), top: y, right: cr, bottom: y + p(30) }, t.dim, DT_LEFT);
            y += p(38);
            let row_h = p(52);
            for (i, (label, st)) in picked.iter().enumerate() {
                let first = i == 0;
                let last = i + 1 == picked.len();
                let r = RECT { left: cl, top: y, right: cr, bottom: y + row_h };
                let (rad, mid) = (rd(12), (r.top + r.bottom) / 2);
                shape(dc, RECT { bottom: mid + 1, ..r }, t.card, if first { rad * 2 } else { 0 });
                shape(dc, RECT { top: mid, ..r }, t.card, if last { rad * 2 } else { 0 });
                if first { shape(dc, RECT { top: r.top + rad, bottom: mid + 1, ..r }, t.card, 0); }
                if last { shape(dc, RECT { top: mid, bottom: r.bottom - rad, ..r }, t.card, 0); }
                if !first { shape(dc, RECT { left: r.left + p(16), top: r.top, right: r.right - p(16), bottom: r.top + 1 }, t.sep, 0); }
                if i == 1 { shape(dc, RECT { left: r.left + p(4), top: r.top + p(4), right: r.right - p(4), bottom: r.bottom - p(4) }, t.hover, rd(9) * 2); }
                let inner = RECT { left: r.left + p(16), right: r.right - p(16), top: r.top, bottom: r.bottom };
                text(dc, body, label, inner, t.fg, DT_LEFT);
                // Exact switch pill drawing from rust-settings `paint`
                let on = *st;
                let (sw, sh) = (p(42), p(24));
                let (l, tp) = (inner.right - sw, r.top + (r.bottom - r.top - sh) / 2);
                let lit = on == Some(true);
                let track = if lit { t.accent } else { t.off };
                shape(dc, RECT { left: l, top: tp, right: l + sw, bottom: tp + sh }, track, rd(sh));
                let k = sh - p(4);
                let kx = if lit { l + sw - k - p(2) } else { l + p(2) };
                shape(dc, RECT { left: kx, top: tp + p(2), right: kx + k, bottom: tp + p(2) + k }, rgb(255, 255, 255), rd(k));
                y += row_h;
            }
            let _ = cr;
            y += p(24);
            text(dc, body, "WinRust Settings > Personalization (related toggles in Gear). ", RECT { left: cl, top: y, right: cr, bottom: y + p(36) }, t.dim, DT_LEFT);

            GdiFlush();
            let raw: Vec<u32> = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize).iter().map(|&px| (px & 0x00FF_FFFF) | 0xFF00_0000).collect();
            SelectObject(dc, old);
            DeleteObject(hbmp as _);
            DeleteDC(dc);
            for f in [body, title, section] { DeleteObject(f as _); }

            std::fs::create_dir_all(&dir).ok();
            let mut buf = Vec::with_capacity(54 + raw.len() * 4);
            buf.extend_from_slice(b"BM");
            buf.extend_from_slice(&(54u32 + (raw.len() * 4) as u32).to_le_bytes());
            buf.extend_from_slice(&[0; 4]);
            buf.extend_from_slice(&54u32.to_le_bytes());
            buf.extend_from_slice(&40u32.to_le_bytes());
            buf.extend_from_slice(&w.to_le_bytes());
            buf.extend_from_slice(&(-h).to_le_bytes());
            buf.extend_from_slice(&1u16.to_le_bytes());
            buf.extend_from_slice(&32u16.to_le_bytes());
            buf.extend_from_slice(&[0; 24]);
            for px in raw {
                buf.extend_from_slice(&px.to_le_bytes());
            }
            std::fs::write(dir.join("05-rust-settings-switches.bmp"), buf).ok();
        }
    }
}
