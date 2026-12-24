//! topbar: the Start menu model like Windows 8.1 (full screen) (start.rs has the shared core). The Start screen covers the
//! whole monitor, the bar included: the blurred wallpaper (glass tiles) or a solid dark theme colour behind, "Start" in
//! light type at the top left, the user, power and search at the top right. The pinned apps are tiles on a 70 px grid
//! with 10 px between cells (small 70, medium 150, wide 310 x 150, large 310 x 310), packed column by column in groups
//! that flow from left to right; the area scrolls sideways. A round arrow at the bottom left opens the Apps view (every
//! app in columns under letter headings, sorted by name or by most used); typing shows the search results in the same
//! columns. Layout in logical px (sc()), drawn from the theme's colours over a dark background (white text).
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;
use std::ffi::c_void;
use windows_sys::Win32::Graphics::GdiPlus::{
    CompositingQualityHighQuality, GdipCreateBitmapFromHBITMAP, GdipDisposeImage, GdipDrawImagePoints, GdipDrawImageRectI,
    GdipGetImageHeight, GdipGetImageWidth, GdipLoadImageFromFile, GdipLoadImageFromStream, GdipSetCompositingQuality, GdipSetInterpolationMode,
    GpBitmap, GpImage, InterpolationModeHighQualityBicubic, PointF,
};

const LM: i32 = 120; // left margin (8.1 has about this much)
const CELL: i32 = 70;
const GAP: i32 = 10;
const STEP: i32 = CELL + GAP;
const GROUP_GAP: i32 = 50; // between two tile groups
const HEAD: i32 = 104; // where the header ends (the area below scrolls)
const FOOT: i32 = 76; // the bottom bar (round arrow, status line)
const CAP: i32 = 30; // group caption height
const COL_W: i32 = 260; // a column of the Apps view
const ROW_H: i32 = 46; // an app row
const BTN: i32 = 44; // round header buttons
const LIST_TOP: i32 = 164; // the Apps view's first row (under the sort buttons)
const WHITE: u32 = 0x00FF_FFFF;

/// Act::Model(n): the sort choice of the Apps view and the Start customization pane.
const M_NAME: u16 = 1;
const M_USED: u16 = 2;
// Personalization commands live above the alphabet commands; act() handles them before the model's ordinary choices.
const M_PATTERN: u16 = 30_000; // + stable pattern value; wholly above the alphabet commands
const M_BACKGROUND: u16 = 20; // + palette index
const M_ACCENT: u16 = 40; // + palette index
const M_PAGE: u16 = 60; // + 1 patterns, 2 background, 3 accent
const M_PERSON_BACK: u16 = 70;
const M_PERSON_CLOSE: u16 = 71;
const M_DESKTOP_BG: u16 = 72;
const M_CUSTOM_PATTERN: u16 = 73;
const M_IMPORT_DLL: u16 = 74;
const M_CUSTOM_BACKGROUND: u16 = 75;
const M_CUSTOM_ACCENT: u16 = 76;
const M_COLOR_RED: u16 = 80;
const M_COLOR_GREEN: u16 = 81;
const M_COLOR_BLUE: u16 = 82;
const M_COLOR_APPLY: u16 = 83;
const M_COLOR_CANCEL: u16 = 84;

const LAUNCH_MS: u64 = 460;

/// A tile selected on the 8.1 home screen. The app and its painted rectangle are kept, not a list index that could change
/// while the launch is in flight; the source bitmap is rendered once on the first animation frame.
struct ItemLaunch {
    app: (String, Vec<u16>),
    action: Act,
    rect: RECT,
    size: TileSize,
    began: u64,
    bitmap: isize,
}

struct ResourceBitmap {
    source: u16,
    background: u32,
    accent: u32,
    tint: bool,
    bitmap: isize,
    w: i32,
    h: i32,
}

#[derive(Clone, Copy, Debug)]
struct LaunchGeometry {
    cx: f32,
    cy: f32,
    half_w: f32,
    half_h: f32,
    shear: f32,
}

/// Expansion towards the screen centre plus a signed horizontal projection: its sign change is the vertical-axis turn.
fn launch_geometry(rect: RECT, screen_w: i32, screen_h: i32, t: f32) -> LaunchGeometry {
    let t = t.clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    let (rw, rh) = ((rect.right - rect.left).max(1) as f32, (rect.bottom - rect.top).max(1) as f32);
    let target = ((screen_w as f32 * 0.54 / rw).min(screen_h as f32 * 0.54 / rh)).clamp(1.35, 4.0);
    let scale = 1.0 + (target - 1.0) * e;
    let angle = t * std::f32::consts::PI;
    LaunchGeometry {
        cx: (rect.left + rect.right) as f32 / 2.0 * (1.0 - e) + screen_w as f32 / 2.0 * e,
        cy: (rect.top + rect.bottom) as f32 / 2.0 * (1.0 - e) + screen_h as f32 / 2.0 * e,
        half_w: rw * scale * angle.cos() / 2.0,
        half_h: rh * scale * (1.0 + angle.sin().abs() * 0.04) / 2.0,
        shear: rh * scale * angle.sin() * 0.075,
    }
}

fn clear_item_launch() {
    if let Some(launch) = LAUNCH.with_borrow_mut(|l| l.take())
        && launch.bitmap > 0
    {
        unsafe { DeleteObject(launch.bitmap as _) };
    }
}

pub(super) fn item_launching() -> bool {
    LAUNCH.with_borrow(|l| l.is_some())
}

/// Starts the retained-tile launch; false for an invalid rectangle or a second click while one is already running.
pub(super) fn animate_item(app: &(String, Vec<u16>), action: Act, rect: RECT) -> bool {
    if item_launching() || rect.right <= rect.left || rect.bottom <= rect.top {
        return false;
    }
    let size = tile_size(&Data::path_of(app));
    LAUNCH.with_borrow_mut(|l| *l = Some(ItemLaunch { app: app.clone(), action, rect, size, began: unsafe { now_ms() }, bitmap: 0 }));
    true
}

/// Takes the app only when its animation is over. The caller then closes Start after using the unchanged launch path.
pub(super) fn take_finished_item() -> Option<(String, Vec<u16>)> {
    let done = LAUNCH.with_borrow(|l| l.as_ref().is_some_and(|launch| unsafe { now_ms() }.saturating_sub(launch.began) >= LAUNCH_MS));
    if !done {
        return None;
    }
    let launch = LAUNCH.with_borrow_mut(|l| l.take())?;
    if launch.bitmap > 0 {
        unsafe { DeleteObject(launch.bitmap as _) };
    }
    Some(launch.app)
}

fn is_launch_action(action: Act) -> bool {
    LAUNCH.with_borrow(|l| l.as_ref().is_some_and(|launch| launch.action == action))
}

/// Hover animation keys: at or above 1_000_000, the range fly clears each time a panel opens (no stale glow).
const HK: i32 = 1_500_000_000;

thread_local! {
    static BG: Cell<(i32, i32, u32, u64, isize)> = const { Cell::new((0, 0, 0, 0, 0)) }; // w, h, colour, wallpaper / glass key, bitmap (0 none yet, -1 no wallpaper)
    static SORT: Cell<u8> = const { Cell::new(0) }; // Apps view: 0 by name, 1 by most used
    static JUMP: Cell<Option<char>> = const { Cell::new(None) };
    static LAY: RefCell<AppsLay> = RefCell::new(AppsLay::default()); // the Apps view / results layout
    static HOME: RefCell<HomeLay> = RefCell::new(HomeLay::default()); // the tile layout
    static CHECK: Cell<Option<std::time::Instant>> = const { Cell::new(None) }; // when the tile sizes were last compared
    static APPS_MODE: Cell<bool> = const { Cell::new(false) }; // the last paint showed the Apps view or results (key())
    static SWITCH: Cell<Option<std::time::Instant>> = const { Cell::new(None) }; // the Apps view's short slide-in
    static DESKTOP_BG: Cell<(isize, i32, i32)> = const { Cell::new((0, 0, 0)) }; // bitmap and its actual pixel size when Start opened
    static DESKTOP_MIGRATED: Cell<bool> = const { Cell::new(false) }; // old file-based hide flag migrated to the pin list
    static SEE_THROUGH: Cell<Option<bool>> = const { Cell::new(None) }; // cached see-through setting
    static SEE_BMP: Cell<(i32, i32, isize, i32, i32)> = const { Cell::new((0, 0, 0, 0, 0)) }; // screen_w, screen_h, bitmap, cap_w, cap_h
    static BG_RETRY: Cell<u64> = const { Cell::new(0) };
    static BG_KEY: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    static SEE_COMPOSED: Cell<(i32, i32, u32, isize)> = const { Cell::new((0, 0, 0, 0)) };
    static SEE_RETRY: Cell<u64> = const { Cell::new(0) };
    static LAUNCH: RefCell<Option<ItemLaunch>> = const { RefCell::new(None) };
    // Custom pattern: bitmap, width, height, path/colour signature, last check (milliseconds).
    static CUSTOM: Cell<(isize, i32, i32, u64, u64)> = const { Cell::new((0, 0, 0, 0, 0)) };
    static PERSON: Cell<i18n::style::Start81Personalization> = const { Cell::new(i18n::style::Start81Personalization::DEFAULT) };
    static PERSONALIZING: Cell<bool> = const { Cell::new(false) };
    static PERSON_PAGE: Cell<u8> = const { Cell::new(0) }; // 0 Start, 1 patterns, 2 background, 3 accent, 4/5 custom RGB
    static DLL: RefCell<Option<super::start81dll::Catalog>> = const { RefCell::new(None) };
    static DLL_ATTEMPT: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
    static DLL_READY: Cell<bool> = const { Cell::new(false) };
    static DLL_ERROR: Cell<bool> = const { Cell::new(false) };
    static RESOURCE_BITMAPS: RefCell<Vec<ResourceBitmap>> = const { RefCell::new(Vec::new()) };
    static COLOR_WORK: Cell<u32> = const { Cell::new(0) }; // embedded RGB editor: uncommitted color and its active slider
    static COLOR_DRAG: Cell<Option<u8>> = const { Cell::new(None) };
}

pub(super) fn personalizing() -> bool {
    PERSONALIZING.get()
}

/// True only for commands the open pane actually paints. Imported pattern IDs reach 64200 and overlap the shared core's
/// user/group actions, so Start asks this before dispatching any core action while personalization is visible.
pub(super) fn owns(n: u16) -> bool {
    if !personalizing() {
        return false;
    }
    (M_PAGE + 1..=M_PAGE + 3).contains(&n)
        || matches!(n, M_PERSON_BACK | M_PERSON_CLOSE | M_CUSTOM_PATTERN | M_IMPORT_DLL | M_CUSTOM_BACKGROUND | M_CUSTOM_ACCENT
            | M_COLOR_RED | M_COLOR_GREEN | M_COLOR_BLUE | M_COLOR_APPLY | M_COLOR_CANCEL)
        || personalization_choice(PERSON.get(), n).is_some()
}

pub(super) fn close_personalization() {
    PERSONALIZING.set(false);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
}

pub(super) fn personalize() {
    clear_item_launch();
    set_power_open(false);
    PERSONALIZING.set(true);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
    PERSON.set(i18n::style::start81_personalization());
    clear_custom();
    BG_KEY.set(None);
}

pub(super) fn escape() -> bool {
    if !PERSONALIZING.get() {
        return false;
    }
    if custom_color_page().is_some() {
        leave_custom_color();
    } else if PERSON_PAGE.get() != 0 {
        PERSON_PAGE.set(0);
        scroll_to(1, 0);
    } else {
        close_personalization();
    }
    true
}

pub(super) fn accent() -> u32 {
    PERSON.get().accent
}

pub(super) fn personalization_background() -> u32 {
    PERSON.get().background
}

/// The selected custom image's path is separate from the compact numeric/color personalization state.
fn custom_pattern_file() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join("WinRust").join("start81-custom-pattern.txt"))
}

fn custom_pattern_path() -> Option<std::path::PathBuf> {
    custom_pattern_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).map(Into::into)
}

fn pattern_dll_file() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join("WinRust").join("start81-pattern-dll.txt"))
}

fn conventional_pattern_dll() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join("WinRust").join("imageres.dll"))
}

fn pattern_dll_path() -> Option<std::path::PathBuf> {
    let imported = pattern_dll_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).map(Into::into);
    imported.or_else(|| conventional_pattern_dll().filter(|path| path.is_file()))
}

fn clear_resource_bitmaps() {
    for old in RESOURCE_BITMAPS.take() {
        if old.bitmap != 0 { unsafe { DeleteObject(old.bitmap as _) }; }
    }
}

fn clear_dll() {
    clear_resource_bitmaps();
    DLL.take();
    DLL_ATTEMPT.take();
    DLL_READY.set(false);
    DLL_ERROR.set(false);
}

/// Reopens the catalog only on the first use after Start opens (or after the picker explicitly replaces it). A failed
/// attempt is cached too, so a missing DLL cannot make every Start repaint perform file and PE-resource work.
fn sync_dll() {
    if DLL_READY.replace(true) {
        return;
    }
    let wanted = pattern_dll_path();
    clear_resource_bitmaps();
    DLL.take();
    DLL_ATTEMPT.set(wanted.clone());
    if let Some(path) = wanted {
        DLL.set(unsafe { super::start81dll::Catalog::open(&path) });
        DLL_ERROR.set(DLL.with_borrow(|d| d.as_ref().is_none_or(|catalog| catalog.preview_ids(sc(100)).is_empty())));
    }
}

fn dll_patterns() -> Vec<u16> {
    sync_dll();
    DLL.with_borrow(|dll| dll.as_ref().map_or_else(Vec::new, |d| d.preview_ids(sc(100)).iter().filter_map(|id| imported_pattern(*id)).collect()))
}

fn dll_resource_id(pattern: u16) -> Option<u16> {
    let id = imported_id(pattern)?;
    sync_dll();
    DLL.with_borrow(|dll| dll.as_ref()?.resources.iter().any(|r| r.id == id).then_some(id))
}

fn dll_resource_source(pattern: u16, full: bool) -> Option<u16> {
    let preview = imported_id(pattern)?;
    sync_dll();
    DLL.with_borrow(|dll| {
        let catalog = dll.as_ref()?;
        if full {
            catalog.full_id(preview, sc(100))
        } else {
            catalog.resources.iter().any(|r| r.id == preview && (r.width, r.height) == (102, 102)).then_some(preview)
        }
    })
}

fn dll_resource_bytes(source: u16) -> Option<Vec<u8>> {
    sync_dll();
    DLL.with_borrow(|dll| dll.as_ref()?.bytes_id(source))
}

fn dll_is_embedded(source: u16) -> bool {
    DLL.with_borrow(|dll| dll.as_ref().is_some_and(|d| d.is_embedded(source)))
}

fn dll_parts_81(pattern: u16) -> Vec<super::start81dll::Part> {
    let Some(preview) = imported_id(pattern).filter(|id| (20_002..=22_101).contains(id)) else { return Vec::new() };
    sync_dll();
    DLL.with_borrow(|dll| dll.as_ref().map_or_else(Vec::new, |d| d.parts_81(preview)))
}

fn dll_import_failed() -> bool {
    sync_dll();
    DLL_ERROR.get()
}

/// Persist a stable resource identity, not an enumeration index. Both supported ID ranges fit without collisions.
fn imported_pattern(id: u16) -> Option<u16> {
    match id {
        10_000..=11_999 => Some(30_000 + (id - 10_000)),
        20_000..=22_200 => Some(32_000 + (id - 20_000)),
        _ => None,
    }
}

fn imported_id(pattern: u16) -> Option<u16> {
    match pattern {
        30_000..=31_999 => Some(10_000 + (pattern - 30_000)),
        32_000..=34_200 => Some(20_000 + (pattern - 32_000)),
        _ => None,
    }
}

fn choose_pattern_dll() {
    use winrust_common::pick::Picked;
    let title = t!("Импорт орнаментов из DLL", "Import patterns from a DLL", ja: "DLL からパターンを読み込む", pt: "Importar padrões de uma DLL", zh: "从 DLL 导入图案");
    if let Picked::File(path) = winrust_common::pick::open_file(super::FH.get(), title, &[("Windows resource DLL", "*.dll")]) {
        // Validate before saving: a random DLL with no Start-pattern PNGs must not replace a working selection.
        let Some(catalog) = (unsafe { super::start81dll::Catalog::open(&path) }) else {
            DLL_ERROR.set(true);
            return;
        };
        let Some(first) = catalog.preview_ids(sc(100)).first().copied() else {
            DLL_ERROR.set(true);
            return;
        };
        if let Some(f) = pattern_dll_file() {
            if let Some(parent) = f.parent() { let _ = std::fs::create_dir_all(parent); }
            if std::fs::write(f, path.to_string_lossy().as_bytes()).is_ok() {
                DLL.set(Some(catalog));
                DLL_ATTEMPT.set(Some(path));
                DLL_READY.set(true);
                DLL_ERROR.set(false);
                clear_resource_bitmaps();
                update_personalization(|p| p.pattern = imported_pattern(first).unwrap_or(0));
            }
        }
    }
}

fn clear_custom() {
    let old = CUSTOM.replace((0, 0, 0, 0, 0));
    if old.0 != 0 {
        unsafe { DeleteObject(old.0 as _) };
    }
}

fn update_personalization(update: impl FnOnce(&mut i18n::style::Start81Personalization)) {
    let mut p = PERSON.get();
    update(&mut p);
    PERSON.set(p);
    i18n::style::set_start81_personalization(p);
    clear_custom();
    clear_resource_bitmaps();
    BG_KEY.set(None);
    drop_see_composed();
    BUSY.set(true);
}

fn choose_custom_pattern() {
    use winrust_common::pick::Picked;
    let title = t!("Выбрать свой орнамент", "Choose a custom pattern", ja: "カスタム パターンを選択", pt: "Escolher padrão personalizado", zh: "选择自定义图案");
    let images = t!("Изображения", "Images", ja: "画像", pt: "Imagens", zh: "图像");
    if let Picked::File(path) = winrust_common::pick::open_file(super::FH.get(), title, &[(images, "*.png;*.jpg;*.jpeg;*.bmp")]) {
        if let Some(f) = custom_pattern_file() {
            if let Some(parent) = f.parent() { let _ = std::fs::create_dir_all(parent); }
            if std::fs::write(f, path.to_string_lossy().as_bytes()).is_ok() {
                update_personalization(|p| p.pattern = 8);
            }
        }
    }
}

/// The custom editor is a page inside personalization (4 background, 5 accent), never a modal desktop window. This is
/// important on RT: a separate dialog can take activation and make Start close its pane before a color is chosen.
fn custom_color_page() -> Option<bool> {
    match PERSON_PAGE.get() {
        4 => Some(false),
        5 => Some(true),
        _ => None,
    }
}

fn choose_custom_color(accent: bool) {
    COLOR_WORK.set(if accent { PERSON.get().accent } else { PERSON.get().background });
    COLOR_DRAG.set(None);
    PERSON_PAGE.set(if accent { 5 } else { 4 });
    BUSY.set(true);
}

fn leave_custom_color() {
    if let Some(accent) = custom_color_page() {
        PERSON_PAGE.set(if accent { 3 } else { 2 });
        COLOR_DRAG.set(None);
    }
}

fn channel_action(channel: u8) -> u16 {
    M_COLOR_RED + channel as u16
}

fn color_with_channel(color: u32, channel: u8, value: u8) -> u32 {
    match channel {
        0 => (color & 0x00FF_FF00) | value as u32,
        1 => (color & 0x00FF_00FF) | (value as u32) << 8,
        _ => (color & 0x0000_FFFF) | (value as u32) << 16,
    }
}

fn color_at(rc: RECT, x: i32, color: u32, channel: u8) -> u32 {
    let value = ((x - rc.left).clamp(0, (rc.right - rc.left - 1).max(0)) * 255 / (rc.right - rc.left - 1).max(1)) as u8;
    color_with_channel(color, channel, value)
}

fn color_move(channel: u8, rc: RECT, x: i32) {
    COLOR_WORK.set(color_at(rc, x, COLOR_WORK.get(), channel));
    BUSY.set(true);
}

/// Start press/drag/release forwards these while a slider is captured. Looking up the channel's original rect (rather
/// than the rect under the pointer) lets a drag continue beyond either end of the track, clamped to 0..255.
pub(super) fn color_press(x: i32, y: i32) {
    if custom_color_page().is_none() {
        return;
    }
    if let Some((rc, Act::Model(action))) = super::start::hit(x, y)
        && (M_COLOR_RED..=M_COLOR_BLUE).contains(&action)
    {
        let channel = (action - M_COLOR_RED) as u8;
        COLOR_DRAG.set(Some(channel));
        color_move(channel, rc, x);
    }
}

pub(super) fn color_active() -> bool {
    COLOR_DRAG.get().is_some()
}

pub(super) fn color_drag(x: i32, _y: i32) -> bool {
    let Some(channel) = COLOR_DRAG.get() else { return false };
    if let Some((rc, _)) = hit_rects().into_iter().find(|(_, action)| *action == Act::Model(channel_action(channel))) {
        color_move(channel, rc, x);
    }
    true
}

pub(super) fn color_release() -> bool {
    COLOR_DRAG.take().is_some()
}

#[allow(dead_code)]
pub(super) fn size() -> (i32, i32) {
    (1280, 720) // not used: the 8.1 screen takes the monitor (start::size)
}

fn t_start() -> &'static str {
    t!("Начальный экран", "Start", ja: "スタート", pt: "Início", zh: "开始")
}
fn t_apps() -> &'static str {
    t!("Приложения", "Apps", ja: "アプリ", pt: "Aplicativos", zh: "应用")
}
fn t_search() -> &'static str {
    t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索")
}
fn t_pinned() -> &'static str {
    t!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定")
}
fn t_most_used() -> &'static str {
    t!("Часто используемые", "Most used", ja: "よく使うアプリ", pt: "Mais usados", zh: "最常用")
}
fn t_by_name() -> &'static str {
    t!("по имени", "by name", ja: "名前順", pt: "por nome", zh: "按名称")
}
fn t_by_used() -> &'static str {
    t!("по частоте использования", "by most used", ja: "使用頻度順", pt: "por mais usados", zh: "按最常用")
}
fn t_none() -> &'static str {
    t!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果")
}

fn desktop_hidden() -> bool {
    if !DESKTOP_MIGRATED.get() {
        DESKTOP_MIGRATED.set(true);
        let old = appdata_file("topbar-start81-desktop-hidden");
        if old.exists() {
            let was_hidden = std::fs::read_to_string(&old).ok().is_some_and(|s| s.trim() == "1");
            let _ = std::fs::remove_file(&old);
            if was_hidden {
                super::start_toggle(super::start::DESKTOP_PIN_PATH);
            } else {
                super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
            }
        }
    }
    !super::start_pinned(super::start::DESKTOP_PIN_PATH)
}

fn desktop_hide(hidden: bool) {
    let currently = !desktop_hidden();
    if hidden == currently {
        return;
    }
    if hidden {
        super::start_toggle(super::start::DESKTOP_PIN_PATH); // remove if present
    } else {
        super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
    }
}

/// True when the 8.1 Start background should show the actual desktop (with open apps) instead of only the wallpaper.
fn see_through() -> bool {
    SEE_THROUGH.get().unwrap_or_else(|| {
        let on = winrust_common::style::start81_see_through();
        SEE_THROUGH.set(Some(on));
        on
    })
}

/// Activating Desktop always puts its home tile back, then Start closes to reveal the previous desktop.
pub(super) fn desktop_open() {
    if !super::start_pinned(super::start::DESKTOP_PIN_PATH) {
        super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
    }
}

/// Resize or unpin the desktop tile. Apps keeps a permanent entry, so unpin is recoverable.
pub(super) unsafe fn desktop_menu(hw: HWND, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, popup, At, Pick};
    clear_press();
    clear_lift();
    let mut m = Menu::new();
    let mut sub = Menu::new();
    let now = tile_size("desktop");
    for (k, s) in TILE_SIZES.iter().enumerate() {
        sub.item(10 + k as u32, "", s.label()).radio(*s == now);
    }
    m.submenu("", t!("Изменить размер", "Resize", ja: "サイズ変更", pt: "Redimensionar", zh: "调整大小"), sub);
    m.item(4, "", t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar do Iniciar", zh: "从“开始”屏幕取消固定"));
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, 16, None);
    match picked {
        Pick::Item(4) => desktop_hide(true),
        Pick::Item(id) if (10..=13).contains(&id) => set_tile_size("desktop", TILE_SIZES[(id - 10) as usize]),
        _ => {}
    }
    false
}

/// An offscreen-only desktop sample. It draws recognizable horizontal bands and a window without reading the server's
/// screen, so release pictures exercise the real cover-crop path while keeping the host desktop out of the image.
unsafe fn preview_desktop() -> (isize, i32, i32) {
    let (w, h) = (960, 540);
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let bmp = CreateCompatibleBitmap(scr, w, h);
    ReleaseDC(null_mut(), scr);
    if mem.is_null() || bmp.is_null() {
        if !mem.is_null() { DeleteDC(mem); }
        if !bmp.is_null() { DeleteObject(bmp as _); }
        return (0, 0, 0);
    }
    let old = SelectObject(mem, bmp);
    for i in 0..12 {
        let color = if i % 2 == 0 { 0x0080_5020 } else { 0x00A0_6030 };
        fill(mem, RECT { left: 0, top: i * h / 12, right: w, bottom: (i + 1) * h / 12 }, color, 0);
    }
    fill(mem, RECT { left: 190, top: 70, right: 790, bottom: 480 }, 0x0020_2018, 0);
    fill(mem, RECT { left: 200, top: 60, right: 780, bottom: 105 }, 0x00D7_7800, 0);
    fill(mem, RECT { left: 200, top: 105, right: 780, bottom: 465 }, 0x00F0_F0F0, 0);
    fill(mem, RECT { left: 225, top: 135, right: 350, bottom: 430 }, 0x00D0_D0D0, 0);
    for i in 0..5 {
        fill(mem, RECT { left: 385, top: 150 + i * 48, right: 730, bottom: 166 + i * 48 }, 0x0080_8080, 0);
    }
    SelectObject(mem, old);
    DeleteDC(mem);
    (bmp as isize, w, h)
}

unsafe fn capture_desktop() -> (isize, i32, i32) {
    if PREVIEW_SCREEN.load(Relaxed) != 0 {
        return preview_desktop();
    }
    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    if w <= 0 || h <= 0 {
        return (0, 0, 0);
    }
    // Keep the monitor's own aspect ratio and enough pixels for a large tile at 150% DPI. The tile crops this later.
    let th = 540;
    let tw = ((w as i64 * th as i64 + h as i64 / 2) / h as i64).clamp(1, 7680) as i32;
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let bmp = CreateCompatibleBitmap(scr, tw, th);
    let old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, HALFTONE);
    SetBrushOrgEx(mem, 0, 0, null_mut());
    let ok = StretchBlt(mem, 0, 0, tw, th, scr, 0, 0, w, h, SRCCOPY | 0x4000_0000);
    SelectObject(mem, old);
    DeleteDC(mem);
    ReleaseDC(null_mut(), scr);
    if ok != 0 { (bmp as isize, tw, th) } else { DeleteObject(bmp as _); (0, 0, 0) }
}

/// Captures the whole desktop to a 32-bpp DIB at quarter size, blurs it, and returns the bitmap handle.
/// `hash` is a cheap fingerprint used to cache the result while Start stays open.
unsafe fn capture_see_through(w: i32, h: i32) -> Option<(isize, i32, i32, u64)> {
    if PREVIEW_SCREEN.load(Relaxed) != 0 {
        return None; // server renders must never capture the live desktop
    }
    if w <= 0 || h <= 0 {
        return None;
    }
    let (sw, sh) = ((w / 4).max(1), (h / 4).max(1));
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = sw;
    bmi.bmiHeader.biHeight = -sh; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits: *mut u8 = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits as *mut _ as *mut *mut c_void, null_mut(), 0);
    if bmp.is_null() {
        return None;
    }
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, HALFTONE);
    SetBrushOrgEx(mem, 0, 0, null_mut());
    let ok = StretchBlt(mem, 0, 0, sw, sh, scr, 0, 0, w, h, SRCCOPY | CAPTUREBLT);
    SelectObject(mem, old);
    DeleteDC(mem);
    ReleaseDC(null_mut(), scr);
    if ok == 0 {
        DeleteObject(bmp as _);
        return None;
    }
    // blur the quarter image
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (sw * sh) as usize);
    winrust_common::glass::box_blur(px, sw as usize, sh as usize, 6);
    winrust_common::glass::box_blur(px, sw as usize, sh as usize, 6);
    // cheap hash
    let hash = px.iter().step_by(7).fold(0xcbf2_9ce4_8422_2325u64, |a, &p| (a ^ (p & 0x00F0_F0F0) as u64).wrapping_mul(0x0100_0000_01b3));
    Some((bmp as isize, sw, sh, hash))
}

/// The centred source rectangle for a cover (not contain) preview: crop the long axis, never letterbox or distort it.
fn cover_crop(sw: i32, sh: i32, dw: i32, dh: i32) -> (i32, i32, i32, i32) {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return (0, 0, sw.max(0), sh.max(0));
    }
    if sw as i64 * dh as i64 > dw as i64 * sh as i64 {
        let cw = ((sh as i64 * dw as i64 + dh as i64 / 2) / dh as i64).clamp(1, sw as i64) as i32;
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        let ch = ((sw as i64 * dh as i64 + dw as i64 / 2) / dw as i64).clamp(1, sh as i64) as i32;
        (0, (sh - ch) / 2, sw, ch)
    }
}

unsafe fn desktop_tile_body(dc: HDC, f: &Fonts, rc: RECT) {
    fill_a(dc, rc, accent(), 220, tile_rad());
    let (bmp, sw, sh) = DESKTOP_BG.get();
    if bmp != 0 && sw > 0 && sh > 0 {
        let src = CreateCompatibleDC(dc);
        let old = SelectObject(src, bmp as _);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        let (dw, dh) = ((rc.right - rc.left - 2).max(1), (rc.bottom - rc.top - 2).max(1));
        let (sx, sy, cw, ch) = cover_crop(sw, sh, dw, dh);
        StretchBlt(dc, rc.left + 1, rc.top + 1, dw, dh, src, sx, sy, cw, ch, SRCCOPY);
        SelectObject(src, old);
        DeleteDC(src);
    } else {
        SelectObject(dc, f.glyph);
        text(dc, "\u{E7F4}", rc, WHITE, DT_CENTER);
    }
    SelectObject(dc, f.small);
    let label = RECT { left: rc.left + sc(8), top: rc.bottom - sc(26), right: rc.right - sc(6), bottom: rc.bottom - sc(4) };
    text(dc, t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面"), label, WHITE, DT_LEFT);
}

unsafe fn desktop_tile(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT) {
    desktop_tile_body(dc, f, rc);
    if cx.over == Some(Act::Desktop) {
        stroke_a(dc, rc, WHITE, 220, tile_rad(), sc(2) as f32);
    }
}

/// The lifted Desktop tile (drawn by start::lift_draw).
pub(super) unsafe fn desktop_tile_lift(dc: HDC, f: &Fonts, rc: RECT) {
    desktop_tile_body(dc, f, rc);
}

/// The Start background and wallpaper veil come from Start's own persisted color, not the taskbar accent.
fn bg_color() -> u32 {
    PERSON.get().background
}

/// Pushes `a` at `rc` where it shows on screen (a tile scrolled half out is clickable in its visible half).
fn push_clipped(v: &mut Vec<(RECT, Act)>, rc: RECT, area: RECT, a: Act) {
    let c = RECT { left: rc.left.max(area.left), top: rc.top.max(area.top), right: rc.right.min(area.right), bottom: rc.bottom.min(area.bottom) };
    if c.right > c.left && c.bottom > c.top {
        v.push((c, a));
    }
}

/// The reference 8.1 transition: Start's surroundings fade into its background while the selected tile remains, grows
/// towards the middle and turns around its vertical axis. Reduced motion never enters this path (start::request_item).
unsafe fn paint_item_launch(dc: HDC, cx: &Ctx, f: &Fonts) {
    LAUNCH.with_borrow_mut(|slot| {
        let Some(launch) = slot.as_mut() else { return };
        let elapsed = now_ms().saturating_sub(launch.began);
        let t = (elapsed as f32 / LAUNCH_MS as f32).clamp(0.0, 1.0);
        if t < 1.0 {
            BUSY.set(true);
        }
        let (tw, th) = (launch.rect.right - launch.rect.left, launch.rect.bottom - launch.rect.top);
        if launch.bitmap == 0 {
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, tw, th);
            if mem.is_null() || bmp.is_null() {
                if !mem.is_null() { DeleteDC(mem); }
                if !bmp.is_null() { DeleteObject(bmp as _); }
                launch.bitmap = -1;
            } else {
                let old = SelectObject(mem, bmp);
                let local_rect = RECT { left: 0, top: 0, right: tw, bottom: th };
                fill(mem, local_rect, bg_color(), 0);
                let local = Ctx { w: tw, h: th, view: View::Home, focus: usize::MAX, power: false, user: false, over: None, confirm: -1, note: String::new() };
                tile(mem, &local, f, launch.action, None, local_rect, &launch.app, launch.size);
                let _ = take_glass_tiles(); // local coordinates must not leak into the full-screen glass list
                SelectObject(mem, old);
                DeleteDC(mem);
                launch.bitmap = bmp as isize;
            }
        }
        let veil = (1.0 - (1.0 - t).powi(2)) * 228.0;
        fill_a(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bg_color(), veil as u8, 0);
        if launch.bitmap <= 0 {
            return;
        }
        let g = launch_geometry(launch.rect, cx.w, cx.h, t);
        let points = [
            PointF { X: g.cx - g.half_w, Y: g.cy - g.half_h + g.shear },
            PointF { X: g.cx + g.half_w, Y: g.cy - g.half_h - g.shear },
            PointF { X: g.cx - g.half_w, Y: g.cy + g.half_h + g.shear },
        ];
        let mut graphics: *mut GpGraphics = null_mut();
        let mut image: *mut GpBitmap = null_mut();
        if GdipCreateFromHDC(dc, &mut graphics) == 0 && !graphics.is_null()
            && GdipCreateBitmapFromHBITMAP(launch.bitmap as _, null_mut(), &mut image) == 0 && !image.is_null()
        {
            GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            GdipSetCompositingQuality(graphics, CompositingQualityHighQuality);
            GdipDrawImagePoints(graphics, image as _, points.as_ptr(), 3);
        }
        if !image.is_null() { GdipDisposeImage(image as _); }
        if !graphics.is_null() { GdipDeleteGraphics(graphics); }
    });
}

/// Path and modification signature for the custom pattern cache. Recoloring is part of the key as well.
fn custom_key(path: &std::path::Path, background: u32, accent: u32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    if let Ok(meta) = std::fs::metadata(path) {
        (meta.len(), meta.modified().ok()).hash(&mut h);
    }
    (background, accent).hash(&mut h);
    h.finish()
}

fn colorref_to_dib_pixel(c: u32) -> u32 {
    0xFF00_0000 | ((c & 255) << 16) | (c & 0xFF00) | ((c >> 16) & 255)
}

/// Recolors a decoded image so full-screen tattoos follow the user's chosen `background` and `accent`.
///
/// - Alpha-carried art (8.1 RCDATA pieces): source coverage is the art weight. Opaque art becomes `accent`,
///   transparent pixels become `background`, and edges blend once (no squared alpha darkening or black halos).
/// - Opaque art on a solid source background (Windows 8 preset strips): the dominant source color maps to
///   `background` and color distance from it maps detail toward `accent`. Preset-baked background RGB never leaks.
fn recolor_pixels(px: &mut [u32], background: u32, accent: u32) {
    if px.is_empty() {
        return;
    }
    let translucent = px.iter().filter(|p| (**p >> 24) < 240).count();
    if translucent * 100 > px.len() {
        for p in px.iter_mut() {
            let alpha = (*p >> 24) as f32 / 255.0;
            let color = mix(background, accent, alpha.clamp(0.0, 1.0));
            *p = colorref_to_dib_pixel(color);
        }
        return;
    }
    // Dominant source background color from a quantized mode over a bounded sample.
    let step = (px.len() / 4096).max(1);
    let mut buckets: std::collections::HashMap<u32, (u32, u32, u32, u32)> = std::collections::HashMap::new();
    for i in (0..px.len()).step_by(step) {
        let (r, g, b) = ((px[i] >> 16) & 255, (px[i] >> 8) & 255, px[i] & 255);
        let key = (r >> 4) | ((g >> 4) << 4) | ((b >> 4) << 8);
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 += r as u32;
        e.1 += g as u32;
        e.2 += b as u32;
        e.3 += 1;
    }
    let (_, (sr, sg, sb, n)) = buckets.into_iter().max_by_key(|(_, v)| v.3).unwrap();
    let bg_rgb = ((sr / n) as f32, (sg / n) as f32, (sb / n) as f32);
    let dist = |p: u32| {
        let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
        let (dr, dg, db) = (r as f32 - bg_rgb.0, g as f32 - bg_rgb.1, b as f32 - bg_rgb.2);
        (dr * dr + dg * dg + db * db).sqrt()
    };
    let mut dmax: f32 = 1.0;
    for i in (0..px.len()).step_by(step) {
        dmax = dmax.max(dist(px[i]));
    }
    for p in px.iter_mut() {
        let w = (dist(*p) / dmax).clamp(0.0, 1.0);
        let color = mix(background, accent, w);
        *p = colorref_to_dib_pixel(color);
    }
}

/// Decodes an already loaded GDI+ image. With `tint`, the resource is recolored to `background`/`accent`;
/// without it the resource's authored RGB is preserved (picker thumbnails). The caller owns `img`.
unsafe fn decode_image(img: *mut GpImage, background: u32, accent: u32, max_long: u32, tint: bool) -> Option<(isize, i32, i32)> {
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(img, &mut iw);
    GdipGetImageHeight(img, &mut ih);
    if iw == 0 || ih == 0 {
        return None;
    }
    let long = iw.max(ih);
    let (w, h) = if long > max_long {
        (((iw as u64 * max_long as u64) / long as u64).max(1) as i32, ((ih as u64 * max_long as u64) / long as u64).max(1) as i32)
    } else {
        (iw as i32, ih as i32)
    };
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        if !dib.is_null() { DeleteObject(dib as _); }
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        DeleteObject(dib as _);
        return None;
    }
    let old = SelectObject(dc, dib as _);
    std::ptr::write_bytes(bits, 0, (w * h) as usize * 4);
    let mut graphics = null_mut();
    let mut ok = GdipCreateFromHDC(dc, &mut graphics) == 0 && !graphics.is_null();
    if ok {
        GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
        ok = GdipDrawImageRectI(graphics, img, 0, 0, w, h) == 0;
        GdipDeleteGraphics(graphics);
    }
    SelectObject(dc, old);
    DeleteDC(dc);
    if !ok {
        DeleteObject(dib as _);
        return None;
    }
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    if tint {
        recolor_pixels(px, background, accent);
    } else {
        for p in px {
            // GDI+ already decoded the source's exact BGRA. BitBlt consumes an opaque DIB, so retain RGB.
            *p = 0xFF00_0000 | (*p & 0x00FF_FFFF);
        }
    }
    Some((dib as isize, w, h))
}

/// Decode and recolor a custom pattern once. White becomes the accent, black the background, gray a proportional blend;
/// alpha is composited over the background. Large sources shrink to at most 512 px on their long axis.
unsafe fn decode_custom(path: &std::path::Path, background: u32, accent: u32) -> Option<(isize, i32, i32)> {
    let mut img = null_mut();
    if GdipLoadImageFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut img) != 0 || img.is_null() {
        return None;
    }
    let out = decode_image(img, background, accent, 512, true);
    GdipDisposeImage(img);
    out
}

unsafe fn release_com(object: *mut c_void) {
    if !object.is_null() {
        let vtable = *(object as *mut *mut *mut c_void);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable.add(2));
        release(object);
    }
}

/// GDI+ accepts an IStream for a resource PNG; CreateStreamOnHGlobal keeps this independent of a temporary file.
unsafe fn decode_resource(bytes: &[u8], background: u32, accent: u32, authored_colors: bool) -> Option<(isize, i32, i32)> {
    use windows_sys::Win32::System::{
        Com::StructuredStorage::CreateStreamOnHGlobal,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    if bytes.is_empty() {
        return None;
    }
    let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if memory.is_null() {
        return None;
    }
    let dest = GlobalLock(memory);
    if dest.is_null() {
        GlobalFree(memory);
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest as *mut u8, bytes.len());
    GlobalUnlock(memory);
    let mut stream = null_mut();
    if CreateStreamOnHGlobal(memory, 1, &mut stream) < 0 || stream.is_null() {
        GlobalFree(memory);
        return None;
    }
    let mut img = null_mut();
    let loaded = GdipLoadImageFromStream(stream, &mut img) == 0 && !img.is_null();
    let out = if loaded { decode_image(img, background, accent, 4096, !authored_colors) } else { None };
    if !img.is_null() { GdipDisposeImage(img); }
    release_com(stream); // also releases the HGLOBAL
    out
}

/// The cached custom bitmap for the current file and two theme colors. A changed file is noticed within one second.
unsafe fn custom_bitmap(background: u32, accent: u32) -> (isize, i32, i32) {
    let now = now_ms();
    let old = CUSTOM.get();
    if old.4 != 0 && now.saturating_sub(old.4) < 1000 {
        return (old.0, old.1, old.2);
    }
    let path = custom_pattern_path();
    let key = path.as_ref().map_or(0, |p| custom_key(p, background, accent));
    if key != old.3 || (old.0 == 0 && key != 0) {
        clear_custom();
        let decoded = path.as_ref().and_then(|p| unsafe { decode_custom(p, background, accent) });
        if let Some((bmp, w, h)) = decoded {
            CUSTOM.set((bmp, w, h, key, now));
        } else {
            CUSTOM.set((0, 0, 0, key, now));
        }
    } else {
        CUSTOM.set((old.0, old.1, old.2, old.3, now));
    }
    let now = CUSTOM.get();
    (now.0, now.1, now.2)
}

/// Tiles a bitmap in Start's coordinate system. Taking the source phase from the destination coordinates is important:
/// a thumbnail at (x, y) must show the same crop as that part of the full screen, not restart the texture at its own top left.
unsafe fn paint_tiled(dc: HDC, area: RECT, bmp: isize, w: i32, h: i32) {
    if bmp == 0 || w <= 0 || h <= 0 {
        return; // a missing / invalid source leaves the plain background, never a black bitmap
    }
    let src = CreateCompatibleDC(dc);
    if src.is_null() {
        return;
    }
    let old = SelectObject(src, bmp as _);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    let mut y = area.top;
    while y < area.bottom {
        let sy = y.rem_euclid(h);
        let ch = (h - sy).min(area.bottom - y);
        let mut x = area.left;
        while x < area.right {
            let sx = x.rem_euclid(w);
            let cw = (w - sx).min(area.right - x);
            BitBlt(dc, x, y, cw, ch, src, sx, sy, SRCCOPY);
            x += cw;
        }
        y += ch;
    }
    RestoreDC(dc, saved);
    SelectObject(src, old);
    DeleteDC(src);
}

unsafe fn paint_custom(dc: HDC, area: RECT, background: u32, accent: u32) {
    let (bmp, w, h) = custom_bitmap(background, accent);
    paint_tiled(dc, area, bmp, w, h);
}

/// Imported thumbnails and large variants are decoded on demand and bounded to 32 DIBs. The cache key is the actual or
/// stable embedded source ID, so a 102px picker preview can never be reused as full Start artwork (or vice versa).
unsafe fn source_bitmap(source: u16, background: u32, accent: u32, tint: bool) -> (isize, i32, i32) {
    if let Some(found) = RESOURCE_BITMAPS.with_borrow(|cache| cache.iter().find(|b| b.source == source && b.background == background && b.accent == accent && b.tint == tint).map(|b| (b.bitmap, b.w, b.h))) {
        return found;
    }
    // Full-screen artwork follows the selected background/accent. Picker thumbnails keep authored colors so motifs
    // stay recognizable in the grid; 8.1 embedded pieces always carry alpha and are recolored for full-screen use.
    let decoded = if source == 0 { None } else { dll_resource_bytes(source).and_then(|bytes| unsafe { decode_resource(&bytes, background, accent, !tint) }) };
    let (bitmap, w, h) = decoded.unwrap_or((0, 0, 0));
    RESOURCE_BITMAPS.with_borrow_mut(|cache| {
        if cache.len() >= 32 {
            let old = cache.remove(0);
            if old.bitmap != 0 { DeleteObject(old.bitmap as _); }
        }
        cache.push(ResourceBitmap { source, background, accent, tint, bitmap, w, h });
    });
    (bitmap, w, h)
}

unsafe fn resource_bitmap(pattern: u16, background: u32, accent: u32, full: bool) -> (u16, isize, i32, i32) {
    let source = dll_resource_source(pattern, full).unwrap_or(0);
    let (bitmap, w, h) = source_bitmap(source, background, accent, full || dll_is_embedded(source));
    (source, bitmap, w, h)
}

unsafe fn paint_cover(dc: HDC, area: RECT, bmp: isize, w: i32, h: i32) {
    if bmp == 0 || w <= 0 || h <= 0 { return; }
    let src = CreateCompatibleDC(dc);
    if src.is_null() { return; }
    let old = SelectObject(src, bmp as _);
    let (sx, sy, sw, sh) = cover_crop(w, h, area.right - area.left, area.bottom - area.top);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    SetStretchBltMode(dc, STRETCH_HALFTONE);
    StretchBlt(dc, area.left, area.top, area.right - area.left, area.bottom - area.top, src, sx, sy, sw, sh, SRCCOPY);
    RestoreDC(dc, saved);
    SelectObject(src, old);
    DeleteDC(src);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EdgeBands {
    width: i32,
    first_y: i32,
    second_y: i32,
    first_h: i32,
    second_h: i32,
}

/// Native uniform scale (DPI-specific asset is already chosen by `full_id`), enlarged only enough to span the screen
/// width without distorting aspect.
fn artwork_size(w: i32, h: i32, min_width: i32) -> (i32, i32) {
    if w <= 0 || h <= 0 {
        return (0, 0);
    }
    let width = w.max(min_width);
    (width, (h as i64 * width as i64 / w as i64) as i32)
}

/// Verified against a real Windows 8 Start screenshot (`11801` on 1440x900): Windows draws the strip's top half at
/// native scale anchored to the top of the screen and its bottom half anchored to the bottom, with plain background
/// between them. Anchoring at the edges (never centering a joined stack) leaves no empty gap above the artwork.
fn edge_bands(area: RECT, w: i32, h: i32) -> EdgeBands {
    let (width, height) = artwork_size(w, h, area.right - area.left);
    let first_h = ((h / 2) as i64 * height as i64 / h.max(1) as i64) as i32;
    let second_h = height - first_h;
    EdgeBands { width, first_y: area.top, second_y: area.bottom - second_h, first_h, second_h }
}

/// Place an 8.1 part relative to its own screen edge: `offset` (already scaled) is measured inward from `area.top` for
/// top parts and from `area.bottom` (to the part's bottom edge) for bottom parts. Never centered as a joined stack.
fn band_part_y(area: RECT, top: bool, offset: i32, height: i32) -> i32 {
    if top { area.top + offset } else { area.bottom - offset - height }
}

unsafe fn paint_bands(dc: HDC, area: RECT, bmp: isize, w: i32, h: i32, background: u32) {
    fill(dc, area, background, 0);
    if bmp == 0 || w <= 0 || h < 2 { return; }
    let src = CreateCompatibleDC(dc);
    if src.is_null() { return; }
    let old = SelectObject(src, bmp as _);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    let bands = edge_bands(area, w, h);
    let scroll = scroll_area(0, RECT { left: area.left, top: sc(HEAD), right: area.right, bottom: area.bottom }, true);
    let pan = if i18n::style::reduce_motion() { 0 } else { scroll / 4 };
    let x = area.left - pan.clamp(0, (bands.width - (area.right - area.left)).max(0));
    SetStretchBltMode(dc, STRETCH_HALFTONE);
    StretchBlt(dc, x, bands.first_y, bands.width, bands.first_h, src, 0, 0, w, h / 2, SRCCOPY);
    StretchBlt(dc, x, bands.second_y, bands.width, bands.second_h, src, 0, h / 2, w, h - h / 2, SRCCOPY);
    RestoreDC(dc, saved);
    SelectObject(src, old);
    DeleteDC(src);
}

unsafe fn paint_parts_81(dc: HDC, area: RECT, pattern: u16, background: u32, accent: u32) {
    let parts = dll_parts_81(pattern);
    if parts.is_empty() { return; }
    fill(dc, area, background, 0);
    let scroll = scroll_area(0, RECT { left: area.left, top: sc(HEAD), right: area.right, bottom: area.bottom }, true);
    let pan = if i18n::style::reduce_motion() { 0 } else { scroll / 4 };
    // Parts come from the 100%-scale container; scale uniformly with DPI (sc(100) is 150 at 150% DPI).
    let scale = |v: i32| ((v as i64 * sc(100) as i64) / 100) as i32;
    let pan = pan.clamp(0, (scale(2000) - (area.right - area.left)).max(0));
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    SetStretchBltMode(dc, STRETCH_HALFTONE);
    for part in &parts {
        let (bmp, w, h) = source_bitmap(part.id, background, accent, true);
        if bmp == 0 || w <= 0 || h <= 0 || part.sy < 0 || part.sy >= h { continue; }
        let sh = part.height.min(h - part.sy).max(1);
        let dw = scale(w).max(1);
        let dh = (sh as i64 * dw as i64 / w as i64).max(1) as i32;
        let offset = scale(part.offset);
        let x = area.left + scale(part.x) - pan;
        let y = band_part_y(area, part.top, offset, dh);
        let src = CreateCompatibleDC(dc);
        if src.is_null() { continue; }
        let old = SelectObject(src, bmp as _);
        StretchBlt(dc, x, y, dw, dh, src, 0, part.sy, w, sh, SRCCOPY);
        SelectObject(src, old);
        DeleteDC(src);
    }
    RestoreDC(dc, saved);
}

unsafe fn paint_resource(dc: HDC, area: RECT, pattern: u16, background: u32, accent: u32) {
    let full = area.right - area.left > sc(300) && area.bottom - area.top > sc(200);
    if full && imported_id(pattern).is_some_and(|id| (20_002..=22_101).contains(&id)) {
        paint_parts_81(dc, area, pattern, background, accent);
        return;
    }
    let (_source, bmp, w, h) = resource_bitmap(pattern, background, accent, full);
    if full {
        paint_bands(dc, area, bmp, w, h, background);
    } else {
        paint_cover(dc, area, bmp, w, h);
    }
}

/// The selectable Start ornaments are original procedural work, so their background and accent can be recolored
/// independently and no Microsoft bitmap assets are tied to the MIT package. The same routine paints the full screen and
/// thumbnails. Pattern 8 is the user's own image; 30000 and above encode a stable ID in the optional user-supplied DLL.
unsafe fn paint_ornament(dc: HDC, area: RECT, pattern: u16, background: u32, accent: u32) {
    if pattern == 0 || area.right <= area.left || area.bottom <= area.top {
        return;
    }
    if pattern == 8 {
        paint_custom(dc, area, background, accent);
        return;
    }
    if imported_id(pattern).is_some() {
        paint_resource(dc, area, pattern, background, accent);
        return;
    }
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    let color = mix(background, accent, 0.72);
    let pen = CreatePen(PS_SOLID, sc(2).max(1), color);
    let old_pen = SelectObject(dc, pen as _);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let h = area.bottom - area.top;
    let step = if (9..=16).contains(&pattern) { sc(48).max(24) } else { sc(96).max(24) };
    let line = |x0: i32, y0: i32, x1: i32, y1: i32| {
        MoveToEx(dc, x0, y0, null_mut());
        LineTo(dc, x1, y1);
    };
    match pattern {
        1 | 6 => {
            let mut x = area.left - h;
            while x < area.right + h {
                line(x, area.bottom, x + h, area.top);
                if pattern == 6 { line(x, area.top, x + h, area.bottom); }
                x += step;
            }
        }
        2 => {
            let mut y = area.top - step / 2;
            while y < area.bottom + step {
                let mut x = area.left - step / 2;
                while x < area.right + step {
                    let r = step * 3 / 8;
                    Ellipse(dc, x - r, y - r, x + r, y + r);
                    Ellipse(dc, x - r / 2, y - r / 2, x + r / 2, y + r / 2);
                    x += step * 2;
                }
                y += step * 2;
            }
        }
        3 => {
            let mut y = area.top;
            let mut row = 0;
            while y < area.bottom + step {
                let mut x = area.left - step + (row % 2) * step / 2;
                while x < area.right + step {
                    line(x, y - step / 3, x + step / 3, y);
                    LineTo(dc, x, y + step / 3);
                    LineTo(dc, x - step / 3, y);
                    LineTo(dc, x, y - step / 3);
                    x += step;
                }
                y += step * 2 / 3;
                row += 1;
            }
        }
        4 => {
            SelectObject(dc, old_brush);
            let brush = CreateSolidBrush(color);
            let dot = sc(5).max(2);
            let mut y = area.top + step / 2;
            while y < area.bottom {
                let mut x = area.left + step / 2;
                while x < area.right {
                    let r = RECT { left: x - dot, top: y - dot, right: x + dot, bottom: y + dot };
                    FillRect(dc, &r, brush);
                    x += step;
                }
                y += step;
            }
            SelectObject(dc, old_pen);
            DeleteObject(brush as _);
        }
        5 => {
            let mut y = area.top + step / 2;
            while y < area.bottom + step {
                let mut x = area.left;
                MoveToEx(dc, x, y, null_mut());
                while x < area.right + 8 {
                    let yy = y + ((((x - area.left) / 12) as f32 * 0.42).sin() * sc(12) as f32) as i32;
                    LineTo(dc, x, yy);
                    x += 8;
                }
                y += step * 2 / 3;
            }
        }
        7 => {
            let mut y = area.top;
            while y < area.bottom + step {
                let mut x = area.left;
                while x < area.right + step {
                    line(x, y, x + step / 3, y + step / 3);
                    LineTo(dc, x + step * 2 / 3, y);
                    x += step;
                }
                y += step * 2 / 3;
            }
        }
        // Original Windows 8-inspired geometry: broad arcs, circuit traces, chevrons, grids, triangles, crosses,
        // petals and stepped blocks. These are deliberately not traced or extracted Microsoft bitmaps.
        9 => {
            let mut y = area.top - step;
            let mut row = 0;
            while y < area.bottom + step {
                let mut x = area.left - step;
                while x < area.right + step {
                    let d = step;
                    if row % 2 == 0 {
                        Arc(dc, x, y, x + d, y + d, x + step / 2, y, x, y + step / 2);
                    } else {
                        Arc(dc, x, y, x + d, y + d, x + step / 2, y + d, x + d, y + step / 2);
                    }
                    x += step;
                }
                y += step;
                row += 1;
            }
        }
        10 => {
            let mut y = area.top;
            let mut row = 0;
            while y < area.bottom + step {
                let mut x = area.left - step;
                while x < area.right + step {
                    let mid = x + step / 2;
                    line(x, y + step / 3, mid, y + step / 3);
                    LineTo(dc, mid, y + step * 2 / 3);
                    LineTo(dc, x + step, y + step * 2 / 3);
                    Rectangle(dc, mid - sc(4), y + step / 3 - sc(4), mid + sc(4), y + step / 3 + sc(4));
                    if row % 2 != 0 { line(mid, y, mid, y + step / 3); }
                    x += step;
                }
                y += step;
                row += 1;
            }
        }
        11 => {
            let mut y = area.top;
            while y < area.bottom + step {
                let mut x = area.left - step;
                while x < area.right + step {
                    line(x, y, x + step / 2, y + step / 2);
                    LineTo(dc, x, y + step);
                    x += step * 2 / 3;
                }
                y += step;
            }
        }
        12 => {
            let mut x = area.left;
            while x < area.right + step {
                line(x, area.top, x, area.bottom);
                x += step / 2;
            }
            let mut y = area.top;
            while y < area.bottom + step {
                line(area.left, y, area.right, y);
                y += step / 2;
            }
        }
        13 => {
            let mut y = area.top;
            let mut row = 0;
            while y < area.bottom + step {
                let mut x = area.left - step;
                while x < area.right + step {
                    if row % 2 == 0 {
                        line(x + step / 2, y, x + step, y + step * 2 / 3);
                        LineTo(dc, x, y + step * 2 / 3);
                        LineTo(dc, x + step / 2, y);
                    } else {
                        line(x, y, x + step, y);
                        LineTo(dc, x + step / 2, y + step * 2 / 3);
                        LineTo(dc, x, y);
                    }
                    x += step;
                }
                y += step * 2 / 3;
                row += 1;
            }
        }
        14 => {
            let mut y = area.top + step / 2;
            while y < area.bottom + step {
                let mut x = area.left + step / 2;
                while x < area.right + step {
                    let d = step / 4;
                    line(x - d, y, x + d, y);
                    line(x, y - d, x, y + d);
                    x += step;
                }
                y += step;
            }
        }
        15 => {
            let mut y = area.top + step;
            while y < area.bottom + step {
                let mut x = area.left + step;
                while x < area.right + step {
                    let d = step / 4;
                    for (px, py) in [(x, y - d), (x + d, y), (x, y + d), (x - d, y)] {
                        Ellipse(dc, px - d / 2, py - d / 2, px + d / 2, py + d / 2);
                    }
                    Ellipse(dc, x - d / 3, y - d / 3, x + d / 3, y + d / 3);
                    x += step * 2;
                }
                y += step * 2;
            }
        }
        16 => {
            let mut y = area.top;
            let mut row = 0;
            while y < area.bottom + step {
                let mut x = area.left - step;
                while x < area.right + step {
                    let off = (row % 2) * step / 3;
                    Rectangle(dc, x + off, y, x + off + step * 2 / 3, y + step / 3);
                    Rectangle(dc, x + off + step / 3, y + step / 3, x + off + step, y + step * 2 / 3);
                    x += step;
                }
                y += step * 2 / 3;
                row += 1;
            }
        }
        _ => {}
    }
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(pen as _);
    RestoreDC(dc, saved);
}

fn background_key() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", winrust_common::wallpaper::stamp()).hash(&mut h);
    (i18n::glass::strength(), i18n::glass::effective() as u8, PERSON.get()).hash(&mut h);
    h.finish()
}

fn drop_see_composed() {
    let (_, _, _, bitmap) = SEE_COMPOSED.replace((0, 0, 0, 0));
    if bitmap != 0 { unsafe { DeleteObject(bitmap as _) }; }
}

/// The background, drawn once into a cached screen-sized bitmap (the blurred wallpaper or the see-through desktop capture
/// under a veil) and copied each paint; a solid fill when the tiles are not glass or there is no picture wallpaper.
unsafe fn background(dc: HDC, cx: &Ctx, bgc: u32) {
    let _profile = start_profile::span(start_profile::Phase::Background81);
    let p = PERSON.get();
    let live_desktop = see_through();
    if p.desktop || live_desktop {
        // Desktop mode uses the wallpaper; the independent see-through option captures the actual desktop and apps.
        if live_desktop {
            let mut see = SEE_BMP.get();
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let retry = see.2 < 0 && now_ms().saturating_sub(SEE_RETRY.get()) >= 2000;
            if see.2 == 0 || retry || see.0 != sw || see.1 != sh {
                drop_see_composed();
                let _profile = start_profile::span(start_profile::Phase::Rebuild81);
                SEE_RETRY.set(now_ms());
                if see.2 > 0 {
                    DeleteObject(see.2 as _);
                }
                if let Some((bmp, cw, ch, _hash)) = capture_see_through(sw, sh) {
                    see = (sw, sh, bmp, cw, ch);
                } else {
                    see = (sw, sh, -1, 0, 0);
                }
                SEE_BMP.set(see);
            }
            if see.2 > 0 {
                let src = CreateCompatibleDC(dc);
                let mut composed = SEE_COMPOSED.get();
                if (composed.0, composed.1, composed.2) != (cx.w, cx.h, bgc) {
                    drop_see_composed();
                    let temp = CreateCompatibleDC(dc);
                    let bitmap = CreateCompatibleBitmap(dc, cx.w, cx.h);
                    if !temp.is_null() && !bitmap.is_null() && !src.is_null() {
                        let old = SelectObject(src, see.2 as _);
                        let previous = SelectObject(temp, bitmap);
                        SetStretchBltMode(temp, HALFTONE);
                        SetBrushOrgEx(temp, 0, 0, null_mut());
                        StretchBlt(temp, 0, 0, cx.w, cx.h, src, 0, 0, see.3, see.4, SRCCOPY);
                        i18n::glass::veil(temp, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 190);
                        SelectObject(temp, previous);
                        SelectObject(src, old);
                        composed = (cx.w, cx.h, bgc, bitmap as isize);
                        SEE_COMPOSED.set(composed);
                    } else {
                        if !bitmap.is_null() { DeleteObject(bitmap); }
                        composed = (0, 0, 0, 0);
                    }
                    if !temp.is_null() { DeleteDC(temp); }
                }
                if composed.3 == 0 || src.is_null() {
                    if !src.is_null() { DeleteDC(src); }
                } else {
                let old = SelectObject(src, composed.3 as _);
                BitBlt(dc, 0, 0, cx.w, cx.h, src, 0, 0, SRCCOPY);
                SelectObject(src, old);
                DeleteDC(src);
                return;
                }
            }
        }
        let mut e = BG.get();
        let now = now_ms();
        let key = match BG_KEY.get() {
            Some((at, key)) if now.saturating_sub(at) < 1000 => key,
            _ => { let key = background_key(); BG_KEY.set(Some((now, key))); key }
        };
        let retry = e.4 < 0 && now_ms().saturating_sub(BG_RETRY.get()) >= 2000;
        if e.4 == 0 || retry || (e.0, e.1, e.2, e.3) != (cx.w, cx.h, bgc, key) {
            let _profile = start_profile::span(start_profile::Phase::Rebuild81);
            BG_RETRY.set(now_ms());
            if e.4 > 0 {
                DeleteObject(e.4 as _);
            }
            let mdc = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, cx.w, cx.h);
            let old = SelectObject(mdc, bmp);
            fill(mdc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 0); // what the picture does not cover stays the solid colour
            let s = screen();
            let ok = i18n::glass::paint_wallpaper(mdc, RECT { left: s.left, top: s.top, right: s.left + cx.w, bottom: s.top + cx.h }, bgc, 190);
            SelectObject(mdc, old);
            DeleteDC(mdc);
            let h = if ok {
                bmp as isize
            } else {
                DeleteObject(bmp as _);
                -1
            };
            e = (cx.w, cx.h, bgc, key, h);
            BG.set(e);
        }
        if e.4 > 0 {
            let src = CreateCompatibleDC(dc);
            let old = SelectObject(src, e.4 as _);
            BitBlt(dc, 0, 0, cx.w, cx.h, src, 0, 0, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
            return;
        }
    }
    fill(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 0);
    if !p.desktop && !live_desktop {
        paint_ornament(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, p.pattern, p.background, p.accent);
    }
}

/// A white highlight that fades in over `rc` while `a` is hovered (the animation key is stable while the area scrolls).
unsafe fn lit(dc: HDC, cx: &Ctx, a: Act, key: i32, rc: RECT, rad: i32) {
    let t = hv(key, cx.over == Some(a));
    if t > 0.01 {
        fill_a(dc, rc, WHITE, (t * 46.0) as u8, rad);
    }
}

/// Anti-aliased circle outlines inside each of `rcs`, `wpx` px thick (one Graphics and one Pen for all).
unsafe fn rings_draw(dc: HDC, rcs: &[RECT], col: u32, wpx: f32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut p: *mut GpPen = null_mut();
    GdipCreatePen1(0xFF00_0000 | (col & 255) << 16 | (col & 0xFF00) | (col >> 16 & 255), wpx, UnitPixel, &mut p);
    if !p.is_null() {
        let hw = wpx / 2.0;
        for rc in rcs {
            GdipDrawArc(g, p, rc.left as f32 + hw, rc.top as f32 + hw, (rc.right - rc.left) as f32 - wpx, (rc.bottom - rc.top) as f32 - wpx, 0.0, 360.0);
        }
        GdipDeletePen(p);
    }
    GdipDeleteGraphics(g);
}

/// A round button's hover glow and glyph (8.1's power, search and arrow buttons; the outline comes from `rings_draw`).
unsafe fn round_btn(dc: HDC, cx: &Ctx, f: &Fonts, a: Act, key: i32, rc: RECT, glyph: &str) {
    lit(dc, cx, a, key, rc, rc.right - rc.left);
    SelectObject(dc, f.get(18, 400, true));
    text(dc, glyph, rc, WHITE, DT_CENTER);
}

/// A text button (the sort choices): the chosen one in the accent colour, the other see-through white.
unsafe fn pill(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, a: Act, key: i32, label: &str, chosen: bool) {
    let rad = if tile_rad() > 0 { rc.bottom - rc.top } else { 0 };
    if chosen {
        fill(dc, rc, accent(), rad);
    } else {
        fill_a(dc, rc, WHITE, 30, rad);
        lit(dc, cx, a, key, rc, rad);
    }
    SelectObject(dc, f.txt);
    text(dc, label, rc, if chosen { ink_on(accent()) } else { WHITE }, DT_CENTER);
}

/// Are the cells (c, r) .. (c + w, r + h) free? Columns past the end of `occ` are empty.
fn free(occ: &[u32], c: i32, r: i32, w: i32, h: i32) -> bool {
    let m = ((1u32 << h) - 1) << r;
    (c..c + w).all(|x| occ.get(x as usize).map_or(true, |o| o & m == 0))
}

/// Packs tiles of `sizes` into a grid of `rows` cell rows (even), as many columns as it takes: every tile in the first
/// free place going column by column (medium, wide and large on even rows, small tiles in 2 x 2 blocks filled row by
/// row, like 8.1). Returns each tile's (column, row) in cells and the column count.
fn pack(sizes: &[TileSize], rows: i32) -> (Vec<(i32, i32)>, i32) {
    let mut occ: Vec<u32> = Vec::new();
    let mut out = Vec::with_capacity(sizes.len());
    for &s in sizes {
        let (cw, ch) = s.cells();
        let mut pos = None;
        let mut c = 0;
        while pos.is_none() {
            if s == TileSize::Small {
                let bc = c * 2; // block column c: two cell columns
                'blocks: for br in (0..rows).step_by(2) {
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        if br + dy < rows && free(&occ, bc + dx, br + dy, 1, 1) {
                            pos = Some((bc + dx, br + dy));
                            break 'blocks;
                        }
                    }
                }
            } else {
                for r in (0..=(rows - ch)).step_by(2) {
                    if free(&occ, c, r, cw, ch) {
                        pos = Some((c, r));
                        break;
                    }
                }
            }
            c += 1;
        }
        let (pc, pr) = pos.unwrap();
        while occ.len() < (pc + cw) as usize {
            occ.push(0);
        }
        for x in pc..pc + cw {
            occ[x as usize] |= ((1u32 << ch) - 1) << pr;
        }
        out.push((pc, pr));
    }
    (out, occ.len() as i32)
}

/// One placed tile (x, y in content px, before scrolling).
struct Placed {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    a: Act,
    list: u8,
    i: usize,
    size: TileSize,
    group: usize, // pinned group; usize::MAX for the automatic Most used group
}

struct Caption {
    x: i32,
    w: i32,
    group: Option<usize>, // Some: clickable / renameable pinned group; None: an automatic caption
    title: String,
}

#[derive(Clone, Copy)]
struct GroupRegion {
    x: i32,
    w: i32,
    group: usize,
}

/// The home layout, kept between paints: rebuilt only when its inputs change (see `paint`).
#[derive(Default)]
struct HomeLay {
    key: (i32, i32, i32, i32, u64, u32, u32),
    items: Vec<(u8, usize, TileSize)>, // the tiles in group order, with the sizes they were laid out with
    placed: Vec<Placed>,               // sorted column by column: the order of the focus list
    caps: Vec<Caption>,
    groups: Vec<GroupRegion>,          // pinned groups, for snapping a lifted tile to a free cell
    end: i32,
    focus: Vec<Act>,
}

/// The Apps view / results layout, kept between paints.
#[derive(Default)]
struct AppsLay {
    key: (u8, usize, i32, u64),
    ents: Vec<(i32, i32, u8, usize)>, // column, row, list, index (in column order)
    heads: Vec<(i32, i32, char)>,     // letter headings: column, row, letter
    ncols: i32,
}

impl AppsLay {
    fn jump_position(&self, letter: char, colw: i32, limit: i32) -> Option<i32> {
        self.heads.iter().find(|head| head.2 == letter).map(|head| (head.0 * colw).min(limit.max(0)))
    }
}

/// A hash of two index lists (the layout cache keys).
fn fnv(a: &[usize], b: &[usize]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &x in a.iter().chain(&[usize::MAX]).chain(b) {
        h = (h ^ x as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The home tiles: group 0 is the pinned apps (the Desktop tile lives in the pin list like any other), group 1 up to 6
/// most used ones that are not pinned. Returns them and the size of group 0.
fn home_items(d: &Data) -> (Vec<(u8, usize, TileSize)>, usize) {
    let mut items: Vec<(u8, usize, TileSize)> = Vec::new();
    for i in 0..d.pinned.len() {
        let Some(app) = d.item(LIST_PINNED, i) else { continue };
        let size = tile_size(&Data::path_of(app));
        if d.pinned[i] == DESKTOP_PIN_IDX {
            items.push((LIST_DESKTOP, 0, size));
        } else {
            items.push((LIST_PINNED, i, size));
        }
    }
    let n1 = items.len();
    let used = d.used.iter().enumerate().filter(|(_, k)| !d.pinned.contains(k)).take(6);
    items.extend(used.filter_map(|(i, _)| d.item(LIST_USED, i).map(|a| (LIST_USED, i, tile_size(&Data::path_of(a))))));
    (items, n1)
}

fn occupy(occ: &mut Vec<u32>, col: i32, row: i32, w: i32, h: i32) {
    while occ.len() < (col + w).max(0) as usize {
        occ.push(0);
    }
    for x in col..col + w {
        occ[x as usize] |= ((1u32 << h) - 1) << row;
    }
}

fn first_free(occ: &[u32], rows: i32, w: i32, h: i32, small: bool) -> (i32, i32) {
    for col in 0.. {
        let row_step = if small { 1usize } else { 2 };
        for row in (0..=(rows - h)).step_by(row_step) {
            if free(occ, col, row, w, h) {
                return (col, row);
            }
        }
    }
    unreachable!()
}

/// A pinned group's cells. Saved positions win; an ordinary group still uses the original compact packer. Missing or
/// colliding saved cells fall back to the first genuinely free place, so resizing a tile cannot pile it on another one.
fn place_group(d: &Data, items: &[(u8, usize, TileSize)], group: usize, rows: i32) -> (Vec<(i32, i32)>, i32) {
    let sizes: Vec<TileSize> = items.iter().map(|item| item.2).collect();
    let (automatic, _) = pack(&sizes, rows);
    let mut out = vec![(0, 0); items.len()];
    let mut occupied = Vec::new();
    let mut settled = vec![false; items.len()];
    for (k, item) in items.iter().enumerate() {
        let Some(app) = d.item(item.0, item.1) else { continue };
        let Some((saved_group, col, row)) = tile_position(&Data::path_of(app)) else { continue };
        let (w, h) = item.2.cells();
        if saved_group == group && col >= 0 && col <= 1024 && row >= 0 && row + h <= rows && free(&occupied, col, row, w, h) {
            out[k] = (col, row);
            occupy(&mut occupied, col, row, w, h);
            settled[k] = true;
        }
    }
    for (k, item) in items.iter().enumerate() {
        if settled[k] {
            continue;
        }
        let (w, h) = item.2.cells();
        let auto = automatic[k];
        let at = if free(&occupied, auto.0, auto.1, w, h) { auto } else { first_free(&occupied, rows, w, h, item.2 == TileSize::Small) };
        out[k] = at;
        occupy(&mut occupied, at.0, at.1, w, h);
    }
    let columns = items.iter().enumerate().map(|(k, item)| out[k].0 + item.2.cells().0).max().unwrap_or(0);
    (out, columns)
}

/// Lays the Apps view (`by_used` false: A to Z with letter headings) or the results out in columns of `rows` rows.
fn build_apps(d: &Data, searching: bool, by_used: bool, rows: i32) -> AppsLay {
    let n = if searching { d.results.len() } else { d.apps.len() };
    let order: Vec<usize> = if by_used {
        let mut k: Vec<(u32, usize)> = d.apps.iter().enumerate().map(|(i, a)| (uses(&a.0.to_lowercase()), i)).collect();
        k.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1))); // most launched first, the rest A to Z
        k.into_iter().map(|x| x.1).collect()
    } else {
        Vec::new()
    };
    let mut lay = AppsLay { ents: Vec::with_capacity(n + 1), ..Default::default() };
    if !searching {
        lay.ents.push((0, 0, LIST_DESKTOP, 0));
    }
    let (mut col, mut row, mut last) = (0i32, if searching { 0 } else { 1 }, '\0');
    for k in 0..n {
        let (list, i) = if searching { (LIST_RESULTS, k) } else { (LIST_ALL, if by_used { order.get(k).copied().unwrap_or(k) } else { k }) };
        let Some(app) = d.item(list, i) else { continue };
        if !searching && !by_used {
            let l = letter_of(&app.0);
            if l != last {
                last = l;
                if row == rows - 1 {
                    col += 1;
                    row = 0; // a heading never ends a column
                }
                lay.heads.push((col, row, l));
                row += 1;
            }
        }
        lay.ents.push((col, row, list, i));
        row += 1;
        if row == rows {
            row = 0;
            col += 1;
        }
    }
    lay.ncols = col + if row > 0 { 1 } else { 0 };
    lay
}

/// The keyboard mark on a button: a white double frame just outside `rc` while focus entry `fi` is the focused one.
unsafe fn fring(dc: HDC, cx: &Ctx, fi: usize, rc: RECT) {
    if cx.focus == fi && focus_shown() {
        let b = CreateSolidBrush(WHITE);
        for g in [sc(2), sc(3)] {
            FrameRect(dc, &RECT { left: rc.left - g, top: rc.top - g, right: rc.right + g, bottom: rc.bottom + g }, b);
        }
        DeleteObject(b as _);
    }
}

const PERSON_COLORS: [u32; 16] = [
    rgb(24, 32, 48), rgb(28, 28, 28), rgb(48, 32, 24), rgb(20, 52, 44),
    rgb(44, 24, 52), rgb(58, 28, 32), rgb(28, 48, 64), rgb(60, 60, 60),
    rgb(0, 120, 215), rgb(0, 153, 136), rgb(46, 125, 50), rgb(185, 130, 20),
    rgb(210, 70, 40), rgb(180, 50, 90), rgb(110, 70, 180), rgb(200, 200, 200),
];

/// Applies one pane command to a value, with no persistence or drawing. Keeping this separate makes the independent
/// background / accent choices directly testable.
fn personalization_choice(mut p: i18n::style::Start81Personalization, n: u16) -> Option<i18n::style::Start81Personalization> {
    match n {
        n if (M_PATTERN..=M_PATTERN + i18n::style::Start81Personalization::MAX_PATTERN).contains(&n) => p.pattern = n - M_PATTERN,
        n if n >= M_PATTERN && imported_id(n - M_PATTERN).is_some() => p.pattern = n - M_PATTERN,
        n if (M_BACKGROUND..=M_BACKGROUND + 15).contains(&n) => p.background = PERSON_COLORS[(n - M_BACKGROUND) as usize],
        n if (M_ACCENT..=M_ACCENT + 15).contains(&n) => p.accent = PERSON_COLORS[(n - M_ACCENT) as usize],
        M_DESKTOP_BG => p.desktop = !p.desktop,
        _ => return None,
    }
    Some(p)
}

fn pattern_label(pattern: u16) -> String {
    match pattern {
        0 => t!("Нет", "None", ja: "なし", pt: "Nenhum", zh: "无"),
        1 => "Lines",
        2 => "Rings",
        3 => "Diamonds",
        4 => "Dots",
        5 => "Waves",
        6 => "Weave",
        7 => "Corners",
        8 => return t!("Своё изображение", "Custom image", ja: "カスタム画像", pt: "Imagem personalizada", zh: "自定义图像").into(),
        9 => "Arcs",
        10 => "Circuit",
        11 => "Chevrons",
        12 => "Grid",
        13 => "Triangles",
        14 => "Crosses",
        15 => "Petals",
        16 => "Blocks",
        n if imported_id(n).is_some() => return dll_resource_id(n).map_or_else(|| "Pattern".into(), |id| format!("Pattern {id}")),
        _ => "Pattern",
    }.into()
}

#[allow(clippy::too_many_arguments)]
unsafe fn paint_pattern_grid(
    dc: HDC, cx: &Ctx, f: &Fonts, hits: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>, content: RECT,
    inner: RECT, y: &mut i32, title: &str, patterns: &[u16], selected: i18n::style::Start81Personalization,
) {
    if *y + sc(28) >= content.top && *y < content.bottom {
        SelectObject(dc, f.get(14, 600, false));
        text(dc, title, RECT { left: inner.left, top: *y, right: inner.right, bottom: *y + sc(26) }, WHITE, DT_LEFT | DT_END_ELLIPSIS);
    }
    *y += sc(32);
    let gap = sc(8);
    let thumb_w = ((inner.right - inner.left) - gap * 3) / 4;
    let thumb_h = sc(70);
    for (i, &pattern) in patterns.iter().enumerate() {
        let (col, row) = (i as i32 % 4, i as i32 / 4);
        let rect = RECT {
            left: inner.left + col * (thumb_w + gap),
            top: *y + row * (thumb_h + gap),
            right: inner.left + col * (thumb_w + gap) + thumb_w,
            bottom: *y + row * (thumb_h + gap) + thumb_h,
        };
        let action = Act::Model(M_PATTERN + pattern);
        let fi = focus.len();
        focus.push(action); // every entry stays in keyboard order, including those currently scrolled out
        keep_in_view(cx, fi, rect, 1); // also when the focused entry is currently outside the clip
        if rect.bottom < content.top || rect.top > content.bottom {
            continue;
        }
        fill(dc, rect, selected.background, 0);
        paint_ornament(dc, rect, pattern, selected.background, selected.accent);
        if selected.pattern == pattern {
            stroke_a(dc, rect, WHITE, 255, 0, (sc(3) as f32).max(2.0));
        } else {
            lit(dc, cx, action, HK + 510 + pattern as i32, rect, 0);
        }
        SelectObject(dc, f.get(11, 400, false));
        text(dc, &pattern_label(pattern), RECT { left: rect.left + sc(5), top: rect.bottom - sc(20), right: rect.right - sc(4), bottom: rect.bottom - sc(3) }, WHITE, DT_LEFT | DT_END_ELLIPSIS);
        fring(dc, cx, fi, rect);
        hits.push((rect, action));
    }
    *y += (patterns.len() as i32 + 3) / 4 * (thumb_h + gap) + sc(18);
}

unsafe fn text_block(dc: HDC, value: &str, mut rc: RECT, color: u32) {
    SetTextColor(dc, color);
    let value = wide(value);
    DrawTextW(dc, value.as_ptr(), -1, &mut rc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
}

fn color_hex(color: u32) -> String {
    let display = (color & 0xFF) << 16 | color & 0xFF00 | (color >> 16) & 0xFF;
    format!("#{display:06X}")
}

/// The preview, 4x4 palette and Custom color button. Short viewports shrink the swatches just enough to keep all four
/// rows and the button above the bottom margin; at the Surface's 720 logical pixels the original 88-unit cells stay.
fn color_palette_layout(inner: RECT, height: i32) -> (RECT, i32, i32, i32, RECT) {
    let preview = RECT { left: inner.left, top: sc(122), right: inner.right, bottom: sc(176) };
    let gap = sc(8);
    let full = ((inner.right - inner.left) - gap * 3) / 4;
    let y0 = sc(194);
    let button_top = height - sc(12) - sc(50);
    let fit = (button_top - sc(12) - y0 - gap * 3) / 4;
    let sw = full.min(fit).max(sc(28));
    let y = y0 + 4 * (sw + gap) + sc(12);
    let button = RECT { left: inner.left, top: y, right: inner.right, bottom: (y + sc(50)).min(height - sc(12)) };
    (preview, y0, sw, gap, button)
}

#[derive(Clone, Copy)]
struct ColorEditorLayout {
    compact: bool,
    preview: RECT,
    tracks: [RECT; 3],
    apply: RECT,
    cancel: RECT,
}

/// Keep the editor usable at the Surface's 720-logical-pixel height. At 150% the original fixed 586-logical-pixel
/// stack put Apply below the screen and Cancel over the blue track. Compact mode shortens the preview/rows and puts the
/// two commands side by side above the bottom margin; the roomy 1080-pixel layout is unchanged.
fn color_editor_layout(inner: RECT, height: i32) -> ColorEditorLayout {
    let compact = height < sc(620);
    let preview = RECT { left: inner.left, top: sc(122), right: inner.right, bottom: sc(if compact { 158 } else { 194 }) };
    let first = sc(if compact { 176 } else { 222 });
    let step = sc(if compact { 58 } else { 82 });
    let (track_top, track_bottom) = if compact { (22, 42) } else { (30, 60) };
    let tracks = std::array::from_fn(|row| {
        let y = first + row as i32 * step;
        RECT { left: inner.left + sc(38), top: y + sc(track_top), right: inner.right - sc(48), bottom: y + sc(track_bottom) }
    });
    let (apply, cancel) = if compact {
        let gap = sc(10);
        let width = (inner.right - inner.left - gap) / 2;
        let top = height - sc(58);
        let bottom = height - sc(12);
        (
            RECT { left: inner.left, top, right: inner.left + width, bottom },
            RECT { left: inner.left + width + gap, top, right: inner.right, bottom },
        )
    } else {
        let y = sc(482);
        let apply = RECT { left: inner.left, top: y, right: inner.right, bottom: (y + sc(50)).min(height - sc(66)) };
        let cancel = RECT { left: inner.left, top: apply.bottom + sc(10), right: inner.right, bottom: (apply.bottom + sc(54)).min(height - sc(12)) };
        (apply, cancel)
    };
    ColorEditorLayout { compact, preview, tracks, apply, cancel }
}

/// RGB sliders inside the personalization page. The tracks themselves are hit targets; Start captures their drag and
/// only Apply writes the working color to the persisted Start style.
unsafe fn paint_color_editor(dc: HDC, cx: &Ctx, f: &Fonts, hits: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>, inner: RECT) {
    let color = COLOR_WORK.get();
    let layout = color_editor_layout(inner, cx.h);
    fill(dc, layout.preview, color, 0);
    stroke_a(dc, layout.preview, WHITE, 110, 0, 1.0);
    SelectObject(dc, f.get(16, 500, false));
    text(dc, &color_hex(color), layout.preview, ink_on(color), DT_CENTER);

    for ((label, channel), track) in [("R", 0u8), ("G", 1), ("B", 2)].into_iter().zip(layout.tracks) {
        let value = (color >> (channel * 8)) as u8;
        let (label_top, label_bottom) = if layout.compact { (22, 2) } else { (30, 2) };
        let label_rc = |left, right| RECT { left, top: track.top - sc(label_top), right, bottom: track.top - sc(label_bottom) };
        SelectObject(dc, f.get(15, 600, false));
        text(dc, label, label_rc(inner.left, inner.left + sc(34)), WHITE, DT_LEFT);
        text(dc, &value.to_string(), label_rc(inner.right - sc(42), inner.right), WHITE, DT_RIGHT);
        let width = (track.right - track.left).max(1);
        // Adjacent cells form one continuous gradient: no gaps and no external picker window.
        for i in 0..32 {
            let left = track.left + width * i / 32;
            let right = track.left + width * (i + 1) / 32;
            fill(dc, RECT { left, top: track.top, right, bottom: track.bottom }, color_with_channel(color, channel, (i * 255 / 31) as u8), 0);
        }
        stroke_a(dc, track, WHITE, 100, 0, 1.0);
        let at = track.left + (width - 1) * value as i32 / 255;
        fill(dc, RECT { left: at - sc(2), top: track.top - sc(3), right: at + sc(3), bottom: track.bottom + sc(3) }, WHITE, 0);
        let action = Act::Model(channel_action(channel));
        fring(dc, cx, focus.len(), track);
        hits.push((track, action));
        focus.push(action);
    }

    lit(dc, cx, Act::Model(M_COLOR_APPLY), HK + 880, layout.apply, sc(4));
    SelectObject(dc, f.get(15, 500, false));
    text(dc, t!("Применить", "Apply", ja: "適用", pt: "Aplicar", zh: "应用"), layout.apply, WHITE, DT_CENTER);
    fring(dc, cx, focus.len(), layout.apply);
    hits.push((layout.apply, Act::Model(M_COLOR_APPLY)));
    focus.push(Act::Model(M_COLOR_APPLY));
    lit(dc, cx, Act::Model(M_COLOR_CANCEL), HK + 881, layout.cancel, sc(4));
    text(dc, t!("Отмена", "Cancel", ja: "キャンセル", pt: "Cancelar", zh: "取消"), layout.cancel, WHITE, DT_CENTER);
    fring(dc, cx, focus.len(), layout.cancel);
    hits.push((layout.cancel, Act::Model(M_COLOR_CANCEL)));
    focus.push(Act::Model(M_COLOR_CANCEL));
}

/// Windows 8.1's context-sensitive Settings pane. Its root has three subpages; clicking the dimmed Start area outside
/// the panel closes only personalization. Pattern content has its own vertical touch/mouse-wheel scrolling area.
/// Only this pane's back button is overridden; Start's ordinary footer Home action never becomes a pane command.
unsafe fn paint_customization(dc: HDC, cx: &Ctx, f: &Fonts, hits: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    hits.clear();
    focus.clear();
    hits.push((RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, Act::Model(M_PERSON_CLOSE)));
    let p = PERSON.get();
    let page = PERSON_PAGE.get();
    let panel_w = sc(420).min(cx.w);
    let panel = RECT { left: cx.w - panel_w, top: 0, right: cx.w, bottom: cx.h };
    hits.push((panel, Act::Nop));
    if panel.left > 0 {
        fill_a(dc, RECT { left: 0, top: 0, right: panel.left, bottom: cx.h }, 0, 72, 0);
    }
    fill(dc, panel, mix(p.background, 0, 0.16), 0);
    fill(dc, RECT { left: panel.left, top: 0, right: panel.left + 1, bottom: cx.h }, mix(p.background, WHITE, 0.16), 0);

    let margin = sc(22);
    let inner = RECT { left: panel.left + margin, top: 0, right: panel.right - margin, bottom: cx.h };
    let back = RECT { left: inner.left, top: sc(20), right: inner.left + sc(40), bottom: sc(60) };
    lit(dc, cx, Act::Model(M_PERSON_BACK), HK + 500, back, 0);
    SelectObject(dc, f.get(22, 400, true));
    text(dc, "\u{E76B}", back, WHITE, DT_CENTER);
    fring(dc, cx, focus.len(), back);
    hits.push((back, Act::Model(M_PERSON_BACK)));
    focus.push(Act::Model(M_PERSON_BACK));
    SelectObject(dc, f.get(28, 300, false));
    text(dc, t!("Персонализация", "Personalize", ja: "個人設定", pt: "Personalizar", zh: "个性化"), RECT { left: back.right + sc(12), top: sc(20), right: inner.right, bottom: sc(62) }, WHITE, DT_LEFT);
    let subtitle = match page {
        1 => t!("Орнаменты", "Patterns", ja: "パターン", pt: "Padrões", zh: "图案"),
        2 => t!("Цвет фона", "Background color", ja: "背景色", pt: "Cor do plano de fundo", zh: "背景颜色"),
        3 => t!("Акцентный цвет", "Accent color", ja: "アクセント カラー", pt: "Cor de destaque", zh: "强调色"),
        4 => t!("Свой цвет фона", "Custom background color", ja: "カスタム背景色", pt: "Cor de fundo personalizada", zh: "自定义背景颜色"),
        5 => t!("Свой акцентный цвет", "Custom accent color", ja: "カスタム アクセント色", pt: "Cor de destaque personalizada", zh: "自定义强调色"),
        _ => t!("Начальный экран", "Start screen", ja: "スタート画面", pt: "Tela Inicial", zh: "“开始”屏幕"),
    };
    SelectObject(dc, f.get(16, 400, false));
    text(dc, subtitle, RECT { left: inner.left, top: sc(76), right: inner.right, bottom: sc(108) }, mix(WHITE, p.background, 0.18), DT_LEFT);

    if page == 0 {
        let rows = [
            (M_PAGE + 1, t!("Орнаменты", "Patterns", ja: "パターン", pt: "Padrões", zh: "图案"), t!("Стили 8.1 и 8, своё изображение или DLL", "Windows 8.1, Windows 8, custom image or DLL", ja: "8.1 / 8 スタイル、カスタム画像、DLL", pt: "Estilos 8.1 e 8, imagem personalizada ou DLL", zh: "Windows 8.1、Windows 8、自定义图像或 DLL")),
            (M_PAGE + 2, t!("Цвет фона", "Background color", ja: "背景色", pt: "Cor do plano de fundo", zh: "背景颜色"), t!("Независимый цвет фона начального экрана", "Independent Start background", ja: "スタート画面の独立した背景色", pt: "Fundo independente da Tela Inicial", zh: "独立的“开始”屏幕背景色")),
            (M_PAGE + 3, t!("Акцентный цвет", "Accent color", ja: "アクセント カラー", pt: "Cor de destaque", zh: "强调色"), t!("Плитки и орнамент, независимо от фона", "Tiles and pattern, independent of background", ja: "タイルとパターンの独立した色", pt: "Blocos e padrão, independentes do fundo", zh: "独立于背景的磁贴和图案颜色")),
        ];
        for (i, (command, title, detail)) in rows.iter().enumerate() {
            let rc = RECT { left: inner.left, top: sc(122 + i as i32 * 78), right: inner.right, bottom: sc(122 + i as i32 * 78 + 66) };
            let action = Act::Model(*command);
            lit(dc, cx, action, HK + 600 + i as i32, rc, sc(4));
            SelectObject(dc, f.get(17, 400, false));
            text(dc, title, RECT { left: rc.left + sc(12), top: rc.top + sc(7), right: rc.right - sc(48), bottom: rc.top + sc(32) }, WHITE, DT_LEFT | DT_END_ELLIPSIS);
            SelectObject(dc, f.get(12, 400, false));
            text(dc, detail, RECT { left: rc.left + sc(12), top: rc.top + sc(34), right: rc.right - sc(48), bottom: rc.bottom - sc(5) }, mix(WHITE, p.background, 0.25), DT_LEFT | DT_END_ELLIPSIS);
            if i > 0 {
                let color = if i == 1 { p.background } else { p.accent };
                let swatch = RECT { left: rc.right - sc(65), top: rc.top + sc(15), right: rc.right - sc(35), bottom: rc.top + sc(45) };
                fill(dc, swatch, color, 0);
                stroke_a(dc, swatch, WHITE, 90, 0, 1.0);
            }
            SelectObject(dc, f.get(18, 400, true));
            text(dc, "\u{E76C}", RECT { left: rc.right - sc(30), ..rc }, WHITE, DT_CENTER);
            fring(dc, cx, focus.len(), rc);
            hits.push((rc, action));
            focus.push(action);
        }
        let y = sc(364);
        let toggle = RECT { left: inner.left, top: y, right: inner.right, bottom: (y + sc(52)).min(cx.h - sc(12)) };
        lit(dc, cx, Act::Model(M_DESKTOP_BG), HK + 700, toggle, 0);
        let check = RECT { left: toggle.left, top: toggle.top + sc(10), right: toggle.left + sc(30), bottom: toggle.top + sc(40) };
        fill(dc, check, if p.desktop { p.accent } else { mix(p.background, WHITE, 0.16) }, 0);
        SelectObject(dc, f.get(17, 400, true));
        if p.desktop { text(dc, "\u{E73E}", check, ink_on(p.accent), DT_CENTER); }
        SelectObject(dc, f.get(14, 400, false));
        text(dc, t!("Показывать фон рабочего стола", "Show my desktop background", ja: "デスクトップの背景を表示", pt: "Mostrar tela de fundo da área de trabalho", zh: "显示桌面背景"), RECT { left: check.right + sc(12), top: toggle.top, right: toggle.right, bottom: toggle.bottom }, WHITE, DT_LEFT | DT_WORDBREAK);
        hits.push((toggle, Act::Model(M_DESKTOP_BG)));
        focus.push(Act::Model(M_DESKTOP_BG));
        return;
    }

    if matches!(page, 4 | 5) {
        paint_color_editor(dc, cx, f, hits, focus, inner);
        return;
    }

    if matches!(page, 2 | 3) {
        let accent_page = page == 3;
        let (base, selected, custom) = if accent_page { (M_ACCENT, p.accent, M_CUSTOM_ACCENT) } else { (M_BACKGROUND, p.background, M_CUSTOM_BACKGROUND) };
        let (preview, y0, sw, gap, button) = color_palette_layout(inner, cx.h);
        fill(dc, preview, selected, 0);
        stroke_a(dc, preview, WHITE, 90, 0, 1.0);
        SelectObject(dc, f.get(13, 400, false));
        text(dc, &color_hex(selected), preview, ink_on(selected), DT_CENTER);
        for i in 0..16u16 {
            let (col, row) = (i as i32 % 4, i as i32 / 4);
            let rect = RECT { left: inner.left + col * (sw + gap), top: y0 + row * (sw + gap), right: inner.left + col * (sw + gap) + sw, bottom: y0 + row * (sw + gap) + sw };
            let action = Act::Model(base + i);
            fill(dc, rect, PERSON_COLORS[i as usize], 0);
            if selected == PERSON_COLORS[i as usize] {
                stroke_a(dc, rect, WHITE, 255, 0, (sc(3) as f32).max(2.0));
            } else {
                lit(dc, cx, action, HK + 550 + base as i32 + i as i32, rect, 0);
            }
            fring(dc, cx, focus.len(), rect);
            hits.push((rect, action));
            focus.push(action);
        }
        lit(dc, cx, Act::Model(custom), HK + 800 + page as i32, button, sc(4));
        SelectObject(dc, f.get(15, 400, false));
        text(dc, t!("Свой цвет…", "Custom color…", ja: "カスタム カラー…", pt: "Cor personalizada…", zh: "自定义颜色…"), button, WHITE, DT_CENTER);
        hits.push((button, Act::Model(custom)));
        focus.push(Act::Model(custom));
        return;
    }

    let content = RECT { left: panel.left, top: sc(112), right: panel.right, bottom: cx.h };
    let scroll = scroll_area(1, content, false);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, content.left, content.top, content.right, content.bottom);
    let mut y = content.top + sc(10) - scroll;
    for (command, label) in [
        (M_CUSTOM_PATTERN, t!("Выбрать своё изображение…", "Choose custom image…", ja: "カスタム画像を選択…", pt: "Escolher imagem personalizada…", zh: "选择自定义图像…")),
        (M_IMPORT_DLL, t!("Импорт орнаментов из DLL…", "Import pattern DLL…", ja: "パターン DLL を読み込む…", pt: "Importar DLL de padrões…", zh: "导入图案 DLL…")),
    ] {
        let rc = RECT { left: inner.left, top: y, right: inner.right, bottom: y + sc(44) };
        let action = Act::Model(command);
        lit(dc, cx, action, HK + 800 + command as i32, rc, sc(4));
        SelectObject(dc, f.get(14, 400, false));
        text(dc, label, rc, WHITE, DT_CENTER | DT_END_ELLIPSIS);
        hits.push((rc, action));
        focus.push(action);
        y += sc(52);
    }
    SelectObject(dc, f.get(11, 400, false));
    text_block(dc, t!(
        "Скопируйте imageres.dll из Windows 8/8.1 или скачайте из доверенного источника. Поместите в %ProgramData%\\WinRust\\imageres.dll и откройте Start заново, либо импортируйте DLL кнопкой выше. Код DLL не выполняется.",
        "Copy imageres.dll from your Windows 8/8.1 PC or download it from a trusted source. Put it at %ProgramData%\\WinRust\\imageres.dll and reopen Start, or use Import pattern DLL above. The DLL is read as resource data only; its code is not run.",
        ja: "Windows 8/8.1 から imageres.dll をコピーするか、信頼できる来源からダウンロードしてください。%ProgramData%\\WinRust\\imageres.dll に置いて Start を開き直すか、上のボタンで読み込みます。DLL のコードは実行されません。",
        pt: "Copie imageres.dll do Windows 8/8.1 ou baixe de uma fonte confiável. Coloque em %ProgramData%\\WinRust\\imageres.dll e reabra o Start, ou importe acima. A DLL é lida apenas como dados; seu código não é executado.",
        zh: "从 Windows 8/8.1 复制 imageres.dll，或从可信来源下载。将其放到 %ProgramData%\\WinRust\\imageres.dll 并重新打开“开始”，或使用上方的导入按钮。仅读取 DLL 资源数据，不运行其代码。"
    ), RECT { left: inner.left, top: y, right: inner.right, bottom: y + sc(100) }, mix(WHITE, p.background, 0.30));
    y += sc(108);
    text_block(dc, t!("Некоторые стили Windows 8/8.1 ещё требуют доработки.", "Some Windows 8/8.1 styles still need refinement.", ja: "一部の Windows 8/8.1 スタイルはまだ調整が必要です。", pt: "Alguns estilos do Windows 8/8.1 ainda precisam de refinamento.", zh: "部分 Windows 8/8.1 样式仍需完善。"), RECT { left: inner.left, top: y, right: inner.right, bottom: y + sc(34) }, mix(WHITE, p.background, 0.30));
    y += sc(42);
    if dll_import_failed() {
        SelectObject(dc, f.get(12, 400, false));
        text_block(dc, t!("В этой DLL не найдены полноразмерные орнаменты Start.", "No usable full-size Start artwork was found in this DLL.", ja: "この DLL に利用可能なフルサイズの Start アートが見つかりません。", pt: "Nenhuma arte completa utilizável do Start foi encontrada nesta DLL.", zh: "此 DLL 中未找到可用的全尺寸“开始”屏幕图案。"), RECT { left: inner.left, top: y, right: inner.right, bottom: y + sc(50) }, rgb(255, 130, 110));
        y += sc(56);
    }
    paint_pattern_grid(dc, cx, f, hits, focus, content, inner, &mut y, t!("Основные", "General", ja: "基本", pt: "Geral", zh: "基本"), &[0, 8], p);
    let defaults = (1..=7).chain(9..=16).collect::<Vec<u16>>();
    paint_pattern_grid(dc, cx, f, hits, focus, content, inner, &mut y, t!("Стили по умолчанию", "Default styles", ja: "既定のスタイル", pt: "Estilos padrão", zh: "默认样式"), &defaults, p);
    let imported = dll_patterns();
    if !imported.is_empty() {
        paint_pattern_grid(dc, cx, f, hits, focus, content, inner, &mut y, &format!("{} ({})", t!("Из вашего DLL", "From your DLL", ja: "DLL から", pt: "Da sua DLL", zh: "来自您的 DLL"), imported.len()), &imported, p);
    }
    RestoreDC(dc, saved);
    scroll_content(1, y + scroll - content.top);
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let _profile = start_profile::span(start_profile::Phase::Win81);
    let (w, h) = (cx.w, cx.h);
    let screen_rc = RECT { left: 0, top: 0, right: w, bottom: h };
    let bgc = bg_color();
    let dim = mix(WHITE, bgc, 0.32);
    background(dc, cx, bgc);
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let searching = !d.query.is_empty();
    let apps_view = !searching && cx.view == View::AllApps;
    let apps_mode = searching || apps_view;
    if APPS_MODE.replace(apps_mode) != apps_mode && !i18n::style::reduce_motion() {
        SWITCH.set(Some(std::time::Instant::now()));
    }
    let slide = if apps_mode {
        SWITCH.get().map_or(0, |t| {
            let k = (t.elapsed().as_secs_f32() / 0.16).min(1.0);
            if k >= 1.0 {
                SWITCH.set(None);
                0
            } else {
                BUSY.set(true);
                ((1.0 - k * k * (3.0 - 2.0 * k)) * sc(28) as f32) as i32
            }
        })
    } else {
        SWITCH.set(None);
        0
    };
    let lm = sc(LM).min(w / 10).max(sc(24));
    let rm = sc(48).min(w / 20);
    let foot_top = h - sc(FOOT);
    let ad = sc(BTN);
    let mut rings: Vec<RECT> = Vec::with_capacity(3);

    // ---- the body: the Apps view or the results (columns of rows), else the tile groups
    if searching || apps_view {
        let top = sc(LIST_TOP);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let (colw, rowh) = (sc(COL_W), sc(ROW_H));
        let rows = ((foot_top - top) / rowh).max(2);
        let by_used = apps_view && SORT.get() == 1;
        let n = if searching { d.results.len() } else { d.apps.len() };
        let key = (if searching { 2 } else { by_used as u8 }, n, rows, d.serial);
        let mut lay = LAY.take();
        if lay.key != key || (lay.ents.is_empty() && n > 0) {
            let _profile = start_profile::span(start_profile::Phase::Layout81);
            lay = build_apps(d, searching, by_used, rows);
            lay.key = key;
        }
        let content_w = lm + lay.ncols * colw + lm / 2;
        if let Some(letter) = JUMP.take() {
            if let Some(position) = lay.jump_position(letter, colw, content_w - w) {
                scroll_to(0, position);
            }
        }
        let scroll = scroll_area(0, area, true);
        let ipx = sc(30);
        let rc_of = |col: i32, row: i32| {
            let x = lm + col * colw - scroll + slide;
            RECT { left: x, top: top + row * rowh, right: x + colw - sc(10), bottom: top + (row + 1) * rowh - sc(2) }
        };
        // only the columns that show are looked at (the layout above is cached)
        let lo = ((scroll - lm) / colw - 1).max(0);
        let hi = (scroll + w - lm) / colw + 1;
        let s0 = lay.ents.partition_point(|e| e.0 < lo);
        for (k, e) in lay.ents.iter().enumerate().skip(s0) {
            if e.0 > hi {
                break;
            }
            let rc = rc_of(e.0, e.1);
            if rc.right <= 0 || rc.left >= w {
                continue;
            }
            let Some(app) = d.item(e.2, e.3) else { continue };
            let a = Act::Item(e.2, e.3);
            lit(dc, cx, a, HK + 100_000 + e.2 as i32 * 1_000_000 + e.3 as i32, rc, 0);
            if cx.focus == k && focus_shown() {
                fill_a(dc, rc, WHITE, 40, 0);
                let b = CreateSolidBrush(WHITE);
                FrameRect(dc, &rc, b);
                DeleteObject(b as _);
            }
            icon_at(dc, &app.1, rc.left + sc(8), (rc.top + rc.bottom - ipx) / 2, ipx);
            SelectObject(dc, f.get(15, 400, false));
            text(dc, &app.0, RECT { left: rc.left + sc(8 + 30 + 14), right: rc.right - sc(6), ..rc }, WHITE, DT_LEFT);
            push_clipped(&mut v, rc, screen_rc, a);
        }
        if let Some(e) = lay.ents.get(cx.focus) {
            let rc = rc_of(e.0, e.1);
            keep_in_view(cx, cx.focus, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
        }
        if !lay.heads.is_empty() {
            let first = lay.heads.partition_point(|head| head.0 < lo);
            for (index, &(col, row, letter)) in lay.heads.iter().enumerate().skip(first).take_while(|(_, head)| head.0 <= hi) {
                let rect = rc_of(col, row);
                if rect.right <= 0 || rect.left >= w { continue; }
                let action = Act::Model(A_HEAD + index as u16);
                lit(dc, cx, action, HK + 200 + index as i32, rect, 0);
                SelectObject(dc, f.get(22, 300, false));
                text(dc, &letter.to_string(), RECT { left: rect.left + sc(8), ..rect }, WHITE, DT_LEFT);
                push_clipped(&mut v, rect, screen_rc, action);
            }
        }
        if n == 0 {
            SelectObject(dc, f.get(16, 300, false));
            text(dc, t_none(), RECT { left: lm, top, right: w - rm, bottom: top + rowh }, dim, DT_LEFT);
        }
        scroll_content(0, content_w);
        focus.extend(lay.ents.iter().map(|e| Act::Item(e.2, e.3)));
        LAY.set(lay);
        // under the title: the sort choice, or how many results
        let (y0, y1) = (sc(HEAD + 4), sc(HEAD + 4 + BTN));
        if searching {
            SelectObject(dc, f.get(16, 300, false));
            text(dc, &format!("{} ({})", t_apps(), d.results.len()), RECT { left: lm, top: y0, right: w / 2, bottom: y1 }, dim, DT_LEFT);
        } else {
            let (sn, su) = (t_by_name(), t_by_used());
            let (wn, wu) = (text_size(dc, f.txt, sn).0 + sc(36), text_size(dc, f.txt, su).0 + sc(36));
            let a = RECT { left: lm, top: y0, right: lm + wn, bottom: y1 };
            let b = RECT { left: a.right + sc(10), top: y0, right: a.right + sc(10) + wu, bottom: y1 };
            for (rc, act, key, label, chosen) in [(a, Act::Model(M_NAME), HK + 10, sn, SORT.get() == 0), (b, Act::Model(M_USED), HK + 11, su, SORT.get() == 1)] {
                pill(dc, cx, f, rc, act, key, label, chosen);
                fring(dc, cx, focus.len(), rc);
                focus.push(act);
                v.push((rc, act));
            }
        }
    } else {
        // home: the tile groups
        let step = sc(STEP);
        let gap = sc(GAP);
        let zone_top = sc(HEAD) + sc(CAP);
        let avail = foot_top - zone_top;
        let rows = (((avail + gap) / step) & !1).clamp(4, 16);
        let content_h = rows * step - gap;
        let ty = zone_top + ((avail - content_h) / 2).max(0);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let scroll = scroll_area(0, area, true);

        // The layout (sizes, packing, groups and free cells) is kept between paints. A position / caption revision
        // invalidates it immediately; tile sizes are also compared every 400 ms because they live in the shared core.
        let key = (rows, ty, lm, step, (fnv(&d.pinned, &d.used) ^ (tiles_ver() as u64) << 40) ^ (desktop_hidden() as u64) << 41, positions_ver(), groups_ver());
        let mut lay = HOME.take();
        let mut stale = lay.key != key;
        if !stale && CHECK.get().map_or(true, |t| t.elapsed().as_millis() > 400) {
            CHECK.set(Some(std::time::Instant::now()));
            stale = home_items(d).0 != lay.items;
        }
        if stale {
            CHECK.set(Some(std::time::Instant::now()));
            let (items, n1) = home_items(d);
            let hint_w = 4 * step - gap;
            let mut nl = HomeLay { key, ..Default::default() };
            let mut x0 = lm;
            nl.end = lm;
            if n1 == 0 {
                nl.caps.push(Caption { x: x0, w: hint_w, group: None, title: t_pinned().to_string() });
                nl.end = x0 + hint_w;
                x0 = nl.end + sc(GROUP_GAP);
            }
            let pin_idx: Vec<usize> = (0..n1).collect();
            let meta = tile_groups(d, &[0], &pin_idx);
            for (gi, &(first, end, ref title)) in meta.iter().enumerate() {
                let g = &items[first..end];
                let (pos, ncols) = place_group(d, g, gi, rows);
                for (k, &(c, r)) in pos.iter().enumerate() {
                    let (cw, ch) = g[k].2.cells();
                    nl.placed.push(Placed { x: x0 + c * step, y: ty + r * step, w: cw * step - gap, h: ch * step - gap, a: Act::Item(g[k].0, g[k].1), list: g[k].0, i: g[k].1, size: g[k].2, group: gi });
                }
                let width = ncols * step - gap;
                nl.groups.push(GroupRegion { x: x0, w: width, group: gi });
                nl.caps.push(Caption { x: x0, w: width, group: Some(gi), title: title.clone() });
                nl.end = x0 + width;
                x0 = nl.end + sc(GROUP_GAP);
            }
            let used = &items[n1..];
            if !used.is_empty() {
                let sizes: Vec<TileSize> = used.iter().map(|item| item.2).collect();
                let (pos, ncols) = pack(&sizes, rows);
                for (k, &(c, r)) in pos.iter().enumerate() {
                    let (cw, ch) = sizes[k].cells();
                    nl.placed.push(Placed { x: x0 + c * step, y: ty + r * step, w: cw * step - gap, h: ch * step - gap, a: Act::Item(used[k].0, used[k].1), list: used[k].0, i: used[k].1, size: sizes[k], group: usize::MAX });
                }
                nl.caps.push(Caption { x: x0, w: ncols * step - gap, group: None, title: t_most_used().to_string() });
                nl.end = x0 + ncols * step - gap;
            }
            // the keys walk the tiles column by column (top to bottom, then the next column)
            nl.placed.sort_by_key(|p| (p.x, p.y));
            nl.focus = nl.placed.iter().map(|p| p.a).collect();
            nl.items = items;
            lay = nl;
        }
        // This is a fixed screen-space drop target, not another content group. Live free-cell placement can widen an
        // existing group while the finger moves; anchoring the target at lay.end made it run away from that same finger.
        let new_group = lifted().is_some().then(|| new_group_target(w, ty, step));
        scroll_content(0, lay.end + lm / 2);

        let named_groups = lay.caps.iter().filter(|cap| cap.group.is_some()).count();
        for cap in &lay.caps {
            let l = cap.x - scroll;
            if l + cap.w <= 0 || l >= w {
                continue;
            }
            let rect = RECT { left: l, top: ty - sc(CAP), right: l + cap.w, bottom: ty - sc(4) };
            if let Some(gi) = cap.group {
                let default = if named_groups > 1 && gi > 0 { format!("{} {}", t_pinned(), gi + 1) } else { t_pinned().to_string() };
                SelectObject(dc, f.get(16, 300, false));
                group_caption(dc, cx, f.get(16, 300, false), rect, gi, &cap.title, &default, dim);
                push_clipped(&mut v, rect, screen_rc, Act::Model(M_GROUP + gi as u16));
            } else {
                SelectObject(dc, f.get(16, 300, false));
                text(dc, &cap.title, rect, dim, DT_LEFT);
            }
        }
        if !lay.items.iter().any(|x| matches!(x.0, LIST_PINNED | LIST_DESKTOP)) {
            let hint = t!(
                "Здесь пока нет закреплённых приложений. Откройте «Приложения» стрелкой внизу, нажмите на приложение правой кнопкой мыши (или удерживайте палец) и выберите «Закрепить на начальном экране».",
                "No pinned apps yet. Open Apps with the arrow below, right-click an app (or touch and hold it) and choose Pin to Start.",
                ja: "ピン留めされたアプリはまだありません。下の矢印で [アプリ] を開き、アプリを右クリック (長押し) して [スタートにピン留めする] を選びます。",
                pt: "Nenhum aplicativo fixado ainda. Abra Aplicativos na seta abaixo, clique com o botão direito (ou toque e segure) e escolha Fixar no Iniciar.",
                zh: "还没有固定的应用。点击下方箭头打开“应用”，右键单击(或长按)应用，然后选择“固定到‘开始’屏幕”。"
            );
            let (hint_w, hl) = (4 * step - gap, lm - scroll);
            if hl + hint_w > 0 && hl < w {
                SelectObject(dc, f.get(16, 300, false));
                SetTextColor(dc, dim);
                let mut r = RECT { left: hl, top: ty, right: hl + hint_w, bottom: ty + 3 * step };
                let wh = wide(hint);
                DrawTextW(dc, wh.as_ptr(), -1, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
        }
        for (k, p) in lay.placed.iter().enumerate() {
            let rc = RECT { left: p.x - scroll, top: p.y, right: p.x - scroll + p.w, bottom: p.y + p.h };
            if is_launch_action(p.a) {
                continue; // paint_item_launch retains and transforms this tile above the fading surroundings
            }
            if cx.focus == k {
                keep_in_view(cx, k, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
            }
            if rc.right > 0 && rc.left < w {
                if p.list == LIST_DESKTOP {
                    let desktop_lifted = super::pin_index(super::start::DESKTOP_PIN_PATH) == lifted();
                    if desktop_lifted {
                        lift_slot(dc, rc);
                    } else {
                        desktop_tile(dc, cx, f, rc);
                        fring(dc, cx, k, rc);
                    }
                    push_clipped(&mut v, rc, screen_rc, Act::Desktop);
                    continue;
                }
                if let Some(app) = d.item(p.list, p.i) {
                    if lifted() == Some(p.i) && p.list == LIST_PINNED {
                        lift_slot(dc, rc);
                    } else {
                        tile(dc, cx, f, p.a, Some(k), rc, app, p.size);
                    }
                    fring(dc, cx, k, rc); // white, so it shows in the light style too
                    push_clipped(&mut v, rc, screen_rc, p.a);
                }
            }
        }
        focus.extend_from_slice(&lay.focus);
        // The fixed target overlays whatever content scrolls beneath it, and its hit rect is last (topmost) as well.
        if let Some(zone) = new_group {
            new_group_zone(dc, cx, f, zone, WHITE);
            push_clipped(&mut v, zone, screen_rc, Act::Model(M_NEW_GROUP));
        }
        lift_draw(dc, cx, f, d, step, gap);
        lift_scroll(0);
        HOME.set(lay);
    }

    // ---- the header: the title, then (from the right) the user, power and search
    SelectObject(dc, f.get(42, 300, false));
    text(dc, if searching { t_search() } else if apps_view { t_apps() } else { t_start() }, RECT { left: lm, top: sc(28), right: w / 2, bottom: sc(92) }, WHITE, DT_LEFT);
    let bt = sc(38);
    let name = user_name();
    let nfont = f.get(18, 300, false);
    let nw = if name.is_empty() { 0 } else { text_size(dc, nfont, &name).0.min(sc(200)) };
    let av = RECT { left: w - rm - ad, top: bt, right: w - rm, bottom: bt + ad };
    let user = RECT { left: av.left - if nw > 0 { nw + sc(12) } else { 0 }, ..av };
    lit(dc, cx, Act::User, HK + 1, user, 0);
    if nw > 0 {
        SelectObject(dc, nfont);
        text(dc, &name, RECT { left: user.left, top: bt, right: av.left - sc(12), bottom: bt + ad }, WHITE, DT_RIGHT);
    }
    avatar(dc, f, av);
    fring(dc, cx, focus.len(), user);
    focus.push(Act::User);
    v.push((user, Act::User));
    let pw = RECT { left: user.left - sc(24) - ad, top: bt, right: user.left - sc(24), bottom: bt + ad };
    round_btn(dc, cx, f, Act::PowerMenu, HK + 2, pw, "\u{E7E8}");
    rings.push(pw);
    fring(dc, cx, focus.len(), pw);
    focus.push(Act::PowerMenu);
    v.push((pw, Act::PowerMenu));
    if searching {
        let sb = RECT { left: (pw.left - sc(16) - sc(360)).max(w / 3), top: bt, right: pw.left - sc(16), bottom: bt + ad };
        let kb = search_box(dc, cx, f, sb, d, t_search(), sc(4));
        v.push((sb, Act::SearchField));
        v.push((kb, Act::Keyboard));
    } else {
        let sb = RECT { left: pw.left - sc(16) - ad, top: bt, right: pw.left - sc(16), bottom: bt + ad };
        round_btn(dc, cx, f, Act::SearchField, HK + 3, sb, "\u{E721}");
        rings.push(sb);
        fring(dc, cx, focus.len(), sb);
        focus.push(Act::SearchField);
        v.push((sb, Act::SearchField));
    }

    // ---- the bottom bar: the round arrow, the status line
    let by = h - sc(FOOT) + sc(16);
    let mut note_left = lm;
    if !searching {
        let (a, g) = if apps_view { (Act::Back, "\u{E74A}") } else { (Act::AllApps, "\u{E74B}") };
        let rc = RECT { left: lm, top: by, right: lm + ad, bottom: by + ad };
        round_btn(dc, cx, f, a, HK + 4, rc, g);
        rings.push(rc);
        fring(dc, cx, focus.len(), rc);
        focus.push(a);
        v.push((rc, a));
        note_left = rc.right + sc(20);
    }
    if !cx.note.is_empty() {
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: note_left, top: by, right: w - rm, bottom: by + ad }, dim, DT_LEFT);
    }
    rings_draw(dc, &rings, mix(WHITE, bgc, 0.12), (sc(2) as f32).max(1.5)); // all the round outlines with one pen
    if cx.power {
        v.extend(power_card(dc, cx, f, pw, true));
    }
    if cx.user {
        v.extend(user_card(dc, cx, f, user, true));
    }
    let cols = if apps_view && SORT.get() == 0 && alphabet_open() {
        LAY.with_borrow(|lay| paint_alphabet(dc, cx, f, RECT { top: sc(HEAD), bottom: foot_top, ..screen_rc },
            lay.heads.iter().map(|head| head.2), &mut v, &mut focus))
    } else { 1 };
    paint_item_launch(dc, cx, f);
    if personalizing() {
        paint_customization(dc, cx, f, &mut v, &mut focus);
        return (v, focus, 4);
    }
    (v, focus, cols)
}

/// A new-group drop target in screen coordinates. It deliberately has no content offset or dependency on `HomeLay::end`:
/// neither horizontal scrolling nor a live group width change can move it away from the held tile.
fn new_group_target(w: i32, ty: i32, step: i32) -> RECT {
    let margin = sc(LM);
    let width = (4 * step - sc(GAP)).min((w - 2 * margin).max(step));
    let right = (w - margin).max(width);
    RECT { left: right - width, top: ty, right, bottom: ty + 3 * step - sc(GAP) }
}

/// Snaps a lifted pinned tile to the nearest free cell of the nearest pinned group. Unlike the Windows 10 model this
/// changes no pin order: holes are intentional and the path/group/cell triple is persisted by Start when the drag ends.
pub(super) fn lift_place(k: usize, gx: i32, gy: i32, x: i32, y: i32) -> bool {
    if new_group_drop(x, y) {
        return false; // the overlay owns the drop; do not leave a live free-cell assignment in the group underneath
    }
    let d = unsafe { Data::now() };
    let Some(app) = d.item(LIST_PINNED, k) else { return false };
    let path = Data::path_of(app);
    let (cw, ch) = tile_size(&path).cells();
    let candidate = HOME.with_borrow(|lay| {
        if lay.groups.is_empty() || lay.key.3 <= 0 || ch > lay.key.0 {
            return None;
        }
        let (rows, ty, step) = (lay.key.0, lay.key.1, lay.key.3);
        let scroll = scroll_of(0);
        let pointer = x + scroll;
        let region = lay.groups.iter().min_by_key(|region| {
            if pointer < region.x { region.x - pointer } else if pointer > region.x + region.w { pointer - region.x - region.w } else { 0 }
        })?;
        let group = region.group;
        let target_col = ((x - gx + scroll - region.x) as f32 / step as f32).round() as i32;
        let target_row = (((y - gy - ty) as f32 / step as f32).round() as i32).clamp(0, rows - ch);
        let max_col = (region.w / step + 8).max(target_col + 2).clamp(1, 128);
        let mut best: Option<(i32, i32, i32)> = None;
        for col in 0..=max_col.max(0) {
            for row in 0..=(rows - ch) {
                let blocked = lay.placed.iter().any(|placed| {
                    if placed.group != group || placed.a == Act::Item(LIST_PINNED, k) || (placed.a == Act::Desktop && super::pin_index(DESKTOP_PIN_PATH) == Some(k)) {
                        return false;
                    }
                    let pc = (placed.x - region.x) / step;
                    let pr = (placed.y - ty) / step;
                    let (pw, ph) = placed.size.cells();
                    col < pc + pw && col + cw > pc && row < pr + ph && row + ch > pr
                });
                if blocked {
                    continue;
                }
                let score = (col - target_col).abs() * 100 + (row - target_row).abs();
                if best.is_none_or(|(_, _, old)| score < old) {
                    best = Some((col, row, score));
                }
            }
        }
        best.map(|(col, row, _)| (group, col, row))
    });
    candidate.is_some_and(|(group, col, row)| set_tile_position(&path, group, col, row))
}

/// Start opened: this model's own state starts fresh (the background is read again: the wallpaper may have changed).
pub(super) fn begin() {
    clear_item_launch();
    PERSONALIZING.set(false);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
    PERSON.set(i18n::style::start81_personalization());
    clear_custom();
    clear_dll();
    BG_KEY.set(None);
    drop_see_composed();
    let e = BG.replace((0, 0, 0, 0, 0));
    if e.4 > 0 {
        unsafe { DeleteObject(e.4 as _) };
    }
    let desktop = DESKTOP_BG.get();
    DESKTOP_BG.set(unsafe { capture_desktop() });
    if desktop.0 != 0 {
        unsafe { DeleteObject(desktop.0 as _) };
    }
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
    SORT.set(0);
    JUMP.set(None);
    LAY.take();
    HOME.take();
    CHECK.set(None);
}

/// Start closed: the screen-sized background (8 MB at 1920 x 1080) and the layouts go; the next open makes them again.
pub(super) fn end() {
    clear_item_launch();
    clear_custom();
    clear_dll();
    PERSONALIZING.set(false);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
    BG_KEY.set(None);
    drop_see_composed();
    let desktop = DESKTOP_BG.replace((0, 0, 0));
    if desktop.0 != 0 {
        unsafe { DeleteObject(desktop.0 as _) };
    }
    let e = BG.replace((0, 0, 0, 0, 0));
    if e.4 > 0 {
        unsafe { DeleteObject(e.4 as _) };
    }
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
    LAY.take();
    HOME.take();
}

/// The arrow keys by where things are (the core asks first; None = its own stepping, e.g. for the header and footer
/// buttons after the tiles). Tiles: left / right to the nearest tile of the next column over, up / down inside the
/// column. The Apps view and results: left / right to the nearest row of the next column; up / down go on in list order.
pub(super) fn key(vk: u32, i: usize) -> Option<usize> {
    if personalizing() {
        return None; // the pane is a four-column grid handled by Start's ordinary focus navigation
    }
    let dir = match vk {
        0x25 => (-1, 0),
        0x27 => (1, 0),
        0x26 => (0, -1),
        0x28 => (0, 1),
        _ => return None,
    };
    if APPS_MODE.get() {
        if dir.0 == 0 {
            return None;
        }
        return LAY.with_borrow(|lay| {
            let cur = *lay.ents.get(i)?;
            let col = cur.0 + dir.0;
            let best = lay.ents.iter().enumerate().filter(|(_, e)| e.0 == col).min_by_key(|(_, e)| (e.1 - cur.1).abs()).map(|(k, _)| k);
            Some(best.unwrap_or(i))
        });
    }
    HOME.with_borrow(|h| {
        let c = h.placed.get(i)?;
        let (cx0, cy0) = (c.x + c.w / 2, c.y + c.h / 2);
        let best = h
            .placed
            .iter()
            .enumerate()
            .filter(|(k, p)| {
                *k != i
                    && match dir {
                        (1, _) => p.x >= c.x + c.w,
                        (-1, _) => p.x + p.w <= c.x,
                        (_, 1) => p.y >= c.y + c.h && p.x < c.x + c.w && p.x + p.w > c.x,
                        _ => p.y + p.h <= c.y && p.x < c.x + c.w && p.x + p.w > c.x,
                    }
            })
            // nearest along the direction first, then the nearest across it
            .min_by_key(|(_, p)| {
                let (px, py) = (p.x + p.w / 2, p.y + p.h / 2);
                if dir.0 != 0 { ((px - cx0).abs(), (py - cy0).abs()) } else { ((py - cy0).abs(), (px - cx0).abs()) }
            })
            .map(|(k, _)| k);
        Some(best.unwrap_or(i))
    })
}

fn alphabet_heading_command(n: u16) -> bool {
    (A_HEAD..30_000).contains(&n)
}

/// This model's own action (Act::Model(n)): the Apps view's sort choice; false = the panel stays.
pub(super) unsafe fn act(n: u16) -> bool {
    if n == M_PERSON_CLOSE {
        close_personalization();
        return false;
    }
    if n == M_PERSON_BACK {
        if custom_color_page().is_some() {
            leave_custom_color();
        } else if PERSON_PAGE.get() == 0 {
            close_personalization();
        } else {
            PERSON_PAGE.set(0);
            scroll_to(1, 0);
        }
        return false;
    }
    if (M_PAGE + 1..=M_PAGE + 3).contains(&n) {
        PERSON_PAGE.set((n - M_PAGE) as u8);
        scroll_to(1, 0);
        return false;
    }
    if n == M_CUSTOM_BACKGROUND || n == M_CUSTOM_ACCENT {
        choose_custom_color(n == M_CUSTOM_ACCENT);
        return false;
    }
    if n == M_COLOR_APPLY {
        if let Some(accent) = custom_color_page() {
            let color = COLOR_WORK.get();
            update_personalization(|p| if accent { p.accent = color } else { p.background = color });
            leave_custom_color();
        }
        return false;
    }
    if n == M_COLOR_CANCEL {
        leave_custom_color();
        BUSY.set(true);
        return false;
    }
    if n == M_IMPORT_DLL {
        choose_pattern_dll();
        return false;
    }
    if n == M_CUSTOM_PATTERN {
        choose_custom_pattern();
        return false;
    }
    if let Some(next) = personalization_choice(PERSON.get(), n) {
        update_personalization(|p| *p = next);
        return false;
    }
    match n {
        M_NAME | M_USED => {
            SORT.set(if n == M_USED { 1 } else { 0 });
            JUMP.set(None);
            set_view(View::AllApps);
        }
        A_GRID_OFF => { close_alphabet(); }
        n if alphabet_heading_command(n) => open_alphabet(),
        n if (A_LETTER..A_HEAD).contains(&n) => {
            if let Some(letter) = choose_letter(n) {
                JUMP.set(Some(letter));
            }
        }
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{AppsLay, COLOR_WORK, M_ACCENT, M_BACKGROUND, M_DESKTOP_BG, M_GROUP, M_NEW_GROUP, M_PATTERN, M_USER, PERSON, PERSONALIZING, PERSON_COLORS, PERSON_PAGE, alphabet_heading_command, artwork_size, band_part_y, choose_custom_color, color_at, color_editor_layout, color_hex, color_palette_layout, color_with_channel, cover_crop, first_free, free, edge_bands, imported_id, imported_pattern, recolor_pixels, launch_geometry, leave_custom_color, new_group_target, occupy, owns, personalization_choice, sc};
    use windows_sys::Win32::Foundation::RECT;

    #[test]
    fn personalization_choices_keep_background_accent_and_pattern_independent() {
        let first = winrust_common::style::Start81Personalization::DEFAULT;
        let back = personalization_choice(first, M_BACKGROUND + 3).unwrap();
        assert_eq!(back.background, PERSON_COLORS[3]);
        assert_eq!((back.accent, back.pattern, back.desktop), (first.accent, first.pattern, first.desktop));
        let accent = personalization_choice(back, M_ACCENT + 11).unwrap();
        assert_eq!(accent.background, back.background);
        assert_eq!(accent.accent, PERSON_COLORS[11]);
        let pattern = personalization_choice(accent, M_PATTERN + 7).unwrap();
        assert_eq!((pattern.pattern, pattern.background, pattern.accent), (7, accent.background, accent.accent));
        let desktop = personalization_choice(pattern, M_DESKTOP_BG).unwrap();
        assert!(desktop.desktop);
        assert_eq!((desktop.background, desktop.accent, desktop.pattern), (pattern.background, pattern.accent, pattern.pattern));
        assert!(personalization_choice(desktop, 65_000).is_none());
    }

    #[test]
    fn imported_pattern_ids_are_stable_and_round_trip() {
        for id in [10_000, 10_001, 11_999, 20_000, 20_001, 22_200] {
            let saved = imported_pattern(id).unwrap();
            assert_eq!(imported_id(saved), Some(id));
            let command = M_PATTERN + saved;
            let before = winrust_common::style::Start81Personalization::DEFAULT;
            assert_eq!(personalization_choice(before, command).unwrap().pattern, saved);
            assert!(!alphabet_heading_command(command));
        }
        assert_eq!(imported_pattern(9_999), None);
        assert_eq!(imported_id(16), None);
    }

    #[test]
    fn imported_commands_are_not_alphabet_headings() {
        assert!(!alphabet_heading_command(M_PATTERN + imported_pattern(20_001).unwrap()));
        assert!(!alphabet_heading_command(M_PATTERN + 1));
        assert!(alphabet_heading_command(super::A_HEAD));
    }

    #[test]
    fn open_pane_owns_imported_commands_even_where_core_ids_overlap() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                PERSONALIZING.set(false);
            }
        }
        let _reset = Reset;
        PERSONALIZING.set(true);
        for command in [M_USER, M_NEW_GROUP, M_GROUP, M_GROUP + 200] {
            assert!(owns(command), "the pane did not claim imported command {command}");
            assert!(personalization_choice(winrust_common::style::Start81Personalization::DEFAULT, command).is_some());
        }
        assert!(!owns(65_000));
        PERSONALIZING.set(false);
        assert!(!owns(M_NEW_GROUP), "a closed pane must leave Start's core commands alone");
    }

    #[test]
    fn new_group_target_is_fixed_screen_geometry_and_stays_on_screen() {
        let zone = new_group_target(1280, 160, 80);
        assert_eq!(zone.right, 1280 - super::sc(super::LM));
        assert_eq!(zone.left, zone.right - (4 * 80 - super::sc(super::GAP)));
        assert_eq!((zone.top, zone.bottom), (160, 160 + 3 * 80 - super::sc(super::GAP)));
        // There is intentionally no content-end or scroll argument: a wider nearest group cannot move this rectangle.
        let same = new_group_target(1280, 160, 80);
        assert_eq!((zone.left, zone.top, zone.right, zone.bottom), (same.left, same.top, same.right, same.bottom));
        for width in [100, 400, 1280, 1920] {
            let small = new_group_target(width, 160, 80);
            assert!(small.left >= 0 && small.right <= width && small.right > small.left, "{width}: ({}, {}, {}, {})", small.left, small.top, small.right, small.bottom);
        }
    }

    #[test]
    fn imported_bands_are_edge_anchored_with_no_gap_above_artwork() {
        let area = RECT { left: 0, top: 0, right: 1440, bottom: 900 };
        let bands = edge_bands(area, 2000, 400);
        assert_eq!((bands.width, bands.first_h, bands.second_h), (2000, 200, 200));
        assert_eq!(bands.first_y, area.top, "top art must touch the top of Start, never leave a gap above");
        assert_eq!(bands.second_y + bands.second_h, area.bottom, "bottom art sits on the bottom edge");
        assert_eq!((bands.first_h, bands.second_h), (200, 200));

        // A screen wider than the native asset scales uniformly (aspect preserved), still top/bottom anchored.
        let wide = RECT { right: 3000, ..area };
        let bands = edge_bands(wide, 2000, 400);
        assert_eq!((bands.width, bands.first_h, bands.second_h), (3000, 300, 300));
        assert_eq!(bands.first_y, 0);
        assert_eq!(bands.second_y, 600);
        assert_eq!(artwork_size(2000, 400, 3000), (3000, 600), "narrow source art covers the screen without distortion");

        // 8.1 asymmetric bands (20300: 185 top, 215 bottom) anchor to their own edges, not a centered stack.
        let top = band_part_y(area, true, 0, 185);
        let bottom = band_part_y(area, false, 0, 215);
        assert_eq!(top, 0);
        assert_eq!(bottom, 900 - 215);
        assert_eq!(band_part_y(area, false, 215, 132), 900 - 215 - 132, "stacked bottom groups measure offset from bottom");
    }

    #[test]
    fn recolor_pixels_maps_source_background_to_chosen_and_art_to_accent() {
        // Opaque Windows 8 style atlas: dark indigo background (BGRA AARRGGBB) plus one art color.
        let indigo = 0xFF00_0000 | (82u32) | (0u32 << 8) | (24u32 << 16); // B=82, G=0, R=24 in 0xAARRGGBB
        let blue_art = 0xFF00_0000 | (200u32) | (120u32 << 8) | (40u32 << 16);
        let bg = 0x0030_2018; // R=0x18, G=0x20, B=0x30 -> expected DIB pixel B at low byte
        let accent = 0x00C8_D0_E0; // R=0xE0, G=0xD0, B=0xC8
        let expected_bg = colorref_to_dib_pixel_for_test(bg);
        let expected_accent = colorref_to_dib_pixel_for_test(accent);
        let mut px = vec![indigo; 1000];
        px.extend(vec![blue_art; 20]);
        recolor_pixels(&mut px, bg, accent);
        assert_eq!(px[0], expected_bg, "source background must become the chosen background color");
        assert_eq!(px[1000], expected_accent, "strongest art detail must reach the accent color");
        assert!(px.iter().all(|p| (p >> 24) == 0xFF), "DIB output is opaque");

        // Alpha-carried 8.1 piece: transparent -> background, opaque -> accent, half -> blended once.
        let mut alpha_px = vec![0x0012_3456u32, 0x80FF_8040u32, 0xFFFF_0000u32];
        recolor_pixels(&mut alpha_px, bg, accent);
        assert_eq!(alpha_px[0], expected_bg);
        assert_eq!(alpha_px[2], expected_accent);
        assert_ne!(alpha_px[1], expected_bg);
        assert_ne!(alpha_px[1], expected_accent);
    }

    fn colorref_to_dib_pixel_for_test(c: u32) -> u32 {
        0xFF00_0000 | ((c & 255) << 16) | (c & 0xFF00) | ((c >> 16) & 255)
    }

    #[test]
    fn embedded_rgb_editor_fits_the_small_surface_and_keeps_the_large_layout() {
        let small_h = sc(600);
        let inner = RECT { left: 683, top: 0, right: 1247, bottom: small_h };
        let small = color_editor_layout(inner, small_h);
        assert!(small.compact);
        for rc in [small.preview, small.apply, small.cancel].into_iter().chain(small.tracks) {
            assert!(rc.top >= sc(112) && rc.bottom <= small_h - sc(12), "compact control is clipped: ({}, {}, {}, {})", rc.left, rc.top, rc.right, rc.bottom);
            assert!(rc.left >= inner.left && rc.right <= inner.right && rc.right > rc.left && rc.bottom > rc.top);
        }
        assert!(small.tracks[2].bottom < small.apply.top, "the blue track and commands overlap");
        assert_eq!(small.apply.top, small.cancel.top);
        assert_eq!(small.apply.bottom, small.cancel.bottom);
        assert!(small.apply.right < small.cancel.left);

        let large_h = sc(1080);
        let large = color_editor_layout(RECT { bottom: large_h, ..inner }, large_h);
        assert!(!large.compact);
        assert_eq!(large.preview.bottom, sc(194));
        assert_eq!(large.tracks[0].top, sc(252));
        assert_eq!(large.apply.top, sc(482));
        assert!(large.cancel.bottom <= large_h - sc(12));
    }

    #[test]
    fn color_palette_keeps_every_swatch_and_custom_button_on_short_screens() {
        let surface_h = sc(720);
        let width = sc(376);
        let inner = RECT { left: 0, top: 0, right: width, bottom: surface_h };
        let (_, y0, sw, gap, button) = color_palette_layout(inner, surface_h);
        assert_eq!(sw, (width - gap * 3) / 4, "the Surface keeps the original large cells");
        assert_eq!(y0, sc(194));
        assert!(button.bottom <= surface_h - sc(12));

        let short_h = sc(480);
        let inner = RECT { left: 0, top: 0, right: width, bottom: short_h };
        let (_, y0, sw, gap, button) = color_palette_layout(inner, short_h);
        let grid_bottom = y0 + 4 * sw + 3 * gap;
        assert!(sw >= sc(28), "short-screen swatches stay tappable: {sw} at {} scale", short_h);
        assert!(grid_bottom < button.top, "grid {grid_bottom} overlaps the custom button at {}", button.top);
        assert!(button.bottom <= short_h - sc(12), "custom button is clipped: ({}, {}, {}, {})", button.left, button.top, button.right, button.bottom);
        assert_eq!(button.top, grid_bottom + gap + sc(12));
    }

    #[test]
    fn embedded_rgb_editor_clamps_channels_and_returns_to_its_color_page() {
        let rc = RECT { left: 100, top: 0, right: 354, bottom: 30 };
        let color = color_with_channel(0x0012_3456, 0, 0);
        assert_eq!(color_at(rc, -100, color, 0), color_with_channel(color, 0, 0));
        assert_eq!(color_at(rc, 1000, color, 0), color_with_channel(color, 0, 255));
        assert_eq!(color_at(rc, 353, color, 0), color_with_channel(color, 0, 255));
        assert_eq!(color_with_channel(0, 1, 0xAB), 0x0000_AB00);
        assert_eq!(color_hex(0x0033_2211), "#112233");

        PERSON_PAGE.set(2);
        choose_custom_color(false);
        assert_eq!(PERSON_PAGE.get(), 4);
        assert_eq!(COLOR_WORK.get(), PERSON.get().background);
        leave_custom_color();
        assert_eq!(PERSON_PAGE.get(), 2);
        PERSON_PAGE.set(3);
        choose_custom_color(true);
        assert_eq!(PERSON_PAGE.get(), 5);
        assert_eq!(COLOR_WORK.get(), PERSON.get().accent);
        leave_custom_color();
        assert_eq!(PERSON_PAGE.get(), 3);
        PERSON_PAGE.set(0);
    }

    #[test]
    fn free_cells_preserve_holes_and_never_overlap() {
        let mut occupied = Vec::new();
        occupy(&mut occupied, 0, 0, 2, 4);
        occupy(&mut occupied, 4, 0, 2, 4);
        assert!(free(&occupied, 2, 0, 2, 2));
        assert_eq!(first_free(&occupied, 4, 2, 2, false), (2, 0), "the intentional middle hole is usable");
        occupy(&mut occupied, 2, 0, 2, 2);
        assert!(!free(&occupied, 1, 1, 2, 2), "a resized tile cannot straddle an occupied cell");
        assert_eq!(first_free(&occupied, 4, 2, 2, false), (2, 2), "the lower half of the hole is still free");
        occupy(&mut occupied, 2, 2, 2, 2);
        assert_eq!(first_free(&occupied, 4, 2, 2, false), (6, 0));
        let mut small = Vec::new();
        occupy(&mut small, 0, 0, 1, 1);
        assert_eq!(first_free(&small, 4, 1, 1, true), (0, 1), "small tiles may use odd rows");
    }

    #[test]
    fn desktop_preview_cover_crops_without_black_bars_or_distortion() {
        // A square tile trims the left and right of a 16:9 desktop; a wide tile trims its top and bottom.
        assert_eq!(cover_crop(960, 540, 150, 150), (210, 0, 540, 540));
        let wide = cover_crop(960, 540, 310, 150);
        assert_eq!((wide.0, wide.2), (0, 960));
        assert!(wide.1 > 0 && wide.3 < 540);
        assert!((wide.2 as f32 / wide.3 as f32 - 310.0 / 150.0).abs() < 0.01);
        assert_eq!(cover_crop(960, 540, 310, 310), (210, 0, 540, 540));
        assert_eq!(cover_crop(960, 540, 960, 540), (0, 0, 960, 540));
    }

    #[test]
    fn launch_expands_moves_to_center_and_turns_on_vertical_axis() {
        let rect = RECT { left: 100, top: 200, right: 250, bottom: 350 };
        let first = launch_geometry(rect, 1280, 720, 0.0);
        assert_eq!((first.cx, first.cy, first.half_w, first.half_h, first.shear), (175.0, 275.0, 75.0, 75.0, 0.0));
        let middle = launch_geometry(rect, 1280, 720, 0.5);
        assert!(middle.half_w.abs() < 0.001, "the vertical turn is edge-on halfway through");
        assert!(middle.half_h > first.half_h, "the tile expands while it turns");
        assert!(middle.cx > first.cx && middle.cy > first.cy);
        let last = launch_geometry(rect, 1280, 720, 1.0);
        assert_eq!((last.cx, last.cy), (640.0, 360.0));
        assert!(last.half_w < 0.0, "the second half shows the turned face");
        assert!(last.half_h > first.half_h);
    }

    #[test]
    fn launch_time_is_clamped_before_geometry_is_used() {
        let rect = RECT { left: 0, top: 0, right: 150, bottom: 150 };
        let before = launch_geometry(rect, 1280, 720, -4.0);
        let first = launch_geometry(rect, 1280, 720, 0.0);
        let after = launch_geometry(rect, 1280, 720, 8.0);
        let last = launch_geometry(rect, 1280, 720, 1.0);
        assert_eq!(before.cx, first.cx);
        assert_eq!(before.half_w, first.half_w);
        assert_eq!(after.cx, last.cx);
        assert_eq!(after.half_w, last.half_w);
    }

    #[test]
    fn alphabet_jump_uses_heading_column_even_below_first_row() {
        let layout = AppsLay { heads: vec![(0, 1, 'A'), (3, 4, 'B'), (8, 0, 'Z')], ..Default::default() };
        assert_eq!(layout.jump_position('B', 260, 1200), Some(780));
        assert_eq!(layout.jump_position('Z', 260, 1200), Some(1200));
        assert_eq!(layout.jump_position('C', 260, 1200), None);
    }
}
