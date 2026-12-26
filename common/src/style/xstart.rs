//! Start model, Start choices, 8.1 Personalize and touch/charms preferences ported from our fork onto 0.9.0's style module.
//! Kept in a submodule so upstream's own style names are never shadowed (explicit items in parent win over glob).
#![allow(unused_imports, dead_code)]
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, HWND_BROADCAST};
use super::{msg, rgb};

fn now_ms() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

/// winrust-rt: how the Start menu looks, picked by the user (the topbar's gear menu and Settings > Personalization): like
/// Windows 11 (centred: search, pinned grid, recommended), Windows 10 (app list beside resizable tiles), Windows 8.1 (a
/// full-screen Start screen of tiles) or Windows 7 (two columns: programs, then places and Shut down). A colour theme
/// (`Style`) is a separate choice: every model follows the theme's colours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartMenu {
    Win11,
    Win10,
    Win81,
    Win7,
}

pub const START_MENUS: [StartMenu; 4] = [StartMenu::Win11, StartMenu::Win10, StartMenu::Win81, StartMenu::Win7];
/// Default Start model for now: Windows 8.1 (index 2 in `START_MENUS`).
pub const DEFAULT_START_MENU: StartMenu = StartMenu::Win81;
pub const DEFAULT_START_MENU_IDX: u8 = 2;

impl StartMenu {
    pub fn name(self) -> &'static str {
        match self {
            StartMenu::Win11 => "win11",
            StartMenu::Win10 => "win10",
            StartMenu::Win81 => "win81",
            StartMenu::Win7 => "win7",
        }
    }
    /// Unknown or empty text: the default Start model (currently Windows 8.1).
    pub fn parse(s: &str) -> StartMenu {
        START_MENUS.into_iter().find(|m| m.name() == s.trim()).unwrap_or(DEFAULT_START_MENU)
    }
    pub fn label(self) -> &'static str {
        match self {
            StartMenu::Win11 => "Windows 11",
            StartMenu::Win10 => "Windows 10",
            StartMenu::Win81 => "Windows 8.1",
            StartMenu::Win7 => "Windows 7",
        }
    }
}

fn start_menu_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("start-menu.txt"))
}

static START_MENU: AtomicU8 = AtomicU8::new(DEFAULT_START_MENU_IDX);
static START_MENU_AT: AtomicU64 = AtomicU64::new(0);

/// The Start menu model; re-read at most once a second (the topbar reads it each time Start opens).
pub fn start_menu() -> StartMenu {
    if now_ms().saturating_sub(START_MENU_AT.load(Relaxed)) > 1000 {
        let m = start_menu_file().and_then(|f| std::fs::read_to_string(f).ok()).map_or(DEFAULT_START_MENU, |s| StartMenu::parse(&s));
        START_MENU.store(START_MENUS.iter().position(|&x| x == m).unwrap_or(DEFAULT_START_MENU_IDX as usize) as u8, Relaxed);
        START_MENU_AT.store(now_ms(), Relaxed);
    }
    START_MENUS[START_MENU.load(Relaxed) as usize % START_MENUS.len()]
}

/// Drops the 1 s cache so the next `start_menu()` call reads `start-menu.txt` again (called on `style::msg()`).
pub fn invalidate_start_menu_cache() {
    START_MENU_AT.store(0, Relaxed);
}

/// Writes the choice and tells the other WinRust windows (the next Start opens in it).
pub fn set_start_menu(m: StartMenu) {
    START_MENU.store(START_MENUS.iter().position(|&x| x == m).unwrap_or(0) as u8, Relaxed);
    START_MENU_AT.store(now_ms(), Relaxed);
    if let Some(f) = start_menu_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, m.name());
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// winrust-rt: the tiles of the Windows 10 and 8.1 Start models (Hamed 12-07: "windows 10 and 8.1 tiles should have
/// ability to be blured, and get round corers as option"): glass = see-through tiles over the blur behind them, round =
/// rounded corners. One file of "glass=1" / "round=1" lines; re-read at most once a second.
fn start_tiles_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("start-tiles.txt"))
}

static START_TILES: AtomicU8 = AtomicU8::new(0); // bit 0 glass, bit 1 round
static START_TILES_AT: AtomicU64 = AtomicU64::new(0);

fn start_tiles() -> u8 {
    if now_ms().saturating_sub(START_TILES_AT.load(Relaxed)) > 1000 {
        let s = start_tiles_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let on = |k: &str| s.lines().any(|l| l.trim().strip_prefix(k).and_then(|r| r.trim_start().strip_prefix('=')).is_some_and(|v| v.trim() == "1"));
        START_TILES.store(on("glass") as u8 | (on("round") as u8) << 1, Relaxed);
        START_TILES_AT.store(now_ms(), Relaxed);
    }
    START_TILES.load(Relaxed)
}

/// See-through (blurred) tiles in the Windows 10 and 8.1 Start models.
pub fn start_tile_glass() -> bool {
    start_tiles() & 1 != 0
}

/// Rounded tile corners in the Windows 10 and 8.1 Start models.
pub fn start_tile_round() -> bool {
    start_tiles() & 2 != 0
}

fn set_start_tiles(bits: u8) {
    START_TILES.store(bits, Relaxed);
    START_TILES_AT.store(now_ms(), Relaxed);
    if let Some(f) = start_tiles_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, format!("glass={}\nround={}\n", bits & 1, bits >> 1 & 1));
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

pub fn set_start_tile_glass(on: bool) {
    set_start_tiles(start_tiles() & !1 | on as u8);
}

pub fn set_start_tile_round(on: bool) {
    set_start_tiles(start_tiles() & !2 | (on as u8) << 1);
}

/// winrust-rt: the Start menu's smaller choices (Settings > Start; the topbar reads them as Start opens):
/// %ProgramData%\WinRust\start-opts.txt, "key=0|1" lines. Keys: the Windows 10 rail's folders (rail-explorer,
/// rail-settings, rail-documents, rail-downloads, rail-music, rail-pictures, rail-videos, rail-network, rail-personal),
/// more-tiles, recently-added, most-used, recent-files, launch-animation, launch-maximized. A key that is missing has its default.
fn start_opts_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("start-opts.txt"))
}

/// The file's text (empty when missing).
pub fn start_opts() -> String {
    start_opts_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default()
}

/// Choice `key` in the text of `start_opts`.
pub fn start_opt_in(s: &str, key: &str, default: bool) -> bool {
    s.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map_or(default, |(_, v)| v.trim() != "0")
}

/// The Start choices and their defaults (what a fresh Windows 10 / 11 shows).
pub const START_OPTS: [(&str, bool); 15] = [
    ("rail-explorer", false),
    ("rail-settings", true),
    ("rail-documents", true),
    ("rail-downloads", false),
    ("rail-music", false),
    ("rail-pictures", true),
    ("rail-videos", false),
    ("rail-network", false),
    ("rail-personal", false),
    ("more-tiles", false),
    ("recently-added", true),
    ("most-used", true),
    ("recent-files", true),
    ("launch-animation", true),
    ("launch-maximized", false),
];

pub fn start_opt(key: &str) -> bool {
    let d = START_OPTS.iter().find(|o| o.0 == key).is_some_and(|o| o.1);
    start_opt_in(&start_opts(), key, d)
}

pub fn set_start_opt(key: &str, on: bool) {
    let Some(f) = start_opts_file() else { return };
    let old = start_opts();
    let mut out: String = old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).map(|l| format!("{l}
")).collect();
    out.push_str(&format!("{key}={}
", on as u8));
    let _ = std::fs::create_dir_all(f.parent().unwrap());
    let _ = std::fs::write(f, out);
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// The Windows 8.1 Start screen's independently recolorable ornament, background and tile accent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Start81Personalization {
    /// 0 none; 8 custom user wallpaper; 9..16 legacy line patterns (not in pickers); 34_300..=34_307 bundled art styles;
    /// 30000..=34200 stable DLL resource IDs.
    pub pattern: u16,
    pub background: u32, // COLORREF, 0x00BBGGRR
    pub accent: u32,     // COLORREF, deliberately independent of the desktop / taskbar accent
    pub desktop: bool,   // use the desktop wallpaper / see-through background instead of the ornament set
    /// "Blur only" Start screen background: real glass blur behind Start, no pattern, image, desktop picture or solid fill.
    pub blur_only: bool,
}

impl Start81Personalization {
    /// Windows 8.1 default violet theme (Shot 3 / Purple Ribbons `20001`): background `#2F1663`, accent `#4617B4`.
    pub const DEFAULT_BG_VIOLET: u32 = 0x0063_162F; // COLORREF: R=0x2F, G=0x16, B=0x63
    pub const DEFAULT_ACCENT_VIOLET: u32 = 0x00B4_1746; // COLORREF: R=0x46, G=0x17, B=0xB4 (#4617B4)
    /// Bundled art pattern range (`34_300..=34_307`); keeps `M_PATTERN (30_000) + MAX_PATTERN = 64_307` inside `u16` and
    /// stays above imported DLL pattern IDs (`30_000..=34_200`).
    pub const ART_PATTERN_FIRST: u16 = 34_300;
    pub const ART_PATTERN_LAST: u16 = 34_307;
    /// `Gemini_Generated_Image (2)` purple waves: the default 8.1 Start style matching the violet theme.
    pub const ART_PATTERN_VIOLET_WAVES: u16 = 34_300;
    pub const DEFAULT: Self = Self { pattern: Self::ART_PATTERN_VIOLET_WAVES, background: Self::DEFAULT_BG_VIOLET, accent: Self::DEFAULT_ACCENT_VIOLET, desktop: false, blur_only: false };
    /// Highest valid pattern ID (bundled art styles end at 34_307; imported IDs 30_000..=34_200 fit below it).
    pub const MAX_PATTERN: u16 = 34_307;
}

fn start81_personalization_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("start81-personalization.txt"))
}

/// Pure upgrade of an untouched factory-default 8.1 personalization to the violet 8.1 default theme: only the exact
/// old factory navy background with default pattern 1 and the old blue (or neutral grey `5E5E5E`) accent are migrated;
/// any user-picked pattern, background, non-default hue or wallpaper mode is kept as chosen.
fn migrate_default_personalization(mut p: Start81Personalization) -> Start81Personalization {
    if p.pattern == 1 && !p.desktop && p.background == 0x0030_2018 {
        let old_blue = p.accent == 0x00D7_7800;
        let grey = (p.accent & 0xFF) == ((p.accent >> 8) & 0xFF) && (p.accent & 0xFF) == ((p.accent >> 16) & 0xFF);
        if old_blue || grey {
            p.pattern = Start81Personalization::ART_PATTERN_VIOLET_WAVES;
            p.background = Start81Personalization::DEFAULT_BG_VIOLET;
            p.accent = Start81Personalization::DEFAULT_ACCENT_VIOLET;
        }
    } else if p.pattern == 1
        && !p.desktop
        && p.background == Start81Personalization::DEFAULT_BG_VIOLET
        && p.accent == Start81Personalization::DEFAULT_ACCENT_VIOLET
    {
        // Untouched violet default from earlier Kit 89 builds: line ornament 1 upgrades to Violet Waves art style.
        p.pattern = Start81Personalization::ART_PATTERN_VIOLET_WAVES;
    }
    p
}

fn start81_personalization_in(s: &str) -> Start81Personalization {
    let mut p = Start81Personalization::DEFAULT;
    for (key, value) in s.lines().filter_map(|l| l.split_once('=')) {
        let value = value.trim();
        match key.trim() {
            "pattern" => p.pattern = value.parse::<u16>().ok().filter(|n| *n <= Start81Personalization::MAX_PATTERN).unwrap_or(p.pattern),
            "background" => p.background = u32::from_str_radix(value.trim_start_matches('#'), 16).ok().filter(|c| *c <= 0x00FF_FFFF).unwrap_or(p.background),
            "accent" => p.accent = u32::from_str_radix(value.trim_start_matches('#'), 16).ok().filter(|c| *c <= 0x00FF_FFFF).unwrap_or(p.accent),
            "desktop" => p.desktop = value != "0",
            "blur_only" => p.blur_only = value == "1",
            _ => {}
        }
    }
    migrate_default_personalization(p)
}

pub fn start81_personalization() -> Start81Personalization {
    start81_personalization_file().and_then(|f| std::fs::read_to_string(f).ok()).map_or(Start81Personalization::DEFAULT, |s| start81_personalization_in(&s))
}

pub fn set_start81_personalization(p: Start81Personalization) {
    if let Some(f) = start81_personalization_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let text = format!("pattern={}\nbackground={:06X}\naccent={:06X}\ndesktop={}\nblur_only={}\n", p.pattern.min(Start81Personalization::MAX_PATTERN), p.background & 0x00FF_FFFF, p.accent & 0x00FF_FFFF, p.desktop as u8, p.blur_only as u8);
        let _ = std::fs::write(f, text);
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// the mouse in the free corners. %ProgramData%\WinRust\charms.txt, "on=0|1", "edges=0|1", "corners=0|1"; all on when
/// missing.
fn charms_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("charms.txt"))
}

/// (on, edges, corners).
pub fn charms() -> (bool, bool, bool) {
    let s = charms_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let get = |k: &str| !s.lines().any(|l| l.trim().split_once('=').is_some_and(|(a, v)| a.trim() == k && v.trim() == "0"));
    (get("on"), get("edges"), get("corners"))
}

pub fn set_charms(on: bool, edges: bool, corners: bool) {
    if let Some(f) = charms_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, format!("on={}\nedges={}\ncorners={}\n", on as u8, edges as u8, corners as u8));
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

/// Which screen edge the topbar sits on.

fn fast_edge_prev_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("WinRust").join("edge-fast-prev.txt"))
}

static FAST_EDGE_PREV: AtomicU8 = AtomicU8::new(0);
static FAST_EDGE_PREV_AT: AtomicU64 = AtomicU64::new(0);

/// A fast left-edge swipe switches to the previous app instead of opening the app switcher (off by default).
pub fn fast_edge_prev() -> bool {
    if now_ms().saturating_sub(FAST_EDGE_PREV_AT.load(Relaxed)) > 1000 {
        FAST_EDGE_PREV.store(fast_edge_prev_file().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|s| s.trim() == "1") as u8, Relaxed);
        FAST_EDGE_PREV_AT.store(now_ms(), Relaxed);
    }
    FAST_EDGE_PREV.load(Relaxed) == 1
}

pub fn set_fast_edge_prev(on: bool) {
    FAST_EDGE_PREV.store(on as u8, Relaxed);
    FAST_EDGE_PREV_AT.store(now_ms(), Relaxed);
    if let Some(f) = fast_edge_prev_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
}

fn start81_see_through_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("start81-see-through.txt"))
}

static START81_SEE_THROUGH: AtomicU8 = AtomicU8::new(0);
static START81_SEE_THROUGH_AT: AtomicU64 = AtomicU64::new(0);

/// The Windows 8.1 Start screen captures the real desktop behind it instead of only the wallpaper (off by default).
pub fn start81_see_through() -> bool {
    if now_ms().saturating_sub(START81_SEE_THROUGH_AT.load(Relaxed)) > 1000 {
        START81_SEE_THROUGH.store(start81_see_through_file().and_then(|f| std::fs::read_to_string(f).ok()).map_or(false, |s| s.trim() != "0") as u8, Relaxed);
        START81_SEE_THROUGH_AT.store(now_ms(), Relaxed);
    }
    START81_SEE_THROUGH.load(Relaxed) == 1
}

pub fn set_start81_see_through(on: bool) {
    START81_SEE_THROUGH.store(on as u8, Relaxed);
    START81_SEE_THROUGH_AT.store(now_ms(), Relaxed);
    if let Some(f) = start81_see_through_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
}

fn polish_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join(name))
}

fn polish_read(name: &str, cache: &AtomicU8, read_at: &AtomicU64, default: bool) -> bool {
    if cache.load(Relaxed) == 0 || now_ms().saturating_sub(read_at.load(Relaxed)) > 1000 {
        let on = polish_file(name).and_then(|f| std::fs::read_to_string(f).ok()).map_or(default, |s| s.trim() != "0");
        cache.store(if on { 1 } else { 2 }, Relaxed);
        read_at.store(now_ms(), Relaxed);
    }
    cache.load(Relaxed) == 1
}

fn polish_write(name: &str, cache: &AtomicU8, read_at: &AtomicU64, on: bool) {
    cache.store(if on { 1 } else { 2 }, Relaxed);
    read_at.store(now_ms(), Relaxed);
    if let Some(f) = polish_file(name) {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, if on { "1" } else { "0" });
    }
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}

static REDUCE_MOTION: AtomicU8 = AtomicU8::new(0);
static REDUCE_MOTION_AT: AtomicU64 = AtomicU64::new(0);
pub fn reduce_motion() -> bool {
    polish_read("reduce-motion.txt", &REDUCE_MOTION, &REDUCE_MOTION_AT, false)
}
pub fn set_reduce_motion(on: bool) {
    polish_write("reduce-motion.txt", &REDUCE_MOTION, &REDUCE_MOTION_AT, on);
}

// Custom palette colours and batch setters ported from our fork.
pub const COLOR_NAMES: [&str; 7] = ["bg", "line", "hover", "active", "accent", "text", "dim"];

fn colors_file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("colors.txt"))
}

static COLORS: std::sync::Mutex<[u32; 7]> = std::sync::Mutex::new([u32::MAX; 7]); // COLORREF, u32::MAX = the style's own
static COLORS_AT: AtomicU64 = AtomicU64::new(0);

fn read_colors() -> [u32; 7] {
    parse_colors(&colors_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())
}

/// `bg=RRGGBB` pairs, one per line or separated by `;` (colors.txt and the templates); unknown names and junk are skipped.
fn parse_colors(text: &str) -> [u32; 7] {
    let mut o = [u32::MAX; 7];
    for l in text.split(['\n', ';']) {
        if let Some((k, v)) = l.split_once('=') {
            if let (Some(i), Ok(v)) = (COLOR_NAMES.iter().position(|n| *n == k.trim()), u32::from_str_radix(v.trim(), 16)) {
                if v <= 0xFFFFFF { o[i] = rgb((v >> 16) as u8, (v >> 8) as u8, v as u8); }
            }
        }
    }
    o
}

fn colors_text(c: &[u32; 7], sep: &str) -> String {
    c.iter().enumerate().filter(|(_, v)| **v != u32::MAX).map(|(i, v)| format!("{}={:02X}{:02X}{:02X}{sep}", COLOR_NAMES[i], v & 255, (v >> 8) & 255, (v >> 16) & 255)).collect()
}

/// The user's colours (one per `COLOR_NAMES`, u32::MAX = not set), None when none is set. Re-read once a second.
pub fn custom_colors() -> Option<[u32; 7]> {
    let mut c = COLORS.lock().unwrap();
    if now_ms().saturating_sub(COLORS_AT.load(Relaxed)) > 1000 {
        *c = read_colors();
        COLORS_AT.store(now_ms(), Relaxed);
    }
    c.iter().any(|v| *v != u32::MAX).then_some(*c)
}

/// Sets colour `i` (COLORREF; None = back to the style's own) and tells the other WinRust windows to repaint.
pub fn set_custom_color(i: usize, c: Option<u32>) {
    let mut cur = read_colors();
    if i >= 7 {
        return;
    }
    cur[i] = c.unwrap_or(u32::MAX);
    save_colors(cur);
}

/// Sets several custom palette slots at once: one `colors.txt` write, one cache update and one broadcast (so Global
/// accent syncing bg + hover + active + accent never races four separate broadcasts against each other).
pub fn set_custom_colors_batch(updates: &[(usize, Option<u32>)]) {
    let mut cur = read_colors();
    let mut any = false;
    for &(i, v) in updates {
        if i < 7 {
            cur[i] = v.unwrap_or(u32::MAX);
            any = true;
        }
    }
    if any {
        save_colors(cur);
    }
}

/// Live-drag batch update of several custom palette slots in memory only (no file write, no broadcast).
pub fn set_custom_colors_live_batch(updates: &[(usize, Option<u32>)]) {
    let _ = custom_colors();
    let mut lock = COLORS.lock().unwrap_or_else(|e| e.into_inner());
    if lock.iter().all(|&v| v == u32::MAX) {
        *lock = read_colors();
    }
    let mut any = false;
    for &(i, v) in updates {
        if i < 7 {
            lock[i] = v.unwrap_or(u32::MAX);
            any = true;
        }
    }
    drop(lock);
    if any {
        COLORS_AT.store(now_ms(), Relaxed);
    }
}

/// In-memory only update for live slider drags (no file write, no broadcast; the caller repaints what it wants).
pub fn set_custom_color_live(i: usize, c: Option<u32>) {
    if i >= 7 {
        return;
    }
    let _ = custom_colors();
    let mut cur = { *COLORS.lock().unwrap_or_else(|e| e.into_inner()) };
    cur[i] = c.unwrap_or(u32::MAX);
    *COLORS.lock().unwrap_or_else(|e| e.into_inner()) = cur;
    COLORS_AT.store(now_ms(), Relaxed);
}

fn save_colors(c: [u32; 7]) {
    let text = colors_text(&c, "\n");
    if let Some(f) = colors_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = if text.is_empty() { std::fs::remove_file(f) } else { std::fs::write(f, text) };
    }
    *COLORS.lock().unwrap() = c;
    COLORS_AT.store(now_ms(), Relaxed);
    unsafe { PostMessageW(HWND_BROADCAST, msg(), 0, 0) };
}
