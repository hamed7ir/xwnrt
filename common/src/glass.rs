//! winrust-rt: how WinRust's windows show what is behind them. Each Windows has its own kind of glass, so the user
//! picks one of those this Windows has, and how strong our own blur is (Hamed, 12-06: "windows 8.1 and 10 and 11 and
//! even 7 have different blurs, the app should allow users to choose between the available blurs, or add blurs by
//! ourselves"; after ui kit 11: "transparency worked but only in taskbar, not the whole ui ... maybe someone wants less
//! blur or different blur"):
//! - Clear: see-through, no blur (every Windows).
//! - Windows blur: accent policy state 3 on Windows 10 and 11.
//! - Windows acrylic: accent policy state 4 and the configured tint on Windows 10 1803+ and Windows 11.
//! - Windows 11 Mica: the documented opaque, wallpaper-derived `DWMSBT_MAINWINDOW` material, not a see-through blur.
//! - Aero glass: Windows 7 with desktop composition on (DwmEnableBlurBehindWindow).
//! - WinRust blur: ours, on every Windows: a blurred copy of the wallpaper under the window's tint, at the strength the
//!   user picks (light ... very strong). Windows behind do not show through, but it costs nothing at run time and works
//!   where Windows has no blur (8.1).
//! - WinRust frosted glass: the same with a fine grain and a light frost over it.
//! - WinRust live blur (prototype, Hamed 12-06: "what if we make our own dwm"): what is really behind the window, put
//!   together by us and blurred, on every Windows (8.1 has no blur of its own): the blurred wallpaper, then each window
//!   below the glass window in the z-order, bottom one first (PrintWindow). Never the window itself or anything above
//!   it (a plain screen capture took the window itself on 15035: each new capture blurred the last one, more solid each
//!   move). Taken when a panel opens (before it shows), when an app window opens or a move ends, and again a third of a
//!   second after a window below moves, shows, hides or is minimised or restored (`live_watch`); each window's picture
//!   is kept at a quarter size for a moment, so several captures in a row do not print it again.
//! - No glass: solid, as before (the bar's opacity setting still applies to the bar).
//! Auto (the default) follows Windows' own "Transparency effects" switch: off = no glass, on = WinRust blur (Hamed after
//! trying both on ui kit 11: "the winrust own blur is much better ... from whole ui, includes all things"). Where it
//! shows: every part (`Part`) unless switched off one by one ("disable blurs for explorer and settings and other parts
//! or apps separately"). One kind everywhere: a window that cannot show the chosen kind stays solid ("i prefer we
//! dont mix blurs").
//! The see-through kinds: the bar, its panels and menus are drawn per pixel (`Canvas`, `present`): text and icons stay
//! solid, only their background lets the blur through (Hamed after ui kit 12: "on windows blur only the darker area is
//! readable"). App windows do the same (`window_look`). Real controls (lists, edit boxes) cannot be drawn on glass (GDI
//! draws them without alpha: washed white, the windows behind showing through), and under Windows' blur, acrylic or
//! Aero DWM blends the whole window per pixel, so no part of it can be kept solid (ui kit 15): a window that has such
//! controls stays solid under those kinds. Under Clear (no blur) `bands` keep a solid rect for them. `window` (one alpha
//! for the whole window) is the fallback.
//! Our own blur paints an opaque window instead. The glass can take the accent colour ("tint=accent").
//! The choice: %ProgramData%\WinRust\winrust-glass.txt ("kind=...", "strength=1..4", "tint=theme|accent", "off=part,part";
//! an old file holds just the kind's name, or "windows=0" for all app windows off). Changing it broadcasts the style message, so every WinRust window takes it at once.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Mutex,
};
use windows_sys::Win32::Foundation::{HWND, RECT};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glass {
    Auto,
    Solid,
    Clear,
    Blur,
    Acrylic,
    Mica,
    Aero,
    Wallpaper,
    Frosted,
    Live,
    Atmosphere,
    TintedClear,
}

const ALL: [Glass; 12] = [Glass::Auto, Glass::Solid, Glass::Clear, Glass::Blur, Glass::Acrylic, Glass::Mica, Glass::Aero, Glass::Wallpaper, Glass::Frosted, Glass::Live, Glass::Atmosphere, Glass::TintedClear];

impl Glass {
    pub fn name(self) -> &'static str {
        match self {
            Glass::Auto => "auto",
            Glass::Solid => "solid",
            Glass::Clear => "clear",
            Glass::TintedClear => "tinted-clear",
            Glass::Blur => "blur",
            Glass::Acrylic => "acrylic",
            Glass::Mica => "mica",
            Glass::Aero => "aero",
            Glass::Wallpaper => "wallpaper",
            Glass::Frosted => "frosted",
            Glass::Live => "live",
            Glass::Atmosphere => "atmosphere",
        }
    }
    pub fn parse(s: &str) -> Glass {
        ALL.into_iter().find(|g| g.name() == s.trim()).unwrap_or(Glass::Auto)
    }
    /// Windows' own blur (drawn by the window manager behind a see-through window).
    pub fn dwm(self) -> bool {
        matches!(self, Glass::Blur | Glass::Acrylic | Glass::Mica | Glass::Aero)
    }
    /// The window itself is made see-through (Windows' blur, or clear glass).
    pub fn see_through(self) -> bool {
        self.dwm() || matches!(self, Glass::Clear | Glass::TintedClear)
    }
    /// WinRust's own blur: the window paints the blurred wallpaper itself and stays opaque.
    pub fn own(self) -> bool {
        matches!(self, Glass::Wallpaper | Glass::Frosted | Glass::Live | Glass::Atmosphere)
    }
    /// Its name in the settings lists.
    pub fn label(self) -> &'static str {
        match self {
            Glass::Auto => crate::t!("Авто (как прозрачность Windows)", "Auto (follows Windows transparency)", ja: "自動 (Windows の透明効果に従う)", pt: "Automático (segue a transparência do Windows)", zh: "自动（跟随 Windows 透明效果）"),
            Glass::Solid => crate::t!("Без стекла", "No glass", ja: "ガラスなし", pt: "Sem vidro", zh: "无玻璃效果"),
            Glass::Clear => crate::t!("Прозрачное, без размытия", "Clear, no blur", ja: "透明 (ぼかしなし)", pt: "Transparente, sem desfoque", zh: "透明，无模糊"),
            Glass::Blur => crate::t!("Размытие Windows", "Windows blur", ja: "Windows のぼかし", pt: "Desfoque do Windows", zh: "Windows 模糊"),
            Glass::TintedClear => crate::t!("Прозрачное с оттенком, без размытия", "Tinted clear, no blur", ja: "色付き透明 (ぼかしなし)", pt: "Transparente com tonalidade, sem desfoque", zh: "着色透明，无模糊"),
            Glass::Acrylic => crate::t!("Акрил Windows (10 1803+ и 11)", "Windows acrylic (10 1803+ and 11)", ja: "Windows のアクリル (10 1803 以降と 11)", pt: "Acrílico do Windows (10 1803+ e 11)", zh: "Windows 亚克力（10 1803+ 和 11）"),
            Glass::Mica => crate::t!("Mica Windows 11", "Windows 11 Mica", ja: "Windows 11 Mica", pt: "Mica do Windows 11", zh: "Windows 11 Mica"),
            Glass::Aero => crate::t!("Стекло Aero (Windows 7)", "Aero glass (Windows 7)", ja: "Aero ガラス (Windows 7)", pt: "Vidro Aero (Windows 7)", zh: "Aero 玻璃（Windows 7）"),
            Glass::Wallpaper => crate::t!("Размытие WinRust (размытые обои)", "WinRust blur (blurred wallpaper)", ja: "WinRust のぼかし (壁紙をぼかす)", pt: "Desfoque WinRust (papel de parede desfocado)", zh: "WinRust 模糊（模糊壁纸）"),
            Glass::Frosted => crate::t!("Матовое стекло WinRust", "WinRust frosted glass", ja: "WinRust のすりガラス", pt: "Vidro fosco WinRust", zh: "WinRust 磨砂玻璃"),
            Glass::Live => crate::t!("Живое размытие WinRust (то, что позади, проба)", "WinRust live blur (what is behind, trial)", ja: "WinRust ライブぼかし (背後をぼかす、試用)", pt: "Desfoque ao vivo WinRust (o que está atrás, teste)", zh: "WinRust 实时模糊（模糊后方内容，试用）"),
            Glass::Atmosphere => crate::t!("Атмосфера (WinRust)", "Atmosphere (WinRust)", ja: "Atmosphere (WinRust)", pt: "Atmosphere (WinRust)", zh: "Atmosphere（WinRust）"),
        }
    }
}

/// The parts of WinRust whose glass can be switched off one by one. Each program says which it is (`set_app`); the
/// bar's panels and menus say so while they paint (`scope`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Taskbar,
    Panels,
    Menus,
    Explorer,
    Settings,
    TaskManager,
    Photos,
    DiskUsage,
    Search,
    Picker,
}

pub const PARTS: [Part; 10] = [Part::Taskbar, Part::Panels, Part::Menus, Part::Explorer, Part::Settings, Part::TaskManager, Part::Photos, Part::DiskUsage, Part::Search, Part::Picker];

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Taskbar => "taskbar",
            Part::Panels => "panels",
            Part::Menus => "menus",
            Part::Explorer => "explorer",
            Part::Settings => "settings",
            Part::TaskManager => "taskmgr",
            Part::Photos => "photos",
            Part::DiskUsage => "diskusage",
            Part::Search => "search",
            Part::Picker => "picker",
        }
    }
    fn bit(self) -> u32 {
        1 << self as u32
    }
    /// An app window (what the old "glass in app windows" switch covered).
    fn app(self) -> bool {
        !matches!(self, Part::Taskbar | Part::Panels | Part::Menus)
    }
    pub fn label(self) -> &'static str {
        match self {
            Part::Taskbar => crate::t!("Панель задач", "Taskbar", ja: "タスク バー", pt: "Barra de tarefas", zh: "任务栏"),
            Part::Panels => crate::t!("Пуск и панели", "Start and panels", ja: "スタートとパネル", pt: "Iniciar e painéis", zh: "开始菜单和面板"),
            Part::Menus => crate::t!("Меню", "Menus", ja: "メニュー", pt: "Menus", zh: "菜单"),
            Part::Explorer => crate::t!("Проводник и выбор файлов", "File Explorer and file picker", ja: "エクスプローラーとファイル選択", pt: "Explorador e seletor de arquivos", zh: "文件资源管理器和文件选择器"),
            Part::Settings => crate::t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置"),
            Part::TaskManager => crate::t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器"),
            Part::Photos => crate::t!("Просмотр фото", "Photo viewer", ja: "フォト ビューアー", pt: "Visualizador de fotos", zh: "照片查看器"),
            Part::DiskUsage => crate::t!("Занятое место", "Disk usage", ja: "ディスク使用量", pt: "Uso do disco", zh: "磁盘使用情况"),
            Part::Search => crate::t!("Поиск и магазин модов", "Search and mod store", ja: "検索と Mod ストア", pt: "Pesquisa e loja de mods", zh: "搜索和模组商店"),
            Part::Picker => crate::t!("Окно выбора файлов", "File picker", ja: "ファイルの選択", pt: "Seletor de arquivos", zh: "文件选择器"),
        }
    }
}

/// The strengths of our own blur, weakest first (1 light ... 4 very strong).
pub const STRENGTHS: [u8; 4] = [1, 2, 3, 4];

pub fn strength_label(s: u8) -> &'static str {
    match s {
        1 => crate::t!("Слабое", "Light", ja: "弱", pt: "Leve", zh: "轻"),
        2 => crate::t!("Среднее", "Medium", ja: "中", pt: "Média", zh: "中"),
        4 => crate::t!("Очень сильное", "Very strong", ja: "最強", pt: "Muito forte", zh: "很强"),
        _ => crate::t!("Сильное", "Strong", ja: "強", pt: "Forte", zh: "强"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub kind: Glass,
    pub strength: u8, // 1..=4, our own blur
    pub accent: bool, // the glass takes the accent colour instead of the theme's background
    pub off: u32,     // the parts with their glass switched off (Part::bit)
}

impl Default for Config {
    fn default() -> Self {
        // strength 3 = the look of ui kits 10-11
        Config { kind: Glass::Blur, strength: 3, accent: false, off: 0 }
    }
}

fn parse_config(s: &str) -> Config {
    let mut c = Config::default();
    for l in s.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match l.split_once('=') {
            Some(("kind", v)) => c.kind = Glass::parse(v),
            Some(("strength", v)) => c.strength = v.trim().parse::<u8>().unwrap_or(3).clamp(1, 4),
            Some(("windows", v)) if v.trim() == "0" => c.off |= PARTS.iter().filter(|p| p.app()).fold(0, |m, p| m | p.bit()), // the old switch
            Some(("tint", v)) => c.accent = v.trim() == "accent",
            Some(("off", v)) => c.off |= v.split(',').filter_map(|n| PARTS.iter().find(|p| p.name() == n.trim())).fold(0, |m, p| m | p.bit()),
            Some(_) => {}
            None => c.kind = Glass::parse(l), // the old file: the kind's name alone
        }
    }
    c
}

fn format_config(c: Config) -> String {
    let off: Vec<&str> = PARTS.iter().filter(|p| c.off & p.bit() != 0).map(|p| p.name()).collect();
    format!("kind={}\nstrength={}\ntint={}\noff={}\n", c.kind.name(), c.strength, if c.accent { "accent" } else { "theme" }, off.join(","))
}

/// Our glass config lives in winrust-glass.txt, NOT glass.txt: upstream Oxid's GlassCfg (common/src/style/glass.rs)
/// stores liquid/tint/clarity in glass.txt, and sharing that file wiped both sides' settings.
fn file() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("winrust-glass.txt"))
}

fn read_config_file() -> Option<String> {
    if let Some(s) = file().and_then(|f| std::fs::read_to_string(f).ok()) {
        return Some(s);
    }
    // One-time read of an old glass.txt from before the split (only when it clearly holds our keys, never Oxid's).
    let legacy = std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust").join("glass.txt"))?;
    let s = std::fs::read_to_string(legacy).ok()?;
    let ours = s.lines().any(|l| l.trim().starts_with("kind=")) || ALL.iter().any(|g| g.name() == s.trim());
    ours.then_some(s)
}

/// Appends a deduplicated line to diag-glass.log (ProgramData, else LOCALAPPDATA) and the switcher trace channel, so a
/// plain `collect.cmd` log bundle shows which glass kind and window mode every window actually got (no WINRUST_DIAG needed).
pub fn diag_note(text: &str) {
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    {
        let mut g = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_deref() == Some(text) {
            return;
        }
        *g = Some(text.to_string());
    }
    crate::trace::log("switcher", &format!("glass {text}"));
    let line = format!("{}
", format_args!("{} {}", now_ms(), text));
    for v in ["ProgramData", "LOCALAPPDATA"] {
        if let Some(d) = std::env::var_os(v) {
            let dir = PathBuf::from(d).join("WinRust");
            let path = dir.join("diag-glass.log");
            if std::fs::metadata(&path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
                if std::fs::write(&path, &line).is_ok() {
                    return;
                }
            }
            use std::io::Write;
            if std::fs::create_dir_all(&dir).is_ok() {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    if f.write_all(line.as_bytes()).is_ok() {
                        return;
                    }
                }
            }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

static CFG: Mutex<(Option<Config>, u64)> = Mutex::new((None, 0));

/// The user's choice, re-read at most once a second (like the other style files).
pub fn config() -> Config {
    let mut g = CFG.lock().unwrap_or_else(|e| e.into_inner());
    if g.0.is_none() || now_ms().saturating_sub(g.1) > 1000 {
        let c = read_config_file().map_or_else(Config::default, |s| parse_config(&s));
        *g = (Some(c), now_ms());
    }
    g.0.unwrap_or_default()
}

/// Re-read the shared material on the next call. The style broadcast uses this too, so a receiving process cannot
/// apply a just-received switch with its previous one-second configuration cache.
pub fn reload() {
    *CFG.lock().unwrap_or_else(|e| e.into_inner()) = (None, 0);
}

/// Writes the choice and tells every WinRust window to take it.
fn save(c: Config) {
    *CFG.lock().unwrap_or_else(|e| e.into_inner()) = (Some(c), now_ms());
    if let Some(f) = file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, format_config(c));
    }
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, crate::style::msg(), 0, 0) };
}

pub fn glass() -> Glass {
    config().kind
}
pub fn set_glass(g: Glass) {
    save(Config { kind: g, off: 0, ..config() });
}
pub fn strength() -> u8 {
    config().strength
}
pub fn set_strength(s: u8) {
    save(Config { strength: s.clamp(1, 4), ..config() });
}
/// Whether every app window has its glass on (the old single switch; `part_on` tells one part).
pub fn on_windows() -> bool {
    PARTS.iter().filter(|p| p.app()).all(|&p| part_on(p))
}
pub fn set_on_windows(on: bool) {
    let mask = PARTS.iter().filter(|p| p.app()).fold(0, |m, p| m | p.bit());
    let c = config();
    save(Config { off: if on { c.off & !mask } else { c.off | mask }, ..c });
}
pub fn part_on(p: Part) -> bool {
    config().off & p.bit() == 0
}
pub fn set_part_on(p: Part, on: bool) {
    let c = config();
    save(Config { off: if on { c.off & !p.bit() } else { c.off | p.bit() }, ..c });
}

static APP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX); // u8::MAX: none said

thread_local! {
    static SCOPE: Cell<u8> = const { Cell::new(u8::MAX) };
}

/// The part this program is (its switch then counts for everything it shows, unless a `scope` says otherwise).
pub fn set_app(p: Part) {
    APP.store(p as u8, std::sync::atomic::Ordering::Relaxed);
}

/// While it lives, this thread paints `p` (the bar's panels and menus).
pub struct PartScope(u8);

impl Drop for PartScope {
    fn drop(&mut self) {
        SCOPE.set(self.0);
    }
}

pub fn scope(p: Part) -> PartScope {
    PartScope(SCOPE.replace(p as u8))
}

fn current_part() -> Option<Part> {
    let s = SCOPE.get();
    let v = if s != u8::MAX { s } else { APP.load(std::sync::atomic::Ordering::Relaxed) };
    PARTS.get(v as usize).copied()
}
pub fn accent_tint() -> bool {
    config().accent
}
pub fn set_accent_tint(on: bool) {
    save(Config { accent: on, ..config() });
}

/// The glass's colour (0x00BBGGRR) for a window whose background is `bg`: that, or tinted with the accent (Hamed:
/// "can we add accent on windows blur").
pub fn tint_color(bg: u32, accent: u32) -> u32 {
    if config().accent { mix(bg, accent, 0.45) } else { bg }
}

/// `a` -> `b` by `t` per channel (any byte order).
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| ((a >> s & 255) as f32 * (1.0 - t) + (b >> s & 255) as f32 * t).round() as u32;
    ch(0) | ch(8) << 8 | ch(16) << 16
}

/// The Windows build (RtlGetVersion: no manifest needed).
pub fn build() -> u32 {
    static B: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        #[repr(C)]
        struct Ver {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            csd: [u16; 128],
        }
        let mut v = Ver { size: size_of::<Ver>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
        unsafe {
            use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
            let m = GetModuleHandleW(wide("ntdll.dll").as_ptr());
            if let Some(f) = (!m.is_null()).then(|| GetProcAddress(m, b"RtlGetVersion\0".as_ptr())).flatten() {
                let f: unsafe extern "system" fn(*mut Ver) -> i32 = std::mem::transmute(f);
                f(&mut v);
            }
        }
        v.build
    })
}

fn composition_on() -> bool {
    let mut on = 0i32;
    unsafe { windows_sys::Win32::Graphics::Dwm::DwmIsCompositionEnabled(&mut on) == 0 && on != 0 }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The kinds this Windows has, in the order the settings show them.
pub fn options() -> Vec<Glass> {
    let b = build();
    let mut v = vec![Glass::Auto, Glass::Solid, Glass::Clear, Glass::TintedClear];
    if b >= 10240 {
        v.push(Glass::Blur);
    }
    if b >= 17134 {
        v.push(Glass::Acrylic);
    }
    if b >= 22621 {
        v.push(Glass::Mica); // DWMWA_SYSTEMBACKDROP_TYPE is documented from Windows 11 22H2
    }
    if (7600..9200).contains(&b) && composition_on() {
        v.push(Glass::Aero);
    }
    v.extend([Glass::Wallpaper, Glass::Frosted, Glass::Live, Glass::Atmosphere]);
    v
}

/// Windows' own "Transparency effects" (HKCU ...\Themes\Personalize EnableTransparency, on when missing).
pub fn windows_transparency() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let (mut v, mut n) = (1u32, 4u32);
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(), wide("EnableTransparency").as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n)
    };
    rc != 0 || v != 0
}

/// What is used now: the choice, Auto resolved (our own blur when Windows' transparency is on). An unavailable saved
/// choice is explicitly solid: never silently substitute wallpaper blur or another material.
pub fn effective() -> Glass {
    if current_part().is_some_and(|p| !part_on(p)) {
        return Glass::Solid; // this part's glass is switched off
    }
    let opts = options();
    match glass() {
        Glass::Auto if !windows_transparency() => Glass::Solid,
        Glass::Auto => Glass::Wallpaper,
        g if opts.contains(&g) => g,
        _ => Glass::Solid,
    }
}

/// Whether Windows' own blur is in use (the kinds that need a see-through window).
pub fn dwm() -> bool {
    effective().dwm()
}

/// The transparency level the user set (30..100 %, the bar's opacity setting; 100 = the strongest tint).
fn level() -> u32 {
    crate::style::bar_opacity() as u32
}

fn pct(p: u32) -> u8 {
    (255 * p.clamp(30, 100) / 100) as u8
}

/// The bar's alpha (0..255) for its opacity setting `opacity_pct`. See-through kinds: 100 % means 75 %, the lower
/// settings scale with it (at 88 % only an eighth of the blur showed). Our own blur: opaque (the tint takes the level).
/// No glass: the setting itself, as before.
pub fn alpha(opacity_pct: u8) -> u8 {
    let k = effective();
    pct(if k.see_through() { opacity_pct as u32 * 3 / 4 } else if k.own() { 100 } else { opacity_pct as u32 })
}

/// A panel's or menu's alpha (Start, quick settings, calendar, menus): opaque without see-through glass, as before; with
/// it 88 % at the 100 % level, down to 64 % at 40 %: enough to show the glass and keep text easy to read.
pub fn panel_alpha() -> u8 {
    if effective().see_through() { pct(48 + level() * 2 / 5) } else { 255 }
}

/// An app window's alpha under see-through glass: 90 % at the 100 % level, down to 69 % at 40 %.
pub fn window_alpha() -> u8 {
    pct(55 + level() * 7 / 20)
}

/// Use the same backdrop opacity on bars, panes and app windows.
pub fn bar_glass_alpha() -> u8 {
    panel_glass_alpha()
}

/// Per-pixel glass: the alpha of a panel's or menu's background, 80 % at the 100 % level (32 % at 40 %).
pub fn panel_glass_alpha() -> u8 {
    material_alpha(effective(), (255 * level() * 80 / 10000) as u8)
}

/// Mica is an opaque DWM material: transparent canvas pixels reveal it; other materials use WinRust's tinted alpha.
fn material_alpha(kind: Glass, alpha: u8) -> u8 {
    if matches!(kind, Glass::Mica | Glass::Clear) { 0 } else { alpha }
}

/// Whether the bar and its panels are drawn per pixel now (the see-through kinds).
pub fn per_pixel_now() -> bool {
    effective().see_through()
}

/// Direct Windows blur (or acrylic) behind a window for a forced-blur background choice,
/// even when the global glass kind is WinRust's own opaque wallpaper blur. Used with `per_pixel(hwnd, true)` + `Canvas`.
pub unsafe fn apply_win_blur(hwnd: HWND, acrylic: bool, tint: u32) {
    if build() >= 10240 {
        apply_kind(hwnd, if acrylic { Glass::Acrylic } else { Glass::Blur }, tint);
    } else {
        diag_note(&format!("apply win_blur hwnd=0x{:x} pre-10 unsupported, kept opaque", hwnd as isize));
    }
}

/// Our own blur: how strongly the window's colour covers the blurred wallpaper (0..255), from the level.
pub fn tint_alpha(light: bool) -> u8 {
    let base = if light { 150 } else { 165 };
    (base * level() / 100).max(40) as u8
}

/// Turns this Windows' glass on (or off) for one window that makes itself layered (the bar, a second bar, a panel).
/// `tint` = 0x00BBGGRR.
pub unsafe fn apply(hwnd: HWND, tint: u32) {
    apply_kind(hwnd, effective(), tint);
}

/// Mica uses the Win11 system backdrop. Blur and Acrylic use the same accent
/// policies across framed windows and shell popups.
fn system_backdrop(g: Glass) -> i32 {
    if g == Glass::Mica { 2 } else { 1 }
}

unsafe fn is_popup_or_noactivate(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, WS_EX_NOACTIVATE, WS_POPUP};
    (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_POPUP != 0)
        || (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0)
}

unsafe fn apply_kind(hwnd: HWND, g: Glass, tint: u32) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
    let tint = tint_color(tint, crate::style::pal().accent);
    let b = build();
    if b >= 19041 {
        let dark: i32 = (!crate::style::style().light()) as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const i32).cast(), size_of::<i32>() as u32);
    }
    if b >= 22000 && matches!(g, Glass::Mica | Glass::Blur | Glass::Acrylic) {
        let def = DWMWA_COLOR_DEFAULT;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&def as *const u32).cast(), size_of::<u32>() as u32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&def as *const u32).cast(), size_of::<u32>() as u32);
    }
    let popup_surface = is_popup_or_noactivate(hwnd);
    // Non-zero gradient alpha (0x40 ~ 25%) lets Win11 DWM composite real 30px Acrylic + noise while our per-pixel
    // Canvas / bar presenter supplies the user's configured opacity without double-darkening to near-opaque.
    let acrylic_alpha = if b >= 22000 { 0x4000_0000 } else { 0x8000_0000 };
    let (state, flags, color) = match g {
        Glass::Blur => (3, 0, 0),
        Glass::Acrylic => (4, 2, acrylic_alpha | (tint & 0x00FF_FFFF)),
        _ => (0, 0, 0),
    };
    if b >= 22621 {
        let backdrop = system_backdrop(g);
        if backdrop != 1 {
            // Clear the legacy accent policy before enabling Mica.
            let (clear_res, clear_err) = accent(hwnd, 0, 0, 0);
            let hr = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&backdrop as *const i32).cast(), size_of::<i32>() as u32);
            diag_note(&format!("apply hwnd=0x{:x} kind={} win11_backdrop={backdrop} hresult=0x{:08x} clear_res={clear_res} clear_err={clear_err} popup={popup_surface}", hwnd as isize, g.name(), hr as u32));
        } else {
            // Reset any prior system backdrop to DWMSBT_NONE (1), then apply WCA_ACCENT_POLICY (Blur=3, Acrylic=4, Clear/Solid=0).
            let hr = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&backdrop as *const i32).cast(), size_of::<i32>() as u32);
            let (set_res, set_err) = accent(hwnd, state, flags, color);
            diag_note(&format!("apply hwnd=0x{:x} kind={} win11_backdrop={backdrop} hresult=0x{:08x} clear_res={set_res} clear_err={set_err} state={state} color=0x{color:08x} popup={popup_surface}", hwnd as isize, g.name(), hr as u32));
        }
    } else if b >= 10240 {
        let (res, err) = accent(hwnd, state, flags, color);
        diag_note(&format!("apply hwnd=0x{:x} kind={} state={state} flags={flags} color=0x{color:08x} set_res={res} err={err}", hwnd as isize, g.name()));
    } else {
        diag_note(&format!("apply hwnd=0x{:x} kind={} state={state} (pre-10)", hwnd as isize, g.name()));
    }
    if b < 9200 {
        use windows_sys::Win32::Graphics::Dwm::{DWM_BB_ENABLE, DWM_BLURBEHIND, DwmEnableBlurBehindWindow};
        let bb = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE, fEnable: (g == Glass::Aero) as i32, hRgnBlur: null_mut(), fTransitionOnMaximized: 0 };
        DwmEnableBlurBehindWindow(hwnd, &bb);
    }
}

/// Turns off every Windows backdrop/accent policy for an opaque window (notably a patterned fullscreen 8.1 Start).
pub unsafe fn solid(hwnd: HWND) {
    apply_kind(hwnd, Glass::Solid, 0);
}

/// Glass for an app window that is shown with one alpha for the whole window (the fallback; `window_look` keeps text
/// and controls solid): call after it is made, and again on the style message and on WM_SETTINGCHANGE. `paints_own`:
/// the window can paint the blurred wallpaper behind its content (`paint_own`); one that cannot stays solid under our
/// blur (no other kind instead: Hamed, "i prefer we dont mix blurs"). Returns true when it should paint our blur.
pub unsafe fn window(hwnd: HWND, tint: u32, paints_own: bool) -> bool {
    let g = effective();
    let kind = if g.own() && !paints_own { Glass::Solid } else { g };
    setup(hwnd, kind, tint, window_alpha())
}

/// How an app window shows the glass (`window_look`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// No glass: paint as before.
    Solid,
    /// Our blur: paint it behind the content with `paint_own` (repaint on WM_MOVE).
    Own,
    /// Windows' blur or clear glass behind the window: paint per pixel with `Canvas` (`matte_bands`), glass only in
    /// the `bands` (where no real control sits), so text, icons and controls stay solid.
    Glass,
}

/// Glass for an app window that paints itself per pixel: call after it is made, on the style message and on
/// WM_SETTINGCHANGE (and again when `has_controls` changes), then paint as the returned `Look` says.
/// Use glass in the painted area and let callers preserve native controls with
/// opaque child windows or canvas bands.
pub fn app_window_look(kind: Glass, _part: Part, has_controls: bool) -> Look {
    if kind == Glass::Aero && has_controls {
        return Look::Solid;
    }
    if kind.see_through() {
        Look::Glass
    } else if kind.own() {
        Look::Own
    } else {
        Look::Solid
    }
}

/// Keeps a native child control (e.g. `EDIT`) opaque on top of a `Look::Glass` parent window.
pub unsafe fn solid_child(child: HWND, opaque: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if child.is_null() {
        return;
    }
    let prop = wide("WinRustSolidChild");
    let ex = GetWindowLongW(child, GWL_EXSTYLE) as u32;
    if opaque {
        if ex & WS_EX_LAYERED == 0 {
            SetWindowLongW(child, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as i32);
        }
        SetPropW(child, prop.as_ptr(), 1usize as _);
        SetLayeredWindowAttributes(child, 0, 255, LWA_ALPHA);
    } else if !GetPropW(child, prop.as_ptr()).is_null() {
        SetWindowLongW(child, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
        RemovePropW(child, prop.as_ptr());
    }
}

pub unsafe fn window_look(hwnd: HWND, tint: u32, has_controls: bool) -> Look {
    use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let g = effective();
    let part = current_part().unwrap_or(Part::Photos);
    let look = app_window_look(g, part, has_controls);
    // a window `window` made layered before: plain again
    let (lprop, bprop) = (wide("WinRustGlass"), wide("WinRustGlassBands"));
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_LAYERED != 0 && !GetPropW(hwnd, lprop.as_ptr()).is_null() {
        SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
        RemovePropW(hwnd, lprop.as_ptr());
    }
    let had = !GetPropW(hwnd, bprop.as_ptr()).is_null();
    if look == Look::Glass && !had {
        SetPropW(hwnd, bprop.as_ptr(), 1usize as _);
        set_bands(hwnd, [0; 4]); // no glass until `bands`
    } else if look != Look::Glass {
        if had {
            RemovePropW(hwnd, bprop.as_ptr());
        }
        set_bands(hwnd, [0; 4]);
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let ex_now = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    diag_note(&format!(
        "window_look hwnd=0x{:x} part={} eff={} look={look:?} controls={has_controls} style=0x{style:08x} ex=0x{ex_now:08x}",
        hwnd as isize,
        part.name(),
        g.name()
    ));
    apply_kind(hwnd, if look == Look::Glass { g } else { Glass::Solid }, tint);
    RedrawWindow(hwnd, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
    look
}

/// Which parts of a `Look::Glass` window are glass: [left, top, right, bottom] widths from the client edges, all -1 for
/// the whole client area. The rect between them stays opaque in the canvas (real controls belong there, because GDI
/// draws them without alpha). Mica is
/// not clipped by the DWM margins, so `Canvas::matte_bands` is what keeps its central rectangle opaque. Pass the same
/// widths to `Canvas::matte_bands`. Cheap to call on every layout.
/// `hwnd` must be the top-level window that `window_look` took (DWM extends only a top-level window's frame; on a child
/// window this does nothing).
pub unsafe fn bands(hwnd: HWND, m: [i32; 4]) {
    if !windows_sys::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, wide("WinRustGlassBands").as_ptr()).is_null() {
        set_bands(hwnd, m);
    }
}

thread_local! {
    static BANDS: RefCell<Vec<(isize, [i32; 4])>> = const { RefCell::new(Vec::new()) };
}

/// DwmExtendFrameIntoClientArea with these widths, only when they changed for this window.
unsafe fn set_bands(hwnd: HWND, m: [i32; 4]) {
    let same = BANDS.with_borrow_mut(|b| {
        b.retain(|(h, _)| windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(*h as HWND) != 0);
        match b.iter_mut().find(|(h, _)| *h == hwnd as isize) {
            Some(e) if e.1 == m => true,
            Some(e) => {
                e.1 = m;
                false
            }
            None => {
                b.push((hwnd as isize, m));
                false
            }
        }
    });
    if !same {
        extend_frame4(hwnd, m);
    }
}

/// An app window uses the shared per-pixel backdrop opacity.
pub fn window_glass_alpha() -> u8 {
    panel_glass_alpha()
}

/// Glass for a popup the program draws itself (a menu, a progress window): like the bar's panels. Returns true when it
/// should paint the blurred wallpaper itself (`paint_own`, at its final screen position).
pub unsafe fn popup(hwnd: HWND, tint: u32) -> bool {
    setup(hwnd, effective(), tint, panel_alpha())
}

unsafe fn setup(hwnd: HWND, kind: Glass, tint: u32, alpha: u8) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let prop = wide("WinRustGlass"); // set when this module made the window layered
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if kind == Glass::Mica {
        // A system backdrop is not a uniformly transparent window. Keep a caller's per-pixel layered surface intact;
        // applying LWA_ALPHA here would fade its text too and can suppress the backdrop altogether. Remove only the
        // uniform-alpha layering that an earlier material made here.
        if ex & WS_EX_LAYERED != 0 && !GetPropW(hwnd, prop.as_ptr()).is_null() {
            SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
            RemovePropW(hwnd, prop.as_ptr());
            RedrawWindow(hwnd, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        }
    } else if kind.see_through() {
        if ex & WS_EX_LAYERED == 0 {
            SetWindowLongW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as i32);
            SetPropW(hwnd, prop.as_ptr(), 1usize as _);
        }
        SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    } else if ex & WS_EX_LAYERED != 0 {
        if !GetPropW(hwnd, prop.as_ptr()).is_null() {
            // made layered by us: back to a plain window
            SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
            RemovePropW(hwnd, prop.as_ptr());
            RedrawWindow(hwnd, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        } else {
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA); // layered by its program: opaque
        }
    }
    apply_kind(hwnd, kind, tint);
    if kind == Glass::Mica {
        extend_frame4(hwnd, [-1; 4]); // popup Mica has no separate bands() pass
    }
    kind.own()
}

/// SetWindowCompositionAttribute(WCA_ACCENT_POLICY): looked up at run time (user32 has no import library entry for it).
unsafe fn accent(hwnd: HWND, state: i32, flags: i32, color: u32) -> (i32, u32) {
    #[repr(C)]
    struct Policy {
        state: i32,
        flags: i32,
        color: u32,
        anim: i32,
    }
    #[repr(C)]
    struct Data {
        attr: i32,
        data: *mut core::ffi::c_void,
        size: usize,
    }
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let m = GetModuleHandleW(wide("user32.dll").as_ptr());
    if m.is_null() {
        crate::trace::log("settings", "accent user32 module missing");
        return (-1, 0);
    }
    let Some(f) = GetProcAddress(m, b"SetWindowCompositionAttribute\0".as_ptr()) else {
        crate::trace::log("settings", "accent SetWindowCompositionAttribute missing");
        return (-2, 0);
    };
    let f: unsafe extern "system" fn(HWND, *mut Data) -> i32 = std::mem::transmute(f);
    let mut p = Policy { state, flags, color, anim: 0 };
    let mut d = Data { attr: 19, data: (&mut p as *mut Policy).cast(), size: size_of::<Policy>() };
    let result = f(hwnd, &mut d);
    let err = if result == 0 { windows_sys::Win32::Foundation::GetLastError() } else { 0 };
    crate::trace::log("settings", &format!("accent hwnd=0x{:x} state={state} flags={flags} color=0x{color:08x} result={result} error={err}", hwnd as isize));
    (result, err)
}

// ---------------------------------------------------------------- per-pixel glass: solid text over see-through glass

/// A 32-bpp top-down picture to paint a see-through window into with GDI as usual. Paint the background, `snapshot`,
/// paint the content, `matte`, then `present` it in place of the BitBlt to the window.
pub struct Canvas {
    pub dc: windows_sys::Win32::Graphics::Gdi::HDC,
    bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    old: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
    snap: Vec<u32>,
}

/// A kept canvas picture: size, section, its pixels, the snapshot buffer.
type Kept = (i32, i32, windows_sys::Win32::Graphics::Gdi::HBITMAP, *mut u32, Vec<u32>);

thread_local! {
    // winrust-rt (12-07): the pictures of the last per-pixel paints by size, newest first: a window painting again at the
    // same size reuses its 32-bpp section and snapshot buffer (hover repaints made new ones each time)
    static KEPT: std::cell::RefCell<Vec<Kept>> = const { std::cell::RefCell::new(Vec::new()) };
}
const KEPT_MAX: usize = 3;

/// Lets the kept canvas pictures go, but the small ones (a bar's strip stays): call it when a big window closes.
pub fn canvas_trim() {
    KEPT.with_borrow_mut(|k| {
        k.retain(|e| {
            let small = e.0 as i64 * e.1 as i64 <= 400_000;
            if !small {
                unsafe { windows_sys::Win32::Graphics::Gdi::DeleteObject(e.2 as _) };
            }
            small
        })
    });
}

impl Canvas {
    pub unsafe fn new(like: windows_sys::Win32::Graphics::Gdi::HDC, w: i32, h: i32) -> Option<Canvas> {
        use windows_sys::Win32::Graphics::Gdi::*;
        let (w, h) = (w.max(1), h.max(1));
        if let Some((_, _, bmp, bits, snap)) = KEPT.with_borrow_mut(|k| k.iter().position(|e| e.0 == w && e.1 == h).map(|i| k.remove(i))) {
            let dc = CreateCompatibleDC(like);
            let old = SelectObject(dc, bmp as _);
            return Some(Canvas { dc, bmp, old, bits, w, h, snap });
        }
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(like, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(like);
        let old = SelectObject(dc, bmp as _);
        Some(Canvas { dc, bmp, old, bits: bits as *mut u32, w, h, snap: Vec::new() })
    }

    fn px(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    pub fn premultiplied_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits.cast(), self.w as usize * self.h as usize * 4) }
    }

    pub fn fade(&mut self, fade: u8) {
        if fade < 255 {
            let f = fade as u32;
            for p in self.px().iter_mut() {
                let v = *p;
                *p = ((v >> 24) * f / 255) << 24 | ((v >> 16 & 255) * f / 255) << 16 | ((v >> 8 & 255) * f / 255) << 8 | (v & 255) * f / 255;
            }
        }
    }

    /// Remembers the background painted so far: what is still the same at `matte` time is glass.
    pub unsafe fn snapshot(&mut self) {
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        let px = std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize);
        self.snap.clear();
        self.snap.extend_from_slice(px); // the kept buffer: no new allocation at the same size
    }

    /// Per-pixel alpha: pixels still as the snapshot left them become glass (their colour, tinted with the accent when
    /// the user picked that, at alpha `a`, premultiplied); everything painted since stays solid.
    pub unsafe fn matte(&mut self, a: u8) {
        self.matte_with_tiles(a, &[], 0);
    }

    /// Marks every pixel in the canvas fully opaque (`alpha = 255`) without touching RGB or snapshot state.
    pub unsafe fn opaque(&mut self) {
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        for p in self.px().iter_mut() {
            *p |= 0xFF00_0000;
        }
    }

    /// Like `matte`, then turns the still-glass pixels inside `tiles` (rect, COLORREF colour, alpha) into tile glass of
    /// their own colour and alpha, so accent glass tiles stay see-through over the DWM blur instead of going solid.
    pub unsafe fn matte_with_tiles(&mut self, a: u8, tiles: &[(RECT, u32, u8)], rad: i32) {
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        let snap = std::mem::take(&mut self.snap);
        let a = a as u32;
        let tint = config().accent.then(|| crate::style::pal().accent);
        // the picture's pixels are 0x00RRGGBB: the tint's red and blue swap places
        let to_rgb = |c: u32| (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF);
        let tint = tint.map(to_rgb);
        let (w, h) = (self.w, self.h);
        for (i, p) in self.px().iter_mut().enumerate() {
            let rgb = *p & 0x00FF_FFFF;
            if snap.get(i).is_some_and(|s| s & 0x00FF_FFFF == rgb) {
                let c = tint.map_or(rgb, |t| mix(rgb, t, 0.45));
                *p = a << 24 | ((c >> 16 & 255) * a / 255) << 16 | ((c >> 8 & 255) * a / 255) << 8 | (c & 255) * a / 255;
            } else {
                *p = 0xFF00_0000 | rgb;
            }
        }
        if !tiles.is_empty() {
            let px = self.px();
            let rad = if crate::style::style().square() { 0 } else { rad.max(0) } as f32;
            for (rc, col, ta) in tiles {
                let ta = (*ta as u32).clamp(30, 250);
                let cr = to_rgb(*col);
                let (x0, y0, x1, y1) = (rc.left.max(0), rc.top.max(0), rc.right.min(w), rc.bottom.min(h));
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let r = (rad / 2.0).min(((x1 - x0) as f32 / 2.0).min((y1 - y0) as f32 / 2.0));
                for y in y0..y1 {
                    let py = y as f32 + 0.5;
                    for x in x0..x1 {
                        let i = (y * w + x) as usize;
                        // Only pixels still matte glass (alpha == a, never 255 content): later tiles overlap earlier ones cleanly.
                        if px[i] >> 24 != a {
                            continue;
                        }
                        if r >= 0.5 {
                            let (l, t, rr, b) = (x0 as f32 + r, y0 as f32 + r, x1 as f32 - r, y1 as f32 - r);
                            let (pxo, pyo) = (x as f32 + 0.5, py);
                            let (cx, cy) = (pxo.clamp(l, rr), pyo.clamp(t, b));
                            if (cx - pxo).powi(2) + (cy - pyo).powi(2) > r * r {
                                continue;
                            }
                        }
                        px[i] = ta << 24 | ((cr >> 16 & 255) * ta / 255) << 16 | ((cr >> 8 & 255) * ta / 255) << 8 | (cr & 255) * ta / 255;
                    }
                }
            }
        }
        if crate::trace::enabled("settings") {
            let y = 10.min(self.h.saturating_sub(1)).max(0);
            let samples = [8.min(self.w.saturating_sub(1)).max(0), self.w / 2, (self.w - 9).max(0)].map(|x| unsafe { *self.bits.add((y * self.w + x) as usize) });
            crate::trace::log("settings", &format!("canvas matte size={}x{} alpha={a} samples={samples:08x?}", self.w, self.h));
        }
        self.snap = snap; // its buffer is kept for the next paint
    }

    /// Like `matte`, but forces the glass tint to a specific COLORREF `tint_colorref` (`0x00BBGGRR`) for the whole pane
    /// and uses `header_a` above `header_y` (the stronger accent header band). Body pixels stay solid white/light text.
    pub unsafe fn matte_tinted(&mut self, a: u8, tint_colorref: u32, header_y: i32, header_a: u8) {
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        let snap = std::mem::take(&mut self.snap);
        let c = (tint_colorref & 0xFF) << 16 | (tint_colorref & 0xFF00) | (tint_colorref >> 16 & 0xFF); // COLORREF -> 0x00RRGGBB
        let a32 = a as u32;
        let ha = header_a as u32;
        let (pa, pr, pg, pb) = premultiplied(c, a32);
        let (pha, phr, phg, phb) = premultiplied(c, ha);
        let w = self.w.max(1) as usize;
        for (i, p) in self.px().iter_mut().enumerate() {
            let rgb = *p & 0x00FF_FFFF;
            if snap.get(i).is_some_and(|s| s & 0x00FF_FFFF == rgb) {
                if header_y > 0 && i / w < header_y.max(0) as usize {
                    *p = pha << 24 | phr << 16 | phg << 8 | phb;
                } else {
                    *p = pa << 24 | pr << 16 | pg << 8 | pb;
                }
            } else {
                *p = 0xFF00_0000 | rgb;
            }
        }
        self.snap = snap;
    }

    #[doc(hidden)]
    pub fn raw_pixels(&self) -> Vec<u32> {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize).to_vec() }
    }
}

#[inline]
fn premultiplied(c: u32, a: u32) -> (u32, u32, u32, u32) {
    (a, (c >> 16 & 255) * a / 255, (c >> 8 & 255) * a / 255, (c & 255) * a / 255)
}

impl Canvas {
    /// `matte` for a window with glass `bands` [left, top, right, bottom]: the rect between them (no glass there) stays
    /// solid whatever it holds. All -1: the same as `matte`.
    pub unsafe fn matte_bands(&mut self, a: u8, m: [i32; 4]) {
        if m == [-1; 4] {
            return self.matte(a);
        }
        let (w, h) = (self.w, self.h);
        let (l, t, r, b) = (m[0].max(0), m[1].max(0), (w - m[2].max(0)).max(0), (h - m[3].max(0)).max(0));
        // pixels of the solid rect: let them match nothing in the snapshot, so `matte` keeps them solid
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        if self.snap.len() == (w * h) as usize {
            let bits = self.bits;
            for y in t..b {
                for x in l..r {
                    let i = (y * w + x) as usize;
                    self.snap[i] = !*bits.add(i);
                }
            }
        }
        self.matte(a);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::*;
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteDC(self.dc);
        }
        // kept for the next paint of this size; the oldest of more than KEPT_MAX goes
        let snap = std::mem::take(&mut self.snap);
        KEPT.with_borrow_mut(|k| {
            k.insert(0, (self.w, self.h, self.bmp, self.bits, snap));
            while k.len() > KEPT_MAX {
                if let Some(e) = k.pop() {
                    unsafe { DeleteObject(e.2 as _) };
                }
            }
        });
    }
}

/// Paints the canvas into the window (in WM_PAINT, in place of the BitBlt from the memory DC): a window in per-pixel
/// mode shows each pixel at its own alpha over the blur, the whole picture at `fade` (0..255; 255 = as painted).
pub unsafe fn present(wdc: windows_sys::Win32::Graphics::Gdi::HDC, c: &mut Canvas, fade: u8) {
    use windows_sys::Win32::Graphics::Gdi::{BitBlt, SRCCOPY};
    c.fade(fade);
    let result = BitBlt(wdc, 0, 0, c.w, c.h, c.dc, 0, 0, SRCCOPY); // a 32-bpp copy keeps the alpha: DWM composes it per pixel
    crate::trace::log("settings", &format!("present BitBlt size={}x{} result={result} error={}", c.w, c.h, windows_sys::Win32::Foundation::GetLastError()));
}

/// Per-pixel mode: the window is a normal (not layered) window whose whole client area is DWM's extended frame, so DWM
/// takes each pixel's alpha from what `present` painted (the documented way to draw on glass), over the blur the
/// accent policy puts behind it. Off: layered again, for SetLayeredWindowAttributes (the caller sets its alpha).
pub unsafe fn per_pixel(hwnd: HWND, on: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let prop = wide("WinRustPerPixel");
    // Early out only when both the property and the real WS_EX_LAYERED bit agree (apply_opacity / external style
    // changes can re-add WS_EX_LAYERED behind us; re-checking every paint keeps the window truly per-pixel).
    let layered_bit = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0;
    if (!GetPropW(hwnd, prop.as_ptr()).is_null()) == on && layered_bit != on {
        return;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    diag_note(&format!("per_pixel hwnd=0x{:x} on={on} ex=0x{ex:x}", hwnd as isize));
    if on {
        SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
        extend_frame(hwnd, -1);
        SetPropW(hwnd, prop.as_ptr(), 1usize as _);
    } else {
        extend_frame(hwnd, 0);
        SetWindowLongW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as i32);
        RemovePropW(hwnd, prop.as_ptr());
    }
    // SetWindowLongW alone leaves cached window data unchanged: DWM must re-evaluate the layered/redirection mode.
    SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_FRAMECHANGED);
    use windows_sys::Win32::Graphics::Gdi::{RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    RedrawWindow(hwnd, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME);
}

unsafe fn extend_frame(hwnd: HWND, m: i32) {
    extend_frame4(hwnd, [m; 4]);
}

/// DwmExtendFrameIntoClientArea with [left, top, right, bottom] widths (all -1: the whole window), looked up at run time.
unsafe fn extend_frame4(hwnd: HWND, m: [i32; 4]) {
    #[repr(C)]
    struct Margins {
        l: i32,
        r: i32,
        t: i32,
        b: i32,
    }
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    let dll = LoadLibraryExW(wide("dwmapi.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if dll.is_null() {
        crate::trace::log("settings", "extend-frame dwmapi missing");
        return;
    }
    if let Some(f) = GetProcAddress(dll, b"DwmExtendFrameIntoClientArea\0".as_ptr()) {
        let f: unsafe extern "system" fn(HWND, *const Margins) -> i32 = std::mem::transmute(f);
        let result = f(hwnd, &Margins { l: m[0], r: m[2], t: m[1], b: m[3] });
        crate::trace::log("settings", &format!("extend-frame hwnd=0x{:x} margins={m:?} hr=0x{:08x} error={}", hwnd as isize, result as u32, windows_sys::Win32::Foundation::GetLastError()));
    } else {
        crate::trace::log("settings", "extend-frame export missing");
    }
    FreeLibrary(dll); // balance LoadLibraryExW: extend_frame4 used to leak a dwmapi reference on every call
}

pub unsafe fn is_per_pixel(hwnd: HWND) -> bool {
    !windows_sys::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, wide("WinRustPerPixel").as_ptr()).is_null()
}

// ---------------------------------------------------------------- WinRust's own glass: the blurred wallpaper

struct Blurred {
    stamp: (Option<PathBuf>, Option<std::time::SystemTime>),
    strength: u8,
    bmp: isize, // HBITMAP, 32 bpp top-down
    w: i32,
    h: i32,
}

thread_local! {
    static BLURRED: RefCell<Option<Blurred>> = const { RefCell::new(None) };
    static GRAIN: Cell<isize> = const { Cell::new(0) };
}

/// A small, blurred copy of the wallpaper at the chosen strength (an HBITMAP the caller must not delete) and its size;
/// None = no picture wallpaper. Made again when the wallpaper or the strength changes.
pub unsafe fn blurred_wallpaper() -> Option<(isize, i32, i32)> {
    let (stamp, s) = (crate::wallpaper::stamp(), strength());
    let fresh = BLURRED.with_borrow(|b| b.as_ref().is_some_and(|b| b.stamp == stamp && b.strength == s));
    if !fresh {
        let made = stamp.0.as_ref().and_then(|p| make_blurred(p, s))
            .or_else(|| stamp.0.as_deref().and_then(|p| make_blurred_gdi(p, s)))
            .or_else(|| crate::wallpaper::bmp(false).and_then(|p| make_blurred(&p, s).or_else(|| make_blurred_gdi(&p, s))));
        BLURRED.with_borrow_mut(|b| {
            if let Some(old) = b.take() {
                windows_sys::Win32::Graphics::Gdi::DeleteObject(old.bmp as _);
            }
            *b = made.map(|(bmp, w, h)| Blurred { stamp, strength: s, bmp, w, h });
        });
    }
    BLURRED.with_borrow(|b| b.as_ref().map(|b| (b.bmp, b.w, b.h)))
}

/// Decode width, box radius and passes per strength: the smaller the copy and the wider the box, the softer it gets once
/// stretched over the screen (about 11, 31, 55 and 100 screen pixels of blur on a 1920 px wide screen).
fn blur_params(s: u8) -> (i32, usize, usize) {
    match s {
        1 => (480, 2, 2),
        2 => (320, 3, 3),
        4 => (160, 5, 3),
        _ => (240, 4, 3),
    }
}

/// GDI+ decodes the picture small, box-blur passes soften it.
unsafe fn make_blurred(path: &std::path::Path, strength: u8) -> Option<(isize, i32, i32)> {
    use windows_sys::Win32::Graphics::{Gdi::*, GdiPlus::*};
    let (w, r, passes) = blur_params(strength);
    let (mut token, mut input): (usize, GdiplusStartupInput) = (0, std::mem::zeroed());
    input.GdiplusVersion = 1;
    if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
        return None;
    }
    let mut img = null_mut();
    let result = (|| {
        if GdipLoadImageFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut img) != 0 || img.is_null() {
            return None;
        }
        let (mut iw, mut ih) = (0u32, 0u32);
        GdipGetImageWidth(img, &mut iw);
        GdipGetImageHeight(img, &mut ih);
        if iw == 0 || ih == 0 {
            return None;
        }
        let h = ((ih as i64 * w as i64) / iw as i64).max(1) as i32;
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dib = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, dib as _);
        let mut g = null_mut();
        if GdipCreateFromHDC(dc, &mut g) == 0 {
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBilinear);
            GdipDrawImageRectI(g, img, 0, 0, w, h);
            GdipDeleteGraphics(g);
        }
        SelectObject(dc, old);
        DeleteDC(dc);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for _ in 0..passes {
            box_blur(px, w as usize, h as usize, r);
        }
        Some((dib as isize, w, h))
    })();
    if !img.is_null() {
        GdipDisposeImage(img);
    }
    GdiplusShutdown(token);
    result
}

/// The BMP route without GDI+: Windows' decoded desktop picture works on builds whose GDI+ image decoder fails.
unsafe fn make_blurred_gdi(path: &std::path::Path, strength: u8) -> Option<(isize, i32, i32)> {
    use windows_sys::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::{LoadImageW, IMAGE_BITMAP, LR_LOADFROMFILE}};
    let (w, r, passes) = blur_params(strength);
    unsafe {
        let src = LoadImageW(null_mut(), wide(&path.to_string_lossy()).as_ptr(), IMAGE_BITMAP, 0, 0, LR_LOADFROMFILE);
        if src.is_null() {
            return None;
        }
        let result = (|| {
            let mut source_info: BITMAP = std::mem::zeroed();
            if GetObjectW(src, size_of::<BITMAP>() as i32, &mut source_info as *mut _ as _) == 0 || source_info.bmWidth == 0 || source_info.bmHeight == 0 {
                return None;
            }
            let h = ((source_info.bmHeight as i64 * w as i64) / source_info.bmWidth as i64).max(1) as i32;
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let dib = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                return None;
            }
            let (sdc, ddc) = (CreateCompatibleDC(null_mut()), CreateCompatibleDC(null_mut()));
            let old_src = SelectObject(sdc, src as _);
            let old_dst = SelectObject(ddc, dib as _);
            SetStretchBltMode(ddc, HALFTONE);
            SetBrushOrgEx(ddc, 0, 0, null_mut());
            let ok = StretchBlt(ddc, 0, 0, w, h, sdc, 0, 0, source_info.bmWidth, source_info.bmHeight, SRCCOPY);
            SelectObject(sdc, old_src);
            SelectObject(ddc, old_dst);
            DeleteDC(sdc);
            DeleteDC(ddc);
            if ok == 0 {
                DeleteObject(dib as _);
                return None;
            }
            let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
            for _ in 0..passes {
                box_blur(px, w as usize, h as usize, r);
            }
            Some((dib as isize, w, h))
        })();
        DeleteObject(src as _);
        result
    }
}

/// One horizontal and one vertical running-average pass of radius `r` over 0x00RRGGBB pixels.
pub fn box_blur(px: &mut [u32], w: usize, h: usize, r: usize) {
    let mut line = vec![0u32; w.max(h)];
    let pass = |get: &dyn Fn(usize) -> u32, n: usize, out: &mut [u32]| {
        let (mut sr, mut sg, mut sb, mut cnt) = (0u32, 0u32, 0u32, 0u32);
        let add = |c: u32, sr: &mut u32, sg: &mut u32, sb: &mut u32| {
            *sr += (c >> 16) & 0xFF;
            *sg += (c >> 8) & 0xFF;
            *sb += c & 0xFF;
        };
        let sub = |c: u32, sr: &mut u32, sg: &mut u32, sb: &mut u32| {
            *sr -= (c >> 16) & 0xFF;
            *sg -= (c >> 8) & 0xFF;
            *sb -= c & 0xFF;
        };
        for i in 0..r.min(n) {
            add(get(i), &mut sr, &mut sg, &mut sb);
            cnt += 1;
        }
        for i in 0..n {
            if i + r < n {
                add(get(i + r), &mut sr, &mut sg, &mut sb);
                cnt += 1;
            }
            if i > r {
                sub(get(i - r - 1), &mut sr, &mut sg, &mut sb);
                cnt -= 1;
            }
            out[i] = (sr / cnt) << 16 | (sg / cnt) << 8 | (sb / cnt);
        }
    };
    for y in 0..h {
        let row: Vec<u32> = px[y * w..(y + 1) * w].to_vec();
        pass(&|i| row[i], w, &mut line[..w]);
        px[y * w..(y + 1) * w].copy_from_slice(&line[..w]);
    }
    for x in 0..w {
        let col: Vec<u32> = (0..h).map(|y| px[y * w + x]).collect();
        pass(&|i| col[i], h, &mut line[..h]);
        for y in 0..h {
            px[y * w + x] = line[y];
        }
    }
}

/// Paints the part of the blurred wallpaper that lies under `screen` (the window's rectangle on its monitor) into
/// `dc` at (0, 0), stretched the way Windows fills the screen with it; then the tint `tint` (0x00BBGGRR) at `tint_a`,
/// and for the frosted kind the grain. False when there is no picture wallpaper (the caller paints its colour).
pub unsafe fn paint_wallpaper(dc: windows_sys::Win32::Graphics::Gdi::HDC, screen: RECT, tint: u32, tint_a: u8) -> bool {
    let (w, h) = (screen.right - screen.left, screen.bottom - screen.top);
    let eff = effective();
    if !stretch_wallpaper(dc, screen, w, h) {
        if eff == Glass::Atmosphere {
            crate::style::atmos::fill(dc, 0, 0, w, h, tint);
            return true;
        }
        return false;
    }
    let alpha = if eff == Glass::Atmosphere { tint_a.saturating_sub(28) } else { tint_a };
    veil(dc, RECT { left: 0, top: 0, right: w, bottom: h }, tint, alpha);
    if matches!(eff, Glass::Frosted | Glass::Atmosphere) {
        grain(dc, w, h);
    }
    true
}

/// The blurred wallpaper under `screen`, stretched the way Windows fills the screen with it, into `dc` at (0, 0) as
/// `dw` x `dh` (the live blur draws it at a quarter). False: no picture wallpaper.
unsafe fn stretch_wallpaper(dc: windows_sys::Win32::Graphics::Gdi::HDC, screen: RECT, dw: i32, dh: i32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    let Some((bmp, bw, bh)) = blurred_wallpaper() else { return false };
    let mon = MonitorFromRect(&screen, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return false;
    }
    let m = mi.rcMonitor;
    let (mw, mh) = ((m.right - m.left) as f32, (m.bottom - m.top) as f32);
    let s = (mw / bw as f32).max(mh / bh as f32); // "fill": cover the monitor, centred
    let (fw, fh) = (bw as f32 * s, bh as f32 * s); // the picture's size on the monitor
    let (ox, oy) = (m.left as f32 + (mw - fw) / 2.0, m.top as f32 + (mh - fh) / 2.0);
    // the source rectangle (in blurred-bitmap pixels) under the window
    let sx = (screen.left as f32 - ox) / s;
    let sy = (screen.top as f32 - oy) / s;
    let sw = (screen.right - screen.left) as f32 / s;
    let sh = (screen.bottom - screen.top) as f32 / s;
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, bmp as _);
    SetStretchBltMode(dc, HALFTONE);
    SetBrushOrgEx(dc, 0, 0, null_mut());
    StretchBlt(dc, 0, 0, dw, dh, src, sx as i32, sy as i32, sw.ceil().max(1.0) as i32, sh.ceil().max(1.0) as i32, SRCCOPY);
    SelectObject(src, old);
    DeleteDC(src);
    true
}

/// Our own blur with the tint the level asks for: the usual call for a window or popup painting its background.
pub unsafe fn paint_own(dc: windows_sys::Win32::Graphics::Gdi::HDC, screen: RECT, tint: u32, light: bool) -> bool {
    let tint = tint_color(tint, crate::style::pal().accent);
    if effective() == Glass::Live {
        return paint_live(dc, screen, tint, tint_alpha(light));
    }
    paint_wallpaper(dc, screen, tint, tint_alpha(light))
}

// ---------------------------------------------------------------- WinRust live blur (prototype)

/// One capture: what is under `rect` below its window, at a quarter size and blurred (an HBITMAP, `w` x `h`).
struct Shot {
    rect: RECT,
    bmp: isize,
    w: i32,
    h: i32,
    hash: u64,
    strength: u8,
}

thread_local! {
    static SHOTS: RefCell<Vec<Shot>> = const { RefCell::new(Vec::new()) };
}

static LIVE_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn same_rect(a: &RECT, b: &RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

fn cut(a: &RECT, b: &RECT) -> RECT {
    RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) }
}

/// The part of `hw` that shows on screen (DWM's visible frame: no invisible resize borders) when it belongs in the glass:
/// visible, not minimised, not cloaked (a store app away, another virtual desktop), not hung (PrintWindow would wait),
/// not the desktop itself (the wallpaper is drawn instead), not a colour-keyed, nearly invisible or click-through
/// overlay. None as well when it does not reach into `screen`.
unsafe fn shows_in(hw: HWND, screen: &RECT) -> Option<RECT> {
    use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if IsWindowVisible(hw) == 0 || IsIconic(hw) != 0 || IsHungAppWindow(hw) != 0 {
        return None;
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(hw, 14, (&mut cloaked as *mut u32).cast(), 4) == 0 && cloaked != 0 {
        return None; // DWMWA_CLOAKED
    }
    let ex = GetWindowLongW(hw, GWL_EXSTYLE) as u32;
    if ex & WS_EX_LAYERED != 0 {
        if ex & WS_EX_TRANSPARENT != 0 {
            return None;
        }
        let (mut key, mut a, mut flags) = (0u32, 0u8, 0u32);
        // (a per-pixel layered window fails this call: PrintWindow still renders it)
        if GetLayeredWindowAttributes(hw, &mut key, &mut a, &mut flags) != 0 && (flags & LWA_COLORKEY != 0 || (flags & LWA_ALPHA != 0 && a < 32)) {
            return None;
        }
    }
    let mut cls = [0u16; 32];
    let n = GetClassNameW(hw, cls.as_mut_ptr(), cls.len() as i32).max(0) as usize;
    if matches!(String::from_utf16_lossy(&cls[..n]).as_str(), "Progman" | "WorkerW") {
        return None;
    }
    let mut r: RECT = std::mem::zeroed();
    if DwmGetWindowAttribute(hw, 9, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32) != 0 {
        GetWindowRect(hw, &mut r); // DWMWA_EXTENDED_FRAME_BOUNDS failed
    }
    let i = cut(&r, screen);
    (i.right > i.left && i.bottom > i.top).then_some(r)
}

/// Whether `hw` hides everything below it inside `screen` (not layered, no window region, covers it all).
unsafe fn covers(hw: HWND, vis: &RECT, screen: &RECT) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, ERROR, GetWindowRgn};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if GetWindowLongW(hw, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0 {
        return false;
    }
    let rg = CreateRectRgn(0, 0, 0, 0);
    let shaped = GetWindowRgn(hw, rg) != ERROR as i32;
    DeleteObject(rg as _);
    !shaped && vis.left <= screen.left && vis.top <= screen.top && vis.right >= screen.right && vis.bottom >= screen.bottom
}

/// A window's picture at a quarter of its size, kept for a moment: several glass windows, or a refresh right after,
/// reuse it instead of printing the window again (window, its rect then, when, bitmap, size).
struct WinPic {
    hwnd: isize,
    rect: RECT,
    at: u64,
    bmp: isize,
    w: i32,
    h: i32,
}

thread_local! {
    static WINPICS: RefCell<Vec<WinPic>> = const { RefCell::new(Vec::new()) };
}

/// How long a window's picture is reused (an event about the window drops it sooner: `win_event`).
const PIC_AGE: u64 = 1500;

/// Forgets the kept picture of window `hw` (it moved, showed, hid...).
unsafe fn drop_pic(hw: isize) {
    WINPICS.with_borrow_mut(|v| {
        if let Some(i) = v.iter().position(|p| p.hwnd == hw) {
            let p = v.remove(i);
            windows_sys::Win32::Graphics::Gdi::DeleteObject(p.bmp as _);
        }
    });
}

/// The picture of `hw` at a quarter of its size and its window rect then: the kept one while it is fresh and the window
/// has not moved, else printed now (PrintWindow, PW_RENDERFULLCONTENT: DWM gives the window's picture, DirectX and store
/// apps included; the plain way when that fails; looked up at run time). None when it cannot be printed.
unsafe fn window_pic(sdc: windows_sys::Win32::Graphics::Gdi::HDC, hw: HWND) -> Option<(isize, i32, i32, RECT)> {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hw, &mut wr);
    let now = now_ms();
    let kept = WINPICS.with_borrow(|v| v.iter().find(|p| p.hwnd == hw as isize && same_rect(&p.rect, &wr) && now.saturating_sub(p.at) < PIC_AGE).map(|p| (p.bmp, p.w, p.h, p.rect)));
    if kept.is_some() {
        return kept;
    }
    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
    if ww <= 0 || wh <= 0 || ww > 16384 || wh > 16384 {
        return None;
    }
    let pw = GetProcAddress(GetModuleHandleW(wide("user32.dll").as_ptr()), b"PrintWindow\0".as_ptr())?;
    let pw: unsafe extern "system" fn(HWND, HDC, u32) -> i32 = std::mem::transmute(pw);
    let tdc = CreateCompatibleDC(sdc);
    let tb = CreateCompatibleBitmap(sdc, ww, wh);
    let told = SelectObject(tdc, tb as _);
    let printed = pw(hw, tdc, 2) != 0 || pw(hw, tdc, 0) != 0;
    let mut out = None;
    if printed {
        let (qw, qh) = ((ww + 3) / 4, (wh + 3) / 4);
        let qdc = CreateCompatibleDC(sdc);
        let qb = CreateCompatibleBitmap(sdc, qw, qh);
        let qold = SelectObject(qdc, qb as _);
        SetStretchBltMode(qdc, HALFTONE);
        SetBrushOrgEx(qdc, 0, 0, null_mut());
        StretchBlt(qdc, 0, 0, qw, qh, tdc, 0, 0, ww, wh, SRCCOPY);
        SelectObject(qdc, qold);
        DeleteDC(qdc);
        drop_pic(hw as isize);
        WINPICS.with_borrow_mut(|v| {
            v.push(WinPic { hwnd: hw as isize, rect: wr, at: now, bmp: qb as isize, w: qw, h: qh });
            while v.len() > 12 {
                let x = v.remove(0);
                DeleteObject(x.bmp as _);
            }
        });
        out = Some((qb as isize, qw, qh, wr));
    }
    SelectObject(tdc, told);
    DeleteObject(tb as _);
    DeleteDC(tdc);
    out
}

/// Draws the visible part of `hw` inside `screen` into the quarter-size canvas `cdc`, from its quarter-size picture.
unsafe fn draw_window(cdc: windows_sys::Win32::Graphics::Gdi::HDC, sdc: windows_sys::Win32::Graphics::Gdi::HDC, hw: HWND, vis: &RECT, screen: &RECT) {
    use windows_sys::Win32::Graphics::Gdi::*;
    let Some((qb, qw, qh, wr)) = window_pic(sdc, hw) else { return };
    let i = cut(vis, screen);
    let (dx, dy) = ((i.left - screen.left) / 4, (i.top - screen.top) / 4);
    let (dw, dh) = (((i.right - screen.left) + 3) / 4 - dx, ((i.bottom - screen.top) + 3) / 4 - dy);
    let (sx, sy) = (((i.left - wr.left) / 4).clamp(0, qw - 1), ((i.top - wr.top) / 4).clamp(0, qh - 1));
    let (sw, sh) = ((((i.right - wr.left) + 3) / 4).min(qw) - sx, (((i.bottom - wr.top) + 3) / 4).min(qh) - sy);
    let pdc = CreateCompatibleDC(sdc);
    let pold = SelectObject(pdc, qb as _);
    StretchBlt(cdc, dx, dy, dw.max(1), dh.max(1), pdc, sx, sy, sw.max(1), sh.max(1), SRCCOPY);
    SelectObject(pdc, pold);
    DeleteDC(pdc);
}

/// What is under `screen` below `me` in the z-order, put together at a quarter size, then blurred at strength `s`: the
/// blurred wallpaper (else the desktop colour), then each window below `me` that reaches into the rect, bottom one first.
/// Never `me` or anything above it, so a window cannot capture itself.
unsafe fn compose(me: HWND, screen: RECT, s: u8) -> Option<(isize, i32, i32, u64, Vec<isize>)> {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GW_HWNDNEXT, GetWindow};
    let (w, h) = (screen.right - screen.left, screen.bottom - screen.top);
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return None;
    }
    let (sw, sh) = ((w + 3) / 4, (h + 3) / 4);
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw, biHeight: -sh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
    let mut bits: *mut core::ffi::c_void = null_mut();
    let dib = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        return None;
    }
    let sdc = GetDC(null_mut());
    let cdc = CreateCompatibleDC(sdc);
    let cold = SelectObject(cdc, dib as _);
    SetStretchBltMode(cdc, HALFTONE);
    SetBrushOrgEx(cdc, 0, 0, null_mut());
    if !stretch_wallpaper(cdc, screen, sw, sh) {
        let br = CreateSolidBrush(GetSysColor(COLOR_BACKGROUND));
        FillRect(cdc, &RECT { left: 0, top: 0, right: sw, bottom: sh }, br);
        DeleteObject(br as _);
    }
    // the windows below `me` (walked top down, at most 24), drawn bottom up; a window that hides the rest ends the walk
    let mut below = Vec::new();
    let mut hw = GetWindow(me, GW_HWNDNEXT);
    while !hw.is_null() && below.len() < 24 {
        if let Some(vis) = shows_in(hw, &screen) {
            let stop = covers(hw, &vis, &screen);
            below.push((hw, vis));
            if stop {
                break;
            }
        }
        hw = GetWindow(hw, GW_HWNDNEXT);
    }
    for (hw, vis) in below.iter().rev() {
        draw_window(cdc, sdc, *hw, vis, &screen);
    }
    SelectObject(cdc, cold);
    DeleteDC(cdc);
    ReleaseDC(null_mut(), sdc);
    GdiFlush();
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (sw * sh) as usize);
    let (r, passes) = match s {
        1 => (2, 2),
        2 => (3, 3),
        4 => (6, 3),
        _ => (4, 3),
    };
    for _ in 0..passes {
        box_blur(px, sw as usize, sh as usize, r);
    }
    // a cheap fingerprint (top bits only): did anything behind change since the last capture of this place
    let hash = px.iter().step_by(5).fold(0xcbf2_9ce4_8422_2325u64, |a, &p| (a ^ (p & 0x00F0_F0F0) as u64).wrapping_mul(0x0100_0000_01b3));
    Some((dib as isize, sw, sh, hash, below.iter().map(|(h, _)| *h as isize).collect()))
}

/// Keeps a new capture of `screen` (replacing the last one of that place); the generation moves on when it differs.
unsafe fn keep(screen: RECT, made: (isize, i32, i32, u64), s: u8) {
    SHOTS.with_borrow_mut(|v| {
        let mut changed = true;
        if let Some(i) = v.iter().position(|x| same_rect(&x.rect, &screen)) {
            let old = v.remove(i);
            changed = old.hash != made.3 || old.strength != s;
            windows_sys::Win32::Graphics::Gdi::DeleteObject(old.bmp as _);
        }
        if changed {
            LIVE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        v.push(Shot { rect: screen, bmp: made.0, w: made.1, h: made.2, hash: made.3, strength: s });
        while v.len() > 8 {
            let x = v.remove(0);
            windows_sys::Win32::Graphics::Gdi::DeleteObject(x.bmp as _);
        }
    });
}

/// Paints the live blur under `screen` into `dc` at (0, 0), stretched back to full size, the tint over it. Painting never
/// captures: without a capture of this place yet (live_pin, live_refresh, live_capture) the blurred wallpaper stands in.
unsafe fn paint_live(dc: windows_sys::Win32::Graphics::Gdi::HDC, screen: RECT, tint: u32, tint_a: u8) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    let s = strength();
    let Some((bmp, sw, sh)) = SHOTS.with_borrow(|v| v.iter().find(|x| same_rect(&x.rect, &screen) && x.strength == s).map(|x| (x.bmp, x.w, x.h))) else {
        return paint_wallpaper(dc, screen, tint, tint_a);
    };
    let (w, h) = (screen.right - screen.left, screen.bottom - screen.top);
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, bmp as _);
    SetStretchBltMode(dc, HALFTONE);
    SetBrushOrgEx(dc, 0, 0, null_mut());
    StretchBlt(dc, 0, 0, w, h, src, 0, 0, sw, sh, SRCCOPY);
    SelectObject(src, old);
    DeleteDC(src);
    veil(dc, RECT { left: 0, top: 0, right: w, bottom: h }, tint, tint_a);
    true
}

/// The live blur's generation: it moves on when a new capture differs from the last one of its place (a cached
/// background, like the bar's, is then painted again).
pub fn live_gen() -> u32 {
    LIVE_GEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// A new capture for window `me` at `screen` (the bar's one-second tick); true when it changed.
pub unsafe fn live_refresh(me: HWND, screen: RECT) -> bool {
    if effective() != Glass::Live {
        return false;
    }
    let before = live_gen();
    let s = strength();
    if let Some((bmp, w, h, hash, below)) = compose(me, screen, s) {
        keep(screen, (bmp, w, h, hash), s);
        WATCHED.with_borrow_mut(|v| {
            if let Some(x) = v.iter_mut().find(|x| x.hwnd == me as isize) {
                x.below = below;
            }
        });
    }
    live_gen() != before
}

/// A window about to show at `screen` (a panel, a menu): its capture now.
pub unsafe fn live_pin(me: HWND, screen: RECT) {
    live_refresh(me, screen);
}

/// An app window's capture for its client area (after it opens, when a move or resize ends, when the glass changes);
/// then paint it again. True when it changed.
pub unsafe fn live_capture(me: HWND) -> bool {
    use windows_sys::Win32::Foundation::POINT;
    if effective() == Glass::Live {
        live_watch(me, true); // and again when what is behind it changes
    }
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(me, &mut cr);
    let mut o = POINT { x: 0, y: 0 };
    ClientToScreen(me, &mut o);
    live_refresh(me, RECT { left: o.x, top: o.y, right: o.x + cr.right, bottom: o.y + cr.bottom })
}

/// A glass window that follows what is behind it: the window, whether its capture covers its client area (else the
/// whole window), the windows its last capture drew, whether a new capture is due.
struct Watched {
    hwnd: isize,
    client: bool,
    below: Vec<isize>,
    due: bool,
}

thread_local! {
    static WATCHED: RefCell<Vec<Watched>> = const { RefCell::new(Vec::new()) };
    static LIVE_SINK: Cell<isize> = const { Cell::new(0) }; // a message-only window: the settle timer
    static LIVE_HOOKED: Cell<bool> = const { Cell::new(false) };
    static LIVE_EVENTS: Cell<(u64, u64, bool)> = const { Cell::new((0, 0, false)) }; // first event, last event, timer on
}

/// Lets `me` follow what is behind it under the live blur: when a window below it (or one that comes into its place)
/// moves, shows, hides, is minimised or restored, comes to the front or closes, a new capture follows once things have
/// been quiet for a third of a second (at most 1.5 s after the first event), and `me` and its children are painted
/// again. `client`: its capture covers its client area (as live_capture), else the whole window (live_refresh with its
/// window rect: the bar). live_capture calls this itself.
pub unsafe fn live_watch(me: HWND, client: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
    WATCHED.with_borrow_mut(|v| {
        v.retain(|w| IsWindow(w.hwnd as HWND) != 0);
        if !v.iter().any(|w| w.hwnd == me as isize) {
            v.push(Watched { hwnd: me as isize, client, below: Vec::new(), due: false });
        }
    });
    hook();
}

/// Whether `me` already follows what is behind it.
pub fn live_watched(me: HWND) -> bool {
    WATCHED.with_borrow(|v| v.iter().any(|w| w.hwnd == me as isize))
}

/// Once per thread: the message-only window for the settle timer and the two window-event hooks (out of context: they
/// come through this thread's message loop; SetWinEventHook looked up at run time).
unsafe fn hook() {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if LIVE_HOOKED.get() {
        return;
    }
    LIVE_HOOKED.set(true);
    let hi = GetModuleHandleW(null());
    let cls = wide("WinRustLiveGlassSink");
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(sink_proc), hInstance: hi, lpszClassName: cls.as_ptr(), ..std::mem::zeroed() });
    LIVE_SINK.set(CreateWindowExW(0, cls.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), hi, null()) as isize);
    type Proc = unsafe extern "system" fn(isize, u32, HWND, i32, i32, u32, u32);
    let Some(set) = GetProcAddress(GetModuleHandleW(wide("user32.dll").as_ptr()), b"SetWinEventHook\0".as_ptr()) else { return };
    let set: unsafe extern "system" fn(u32, u32, *mut core::ffi::c_void, Option<Proc>, u32, u32, u32) -> isize = std::mem::transmute(set);
    // EVENT_SYSTEM_FOREGROUND .. EVENT_SYSTEM_MINIMIZEEND, EVENT_OBJECT_DESTROY .. EVENT_OBJECT_LOCATIONCHANGE
    set(0x0003, 0x0017, null_mut(), Some(win_event), 0, 0, 0);
    set(0x8001, 0x800B, null_mut(), Some(win_event), 0, 0, 0);
}

unsafe extern "system" fn win_event(_hook: isize, _event: u32, hwnd: HWND, obj: i32, child: i32, _thread: u32, _ms: u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // top-level windows only (OBJID_WINDOW, CHILDID_SELF): not the caret, the cursor, controls...
    if hwnd.is_null() || obj != 0 || child != 0 || WATCHED.with_borrow(|v| v.is_empty()) {
        return;
    }
    if GetAncestor(hwnd, GA_ROOT) != hwnd || effective() != Glass::Live {
        return;
    }
    drop_pic(hwnd as isize); // its picture is out of date
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut r);
    let due = WATCHED.with_borrow_mut(|v| {
        let mut due = false;
        for w in v.iter_mut().filter(|w| w.hwnd != hwnd as isize) {
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(w.hwnd as HWND, &mut wr);
            let i = cut(&r, &wr);
            // it was drawn in the last capture (it may have gone), or it reaches into the glass window now
            if w.below.contains(&(hwnd as isize)) || (i.right > i.left && i.bottom > i.top) {
                w.due = true;
                due = true;
            }
        }
        due
    });
    if due {
        let now = now_ms();
        let (first, _, on) = LIVE_EVENTS.get();
        if !on {
            SetTimer(LIVE_SINK.get() as HWND, 1, 100, None);
        }
        LIVE_EVENTS.set((if on { first } else { now }, now, true));
    }
}

unsafe extern "system" fn sink_proc(h: HWND, m: u32, wp: usize, lp: isize) -> isize {
    use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_INVALIDATE, RedrawWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if m == WM_TIMER && wp == 1 {
        let now = now_ms();
        let (first, last, _) = LIVE_EVENTS.get();
        if now.saturating_sub(last) < 350 && now.saturating_sub(first) < 1500 {
            return 0; // not quiet yet
        }
        KillTimer(h, 1);
        LIVE_EVENTS.set((0, 0, false));
        let due: Vec<(isize, bool)> = WATCHED.with_borrow_mut(|v| {
            v.retain(|w| IsWindow(w.hwnd as HWND) != 0);
            v.iter_mut()
                .filter(|w| w.due)
                .map(|w| {
                    w.due = false;
                    (w.hwnd, w.client)
                })
                .collect()
        });
        for (hw, client) in due {
            let hw = hw as HWND;
            if IsWindowVisible(hw) == 0 || IsIconic(hw) != 0 {
                continue;
            }
            let changed = if client {
                live_capture(hw)
            } else {
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(hw, &mut wr);
                live_refresh(hw, wr)
            };
            if changed {
                RedrawWindow(hw, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
            }
        }
        return 0;
    }
    DefWindowProcW(h, m, wp, lp)
}

/// `color` (0x00BBGGRR) over `r` at `a` (0..255): a 1x1 bitmap stretched with AlphaBlend.
pub unsafe fn veil(dc: windows_sys::Win32::Graphics::Gdi::HDC, r: RECT, color: u32, a: u8) {
    use windows_sys::Win32::Graphics::Gdi::*;
    if a == 0 || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let tdc = CreateCompatibleDC(dc);
    let tb = CreateCompatibleBitmap(dc, 1, 1);
    let told = SelectObject(tdc, tb as _);
    SetPixel(tdc, 0, 0, color & 0x00FF_FFFF);
    let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: a, AlphaFormat: 0 };
    GdiAlphaBlend(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, tdc, 0, 0, 1, 1, bf);
    SelectObject(tdc, told);
    DeleteObject(tb as _);
    DeleteDC(tdc);
}

/// The frosted kind: a 64 px tile of fine white grain (premultiplied, alpha 4..22) over the whole area.
unsafe fn grain(dc: windows_sys::Win32::Graphics::Gdi::HDC, w: i32, h: i32) {
    use windows_sys::Win32::Graphics::Gdi::*;
    const T: i32 = 64;
    let mut tile = GRAIN.get();
    if tile == 0 {
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: T, biHeight: -T, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dib = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            return;
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (T * T) as usize);
        for (i, p) in px.iter_mut().enumerate() {
            let a = 4 + hash(i as u32) % 19; // white, premultiplied: every channel = alpha
            *p = a << 24 | a << 16 | a << 8 | a;
        }
        tile = dib as isize;
        GRAIN.set(tile);
    }
    let tdc = CreateCompatibleDC(dc);
    let old = SelectObject(tdc, tile as _);
    let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let (tw, th) = ((w - x).min(T), (h - y).min(T));
            GdiAlphaBlend(dc, x, y, tw, th, tdc, 0, 0, tw, th, bf);
            x += T;
        }
        y += T;
    }
    SelectObject(tdc, old);
    DeleteDC(tdc);
}

/// A small integer hash (the grain's noise).
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_11_system_backdrop_is_reserved_for_mica() {
        assert_eq!(system_backdrop(Glass::Mica), 2);
        assert_eq!(system_backdrop(Glass::Blur), 1);
        assert_eq!(system_backdrop(Glass::Acrylic), 1);
        for kind in [Glass::Auto, Glass::Solid, Glass::Clear, Glass::TintedClear, Glass::Aero, Glass::Wallpaper, Glass::Frosted, Glass::Live, Glass::Atmosphere] {
            assert_eq!(system_backdrop(kind), 1);
        }
    }

    #[test]
    fn app_window_look_keeps_clear_and_native_glass_available() {
        for part in [Part::Explorer, Part::Settings, Part::TaskManager] {
            for has_controls in [false, true] {
                assert_eq!(app_window_look(Glass::Clear, part, has_controls), Look::Glass, "Clear must be available on {part:?}");
                assert_eq!(app_window_look(Glass::Blur, part, has_controls), Look::Glass, "Blur must not collapse to Solid on {part:?}");
                assert_eq!(app_window_look(Glass::Acrylic, part, has_controls), Look::Glass, "Acrylic must not collapse to Solid on {part:?}");
                assert_eq!(app_window_look(Glass::Mica, part, has_controls), Look::Glass, "Mica must be Look::Glass on {part:?}");
                assert_eq!(app_window_look(Glass::Frosted, part, has_controls), Look::Own);
                assert_eq!(app_window_look(Glass::Wallpaper, part, has_controls), Look::Own);
                assert_eq!(app_window_look(Glass::Live, part, has_controls), Look::Own);
                assert_eq!(app_window_look(Glass::Solid, part, has_controls), Look::Solid);
            }
        }
        // The same lookup applies to other WinRust windows.
        assert_eq!(app_window_look(Glass::Clear, Part::Photos, false), Look::Glass);
        assert_eq!(app_window_look(Glass::Blur, Part::Search, true), Look::Glass);
    }

    #[test]
    fn clear_and_mica_reveal_the_background() {
        assert_eq!(material_alpha(Glass::Clear, 143), 0);
        assert_eq!(material_alpha(Glass::TintedClear, 143), 143);
        assert!(Glass::TintedClear.see_through());
        assert!(!Glass::TintedClear.dwm());
        assert_eq!(parse_config(&format_config(Config { kind: Glass::TintedClear, ..Config::default() })).kind, Glass::TintedClear);
        assert_eq!(material_alpha(Glass::Mica, 216), 0);
        assert_eq!(material_alpha(Glass::Blur, 216), 216);
        assert_eq!(material_alpha(Glass::Acrylic, 204), 204);
    }

    #[test]
    fn reads_old_and_new_files() {
        assert_eq!(parse_config("blur"), Config { kind: Glass::Blur, ..Config::default() });
        let apps = PARTS.iter().filter(|p| p.app()).fold(0, |m, p| m | p.bit());
        assert_eq!(parse_config("kind=frosted\nstrength=1\nwindows=0\n"), Config { kind: Glass::Frosted, strength: 1, accent: false, off: apps });
        assert_eq!(parse_config("off=menus, explorer,nope").off, Part::Menus.bit() | Part::Explorer.bit());
        assert_eq!(parse_config("strength=9"), Config { strength: 4, ..Config::default() });
        assert_eq!(parse_config(""), Config::default());
        let c = Config { kind: Glass::Clear, strength: 2, accent: true, off: Part::Settings.bit() | Part::Taskbar.bit() };
        assert_eq!(parse_config(&format_config(c)), c);
        assert!(!parse_config("tint=theme").accent);
    }
}
