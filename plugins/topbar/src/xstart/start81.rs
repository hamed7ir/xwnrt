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
    BitmapData, CompositingQualityDefault, CompositingQualityHighQuality, CompositingQualityHighSpeed,
    GdipBitmapLockBits, GdipBitmapUnlockBits, GdipCreateBitmapFromHBITMAP,
    GdipCreateBitmapFromScan0, GdipCreateFromHDC, GdipDeleteGraphics, GdipDisposeImage, GdipDrawImagePoints, GdipDrawImagePointsRectI, GdipDrawImageRectI,
    GdipFlush, FlushIntentionFlush,
    GdipDrawImageRectRectI, GdipGetImageHeight, GdipGetImageWidth, GdipLoadImageFromFile, GdipLoadImageFromStream,
    GdipSetCompositingQuality, GdipSetInterpolationMode, GpBitmap, GpGraphics, GpImage,
    InterpolationModeBilinear, InterpolationModeDefault, InterpolationModeHighQualityBicubic,
    Point as GpPoint, PointF, Rect as GpRect, UnitPixel,
};

const LM: i32 = 120; // left margin (8.1 has about this much)
const GROUP_GAP: i32 = 50; // between two tile groups
const HEAD: i32 = 104; // where the header ends (the area below scrolls)
const FOOT: i32 = 76; // the bottom bar (round arrow, status line)
const CAP: i32 = 30; // group caption height
const COL_W: i32 = 260; // a column of the Apps view
const BTN: i32 = 40; // header ring buttons (Shot 2 avatar / magnifier band)
const LIST_TOP: i32 = 140; // the Apps view's first row (under the Apps / by name header)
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
const M_BLUR_ONLY: u16 = 77; // "Blur only" glass Start screen background
const M_CUSTOM_PATTERN: u16 = 73;
const M_IMPORT_DLL: u16 = 74;
const M_CUSTOM_BACKGROUND: u16 = 75;
const M_CUSTOM_ACCENT: u16 = 76;
const M_COLOR_RED: u16 = 80;
const M_COLOR_GREEN: u16 = 81;
const M_COLOR_BLUE: u16 = 82;
const M_COLOR_APPLY: u16 = 83;
const M_COLOR_CANCEL: u16 = 84;
// Phase 3: sort dropdown, header magnifier and bottom selection app bar live in the free 3..=16 island (below M_BACKGROUND = 20
// and wholly below A_LETTER = 100, so model_act routes them to start81::act).
const M_SORT_MENU: u16 = 3;
const M_AB_BG: u16 = 4; // tap-absorber over the app bar strip (keeps selection open)
const M_AB_PIN_START: u16 = 5;
const M_AB_UNPIN_START: u16 = 6;
const M_AB_RESIZE: u16 = 7;
const M_AB_PIN_TB: u16 = 8;
const M_AB_UNPIN_TB: u16 = 9;
const M_AB_CLEAR: u16 = 10;
const M_AB_CUSTOMIZE: u16 = 11;
const M_AB_SIZE0: u16 = 12; // 12..=15: Small, Medium, Wide, Large in the inline resize strip
const M_HDR_SEARCH: u16 = 16;
const M_AB_RUN_ADMIN: u16 = 17;
const M_AB_UNINSTALL: u16 = 18;
const M_AB_LIVE: u16 = 19;
// Bottom app bar group commands live in the free 85..=95 island (above M_COLOR_CANCEL = 84, below A_GRID_OFF = 99).
const M_AB_GRP_ONLY: u16 = 85; // remove only the group (tiles move to the Pinned group)
const M_AB_GRP_TILES: u16 = 86; // remove group and unpin its tiles from Start
const M_AB_GRP_NAME: u16 = 87; // rename the group
const M_AB_NEW_GROUP: u16 = 88; // start picking tiles for a new group
const M_AB_PICK_DONE: u16 = 89; // finish picking: create the group from chosen tiles
const M_AB_DROP_NEW: u16 = 90; // approve moving a far-outside dragged tile to a new group
const M_AB_GRP_CANCEL: u16 = 91; // cancel the group bar / picker
const M_AB_LIVE0: u16 = 2000; // 2000..2010: custom live tile presets + On/Off + Clear in the inline strip
const M_AB_NEW_GROUP_SEL: u16 = 96; // create a new group directly from the currently selected Home tiles
const M_AB_ICON: u16 = 97; // pick a custom tile icon for the selected tile
const M_AB_ICON_RESET: u16 = 98; // reset custom tile icon for the selected tile

// ---------- group bottom-bar modes (no popup dialog boxes) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroupBar {
    Caption(usize),      // right-click / touch-hold on group caption gi
    Empty,               // touch-hold / right-click on empty Home space
    PickNewGroup,        // picking tiles for a new group (start::group_pick_active())
    DropNewGroup(usize), // dragged tile pin index far outside its group: approve moving to a new group
}

fn is_group_bar_code(n: u16) -> bool {
    (M_AB_GRP_ONLY..=M_AB_GRP_CANCEL).contains(&n)
}

fn group_bar_items(mode: GroupBar) -> Vec<(u16, &'static str)> {
    match mode {
        GroupBar::Caption(_) => vec![
            (M_AB_GRP_ONLY, t!("Только группа", "Group only")),
            (M_AB_GRP_TILES, t!("С плитками", "With tiles")),
            (M_AB_GRP_NAME, t!("Имя", "Name")),
            (M_AB_GRP_CANCEL, t!("Отмена", "Cancel")),
        ],
        GroupBar::Empty => vec![
            (M_AB_NEW_GROUP, t!("Новая группа", "New group")),
            (M_AB_GRP_CANCEL, t!("Отмена", "Cancel")),
        ],
        GroupBar::PickNewGroup => vec![
            (M_AB_PICK_DONE, t!("Создать группу", "Create group")),
            (M_AB_GRP_CANCEL, t!("Отмена", "Cancel")),
        ],
        GroupBar::DropNewGroup(_) => vec![
            (M_AB_DROP_NEW, t!("В новую группу", "Move to new group")),
            (M_AB_GRP_CANCEL, t!("Отмена", "Cancel")),
        ],
    }
}

fn group_bar_hint(mode: GroupBar, picked: usize) -> String {
    match mode {
        GroupBar::Caption(_) => t!("Удаление группы: «Только группа» переносит плитки в Закреплённые, «С плитками» открепляет их", "Remove group: 'Group only' moves tiles to Pinned, 'With tiles' unpins them too").to_string(),
        GroupBar::Empty => t!("Новая группа: нажмите «Новая группа», затем выберите плитки", "Create a new group: choose New group, then tap the tiles to put in it").to_string(),
        GroupBar::PickNewGroup => format!("{} ({picked}): {}", t!("Новая группа — выбрано плиток", "New group tiles chosen"), t!("нажмите «Создать группу»", "tap Create group when done")),
        GroupBar::DropNewGroup(_) => t!("Плитка далеко за пределами группы — перенести её в новую группу?", "Tile is far outside its group — move it to a new group?").to_string(),
    }
}

fn set_group_bar(mode: GroupBar) {
    SEL_KEYS.with_borrow_mut(|k| k.clear());
    CUSTOMIZE_MODE.set(false);
    SIZE_MENU_OPEN.set(false);
    LIVE_MENU_OPEN.set(false);
    SORT_MENU_OPEN.set(false);
    GROUP_BAR.set(Some(mode));
    set_power_open(false);
}

/// Right-click / touch-hold on a group caption (fly::start_context and start::hold_apply).
pub(super) fn group_bar_for_caption(gi: usize) {
    if gi < super::start::group_count() {
        set_group_bar(GroupBar::Caption(gi));
    }
}

/// Right-click / touch-hold on empty Home background.
/// Opens the same unified bottom bar (with "New group" + "Customize") instead of a separate bar.
pub(super) fn group_bar_for_empty() {
    GROUP_BAR.set(None);
    super::start::cancel_group_pick();
    SEL_KEYS.with_borrow_mut(|k| k.clear());
    SEL_APPS.set(false);
    CUSTOMIZE_MODE.set(true);
    SIZE_MENU_OPEN.set(false);
    LIVE_MENU_OPEN.set(false);
    set_power_open(false);
}

unsafe fn run_group_bar_cmd(n: u16) {
    match n {
        M_AB_GRP_ONLY | M_AB_GRP_TILES => {
            if let Some(GroupBar::Caption(gi)) = GROUP_BAR.get() {
                super::start::remove_group(gi, n == M_AB_GRP_TILES);
            }
            clear_selection();
        }
        M_AB_GRP_NAME => {
            if let Some(GroupBar::Caption(gi)) = GROUP_BAR.get() {
                clear_selection();
                super::start::rename_begin(gi);
            }
        }
        M_AB_NEW_GROUP => {
            super::start::begin_group_pick();
            set_group_bar(GroupBar::PickNewGroup);
        }
        M_AB_PICK_DONE => {
            if GROUP_BAR.get() == Some(GroupBar::PickNewGroup) {
                super::start::group_pick_commit();
                GROUP_BAR.set(None);
            }
        }
        M_AB_DROP_NEW => {
            if let Some(GroupBar::DropNewGroup(k)) = GROUP_BAR.get() {
                super::start::move_pin_to_new_group(k);
            }
            clear_selection();
        }
        M_AB_GRP_CANCEL => clear_selection(),
        _ => {}
    }
}


thread_local! {
    /// Offscreen unit renders force English strings (lang!() is Ru under cfg!(test)); always false on device.
    static EN_LABELS: Cell<bool> = const { Cell::new(false) };
    /// Selected tile/row keys (lowercase paths, or DESKTOP_PIN_PATH for Desktop). Non-empty opens the app bar.
    static SEL_KEYS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// True when the current selection was started in the Apps view (bar command context).
    static SEL_APPS: Cell<bool> = const { Cell::new(false) };
    /// Customize-only bar mode with Name group boxes on groups.
    static CUSTOMIZE_MODE: Cell<bool> = const { Cell::new(false) };
    static GROUP_BAR: Cell<Option<GroupBar>> = const { Cell::new(None) }; // group / empty-space / far-drop bottom app bar mode
    static SIZE_MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static LIVE_MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static SORT_MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    /// Cached Apps-view blurred backdrop: (w, h, accent, bg color, HBITMAP as isize; -1 = creation failed, use solid).
    static APPS_BG: Cell<(i32, i32, u32, u32, isize)> = const { Cell::new((0, 0, 0, 0, 0)) };
    static APPS_KEY: Cell<(u32, u32, bool, bool)> = const { Cell::new((u32::MAX, u32::MAX, false, false)) };
    /// Last Apps-view frame's scroll/layout identity for blit-scroll reuse of `MEM`'s body pixels.
    static APPS_SHIFT: Cell<Option<AppsShiftPrev>> = const { Cell::new(None) };
    /// Last plain Home frame's scroll/layout identity; live/icon/hover changes force a complete repaint instead.
    static HOME_SHIFT: Cell<Option<HomeShiftPrev>> = const { Cell::new(None) };
    #[cfg(test)]
    static HOME_SCROLL_BLITS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
struct HomeShiftPrev {
    key: (i32, i32, i32, i32, u64, u32, u32, u32),
    scroll: i32,
    geo: (i32, i32, i32, i32),
    focus: usize,
    focus_mark: bool,
    over: Option<Act>,
    bgc: u32,
    accent: u32,
    full: bool,
}

/// Content arriving asynchronously can otherwise survive in a shifted back-buffer after its fallback should be gone.
pub(super) fn invalidate_scroll_reuse() {
    APPS_SHIFT.set(None);
    HOME_SHIFT.set(None);
}

#[derive(Clone, Copy)]
struct AppsShiftPrev {
    key: (u8, usize, i32, u64, u32),
    scroll: i32,
    geo: (i32, i32, i32, i32), // body_box (l, t, r, b) that is valid in the back buffer
    colw: i32,
    rowh: i32,
    lm: i32,
    focus: usize,
    over: Option<Act>,
    bg_h: isize, // cached Apps background HBITMAP handle
    bg_key: (i32, i32, u32, u32, (u32, u32, bool, bool)),
    full: bool,  // true only after a plain-chrome Apps paint left the whole body_box valid in MEM
}

macro_rules! t8 {
    ($ru:expr, $en:expr $(, $k:ident : $v:expr)* $(,)?) => {
        if EN_LABELS.get() { $en } else { t!($ru, $en $(, $k : $v)*) }
    };
}

const LAUNCH_MS: u64 = 480;

/// Evaluates a 1D CSS/WinRT cubic-bezier easing curve `y(t)` for control points `(x1, y1, x2, y2)` via Newton/bisection.
fn cubic_bezier_y(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let sample = |u: f32, a: f32, b: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * a + 3.0 * inv * u * u * b + u * u * u
    };
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut u = t;
    for _ in 0..8 {
        let x = sample(u, x1, x2);
        if (x - t).abs() < 1e-4 {
            break;
        }
        if x < t {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    sample(u, y1, y2).clamp(0.0, 1.0)
}

/// A tile selected on the 8.1 home screen. The app and its painted rectangle are kept, not a list index that could change
/// while the launch is in flight; the source and splash bitmaps are rendered once on the first animation frame.
struct ItemLaunch {
    app: (String, Vec<u16>),
    action: Act,
    rect: RECT,
    size: TileSize,
    began: u64,
    bitmap: isize,
    splash: isize,   // back-face app splash HBITMAP (tile accent + centered crisp icon)
    backdrop: isize, // pure Start background HBITMAP (no other tiles/header) for GDI fallback
    plain: isize,
    image: isize,
}

#[derive(Clone, Copy, Debug)]
struct LaunchGeometry {
    cx: f32,
    cy: f32,
    half_w: f32,
    half_h: f32,
    angle_rad: f32,
    show_back: bool,
}

/// Faithful Windows 8.1 two-half 3D Y-axis card flip (matching slow-motion capture + Metrology TurnFaces curves):
/// - `t in [0, 0.48)`: front tile rotates `0° -> 90°` around Y while moving/scaling toward screen center.
/// - `t in [0.48, 1.0]`: swaps edge-on to back splash face, rotating `-90° -> 0°` while expanding to 100% fullscreen.
fn launch_geometry(rect: RECT, screen_w: i32, screen_h: i32, t: f32) -> LaunchGeometry {
    const SPLIT: f32 = 0.48;
    const HALF_PI: f32 = std::f32::consts::FRAC_PI_2;
    let t = t.clamp(0.0, 1.0);
    let sw = screen_w.max(1) as f32;
    let sh = screen_h.max(1) as f32;
    let rw = (rect.right - rect.left).max(1) as f32;
    let rh = (rect.bottom - rect.top).max(1) as f32;
    let x0 = (rect.left + rect.right) as f32 * 0.5;
    let y0 = (rect.top + rect.bottom) as f32 * 0.5;
    let mid_h = (sh * 0.58).max(rh * 1.4).min(sh);
    let mid_w = (mid_h * (sw / sh)).max(rw * 1.4).min(sw);

    if t < SPLIT {
        let u = (t / SPLIT).clamp(0.0, 1.0);
        // Metrology TurnFaces outgoing curve (0.32, 0, 0.67, 0): accelerates cleanly into edge-on 90°.
        let angle_rad = cubic_bezier_y(u, 0.32, 0.0, 0.67, 0.0) * HALF_PI;
        let move_e = cubic_bezier_y(u, 0.1, 0.9, 0.2, 1.0);
        let cx = x0 + (sw * 0.5 - x0) * move_e * 0.72;
        let cy = y0 + (sh * 0.5 - y0) * move_e * 0.72;
        let w = rw + (mid_w - rw) * u;
        let h = rh + (mid_h - rh) * u;
        LaunchGeometry { cx, cy, half_w: w * 0.5, half_h: h * 0.5, angle_rad, show_back: false }
    } else {
        let v = ((t - SPLIT) / (1.0 - SPLIT)).clamp(0.0, 1.0);
        // Metrology TurnFaces incoming curve (0.33, 1, 0.68, 1): decelerates from -90° to flat 0°.
        let flip_e = cubic_bezier_y(v, 0.33, 1.0, 0.68, 1.0);
        let angle_rad = -(1.0 - flip_e) * HALF_PI;
        let exp_e = cubic_bezier_y(v, 0.1, 0.9, 0.2, 1.0);
        let cx0 = x0 + (sw * 0.5 - x0) * 0.72;
        let cy0 = y0 + (sh * 0.5 - y0) * 0.72;
        let cx = cx0 + (sw * 0.5 - cx0) * exp_e;
        let cy = cy0 + (sh * 0.5 - cy0) * exp_e;
        let w = mid_w + (sw - mid_w) * exp_e;
        let h = mid_h + (sh - mid_h) * exp_e;
        LaunchGeometry { cx, cy, half_w: w * 0.5, half_h: h * 0.5, angle_rad, show_back: true }
    }
}

fn clear_item_launch() {
    if let Some(mut launch) = LAUNCH.with_borrow_mut(|l| l.take()) {
        unsafe { free_launch_handles(&mut launch) };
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
    LAUNCH.with_borrow_mut(|l| {
        *l = Some(ItemLaunch {
            app: app.clone(),
            action,
            rect,
            size,
            began: unsafe { now_ms() },
            bitmap: 0,
            splash: 0,
            backdrop: 0,
            image: 0,
            plain: 0,
        })
    });
    true
}

/// Takes the app only when its animation is over. The caller then closes Start after using the unchanged launch path.
unsafe fn free_launch_handles(launch: &mut ItemLaunch) {
    unsafe {
        if launch.image > 0 {
            GdipDisposeImage(launch.image as *mut GpImage);
            launch.image = 0;
        }
        if launch.bitmap > 0 {
            DeleteObject(launch.bitmap as _);
            launch.bitmap = 0;
        }
        if launch.splash > 0 {
            DeleteObject(launch.splash as _);
            launch.splash = 0;
        }
        if launch.backdrop > 0 {
            DeleteObject(launch.backdrop as _);
            launch.backdrop = 0;
        }
        if launch.plain > 0 {
            DeleteObject(launch.plain as _);
            launch.plain = 0;
        }
    }
}

/// True once the first launch frame has captured and pre-veiled the Start backdrop bitmap: later frames blit only
/// that backdrop and draw the flying tile (no Start body repaint, no full-screen alpha blend, no GDI+ allocations).
pub(super) fn launch_backdrop_ready() -> bool {
    LAUNCH.with_borrow(|l| l.as_ref().is_some_and(|l| l.backdrop > 0))
}

pub(super) fn take_finished_item() -> Option<(String, Vec<u16>)> {
    let done = LAUNCH.with_borrow(|l| l.as_ref().is_some_and(|launch| unsafe { now_ms() }.saturating_sub(launch.began) >= LAUNCH_MS));
    if !done {
        return None;
    }
    let mut launch = LAUNCH.with_borrow_mut(|l| l.take())?;
    unsafe { free_launch_handles(&mut launch) };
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
    static DESKTOP_GEN: Cell<u32> = const { Cell::new(0) }; // bumped whenever DESKTOP_BG is replaced (handle reuse safe)
    static DESKTOP_WP_MODE: Cell<bool> = const { Cell::new(false) }; // last mode used to build DESKTOP_BG
    static DESKTOP_TILE_BG: Cell<(isize, i32, i32, isize, u32)> = const { Cell::new((0, 0, 0, 0, 0)) }; // pre-scaled (bmp, w, h, src_bmp, gen)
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
    static DLL8: RefCell<Option<super::start81dll::Catalog>> = const { RefCell::new(None) };
    static DLL8_ATTEMPT: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
    static DLL8_READY: Cell<bool> = const { Cell::new(false) };
    static PANE_PREVIEWS: RefCell<(u32, Vec<u16>, Vec<u16>)> = const { RefCell::new((0, Vec::new(), Vec::new())) };
    static DLL_ERROR: Cell<bool> = const { Cell::new(false) };
    // Full-screen imported pattern DIB: (w, h, pattern, background, accent, dll_gen, HBITMAP as isize). One cached
    // bitmap total (~7 MB at 1280x720) instead of dozens of decoded 4096 px source bitmaps; rebuilt only on changes.
    static PATTERN_BG: Cell<(i32, i32, u32, u32, u32, u32, isize)> = const { Cell::new((0, 0, 0, 0, 0, 0, 0)) };
    static PATTERN_BG_RETRY: Cell<u64> = const { Cell::new(0) };
    static DLL_GEN: Cell<u32> = const { Cell::new(1) };
    static COLOR_WORK: Cell<u32> = const { Cell::new(0) }; // embedded RGB editor: uncommitted color and its active slider
    static COLOR_DRAG: Cell<Option<u8>> = const { Cell::new(None) };
}

/// "Blur only" background chosen in Start's Personalize > Start screen (or Charm Settings > Personalize / WinRust Settings).
pub(crate) fn blur_only_bg() -> bool {
    PERSON.get().blur_only
}

/// True when 8.1 Start paints onto a see-through DWM per-pixel glass surface (`Canvas`): only when "Blur only" is on AND
/// the active system blur (`Part::Panels`) is a see-through kind (`Clear`, `Blur`, `Acrylic`, `Mica`, `Aero`).
/// When "Blur only" is on with WinRust's own blur (`Wallpaper`, `Frosted`, `Live`) or `Solid`, Start stays opaque and
/// `background()` paints `glass::paint_own` (cached) or solid `bgc` so 8.1 Start always follows the system blur.
pub(crate) fn backdrop_glass() -> bool {
    if !PERSON.get().blur_only {
        return false;
    }
    let _part = i18n::glass::scope(i18n::glass::Part::Panels);
    i18n::glass::per_pixel_now()
}

/// Frosted glass-look thumbnail for the "Blur only" tile in Charm Settings' Personalize swatch grid.
pub(crate) unsafe fn paint_blur_swatch(dc: HDC, area: RECT, _bg: u32, acc: u32) {
    fill(dc, area, 0x00F2_ECE4, 0); // COLORREF pale blue-grey
    let w = area.right - area.left;
    let h = area.bottom - area.top;
    fill_a(dc, RECT { left: area.left - w / 4, top: area.top - h / 4, right: area.left + w / 2, bottom: area.top + h }, acc, 70, w);
    fill_a(dc, RECT { left: area.left + w / 3, top: area.top + h / 3, right: area.right + w / 5, bottom: area.bottom + h / 4 }, 0x00FF_D0A8, 90, w);
    fill_a(dc, area, 0x00FF_F4F2, 70, 0);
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
    if SIZE_MENU_OPEN.get() {
        SIZE_MENU_OPEN.set(false);
        return true;
    }
    if LIVE_MENU_OPEN.get() {
        LIVE_MENU_OPEN.set(false);
        return true;
    }
    if SORT_MENU_OPEN.get() {
        SORT_MENU_OPEN.set(false);
        return true;
    }
    if appbar_open() {
        clear_selection();
        return true;
    }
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
    // Invalidate the KEY only; keep the last good pattern DIB alive. On a cache miss or a failed recompose the painter
    // blits/stretches this last good pattern instead of flashing a flat solid colour. The old bitmap has exactly one
    // owner (PATTERN_BG) and is freed on the next successful compose's atomic swap in paint_imported_background.
    DLL_GEN.set(DLL_GEN.get().wrapping_add(1));
    PATTERN_BG_RETRY.set(0);
    clear_art_thumbs();
}

static DESKTOP_CAP_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DESKTOP_DONE: std::sync::Mutex<Option<(isize, i32, i32)>> = std::sync::Mutex::new(None);

/// Swaps a background-captured desktop thumbnail into DESKTOP_BG on the UI thread (frees the old bitmap).
fn drain_desktop_bg() -> bool {
    if cfg!(test) { return false; }
    let next = DESKTOP_DONE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((bmp, w, h)) = next {
        if bmp == 0 { return false; }
        let old = DESKTOP_BG.replace((bmp, w, h));
        DESKTOP_GEN.set(DESKTOP_GEN.get().wrapping_add(1));
        if old.0 != 0 && old.0 != bmp {
            unsafe { DeleteObject(old.0 as _) };
        }
        return true;
    }
    false
}

/// Captures the live desktop synchronously right before `ShowWindow(Start)` covers the screen.
/// Uses fast `COLORONCOLOR` downscale into a 360px-tall bitmap (< 3 ms even on Tegra 4) so the
/// Desktop tile always reflects the current desktop instead of racing Start's own fullscreen window.
fn refresh_desktop_bg_sync() {
    if cfg!(test) { return; }
    if PREVIEW_SCREEN.load(Relaxed) != 0 { return; }
    drain_desktop_bg();
    let wp_only = crate::charms::settings::tiles_flags().desktop_wallpaper_only;
    DESKTOP_WP_MODE.set(wp_only);
    let (bmp, w, h) = unsafe { capture_desktop() };
    if bmp != 0 && w > 0 && h > 0 {
        let old = DESKTOP_BG.replace((bmp, w, h));
        DESKTOP_GEN.set(DESKTOP_GEN.get().wrapping_add(1));
        if old.0 != 0 && old.0 != bmp {
            unsafe { DeleteObject(old.0 as _) };
        }
    } else if wp_only {
        // Wallpaper-only mode with no picture wallpaper: clear any prior live preview so it shows the clean fallback tile.
        let old = DESKTOP_BG.replace((0, 0, 0));
        DESKTOP_GEN.set(DESKTOP_GEN.get().wrapping_add(1));
        if old.0 != 0 {
            unsafe { DeleteObject(old.0 as _) };
        }
    }
}

/// Refreshes the Desktop tile's tiny screen thumbnail OFF the UI thread: a full 1080p HALFTONE + CAPTUREBLT screen
/// capture used to block fly::toggle before CreateWindowExW on every open. Cached DESKTOP_BG shows immediately.
#[allow(dead_code)]
fn spawn_desktop_bg_capture() {
    if cfg!(test) { return; }
    if PREVIEW_SCREEN.load(Relaxed) != 0 { return; }
    drain_desktop_bg();
    if DESKTOP_CAP_BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) { return; }
    std::thread::spawn(move || {
        let next = unsafe { capture_desktop() };
        {
            let mut slot = DESKTOP_DONE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = slot.replace(next) {
                if old.0 != 0 && old.0 != next.0 {
                    unsafe { DeleteObject(old.0 as _) };
                }
            }
        }
        DESKTOP_CAP_BUSY.store(false, std::sync::atomic::Ordering::Release);
        super::invalidate_starts();
    });
}

/// Unloads the catalog module on Start close/open to keep RAM down, WITHOUT bumping DLL_GEN or dropping PATTERN_BG:
/// if pattern / background / accent are unchanged, the cached bitmap key still matches and frame 1 blits it directly.
fn unload_dll_keep_cache() {
    clear_art_thumbs();
    DLL.take();
    // Keep DLL_ATTEMPT: clearing it made sync_dll() treat the unchanged path as a path change on every open,
    // bumping DLL_GEN via clear_resource_bitmaps() and invalidating cached bitmap keys.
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
    // Only invalidate the cached background bitmap when the catalog path actually changed. Ordinary Start close/open
    // unloads the catalog in end() to save handles, but re-syncing the same path must NOT delete the cached background.
    if !DLL_ATTEMPT.with_borrow(|a| a.as_ref() == wanted.as_ref()) {
        clear_resource_bitmaps();
    }
    DLL.take();
    DLL_ATTEMPT.set(wanted.clone());
    if let Some(path) = wanted {
        DLL.set(unsafe { super::start81dll::Catalog::open(&path) });
        DLL_ERROR.set(DLL.with_borrow(|d| d.as_ref().is_none_or(|catalog| catalog.preview_ids(sc(100)).is_empty())));
    }
}

fn pattern_dll8_file() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join("WinRust").join("start81-pattern-dll8.txt"))
}

/// Secondary (Windows 8) DLL catalog, loaded lazily once per configured path like `sync_dll`. Never touches ProgramData
/// in unit tests so tests never load unrequested DLLs.
fn sync_dll8() {
    if cfg!(test) {
        DLL8_READY.set(true);
        return;
    }
    if DLL8_READY.replace(true) {
        return;
    }
    let wanted = pattern_dll8_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).map(std::path::PathBuf::from);
    let same_wanted = DLL8_ATTEMPT.with_borrow(|a| a.as_ref() == wanted.as_ref());
    DLL8.take();
    DLL8_ATTEMPT.set(wanted.clone());
    if let Some(path) = wanted {
        let cat = unsafe { super::start81dll::Catalog::open(&path) };
        if cat.is_some() && !same_wanted {
            clear_resource_bitmaps();
        }
        DLL8.set(cat);
    }
}

/// Pure partition of catalog preview IDs into (Windows 8.1 previews `20000..=22200`, Windows 8 previews `10000..=11999`),
/// deduplicated and sorted ascending. Other IDs are ignored.
pub(crate) fn partition_pattern_previews(lists: &[&[u16]]) -> (Vec<u16>, Vec<u16>) {
    let mut p81: Vec<u16> = Vec::new();
    let mut pw8: Vec<u16> = Vec::new();
    for id in lists.iter().flat_map(|l| l.iter().copied()) {
        if (20_000..=22_200).contains(&id) {
            if !p81.contains(&id) {
                p81.push(id);
            }
        } else if (10_000..=11_999).contains(&id) && !pw8.contains(&id) {
            pw8.push(id);
        }
    }
    p81.sort_unstable();
    pw8.sort_unstable();
    (p81, pw8)
}

/// Merged preview lists across BOTH imported DLLs (cached by pattern generation so paint never re-filters resources).
pub(crate) fn pane_preview_lists() -> (Vec<u16>, Vec<u16>) {
    sync_dll();
    sync_dll8();
    let dgen = DLL_GEN.get();
    let cached = PANE_PREVIEWS.with_borrow(|c| c.clone());
    if cached.0 == dgen {
        return (cached.1, cached.2);
    }
    let l1 = DLL.with_borrow(|d| d.as_ref().map_or_else(Vec::new, |c| c.preview_ids(sc(100))));
    let l2 = DLL8.with_borrow(|d| d.as_ref().map_or_else(Vec::new, |c| c.preview_ids(sc(100))));
    let (a, b) = partition_pattern_previews(&[&l1, &l2]);
    PANE_PREVIEWS.with_borrow_mut(|c| *c = (dgen, a.clone(), b.clone()));
    (a, b)
}

fn catalog_has_preview(c: &super::start81dll::Catalog, id: u16) -> bool {
    if id == 20_001 {
        return true;
    }
    c.plan(id).is_some_and(|p| !p.layers.is_empty()) || c.full_id(id, sc(100)).is_some()
}

/// Loads preview PNG bytes from whichever imported DLL owns `preview` (primary 8.1/general catalog or secondary Win 8).
fn preview_bytes(preview: u16) -> Option<Vec<u8>> {
    sync_dll();
    sync_dll8();
    if let Some(b) = DLL.with_borrow(|d| d.as_ref().and_then(|c| c.bytes_id(preview))) {
        return Some(b);
    }
    DLL8.with_borrow(|d| d.as_ref().and_then(|c| c.bytes_id(preview)))
}

fn dll_patterns() -> Vec<u16> {
    let (a, b) = pane_preview_lists();
    a.into_iter().chain(b).filter_map(imported_pattern).collect()
}

fn dll_pattern_available(pattern: u16) -> bool {
    let Some(id) = imported_id(pattern) else { return false };
    sync_dll();
    sync_dll8();
    if DLL.with_borrow(|dll| dll.as_ref().is_some_and(|c| catalog_has_preview(c, id))) {
        return true;
    }
    DLL8.with_borrow(|dll| dll.as_ref().is_some_and(|c| catalog_has_preview(c, id)))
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
    if let Picked::File(path) = winrust_common::pick::open_file(winrust_common::pick::choose_owner(crate::charms::settings::router_wnd(), super::FH.get() as isize) as _, title, &[("Windows resource DLL", "*.dll")]) {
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
                DLL_ATTEMPT.set(Some(path.clone()));
                DLL_READY.set(true);
                DLL_ERROR.set(false);
                clear_resource_bitmaps();
                update_personalization(|p| { p.pattern = imported_pattern(first).unwrap_or(0); p.desktop = false; });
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

fn clear_apps_bg() {
    let old = APPS_BG.replace((0, 0, 0, 0, 0));
    if old.4 > 0 {
        unsafe { DeleteObject(old.4 as _) };
    }
    APPS_KEY.set((u32::MAX, u32::MAX, false, false));
}

fn update_personalization(update: impl FnOnce(&mut i18n::style::Start81Personalization)) {
    let prev = PERSON.get();
    let mut p = prev;
    update(&mut p);
    PERSON.set(p);
    i18n::style::set_start81_personalization(p);
    clear_custom();
    clear_resource_bitmaps();
    clear_apps_bg();
    super::gpu::scene::clear_caches();
    BG_KEY.set(None);
    drop_see_composed();
    BUSY.set(true);
    if p.accent != prev.accent {
        crate::winaccent::apply_accent_partners(p.accent, true);
    } else if p.background != prev.background {
        crate::winaccent::sync_topbar_theme_colors(p.accent, p.background);
    }
    super::host::sync_win81_backdrop();
}

// ---- Phase 2 bridge for the Settings / Personalize charm pane (glass flyout over Start; Start stays open) ----

thread_local! {
    static WP_THUMB: Cell<(isize, i32, u64)> = const { Cell::new((0, 0, 0)) }; // HBITMAP, side px, stamp key
}

pub(crate) fn person_snapshot() -> i18n::style::Start81Personalization {
    PERSON.get()
}

pub(crate) fn pattern_for_preview(preview: u16) -> Option<u16> {
    imported_pattern(preview)
}

// ---- Bundled Start art styles (user-created artwork; IDs 34_300..=34_307, above DLL IDs and inside u16 menu space) ----

pub(crate) const ART_PATTERNS: [u16; 8] = [34_300, 34_301, 34_302, 34_303, 34_304, 34_305, 34_306, 34_307];

const ART_JPEGS: [&[u8]; 8] = [
    include_bytes!("../../assets/start81-art/violet-waves.jpg"),  // 0: Gemini_Generated_Image (2) -> DEFAULT Violet Waves
    include_bytes!("../../assets/start81-art/blossoms.jpg"),      // 1: (7)
    include_bytes!("../../assets/start81-art/safari.jpg"),        // 2: (6)
    include_bytes!("../../assets/start81-art/emerald-waves.jpg"), // 3: (5)
    include_bytes!("../../assets/start81-art/islands.jpg"),       // 4: (4)
    include_bytes!("../../assets/start81-art/robots.jpg"),        // 5: (3)
    include_bytes!("../../assets/start81-art/poppies.jpg"),       // 6: Gemini_Generated_Image.jpeg
    include_bytes!("../../assets/start81-art/paisley.jpg"),       // 7: (1)
];

const ART_LABELS: [&str; 8] = [
    "Violet Waves",
    "Blossoms",
    "Safari",
    "Emerald Waves",
    "Islands",
    "Robots",
    "Poppies",
    "Paisley",
];

/// Curated default (background COLORREF, accent COLORREF) per art style. Background and accent stay independently
/// changeable afterwards; Violet Waves uses the exact default violet theme pair.
fn art_default_colors_inner(idx: usize) -> (u32, u32) {
    match idx {
        0 => (i18n::style::Start81Personalization::DEFAULT_BG_VIOLET, i18n::style::Start81Personalization::DEFAULT_ACCENT_VIOLET),
        1 => (0x001A_0A22, 0x0094_54DC), // Blossoms: deep plum bg, rose accent
        2 => (0x0028_142C, 0x0020_A8E8), // Safari: plum-brown bg, amber accent
        3 => (0x001C_2608, 0x008A_C42E), // Emerald Waves: forest bg, emerald accent
        4 => (0x004E_4216, 0x004E_C1F2), // Islands: teal-slate bg, warm sun accent
        5 => (0x003C_220E, 0x00D9_B34F), // Robots: navy bg, steel-cyan accent
        6 => (0x0012_0A34, 0x0044_44E0), // Poppies: dark wine bg, crimson accent
        _ => (0x0032_2A06, 0x00B8_C626), // Paisley: deep teal bg, turquoise accent
    }
}

pub(crate) fn art_index(pattern: u16) -> Option<usize> {
    ART_PATTERNS.iter().position(|&p| p == pattern)
}

pub(crate) fn art_default_colors(pattern: u16) -> Option<(u32, u32)> {
    art_index(pattern).map(art_default_colors_inner)
}

fn art_label(pattern: u16) -> Option<&'static str> {
    art_index(pattern).map(|i| ART_LABELS[i])
}

fn art_bytes(idx: usize) -> &'static [u8] {
    ART_JPEGS[idx.min(ART_JPEGS.len() - 1)]
}

thread_local! {
    /// Small bounded cache of recolored thumbnail DIBs: `(pattern, background, accent, tw, th, dib)` (max 16).
    static ART_THUMBS: RefCell<Vec<(u32, u32, u32, i32, i32, isize)>> = const { RefCell::new(Vec::new()) };
}

fn clear_art_thumbs() {
    ART_THUMBS.with(|c| {
        for e in c.borrow_mut().drain(..) {
            if e.5 != 0 {
                unsafe { DeleteObject(e.5 as _) };
            }
        }
    });
}

pub(crate) fn default_colors_for_preview(preview: u16) -> Option<(u32, u32)> {
    super::start81dll::default_colors(preview)
}

pub(crate) fn pattern_gen() -> u32 {
    DLL_GEN.get()
}

/// Test-only helper: points Start's in-memory pattern catalog at an explicit DLL path without touching config files.
#[cfg(test)]
pub(crate) fn open_dll_for_preview_test(path: &str) -> bool {
    let cat = unsafe { super::start81dll::Catalog::open(std::path::Path::new(path)) };
    let ok = cat.is_some();
    DLL.set(cat);
    clear_resource_bitmaps();
    DLL_ERROR.set(false);
    DLL_READY.set(true); // so sync_dll() keeps this test catalog instead of reloading from disk
    ok
}

/// Re-reads `start81-personalization.txt` into memory if another WinRust piece changed it (style::msg broadcast).
pub(crate) fn reload_person_from_store() -> bool {
    let stored = i18n::style::start81_personalization();
    if stored == PERSON.get() {
        return false;
    }
    PERSON.set(stored);
    clear_custom();
    clear_resource_bitmaps();
    clear_apps_bg();
    super::gpu::scene::clear_caches();
    BG_KEY.set(None);
    drop_see_composed();
    super::invalidate_starts();
    true
}

/// Commits a Personalize change from the pane: updates Start at once, persists once, and syncs the open host surface.
pub(crate) fn commit_person_from_pane(next: i18n::style::Start81Personalization) {
    PERSON.set(next);
    i18n::style::set_start81_personalization(next);
    clear_custom();
    clear_resource_bitmaps();
    clear_apps_bg();
    super::gpu::scene::clear_caches();
    BG_KEY.set(None);
    drop_see_composed();
    BUSY.set(true);
    super::host::sync_win81_backdrop();
    super::invalidate_starts();
}

/// Live custom-color slider preview: in-memory only (no file write, no broadcast) so drags stay smooth.
pub(crate) fn preview_person_color_live(accent: bool, color: u32) {
    let mut p = PERSON.get();
    if accent {
        p.accent = color & 0x00FF_FFFF;
    } else {
        p.background = color & 0x00FF_FFFF;
    }
    PERSON.set(p);
    clear_resource_bitmaps();
    clear_apps_bg();
    super::gpu::scene::clear_caches();
    BG_KEY.set(None);
    drop_see_composed();
    super::invalidate_starts();
}

/// External Windows accent adopted by WinRust: updates Start Personalize accent + file, never Windows registry.
pub(crate) fn apply_external_accent(colorref: u32) {
    let colorref = colorref & 0x00FF_FFFF;
    if PERSON.get().accent == colorref {
        return;
    }
    let mut p = PERSON.get();
    p.accent = colorref;
    commit_person_from_pane(p);
}

unsafe fn wallpaper_thumb(dc: HDC, side: i32) -> isize {
    use std::hash::{Hash, Hasher};
    let (path, mtime) = winrust_common::wallpaper::stamp();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    if let Some(t) = mtime.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()) {
        t.as_nanos().hash(&mut h);
    }
    let key = h.finish();
    let cur = WP_THUMB.get();
    if cur.0 != 0 && cur.1 == side && cur.2 == key {
        return cur.0;
    }
    let mut new_bmp = 0isize;
    if let Some(p) = path {
        let mut img: *mut GpImage = null_mut();
        let wpath: Vec<u16> = p.to_string_lossy().encode_utf16().chain([0]).collect();
        if GdipLoadImageFromFile(wpath.as_ptr(), &mut img) == 0 && !img.is_null() && side > 0 {
            let (mut iw, mut ih) = (0u32, 0u32);
            GdipGetImageWidth(img, &mut iw);
            GdipGetImageHeight(img, &mut ih);
            if iw > 0 && ih > 0 {
                let hbmp = CreateCompatibleBitmap(dc, side, side);
                if !hbmp.is_null() {
                    let mdc = CreateCompatibleDC(dc);
                    let old = SelectObject(mdc, hbmp as _);
                    let mut g: *mut GpGraphics = null_mut();
                    if GdipCreateFromHDC(mdc, &mut g) == 0 && !g.is_null() {
                        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                        GdipSetCompositingQuality(g, CompositingQualityHighQuality);
                        let (sx, sy, sw, sh) = cover_crop(iw as i32, ih as i32, side, side);
                        GdipDrawImageRectRectI(g, img, 0, 0, side, side, sx, sy, sw, sh, UnitPixel, null_mut(), 0, null_mut());
                        GdipDeleteGraphics(g);
                    }
                    SelectObject(mdc, old);
                    DeleteDC(mdc);
                    new_bmp = hbmp as isize;
                }
            }
            GdipDisposeImage(img);
        }
    }
    if new_bmp == 0 {
        // Solid fallback thumbnail for machines with no picture wallpaper.
        let hbmp = CreateCompatibleBitmap(dc, side.max(1), side.max(1));
        if !hbmp.is_null() {
            let mdc = CreateCompatibleDC(dc);
            let old = SelectObject(mdc, hbmp as _);
            fill(mdc, RECT { left: 0, top: 0, right: side, bottom: side }, 0x002A_2A2A, 0);
            SelectObject(mdc, old);
            DeleteDC(mdc);
            new_bmp = hbmp as isize;
        }
    }
    if cur.0 != 0 {
        DeleteObject(cur.0 as _);
    }
    WP_THUMB.set((new_bmp, side, key));
    new_bmp
}


/// Paints the 20th tile (current desktop wallpaper thumbnail), or a dark tile if wallpaper has no picture.
pub(crate) unsafe fn paint_wallpaper_swatch(dc: HDC, area: RECT, fallback_bg: u32) {
    let side = (area.right - area.left).min(area.bottom - area.top).max(16);
    let hbmp = wallpaper_thumb(dc, side);
    if hbmp != 0 {
        let src = CreateCompatibleDC(dc);
        let old = SelectObject(src, hbmp as _);
        StretchBlt(dc, area.left, area.top, area.right - area.left, area.bottom - area.top, src, 0, 0, side, side, SRCCOPY);
        SelectObject(src, old);
        DeleteDC(src);
        return;
    }
    fill(dc, area, fallback_bg, 0);
}

pub(crate) fn pick_custom_image_for_pane() {
    choose_custom_pattern();
}

/// Imports a pattern DLL from the Personalize pane without discarding built-in default styles or forcing a pattern
/// change: 8.1-capable DLLs update the primary DLL slot; a Windows 8-only DLL goes into the secondary slot when a primary
/// 8.1 catalog already exists (otherwise into the primary slot). Returns the tab to show (`1` = 8.1, `2` = Win 8) on
/// success, `None` on cancel or an invalid DLL.
pub(crate) fn pick_dll_for_pane_tab() -> Option<u8> {
    use winrust_common::pick::Picked;
    let title = t!("Импорт орнаментов из DLL", "Import patterns from a DLL", ja: "DLL からパターンを読み込む", pt: "Importar padrões de uma DLL", zh: "从 DLL 导入图案");
    let Picked::File(path) = winrust_common::pick::open_file(winrust_common::pick::choose_owner(crate::charms::settings::router_wnd(), super::FH.get() as isize) as _, title, &[("Windows resource DLL", "*.dll")]) else {
        return None;
    };
    let Some(catalog) = (unsafe { super::start81dll::Catalog::open(&path) }) else {
        DLL_ERROR.set(true);
        return None;
    };
    let previews = catalog.preview_ids(sc(100));
    let (p81, pw8) = partition_pattern_previews(&[&previews]);
    if p81.is_empty() && pw8.is_empty() {
        DLL_ERROR.set(true);
        return None;
    }
    let to_secondary = p81.is_empty() && !pw8.is_empty() && ({
        sync_dll();
        let primary_has_81 = DLL.with_borrow(|d| d.as_ref().is_some_and(|c| partition_pattern_previews(&[&c.preview_ids(sc(100))]).0.len() > 0));
        primary_has_81 || pattern_dll_file().is_some_and(|f| f.is_file())
    });
    let file = if to_secondary { pattern_dll8_file() } else { pattern_dll_file() };
    let Some(f) = file else { return None };
    if let Some(parent) = f.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(f, path.to_string_lossy().as_bytes()).is_err() {
        return None;
    }
    if to_secondary {
        DLL8.set(Some(catalog));
        DLL8_ATTEMPT.set(Some(path.clone()));
        DLL8_READY.set(true);
    } else {
        DLL.set(Some(catalog));
        DLL_ATTEMPT.set(Some(path.clone()));
        DLL_READY.set(true);
        // If the secondary slot also points at this same file, drop it so previews never duplicate.
        if pattern_dll8_file().and_then(|g| std::fs::read_to_string(g).ok()).is_some_and(|t| t.trim() == path.to_string_lossy()) {
            if let Some(g) = pattern_dll8_file() {
                let _ = std::fs::remove_file(g);
            }
            DLL8.set(None);
            DLL8_READY.set(false);
        }
    }
    DLL_ERROR.set(false);
    clear_resource_bitmaps();
    Some(if p81.is_empty() { 2 } else { 1 })
}

/// Paints a Personalize swatch onto a clean base fill: built-in procedural patterns use the current `(background, accent)`,
/// imported previews draw their catalog preview motif (and fall back to their measured default bg when no PNG exists).
pub(crate) unsafe fn paint_swatch_pair(dc: HDC, area: RECT, pattern: u16, background: u32, accent: u32) {
    fill(dc, area, background, 0);
    if pattern == 0 {
        // Plain background swatch: subtle diagonal hairline marks "no ornament".
        let pen = CreatePen(PS_SOLID, sc(1).max(1), mix(background, accent, 0.55));
        let old = SelectObject(dc, pen as _);
        MoveToEx(dc, area.left + (area.right - area.left) / 3, area.top + (area.bottom - area.top) * 2 / 3, null_mut());
        LineTo(dc, area.left + (area.right - area.left) * 2 / 3, area.top + (area.bottom - area.top) / 3);
        SelectObject(dc, old);
        DeleteObject(pen as _);
        return;
    }
    paint_ornament(dc, area, pattern, background, accent);
}

pub(crate) fn dll_import_error() -> bool {
    dll_import_failed()
}

fn choose_custom_pattern() {
    use winrust_common::pick::Picked;
    let title = t!("Выбрать свой орнамент", "Choose a custom pattern", ja: "カスタム パターンを選択", pt: "Escolher padrão personalizado", zh: "选择自定义图案");
    let images = t!("Изображения", "Images", ja: "画像", pt: "Imagens", zh: "图像");
    if let Picked::File(path) = winrust_common::pick::open_file(winrust_common::pick::choose_owner(crate::charms::settings::router_wnd(), super::FH.get() as isize) as _, title, &[(images, "*.png;*.jpg;*.jpeg;*.bmp")]) {
        if let Some(f) = custom_pattern_file() {
            if let Some(parent) = f.parent() { let _ = std::fs::create_dir_all(parent); }
            if std::fs::write(f, path.to_string_lossy().as_bytes()).is_ok() {
                update_personalization(|p| { p.pattern = 8; p.desktop = false; });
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
    t8!("Начальный экран", "Start", ja: "スタート", pt: "Início", zh: "开始")
}
fn t_apps() -> &'static str {
    t8!("Приложения", "Apps", ja: "アプリ", pt: "Aplicativos", zh: "应用")
}
fn t_search() -> &'static str {
    t8!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索")
}
fn t_pinned() -> &'static str {
    t8!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定")
}
fn t_most_used() -> &'static str {
    t8!("Часто используемые", "Most used", ja: "よく使うアプリ", pt: "Mais usados", zh: "最常用")
}
fn t_by_name() -> &'static str {
    t8!("по имени", "by name", ja: "名前順", pt: "por nome", zh: "按名称")
}
fn t_by_used() -> &'static str {
    t8!("по частоте использования", "by most used", ja: "使用頻度順", pt: "por mais usados", zh: "按最常用")
}
fn t_none() -> &'static str {
    t8!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果")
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

/// Pure Desktop-pin action for desired `hidden` vs actual `is_hidden`. Kit 83 bug: compared `hidden` against
/// `!desktop_hidden()` (currently visible), so `PinStart` on a hidden Desktop returned early and never pinned it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DesktopPinAct { Hide, Show }

fn desktop_pin_action(hidden: bool, is_hidden: bool) -> Option<DesktopPinAct> {
    if hidden == is_hidden {
        return None;
    }
    Some(if hidden { DesktopPinAct::Hide } else { DesktopPinAct::Show })
}

fn desktop_hide(hidden: bool) {
    match desktop_pin_action(hidden, desktop_hidden()) {
        None => {}
        Some(DesktopPinAct::Hide) => {
            if super::start_pinned(super::start::DESKTOP_PIN_PATH) {
                super::start_toggle(super::start::DESKTOP_PIN_PATH); // remove if present
            }
        }
        Some(DesktopPinAct::Show) => {
            super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
        }
    }
}

#[cfg(test)]
mod kit84_desktop_pin_tests {
    use super::{desktop_pin_action, DesktopPinAct};

    #[test]
    fn desktop_pin_action_pins_when_hidden_and_unpins_when_visible_only() {
        // The broken Kit 83 guard failed both of these transitions.
        assert_eq!(desktop_pin_action(false, true), Some(DesktopPinAct::Show), "Pin to Start on hidden Desktop must pin it");
        assert_eq!(desktop_pin_action(true, false), Some(DesktopPinAct::Hide), "Unpin from Start on visible Desktop must unpin it");
        assert_eq!(desktop_pin_action(false, false), None);
        assert_eq!(desktop_pin_action(true, true), None);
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

/// Resize or unpin the desktop tile. Superseded by the bottom selection app bar on 8.1 (kept for reference / callers).
#[allow(dead_code)]
pub(super) unsafe fn desktop_menu(hw: HWND, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, At, Pick}; use crate::xstart::ctx_popup as popup;
    clear_press();
    clear_lift();
    let mut m = Menu::new();
    let mut sub = Menu::new();
    let now = tile_size_or("desktop", TileSize::Wide);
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
    SetTimer(hw, 3, super::host::anim_interval_ms(hw), None);
    match picked {
        Pick::Item(4) => desktop_hide(true),
        Pick::Item(id) if (10..=13).contains(&id) => super::start::resize_tile("desktop", TILE_SIZES[(id - 10) as usize]),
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

unsafe fn capture_desktop_wallpaper() -> (isize, i32, i32) {
    let Some(path) = winrust_common::wallpaper::bmp(false) else {
        return (0, 0, 0);
    };
    let hbmp = winrust_common::wallpaper::bitmap(&path);
    if hbmp == 0 {
        return (0, 0, 0);
    }
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(hbmp as _, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast()) == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        DeleteObject(hbmp as _);
        return (0, 0, 0);
    }
    (hbmp, bm.bmWidth, bm.bmHeight)
}

unsafe fn capture_desktop() -> (isize, i32, i32) {
    if PREVIEW_SCREEN.load(Relaxed) != 0 {
        return preview_desktop();
    }
    if crate::charms::settings::tiles_flags().desktop_wallpaper_only {
        return capture_desktop_wallpaper();
    }
    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    if w <= 0 || h <= 0 {
        return (0, 0, 0);
    }
    // Keep the monitor's own aspect ratio at 360px height with fast COLORONCOLOR so capturing before ShowWindow
    // takes < 3 ms even on Tegra 4 while staying sharp for Medium/Wide/Large tiles.
    let th = 360;
    let tw = ((w as i64 * th as i64 + h as i64 / 2) / h as i64).clamp(1, 7680) as i32;
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let bmp = CreateCompatibleBitmap(scr, tw, th);
    let old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, COLORONCOLOR as i32);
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
    let wp_only = crate::charms::settings::tiles_flags().desktop_wallpaper_only;
    if DESKTOP_WP_MODE.get() != wp_only {
        refresh_desktop_bg_sync();
    }
    fill_a(dc, rc, accent(), 220, tile_rad());
    let (bmp, sw, sh) = DESKTOP_BG.get();
    if bmp != 0 && sw > 0 && sh > 0 {
        let (dw, dh) = ((rc.right - rc.left - 2).max(1), (rc.bottom - rc.top - 2).max(1));
        // HALFTONE from 960x540 on every paint (even when only a sliver of the tile is in the exposed scroll strip)
        // costs tens of ms per frame on Tegra 4. Scale once into a tile-sized cache and blit it 1:1 from then on.
        let mut c = DESKTOP_TILE_BG.get();
        if c.0 == 0 || c.3 != bmp || c.1 != dw || c.2 != dh || c.4 != DESKTOP_GEN.get() {
            let nb = CreateCompatibleBitmap(dc, dw, dh);
            let src = CreateCompatibleDC(dc);
            let dst = if !nb.is_null() { CreateCompatibleDC(dc) } else { null_mut() };
            if !src.is_null() && !dst.is_null() {
                let old_s = SelectObject(src, bmp as _);
                let old_d = SelectObject(dst, nb);
                SetStretchBltMode(dst, HALFTONE);
                SetBrushOrgEx(dst, 0, 0, null_mut());
                let (sx, sy, cw, ch) = cover_crop(sw, sh, dw, dh);
                StretchBlt(dst, 0, 0, dw, dh, src, sx, sy, cw, ch, SRCCOPY);
                SelectObject(src, old_s);
                SelectObject(dst, old_d);
                if c.0 != 0 { DeleteObject(c.0 as _); }
                c = (nb as isize, dw, dh, bmp, DESKTOP_GEN.get());
                DESKTOP_TILE_BG.set(c);
            } else if !nb.is_null() {
                DeleteObject(nb as _);
            }
            if !src.is_null() { DeleteDC(src); }
            if !dst.is_null() { DeleteDC(dst); }
        }
        let rad = tile_rad();
        let saved_clip = if rad > 0 {
            let s = SaveDC(dc);
            let rg = CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, rad, rad);
            if !rg.is_null() {
                ExtSelectClipRgn(dc, rg, RGN_AND);
                DeleteObject(rg as _);
            }
            s
        } else {
            0
        };
        if c.0 != 0 {
            let src = CreateCompatibleDC(dc);
            if !src.is_null() {
                let old = SelectObject(src, c.0 as _);
                BitBlt(dc, rc.left + 1, rc.top + 1, dw, dh, src, 0, 0, SRCCOPY);
                SelectObject(src, old);
                DeleteDC(src);
            }
        } else {
            // out-of-memory fallback: direct HALFTONE stretch
            let src = CreateCompatibleDC(dc);
            let old = SelectObject(src, bmp as _);
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, null_mut());
            let (sx, sy, cw, ch) = cover_crop(sw, sh, dw, dh);
            StretchBlt(dc, rc.left + 1, rc.top + 1, dw, dh, src, sx, sy, cw, ch, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
        }
        if saved_clip != 0 {
            RestoreDC(dc, saved_clip);
        }
    } else {
        SelectObject(dc, f.glyph);
        text(dc, "\u{E7F4}", rc, WHITE, DT_CENTER);
    }
    if crate::opt(crate::Opt::TileNames) != 0 {
        SelectObject(dc, f.small);
        let label = RECT { left: rc.left + sc(8), top: rc.bottom - sc(26), right: rc.right - sc(6), bottom: rc.bottom - sc(4) };
        let label_t = t8!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面");
        let sr = RECT { left: label.left + sc(1), top: label.top + sc(1), right: label.right + sc(1), bottom: label.bottom + sc(1) };
        text(dc, label_t, sr, 0x0014_1414, DT_LEFT);
        text(dc, label_t, label, WHITE, DT_LEFT);
    }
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
/// Hit rect for an Apps row drawn in `rc` (`rc_of` draws width `colw - sc(12)` at pitch `colw`, row height `rowh - sc(2)`
/// at pitch `rowh`). Pads right by sc(12) and bottom by sc(2) so adjacent columns/rows tile with zero dead gap and zero
/// overlap (next row/column pushed later starts exactly at this rect's right/bottom edge).
fn apps_row_hit_rect(rc: RECT) -> RECT {
    RECT { left: rc.left, top: rc.top, right: rc.right + sc(12), bottom: rc.bottom + sc(2) }
}

fn push_clipped(v: &mut Vec<(RECT, Act)>, rc: RECT, area: RECT, a: Act) {
    let c = RECT { left: rc.left.max(area.left), top: rc.top.max(area.top), right: rc.right.min(area.right), bottom: rc.bottom.min(area.bottom) };
    if c.right > c.left && c.bottom > c.top {
        v.push((c, a));
    }
}

/// The reference 8.1 transition: Start's surroundings fade into its background while the selected tile remains, grows
/// towards the middle and turns around its vertical axis. Reduced motion never enters this path (start::request_item).
/// Blits `plain` then alpha-blends the pre-veiled `veiled` bitmap over it with `alpha` (0..=255) onto `dc` using native
/// `AlphaBlend` (clipped by `dc`'s clip). Returns false on API failure so the caller can fall back cleanly.
unsafe fn blit_launch_veil(dc: HDC, plain: isize, veiled: isize, alpha: u8, w: i32, h: i32) -> bool {
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::{AC_SRC_OVER, AlphaBlend, BLENDFUNCTION};
        let sp = CreateCompatibleDC(dc);
        let sv = CreateCompatibleDC(dc);
        if sp.is_null() || sv.is_null() {
            if !sp.is_null() { DeleteDC(sp); }
            if !sv.is_null() { DeleteDC(sv); }
            return false;
        }
        let op = SelectObject(sp, plain as _);
        let ov = SelectObject(sv, veiled as _);
        let ok1 = BitBlt(dc, 0, 0, w, h, sp, 0, 0, SRCCOPY) != 0;
        let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: 0 };
        let ok2 = AlphaBlend(dc, 0, 0, w, h, sv, 0, 0, w, h, bf) != 0;
        SelectObject(sp, op);
        SelectObject(sv, ov);
        DeleteDC(sp);
        DeleteDC(sv);
        ok1 && ok2
    }
}

/// Resolves the app's own tile brand color (`VisualElements.BackgroundColor`) for the 8.1 launch splash,
/// falling back to the Start accent color for desktop apps or apps without a manifest color.
fn launch_splash_color(app: &(String, Vec<u16>)) -> u32 {
    let path = Data::path_of(app);
    if let Some(aumid) = super::uwptile::appsfolder_aumid(&path) {
        if let Some(c) = super::uwptile::brand_bg(&aumid) {
            return c;
        }
    }
    accent()
}

/// Paints the back-face app splash card (per-app brand color or tile accent + centered crisp app icon, never mirrored).
unsafe fn paint_launch_splash(dc: HDC, app: &(String, Vec<u16>), w: i32, h: i32) {
    let rc = RECT { left: 0, top: 0, right: w, bottom: h };
    fill(dc, rc, launch_splash_color(app), 0);
    let ipx = (w.min(h) / 4).clamp(sc(48), sc(128));
    let ic = super::start::icon(&app.1, ipx);
    if !ic.is_null() {
        let ix = (w - ipx) / 2;
        let iy = (h - ipx) / 2;
        DrawIconEx(dc, ix, iy, ic, ipx, ipx, 0, null_mut(), DI_NORMAL);
    }
}

/// GPU 60 FPS path for the Windows 8.1 3D Y-axis card flip launch animation.
unsafe fn try_gpu_launch_flip(cx: &Ctx, f: &Fonts) -> bool {
    use super::gpu::scene::{render_launch_flip, LaunchFlipScene};
    use super::gpu::tiles::hash_words;

    let (w, h) = (cx.w, cx.h);
    if w <= 0 || h <= 0 {
        return false;
    }
    let Some((app, action, rect, size, began)) = LAUNCH.with_borrow(|slot| {
        slot.as_ref().map(|l| (l.app.clone(), l.action, l.rect, l.size, l.began))
    }) else {
        return false;
    };
    BUSY.set(true);
    let elapsed = now_ms().saturating_sub(began);
    let t = (elapsed as f32 / LAUNCH_MS as f32).clamp(0.0, 1.0);
    let g = launch_geometry(rect, w, h, t);
    let tw = (rect.right - rect.left).max(1);
    let th = (rect.bottom - rect.top).max(1);
    let (back_w, back_h) = if w >= h {
        let bw = (w / 2).clamp(320, 640);
        let bh = ((bw as i64 * h as i64) / w.max(1) as i64).max(180) as i32;
        (bw, bh)
    } else {
        let bh = (h / 2).clamp(320, 640);
        let bw = ((bh as i64 * w as i64) / h.max(1) as i64).max(180) as i32;
        (bw, bh)
    };

    let bgc = bg_color();
    let p_now = PERSON.get();
    if !p_now.desktop && !p_now.blur_only && !see_through() && imported_id(p_now.pattern).is_some() && PATTERN_BG.get().6 == 0 {
        sync_dll();
        sync_dll8();
    }
    let live = if p_now.blur_only { i18n::glass::live_gen() as u64 } else { 0 };
    let bg_key = hash_words(&[
        30, w as u64, h as u64, bgc as u64, accent() as u64,
        p_now.pattern as u64, p_now.background as u64,
        p_now.desktop as u64, p_now.blur_only as u64, see_through() as u64,
        cached_background_key(), live, pattern_gen() as u64, PATTERN_BG.get().6 as u64,
    ]);
    let alpha_glass = super::host::alpha_gpu_steady();
    let live_state = super::livetile::gpu_tile_state(&app, size);
    let logo_ok = super::livetile::lookup(&app).uwp_aumid().is_some_and(|a| super::uwptile::logo_ready(a, tw, th));
    let app_h = gpu_hash_u16(&app.1);
    let tile_icon_color = crate::opt(crate::Opt::StartTileIconColor) != 0;
    let front_key = hash_words(&[
        91, app_h, size as u64, tw as u64, th as u64, accent() as u64, bgc as u64,
        tile_glass() as u64, tile_rad() as u64, alpha_glass as u64, live_state, logo_ok as u64,
        tile_icon_color as u64,
    ]);
    let back_key = hash_words(&[92, app_h, back_w as u64, back_h as u64, launch_splash_color(&app) as u64]);

    let scene = LaunchFlipScene {
        screen_w: w,
        screen_h: h,
        bg_key,
        front_key,
        front_w: tw,
        front_h: th,
        back_key,
        back_w,
        back_h,
        cx: g.cx,
        cy: g.cy,
        card_w: g.half_w * 2.0,
        card_h: g.half_h * 2.0,
        angle_rad: g.angle_rad,
        show_back: g.show_back,
    };

    let res = super::host::with_gpu(|p| {
        render_launch_flip(
            p,
            &scene,
            |sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                background(
                    sdc,
                    &Ctx { w: sw, h: sh, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() },
                    bgc,
                );
            },
            |sdc, fw, fh| {
                let _g = super::host::host_begin_paint_g(sdc);
                let local_rect = RECT { left: 0, top: 0, right: fw, bottom: fh };
                fill(sdc, local_rect, bgc, 0);
                let local = Ctx { w: fw, h: fh, view: View::Home, focus: usize::MAX, power: false, user: false, over: None, confirm: -1, note: String::new() };
                let prev_pp = super::start::per_pixel_tiles();
                super::start::set_per_pixel_tiles(false);
                tile(sdc, &local, f, action, None, local_rect, &app, size);
                super::start::set_per_pixel_tiles(prev_pp);
                let _ = take_glass_tiles();
            },
            |sdc, bw, bh| {
                let _g = super::host::host_begin_paint_g(sdc);
                paint_launch_splash(sdc, &app, bw, bh);
            },
        )
    });
    match res {
        Some(Ok(())) => {
            super::host::mark_gpu_frame_presented();
            true
        }
        Some(Err(e)) => {
            super::start::open_trace(&format!("gpu-launch-error {e} fallback=gdi"));
            super::host::drop_gpu_presenter();
            false
        }
        None => false,
    }
}

unsafe fn paint_item_launch(dc: HDC, cx: &Ctx, f: &Fonts) {
    LAUNCH.with_borrow_mut(|slot| {
        let Some(launch) = slot.as_mut() else { return };
        let elapsed = now_ms().saturating_sub(launch.began);
        let t = (elapsed as f32 / LAUNCH_MS as f32).clamp(0.0, 1.0);
        // Keep BUSY armed until take_finished_item() consumes LAUNCH so the animation can never stall on screen.
        BUSY.set(true);
        let (tw, th) = ((launch.rect.right - launch.rect.left).max(1), (launch.rect.bottom - launch.rect.top).max(1));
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
                let prev_pp = super::start::per_pixel_tiles();
                super::start::set_per_pixel_tiles(false);
                tile(mem, &local, f, launch.action, None, local_rect, &launch.app, launch.size);
                super::start::set_per_pixel_tiles(prev_pp);
                let _ = take_glass_tiles();
                SelectObject(mem, old);
                DeleteDC(mem);
                launch.bitmap = bmp as isize;
            }
        }
        let (back_w, back_h) = if cx.w >= cx.h {
            let bw = (cx.w / 2).clamp(320, 640);
            let bh = ((bw as i64 * cx.h as i64) / cx.w.max(1) as i64).max(180) as i32;
            (bw, bh)
        } else {
            let bh = (cx.h / 2).clamp(320, 640);
            let bw = ((bh as i64 * cx.w as i64) / cx.h.max(1) as i64).max(180) as i32;
            (bw, bh)
        };
        if launch.splash == 0 {
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, back_w, back_h);
            if mem.is_null() || bmp.is_null() {
                if !mem.is_null() { DeleteDC(mem); }
                if !bmp.is_null() { DeleteObject(bmp as _); }
                launch.splash = -1;
            } else {
                let old = SelectObject(mem, bmp);
                paint_launch_splash(mem, &launch.app, back_w, back_h);
                SelectObject(mem, old);
                DeleteDC(mem);
                launch.splash = bmp as isize;
            }
        }
        if launch.backdrop == 0 {
            // Pure Start background (no other tiles/header/scrollbar) matching real Windows 8.1 launch.
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, cx.w, cx.h);
            if mem.is_null() || bmp.is_null() {
                if !mem.is_null() { DeleteDC(mem); }
                if !bmp.is_null() { DeleteObject(bmp as _); }
                launch.backdrop = -1;
            } else {
                let old = SelectObject(mem, bmp);
                background(mem, cx, bg_color());
                GdiFlush();
                SelectObject(mem, old);
                DeleteDC(mem);
                launch.backdrop = bmp as isize;
            }
        }
        if launch.backdrop > 0 {
            let src = CreateCompatibleDC(dc);
            if !src.is_null() {
                let old = SelectObject(src, launch.backdrop as _);
                BitBlt(dc, 0, 0, cx.w, cx.h, src, 0, 0, SRCCOPY);
                SelectObject(src, old);
                DeleteDC(src);
            }
        } else {
            background(dc, cx, bg_color());
        }
        let g = launch_geometry(launch.rect, cx.w, cx.h, t);
        let (card_bmp, src_w, src_h) = if g.show_back && launch.splash > 0 {
            (launch.splash, back_w, back_h)
        } else if launch.bitmap > 0 {
            (launch.bitmap, tw, th)
        } else {
            return;
        };
        let cos_a = g.angle_rad.cos();
        if cos_a <= 0.008 {
            return;
        }
        let src = CreateCompatibleDC(dc);
        if src.is_null() {
            return;
        }
        let old = SelectObject(src, card_bmp as _);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        if g.angle_rad.abs() < 0.004 {
            let dw = (g.half_w * 2.0).round().max(1.0) as i32;
            let dh = (g.half_h * 2.0).round().max(1.0) as i32;
            let dx = (g.cx - g.half_w).round() as i32;
            let dy = (g.cy - g.half_h).round() as i32;
            StretchBlt(dc, dx, dy, dw, dh, src, 0, 0, src_w, src_h, SRCCOPY);
        } else {
            const SLICES: usize = 24;
            let z_eye = (cx.w.max(cx.h) as f32 * 1.45).max(800.0);
            let sin_a = g.angle_rad.sin();
            let card_w = g.half_w * 2.0;
            for i in 0..SLICES {
                let u0 = i as f32 / SLICES as f32;
                let u1 = (i + 1) as f32 / SLICES as f32;
                let um = (u0 + u1) * 0.5;
                let lx0 = (u0 - 0.5) * card_w;
                let lx1 = (u1 - 0.5) * card_w;
                let lxm = (um - 0.5) * card_w;
                let p0 = z_eye / (z_eye + lx0 * sin_a).max(z_eye * 0.25);
                let p1 = z_eye / (z_eye + lx1 * sin_a).max(z_eye * 0.25);
                let pm = z_eye / (z_eye + lxm * sin_a).max(z_eye * 0.25);
                let sx0 = g.cx + lx0 * cos_a * p0;
                let sx1 = g.cx + lx1 * cos_a * p1;
                let (left, right) = if sx0 <= sx1 { (sx0, sx1) } else { (sx1, sx0) };
                let dx = left.floor() as i32;
                let dw = (right.ceil() as i32 - dx + 1).max(1);
                let dy = (g.cy - g.half_h * pm).round() as i32;
                let dh = (g.half_h * 2.0 * pm).round().max(1.0) as i32;
                let su0 = (u0 * src_w as f32).floor() as i32;
                let su1 = ((u1 * src_w as f32).ceil() as i32).max(su0 + 1).min(src_w);
                StretchBlt(dc, dx, dy, dw, dh, src, su0, 0, (su1 - su0).max(1), src_h, SRCCOPY);
            }
        }
        SelectObject(src, old);
        DeleteDC(src);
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
/// Decode and recolor a custom pattern once. White becomes the accent, black the background, gray a proportional blend;
/// alpha is composited over the background. Large sources shrink to at most 512 px on their long axis.
unsafe fn decode_custom(path: &std::path::Path, background: u32, accent: u32) -> Option<(isize, i32, i32)> {
    let mut img: *mut GpImage = null_mut();
    if GdipLoadImageFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut img) != 0 || img.is_null() {
        return None;
    }
    let guard = StreamImage { img, stream: null_mut() };
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(guard.img, &mut iw);
    GdipGetImageHeight(guard.img, &mut ih);
    if iw < 8 || ih < 8 {
        return None;
    }
    let long = iw.max(ih);
    let max_long = 384u32;
    let (w, h) = if long > max_long {
        (((iw as u64 * max_long as u64) / long as u64).max(1) as i32, ((ih as u64 * max_long as u64) / long as u64).max(1) as i32)
    } else {
        (iw as i32, ih as i32)
    };
    let (dib, bits) = draw_image_cover_dib(guard.img, w, h)?;
    art_recolor_pixels(std::slice::from_raw_parts_mut(bits, (w * h) as usize), background, accent);
    Some((dib, w, h))
}

unsafe fn release_com(object: *mut c_void) {
    if !object.is_null() {
        let vtable = *(object as *mut *mut *mut c_void);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable.add(2));
        release(object);
    }
}

/// GDI+ image backed by an IStream over a global allocation. The stream is kept alive for the image's lifetime and
/// released after the image is disposed (`CreateStreamOnHGlobal` with `fDeleteOnRelease = 1` frees the HGLOBAL).
struct StreamImage {
    img: *mut GpImage,
    stream: *mut c_void,
}

impl Drop for StreamImage {
    fn drop(&mut self) {
        unsafe {
            if !self.img.is_null() {
                GdipDisposeImage(self.img);
            }
            if !self.stream.is_null() {
                release_com(self.stream);
            }
        }
    }
}

/// GDI+ accepts an IStream for a resource PNG; CreateStreamOnHGlobal keeps this independent of a temporary file.
unsafe fn load_stream_image(bytes: &[u8]) -> Option<StreamImage> {
    use windows_sys::Win32::System::{
        Com::StructuredStorage::CreateStreamOnHGlobal,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    let png_magic = bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let jpg_magic = bytes.len() >= 24 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
    if !png_magic && !jpg_magic {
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
    if GdipLoadImageFromStream(stream, &mut img) != 0 || img.is_null() {
        release_com(stream);
        return None;
    }
    Some(StreamImage { img, stream })
}

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

#[inline]
fn luma_i(r: u32, g: u32, b: u32) -> u32 {
    (r * 299 + g * 587 + b * 114) / 1000
}

#[inline]
fn lerp_u8(a: u32, b: u32, t: f32) -> u32 {
    ((a as f32 + (b as f32 - a as f32) * t).round()).clamp(0.0, 255.0) as u32
}

/// Pure per-pixel color mapping for imported layers (straight RGB in, straight RGB out). Unit-tested without GDI.
/// - `AccentCb(cb)`: the PNG's authored RGB is shading around ACCF palette color `cb`; move that shading to `accent`
///   while keeping highlights and shadows instead of flattening the art into a two-color silhouette.
/// - `BgMono`: monochrome alpha mask (octopus body/eyes) tinted to two close tones of the background family.
fn remap_straight_rgb(r: u32, g: u32, b: u32, tint: super::start81dll::LayerTint, background: u32, accent: u32) -> (u32, u32, u32) {
    use super::start81dll::LayerTint;
    match tint {
        LayerTint::Keep => (r, g, b),
        LayerTint::AccentCb(cb) => {
            let (cbr, cbg, cbb) = (cb & 255, (cb >> 8) & 255, (cb >> 16) & 255);
            let cb_l = luma_i(cbr, cbg, cbb).max(1) as f32;
            let t = luma_i(r, g, b) as f32 / cb_l;
            let (ar, ag, ab) = (accent & 255, (accent >> 8) & 255, (accent >> 16) & 255);
            if t <= 1.0 {
                ((ar as f32 * t).round() as u32, (ag as f32 * t).round() as u32, (ab as f32 * t).round() as u32)
            } else {
                let u = ((t - 1.0) / 1.5).clamp(0.0, 1.0);
                (lerp_u8(ar, 255, u), lerp_u8(ag, 255, u), lerp_u8(ab, 255, u))
            }
        }
        LayerTint::BgMono => {
            // Blend from the background family into the accent's hue family so masks stay vivid monochrome teal
            // (and follow the accent color) instead of desaturated grey-teal.
            let (br, bg_, bb) = (background & 255, (background >> 8) & 255, (background >> 16) & 255);
            let (ar, ag, ab) = (accent & 255, (accent >> 8) & 255, (accent >> 16) & 255);
            let mixf = |c1: u32, c2: u32, t: f32| (c1 as f32 + (c2 as f32 - c1 as f32) * t).round().clamp(0.0, 255.0) as u32;
            let cd = (mixf(br, ar, 0.35), mixf(bg_, ag, 0.35), mixf(bb, ab, 0.35));
            let cl = (mixf(br, ar, 1.7), mixf(bg_, ag, 1.7), mixf(bb, ab, 1.7));
            let lum = luma_i(r, g, b) as i32;
            let t = if lum > 18 { ((lum - 15) as f32 / 120.0).clamp(0.0, 1.0) } else { 0.5 };
            (lerp_u8(cd.0, cl.0, t), lerp_u8(cd.1, cl.1, t), lerp_u8(cd.2, cl.2, t))
        }
        LayerTint::TigerTwoTone => {
            // Warm tan tiger pixels (`r - b > 35 && r > 90`) map onto accent shading; dark plum stripes stay plum.
            let (ar, ag, ab) = (accent & 255, (accent >> 8) & 255, (accent >> 16) & 255);
            let lum = luma_i(r, g, b) as f32;
            if (r as i32 - b as i32) > 35 && r > 90 {
                let t = (lum / 172.0).clamp(0.0, 1.6);
                if t <= 1.0 {
                    ((ar as f32 * t).round() as u32, (ag as f32 * t).round() as u32, (ab as f32 * t).round() as u32)
                } else {
                    let u = (t - 1.0) * 0.5;
                    (lerp_u8(ar, 255, u), lerp_u8(ag, 255, u), lerp_u8(ab, 255, u))
                }
            } else {
                let t = (lum / 75.0).min(1.2);
                (
                    (72.0 + 100.0 * t).round().clamp(0.0, 255.0) as u32,
                    (8.0 + 16.0 * t).round().clamp(0.0, 255.0) as u32,
                    (68.0 + 14.0 * t).round().clamp(0.0, 255.0) as u32,
                )
            }
        }
    }
}

/// Draws an image (or its placement's source rectangle) into either its axis-aligned destination rectangle or,
/// when `pl.quad` is set, into the parallelogram `[P0, P1, P2]` (`P0` = top-left, `P0 + U` = `P1`, `P0 + V` = `P2`).
unsafe fn draw_layer_image(graphics: *mut GpGraphics, img: *mut GpImage, pl: &super::start81dll::Placement) -> i32 {
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(img, &mut iw);
    GdipGetImageHeight(img, &mut ih);
    let sx = pl.src_x.max(0);
    let sy = pl.src_y.max(0);
    if sx >= iw as i32 || sy >= ih as i32 {
        return -1;
    }
    let sw = if pl.src_w > 0 { pl.src_w.min(iw as i32 - sx) } else { iw as i32 - sx };
    let sh = if pl.src_h > 0 { pl.src_h.min(ih as i32 - sy) } else { ih as i32 - sy };
    if sw <= 0 || sh <= 0 {
        return -1;
    }
    if let Some(q) = pl.quad {
        let pts = [GpPoint { X: q[0].0, Y: q[0].1 }, GpPoint { X: q[1].0, Y: q[1].1 }, GpPoint { X: q[2].0, Y: q[2].1 }];
        GdipDrawImagePointsRectI(graphics, img, pts.as_ptr(), 3, sx, sy, sw, sh, UnitPixel, null_mut(), 0, null_mut())
    } else if sx != 0 || sy != 0 || sw != iw as i32 || sh != ih as i32 {
        GdipDrawImageRectRectI(graphics, img, pl.x, pl.y, pl.w, pl.h, sx, sy, sw, sh, UnitPixel, null_mut(), 0, null_mut())
    } else {
        GdipDrawImageRectI(graphics, img, pl.x, pl.y, pl.w, pl.h)
    }
}

unsafe fn draw_tinted_layer(
    graphics: *mut GpGraphics,
    si: &StreamImage,
    tint: super::start81dll::LayerTint,
    background: u32,
    accent: u32,
    pl: &super::start81dll::Placement,
) -> i32 {
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(si.img, &mut iw);
    GdipGetImageHeight(si.img, &mut ih);
    if iw == 0 || ih == 0 || iw > 4096 || ih > 4096 {
        return -1;
    }
    let rect = GpRect { X: 0, Y: 0, Width: iw as i32, Height: ih as i32 };
    let mut bd: BitmapData = std::mem::zeroed();
    let locked = GdipBitmapLockBits(si.img as *mut GpBitmap, &rect, 1, PIXEL_FORMAT_32BPP_ARGB, &mut bd) == 0;
    if !locked || bd.Scan0.is_null() {
        draw_layer_image(graphics, si.img, pl);
        return -2;
    }
    let mut out = vec![0u32; (iw as usize) * (ih as usize)];
    for row in 0..ih as i32 {
        let src = (bd.Scan0 as *const u8).offset(row as isize * bd.Stride as isize) as *const u32;
        let dst_off = row as usize * iw as usize;
        for col in 0..iw as usize {
            let p = *src.add(col);
            let mut a = (p >> 24) & 255;
            let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
            if a == 0 {
                out[dst_off + col] = 0;
                continue;
            }
            let (nr, ng, nb) = remap_straight_rgb(r, g, b, tint, background, accent);
            if tint == super::start81dll::LayerTint::BgMono {
                a = (a * 112 / 100).min(255);
            }
            // PixelFormat32bppARGB expects straight (non-premultiplied) ARGB; GdipCreateBitmapFromScan0 rejects PARGB.
            out[dst_off + col] = (a << 24) | (nr << 16) | (ng << 8) | nb;
        }
    }
    GdipBitmapUnlockBits(si.img as *mut GpBitmap, &mut bd);
    let mut bmp: *mut GpBitmap = null_mut();
    let cst = GdipCreateBitmapFromScan0(iw as i32, ih as i32, (iw * 4) as i32, PIXEL_FORMAT_32BPP_ARGB, out.as_ptr() as *const u8, &mut bmp);
    if cst == 0 && !bmp.is_null() {
        let dst = draw_layer_image(graphics, bmp as *mut GpImage, pl);
        GdipDisposeImage(bmp as *mut GpImage);
        dst
    } else {
        draw_layer_image(graphics, si.img, pl);
        -100 - cst
    }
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

unsafe fn paint_custom(dc: HDC, area: RECT, background: u32, accent: u32) {
    let (bmp, w, h) = custom_bitmap(background, accent);
    if bmp == 0 || w <= 0 || h <= 0 || area.right <= area.left || area.bottom <= area.top {
        return;
    }
    let src = CreateCompatibleDC(dc);
    if src.is_null() {
        return;
    }
    let old = SelectObject(src, bmp as _);
    SetStretchBltMode(dc, HALFTONE);
    StretchBlt(dc, area.left, area.top, area.right - area.left, area.bottom - area.top, src, 0, 0, w, h, SRCCOPY);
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

#[cfg(test)]
fn band_part_y(area: RECT, top: bool, offset: i32, height: i32) -> i32 {
    if top { area.top + offset } else { area.bottom - offset - height }
}

/// Decodes a Windows 8 strip PNG into an opaque DIB recolored to `background`/`accent` (Windows 8 strips carry a baked
/// background RGB; mapping its dominant color to `background` and art detail to `accent` makes them follow the pickers).
/// Pixels are kept straight-alpha before recoloring (no black underlay from premultiplied alpha=255 forcing).
unsafe fn decode_win8_strip(bytes: &[u8], background: u32, accent: u32) -> Option<(isize, i32, i32)> {
    let si = load_stream_image(bytes)?;
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(si.img, &mut iw);
    GdipGetImageHeight(si.img, &mut ih);
    if iw < 8 || ih < 8 || iw > 4096 || ih > 4096 {
        return None;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: iw as i32,
        biHeight: -(ih as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB as u32,
        ..std::mem::zeroed()
    };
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
    fill(dc, RECT { left: 0, top: 0, right: iw as i32, bottom: ih as i32 }, background, 0);
    let mut graphics: *mut GpGraphics = null_mut();
    let mut ok = GdipCreateFromHDC(dc, &mut graphics) == 0 && !graphics.is_null();
    if ok {
        GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
        ok = GdipDrawImageRectI(graphics, si.img, 0, 0, iw as i32, ih as i32) == 0;
        GdipDeleteGraphics(graphics);
    }
    SelectObject(dc, old);
    DeleteDC(dc);
    if !ok {
        DeleteObject(dib as _);
        return None;
    }
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (iw * ih) as usize);
    recolor_pixels(px, background, accent);
    Some((dib as isize, iw as i32, ih as i32))
}

/// Draws a picker thumbnail with GDI+ source-over onto its base fill: official 102x102 preview motif (cover-cropped to
/// the thumbnail rectangle) so thumbnails are crisp, gapless, and never show alpha=255 black boxes.
unsafe fn paint_imported_thumbnail(dc: HDC, area: RECT, preview: u16, background: u32) {
    let base_bg = super::start81dll::default_colors(preview).map_or(background, |(b, _)| b);
    fill(dc, area, base_bg, 0);
    sync_dll();
    let bytes = preview_bytes(preview);
    let Some(bytes) = bytes else { return };
    let Some(si) = load_stream_image(&bytes) else { return };
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(si.img, &mut iw);
    GdipGetImageHeight(si.img, &mut ih);
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if iw == 0 || ih == 0 || aw <= 0 || ah <= 0 {
        return;
    }
    let (sx, sy, sw, sh) = cover_crop(iw as i32, ih as i32, aw, ah);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    let mut graphics: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut graphics) == 0 && !graphics.is_null() {
        GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
        GdipSetCompositingQuality(graphics, CompositingQualityHighQuality);
        GdipDrawImageRectRectI(graphics, si.img, area.left, area.top, aw, ah, sx, sy, sw, sh, UnitPixel, null_mut(), 0, null_mut());
        GdipDeleteGraphics(graphics);
    }
    RestoreDC(dc, saved);
}

/// Draws one 8.1 plan inside an open GDI+ graphics over the already-filled opaque background.
/// Returns `(drawn_count, worst_status)` (`worst_status == 0` when every layer drew cleanly).
unsafe fn draw_plan_into(graphics: *mut GpGraphics, catalog: &super::start81dll::Catalog, preview: u16, background: u32, accent: u32, w: i32, h: i32) -> (usize, i32) {
    let Some(plan) = catalog.plan(preview) else { return (0, -1) };
    let placements = super::start81dll::layout_bundle(plan, background, w, h);
    let mut drawn = 0usize;
    let mut worst_status = 0i32;
    for pl in placements {
        if pl.layer_id == 0 || pl.w <= 0 || pl.h <= 0 {
            continue;
        }
        let Some(bytes) = catalog.bytes_id(pl.layer_id) else {
            if worst_status == 0 { worst_status = -10; }
            continue;
        };
        let Some(si) = load_stream_image(&bytes) else {
            if worst_status == 0 { worst_status = -11; }
            continue;
        };
        let st = if pl.tint == super::start81dll::LayerTint::Keep {
            draw_layer_image(graphics, si.img, &pl)
        } else {
            draw_tinted_layer(graphics, &si, pl.tint, background, accent, &pl)
        };
        if st != 0 && worst_status == 0 {
            worst_status = st;
        }
        drawn += 1;
    }
    (drawn, worst_status)
}

/// Windows 8 strip halves drawn through GDI+ from a recolored opaque DIB.
unsafe fn draw_win8_strip_into(dc: HDC, graphics: *mut GpGraphics, catalog: &super::start81dll::Catalog, preview: u16, w: i32, h: i32, background: u32, accent: u32) -> bool {
    let Some(full) = catalog.full_id(preview, sc(100)) else { return false };
    let Some(bytes) = catalog.bytes_id(full) else { return false };
    let Some((dib, sw, sh)) = decode_win8_strip(&bytes, background, accent) else { return false };
    let mut image: *mut GpBitmap = null_mut();
    let ok = GdipCreateBitmapFromHBITMAP(dib as _, null_mut(), &mut image) == 0 && !image.is_null();
    if ok {
        let bands = edge_bands(RECT { left: 0, top: 0, right: w, bottom: h }, sw, sh);
        let half = sh / 2;
        GdipDrawImageRectRectI(graphics, image as *mut GpImage, 0, bands.first_y, bands.width, bands.first_h, 0, 0, sw, half, UnitPixel, null_mut(), 0, null_mut());
        GdipDrawImageRectRectI(graphics, image as *mut GpImage, 0, bands.second_y, bands.width, bands.second_h, 0, half, sw, sh - half, UnitPixel, null_mut(), 0, null_mut());
        GdipDisposeImage(image as *mut GpImage);
    }
    DeleteObject(dib as _);
    let _ = dc;
    ok
}

/// Cached full-screen imported pattern background: built once into a single screen-sized 32bpp top-down DIB, then blitted
/// with one BitBlt on every subsequent Start paint (zero per-frame PNG decode, GDI+ setup, or per-layer work).
unsafe fn blit_cached_pattern(dc: HDC, e: (i32, i32, u32, u32, u32, u32, isize), w: i32, h: i32) -> bool {
    if e.6 <= 0 || e.0 <= 0 || e.1 <= 0 {
        return false;
    }
    let src = CreateCompatibleDC(dc);
    if src.is_null() {
        return false;
    }
    let prev = SelectObject(src, e.6 as _);
    let ok = if (e.0, e.1) == (w, h) {
        BitBlt(dc, 0, 0, w, h, src, 0, 0, SRCCOPY) != 0
    } else {
        StretchBlt(dc, 0, 0, w, h, src, 0, 0, e.0, e.1, SRCCOPY) != 0
    };
    SelectObject(src, prev);
    DeleteDC(src);
    ok
}

/// Pure `imageres`-style recoloring for bundled art and user wallpapers: the dominant source background maps to the
/// chosen `background` COLORREF and detail (RGB distance from that source background) maps through `accent` into a
/// lighter highlight shade of `accent`, so both background and accent pickers work while highlights never flatten.
/// Pixels are DIB-order u32 (`0x00BBGGRR` read with R in bits 16..23, matching `recolor_pixels`). Pure math.
fn art_recolor_pixels(px: &mut [u32], background: u32, accent: u32) {
    if px.is_empty() {
        return;
    }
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
    let Some((_, v)) = buckets.iter().max_by_key(|(_, v)| v.3) else { return };
    let (sr, sg, sb, n) = *v;
    let bg_rgb = ((sr / n) as f32, (sg / n) as f32, (sb / n) as f32);
    let dist = |p: u32| -> f32 {
        let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
        let (dr, dg, db) = (r as f32 - bg_rgb.0, g as f32 - bg_rgb.1, b as f32 - bg_rgb.2);
        (dr * dr + dg * dg + db * db).sqrt()
    };
    let mut samples: Vec<u32> = Vec::with_capacity(4096);
    for i in (0..px.len()).step_by(step) {
        let d = dist(px[i]);
        samples.push((d * 4.0).min(1020.0) as u32);
    }
    samples.sort_unstable();
    let p92 = samples.get(samples.len() * 92 / 100).copied().unwrap_or(256) as f32 / 4.0;
    let scale = p92.max(28.0);
    let hi_col = mix(accent, 0x00FF_FFFF, 0.55);
    for p in px.iter_mut() {
        let w = (dist(*p) / scale).clamp(0.0, 1.0).powf(0.9);
        let color = if w <= 0.5 { mix(background, accent, w * 2.0) } else { mix(accent, hi_col, (w - 0.5) * 2.0) };
        *p = colorref_to_dib_pixel(color);
    }
}

/// Draws `img` cover-cropped (aspect preserved, no black bars) into a fresh 32-bit top-down DIB of `(w, h)` and returns
/// `(dib, raw_bits_ptr)`. Caller owns the DIB. Never paints glass/alpha; pixels are opaque.
unsafe fn draw_image_cover_dib(img: *mut GpImage, w: i32, h: i32) -> Option<(isize, *mut u32)> {
    if img.is_null() || w <= 0 || h <= 0 {
        return None;
    }
    let (mut iw, mut ih) = (0u32, 0u32);
    GdipGetImageWidth(img, &mut iw);
    GdipGetImageHeight(img, &mut ih);
    if iw < 8 || ih < 8 {
        return None;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB as u32,
        ..std::mem::zeroed()
    };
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
    std::ptr::write_bytes(bits as *mut u8, 0, (w * h) as usize * 4);
    let mut graphics: *mut GpGraphics = null_mut();
    let mut ok = GdipCreateFromHDC(dc, &mut graphics) == 0 && !graphics.is_null();
    if ok {
        GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
        GdipSetCompositingQuality(graphics, CompositingQualityHighQuality);
        let (sx, sy, sw, sh) = cover_crop(iw as i32, ih as i32, w, h);
        ok = GdipDrawImageRectRectI(graphics, img, 0, 0, w, h, sx, sy, sw, sh, UnitPixel, null_mut(), 0, null_mut()) == 0;
        GdipDeleteGraphics(graphics);
        GdiFlush();
    }
    SelectObject(dc, old);
    DeleteDC(dc);
    if !ok {
        DeleteObject(dib as _);
        return None;
    }
    Some((dib as isize, bits as *mut u32))
}

unsafe fn decode_art_screen_dib(idx: usize, w: i32, h: i32, background: u32, accent: u32) -> Option<isize> {
    let si = load_stream_image(art_bytes(idx))?;
    let (dib, bits) = draw_image_cover_dib(si.img, w, h)?;
    let px = std::slice::from_raw_parts_mut(bits, (w * h) as usize);
    art_recolor_pixels(px, background, accent);
    Some(dib)
}

/// Full-screen bundled art background: composed once into the screen-sized `PATTERN_BG` DIB (same single-bitmap cache as
/// `imageres.dll` backgrounds, no tiling, one atomic swap on success, fast-path BitBlt on every later paint).
unsafe fn paint_art_background(dc: HDC, w: i32, h: i32, pattern: u16, idx: usize, background: u32, accent: u32, fallback_bg: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let dll_gen_now = DLL_GEN.get();
    let e = PATTERN_BG.get();
    if e.6 > 0 && (e.0, e.1, e.2, e.3, e.4, e.5) == (w, h, pattern as u32, background, accent, dll_gen_now) && blit_cached_pattern(dc, e, w, h) {
        return;
    }
    let now = now_ms();
    if now < PATTERN_BG_RETRY.get() {
        if !blit_cached_pattern(dc, e, w, h) {
            fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, background, 0);
        }
        return;
    }
    match decode_art_screen_dib(idx, w, h, background, accent) {
        Some(dib) => {
            let next = (w, h, pattern as u32, background, accent, DLL_GEN.get(), dib);
            PATTERN_BG.set(next);
            PATTERN_BG_RETRY.set(0);
            if e.6 > 0 && e.6 != dib {
                DeleteObject(e.6 as _);
            }
            if !blit_cached_pattern(dc, next, w, h) {
                fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, fallback_bg, 0);
            }
        }
        None => {
            PATTERN_BG_RETRY.set(now.saturating_add(1000));
            if !blit_cached_pattern(dc, e, w, h) {
                fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, fallback_bg, 0);
            }
        }
    }
}

/// Bundled art thumbnail: small recolored DIB cached per `(pattern, bg, accent, size)` (bounded 16 entries, all freed on
/// Start close / color change), blitted 1:1 into `area`.
unsafe fn paint_art_thumb(dc: HDC, area: RECT, pattern: u16, idx: usize, background: u32, accent: u32) {
    let tw = area.right - area.left;
    let th = area.bottom - area.top;
    if tw <= 0 || th <= 0 {
        return;
    }
    let key = (pattern as u32, background, accent);
    let cached = ART_THUMBS.with(|c| c.borrow().iter().find(|e| (e.0, e.1, e.2, e.3, e.4) == (key.0, key.1, key.2, tw, th)).map(|e| e.5));
    if let Some(dib) = cached {
        let src = CreateCompatibleDC(dc);
        if !src.is_null() {
            let old = SelectObject(src, dib as _);
            BitBlt(dc, area.left, area.top, tw, th, src, 0, 0, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
        }
        return;
    }
    if let Some(dib) = decode_art_screen_dib(idx, tw, th, background, accent) {
        let evicted = ART_THUMBS.with(|c| {
            let mut v = c.borrow_mut();
            if v.len() >= 16 {
                let e = v.remove(0);
                if e.5 != 0 { DeleteObject(e.5 as _); }
            }
            v.push((key.0, key.1, key.2, tw, th, dib));
        });
        let _ = evicted;
        paint_art_thumb(dc, area, pattern, idx, background, accent);
    } else {
        fill(dc, area, background, 0);
    }
}

/// Custom user wallpaper (`pattern == 8`) full-screen: cover-fit, recolored to `(background, accent)`, cached in the same
/// single-slot `PATTERN_BG` cache (key includes custom file path + metadata hash so picking a new file refreshes it).
unsafe fn paint_custom_background(dc: HDC, w: i32, h: i32, background: u32, accent: u32, fallback_bg: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let key_sig = custom_pattern_path().as_ref().map_or(0, |p| custom_key(p, background, accent));
    let gen_slot = (key_sig & 0x7FFF_FFFF) as u32; // non-DLL gen so art paths never alias
    let e = PATTERN_BG.get();
    if e.6 > 0 && (e.0, e.1, e.2, e.3, e.4, e.5) == (w, h, 8, background, accent, gen_slot) && blit_cached_pattern(dc, e, w, h) {
        return;
    }
    let Some(path) = custom_pattern_path() else {
        fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, background, 0);
        return;
    };
    let mut img: *mut GpImage = null_mut();
    if GdipLoadImageFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut img) != 0 || img.is_null() {
        fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, background, 0);
        return;
    }
    let guard = StreamImage { img, stream: null_mut() }; // Drop disposes `img` (stream null -> skipped)
    match draw_image_cover_dib(guard.img, w, h) {
        Some((dib, bits)) => {
            art_recolor_pixels(std::slice::from_raw_parts_mut(bits, (w * h) as usize), background, accent);
            let next = (w, h, 8, background, accent, gen_slot, dib);
            PATTERN_BG.set(next);
            if e.6 > 0 && e.6 != dib {
                DeleteObject(e.6 as _);
            }
            if !blit_cached_pattern(dc, next, w, h) {
                fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, fallback_bg, 0);
            }
        }
        None => fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, background, 0),
    }
}

unsafe fn paint_imported_background(dc: HDC, w: i32, h: i32, pattern: u16, preview: u16, background: u32, accent: u32, fallback_bg: u32) {
    let area = RECT { left: 0, top: 0, right: w, bottom: h };
    if preview == 20_001 || w <= 0 || h <= 0 {
        fill(dc, area, background, 0);
        return;
    }
    let mut e = PATTERN_BG.get();
    // Fast path FIRST: exact key match blits the cached DIB immediately (including the first frame after Start opens).
    if e.6 > 0 && (e.0, e.1, e.2, e.3, e.4, e.5) == (w, h, pattern as u32, background, accent, DLL_GEN.get()) {
        if blit_cached_pattern(dc, e, w, h) {
            return;
        }
    }
    // Cache miss: make sure BOTH the primary 8.1 catalog and the secondary Win 8 catalog are loaded before drawing
    // (previously sync_dll8 was missing here, so Win 8 patterns fell through to the solid fallback background until
    // Personalize happened to load DLL8). Re-read DLL_GEN afterwards since sync_* can invalidate on a path change.
    sync_dll();
    sync_dll8();
    let dll_gen = DLL_GEN.get();
    e = PATTERN_BG.get();
    if e.6 > 0 && (e.0, e.1, e.2, e.3, e.4, e.5) == (w, h, pattern as u32, background, accent, dll_gen) {
        if blit_cached_pattern(dc, e, w, h) {
            return;
        }
    }
    let now = now_ms();
    // Brief retry backoff ONLY after a real failure; while backing off, keep painting the previous cached background
    // (stretched if size changed) instead of a flat solid colour.
    if now < PATTERN_BG_RETRY.get() {
        if !blit_cached_pattern(dc, e, w, h) {
            fill(dc, area, background, 0);
        }
        return;
    }

    // Compose into a FRESH DIB without touching the currently displayed cached DIB; swap atomically on success.
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB as u32,
        ..std::mem::zeroed()
    };
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        if !dib.is_null() { DeleteObject(dib as _); }
        PATTERN_BG_RETRY.set(now.saturating_add(500));
        if !blit_cached_pattern(dc, e, w, h) {
            fill(dc, area, background, 0);
        }
        return;
    }
    let mdc = CreateCompatibleDC(dc);
    if mdc.is_null() {
        DeleteObject(dib as _);
        PATTERN_BG_RETRY.set(now.saturating_add(500));
        if !blit_cached_pattern(dc, e, w, h) {
            fill(dc, area, background, 0);
        }
        return;
    }
    let old = SelectObject(mdc, dib as _);
    fill(mdc, area, background, 0);
    let mut graphics: *mut GpGraphics = null_mut();
    let ok = GdipCreateFromHDC(mdc, &mut graphics) == 0 && !graphics.is_null();
    let mut drawn_ok = false;
    if ok {
        GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
        GdipSetCompositingQuality(graphics, CompositingQualityHighQuality);
        let draw_with = |catalog: &super::start81dll::Catalog| -> bool {
            if !(catalog_has_preview(catalog, preview) || catalog.plan(preview).is_some()) {
                return false;
            }
            if (20_002..=22_101).contains(&preview) {
                draw_plan_into(graphics, catalog, preview, background, accent, w, h).0 > 0
            } else if (10_000..=11_999).contains(&preview) {
                draw_win8_strip_into(mdc, graphics, catalog, preview, w, h, background, accent)
            } else {
                false
            }
        };
        drawn_ok = DLL.with_borrow(|dll| dll.as_ref().is_some_and(|c| draw_with(c)))
            || DLL8.with_borrow(|dll| dll.as_ref().is_some_and(|c| draw_with(c)));
        GdipDeleteGraphics(graphics);
    }
    SelectObject(mdc, old);
    DeleteDC(mdc);
    if !drawn_ok {
        DeleteObject(dib as _);
        PATTERN_BG_RETRY.set(now.saturating_add(500));
        // Never overwrite a good cached bitmap with an error sentinel; keep showing the previous pattern bitmap.
        if !blit_cached_pattern(dc, e, w, h) {
            fill(dc, area, background, 0);
        }
        let _ = fallback_bg;
        return;
    }
    let gen_now = DLL_GEN.get();
    let next = (w, h, pattern as u32, background, accent, gen_now, dib as isize);
    PATTERN_BG.set(next);
    PATTERN_BG_RETRY.set(0);
    if e.6 > 0 && e.6 != dib as isize {
        DeleteObject(e.6 as _);
    }
    if !blit_cached_pattern(dc, next, w, h) {
        fill(dc, area, fallback_bg, 0);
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
    if let Some(idx) = art_index(pattern) {
        paint_art_thumb(dc, area, pattern, idx, background, accent);
        return;
    }
    if let Some(preview) = imported_id(pattern) {
        paint_imported_thumbnail(dc, area, preview, background);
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
unsafe fn cached_background_key() -> u64 {
    let now = now_ms();
    match BG_KEY.get() {
        Some((at, key)) if now.saturating_sub(at) < 1000 => key,
        _ => {
            let key = background_key();
            BG_KEY.set(Some((now, key)));
            key
        }
    }
}

unsafe fn background(dc: HDC, cx: &Ctx, bgc: u32) {
    if backdrop_glass() {
        return; // per-pixel glass window: host already filled the snapshot base; DWM blur shows through matte
    }
    let _profile = start_profile::span(start_profile::Phase::Background81);
    let p = PERSON.get();
    if p.blur_only {
        // Follow the active system blur under Part::Panels when it is one of WinRust's own opaque blurs (Wallpaper,
        // Frosted, Live) or Solid; see-through kinds already returned via backdrop_glass() above.
        let _part = i18n::glass::scope(i18n::glass::Part::Panels);
        let eff = i18n::glass::effective();
        if eff.own() {
            let mut e = BG.get();
            let now = now_ms();
            let base_key = match BG_KEY.get() {
                Some((at, key)) if now.saturating_sub(at) < 1000 => key,
                _ => { let key = background_key(); BG_KEY.set(Some((now, key))); key }
            };
            let pal = i18n::style::pal();
            let key = base_key
                ^ 0xB102_0000_0000_0000
                ^ ((eff as u64) << 48)
                ^ ((i18n::glass::strength() as u64) << 40)
                ^ ((i18n::glass::accent_tint() as u64) << 39)
                ^ ((i18n::style::bar_opacity() as u64) << 31)
                ^ ((pal.bg as u64 & 0xFF_FFFF) << 7)
                ^ (i18n::glass::live_gen() as u64);
            let retry = e.4 < 0 && now.saturating_sub(BG_RETRY.get()) >= 2000;
            if e.4 == 0 || retry || (e.0, e.1, e.2, e.3) != (cx.w, cx.h, pal.bg, key) {
                let _profile = start_profile::span(start_profile::Phase::Rebuild81);
                BG_RETRY.set(now);
                if e.4 > 0 {
                    DeleteObject(e.4 as _);
                }
                let mdc = CreateCompatibleDC(dc);
                let bmp = CreateCompatibleBitmap(dc, cx.w, cx.h);
                let old = SelectObject(mdc, bmp);
                fill(mdc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, pal.bg, 0);
                let s = screen();
                let ok = i18n::glass::paint_own(mdc, RECT { left: s.left, top: s.top, right: s.left + cx.w, bottom: s.top + cx.h }, pal.bg, i18n::style::style().light());
                SelectObject(mdc, old);
                DeleteDC(mdc);
                let h = if ok {
                    bmp as isize
                } else {
                    DeleteObject(bmp as _);
                    -1
                };
                e = (cx.w, cx.h, pal.bg, key, h);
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
        return;
    }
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
    if !p.desktop && !live_desktop {
        if let Some(preview) = imported_id(p.pattern) {
            paint_imported_background(dc, cx.w, cx.h, p.pattern, preview, p.background, p.accent, bgc);
            return;
        }
        if let Some(idx) = art_index(p.pattern) {
            paint_art_background(dc, cx.w, cx.h, p.pattern, idx, p.background, p.accent, bgc);
            return;
        }
        if p.pattern == 8 {
            paint_custom_background(dc, cx.w, cx.h, p.background, p.accent, bgc);
            return;
        }
    }
    fill(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 0);
    if !p.desktop && !live_desktop {
        paint_ornament(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, p.pattern, p.background, p.accent);
    }
}

pub(super) fn switching() -> bool {
    SWITCH.get().is_some()
}

/// A white highlight that fades in over `rc` while `a` is hovered (the animation key is stable while the area scrolls).
unsafe fn lit(dc: HDC, cx: &Ctx, a: Act, key: i32, rc: RECT, rad: i32) {
    let t = hv_tracked(key, cx.over == Some(a), rc);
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


// ---------------- Phase 3: header/footer geometry, selection model and bottom accent app bar ----------------

/// Logical->px round for the pure geometry helpers (tests pass scale 1.0 / 1.5 without touching global DPI state).
fn rl(v: i32, scale: f32) -> i32 {
    (v as f32 * scale).round() as i32
}

#[derive(Clone, Copy)]
struct HeaderLayout {
    user: RECT,
    avatar_ring: RECT,
    magnifier: RECT,
}

/// Shot 2 header on the right: `[user name + thin ring avatar]` then search magnifier rightmost, NO power button.
/// `name_w` is the measured user-name pixel width. Magnifier center sits at `w - sc(60)` and avatar ring center at
/// `w - sc(115)` (Shot 2 measured centers: x = 1829 and 1746 physical px at 1920 wide).
fn header_layout(w: i32, scale: f32, name_w: i32) -> HeaderLayout {
    let l = |v: i32| rl(v, scale);
    let ad = l(40);
    let top = l(54);
    let mg_cx = w - l(60);
    let av_cx = w - l(115);
    let av_d = l(38);
    let avatar_ring = RECT { left: av_cx - av_d / 2, top: top + ad / 2 - av_d / 2, right: av_cx - av_d / 2 + av_d, bottom: top + ad / 2 - av_d / 2 + av_d };
    let magnifier = RECT { left: mg_cx - l(20), top, right: mg_cx - l(20) + ad, bottom: top + ad };
    let user = RECT {
        left: avatar_ring.left - l(4) - (if name_w > 0 { name_w + l(10) } else { 0 }),
        top,
        right: avatar_ring.right + l(4),
        bottom: top + ad,
    };
    HeaderLayout { user, avatar_ring, magnifier }
}

/// Shot 2 bottom-left thin-ring arrow: outer circle `168..208, 990..1030` at 1920x1080 (center `lm + sc(6)`, radius `sc(14)`).
/// Generous bottom-left touch/mouse target for the footer arrow (the visible 28-logical-px ring is unchanged).
/// Kit 82 device log: 15 of 32 arrow taps missed the tiny ring by 1-35 px (y up to 15 px below bottom edge, x left of
/// the ring) and a miss in an empty footer spot was treated as an outside tap. Covers the bottom-left footer band,
/// which has no other clickable targets while the arrow is shown (`!bar_open && !searching`).
fn footer_arrow_touch_rect(lm: i32, h: i32, scale: f32) -> RECT {
    RECT { left: 0, top: h - rl(FOOT, scale), right: lm + rl(44, scale), bottom: h }
}

fn footer_arrow_rect(lm: i32, h: i32, scale: f32) -> RECT {
    let l = |v: i32| rl(v, scale);
    let d = l(28);
    let cx = lm + l(6);
    let cy = h - l(47);
    RECT { left: cx - d / 2, top: cy - d / 2, right: cx - d / 2 + d, bottom: cy - d / 2 + d }
}

/// Apps view top-right search box (Shot 1 `1479..1849, 90..134` physical px at 1920x1080).
fn header_search_rect(w: i32, scale: f32) -> RECT {
    let l = |v: i32| rl(v, scale);
    RECT { left: w - l(48) - l(248), top: l(60), right: w - l(48), bottom: l(60) + l(30) }
}

/// App bar height: 124 physical px at 1080p (`sc(83)` at 150% = 124 px), capped at 13% of window height on smaller panels.
fn appbar_height(h: i32, scale: f32) -> i32 {
    ((h as f32 * (124.0 / 1080.0)).round() as i32).min(rl(124, scale)).min(h * 13 / 100)
}

/// App bar fill alpha over Start's backdrop: accent-dominant glass (~0.79 alpha) when Windows blur is on, pure accent solid
/// (255) when blur is off. Pure so tests verify the mapping directly.
fn appbar_fill_alpha(blur: bool) -> u8 {
    if blur { 202 } else { 255 }
}

struct BarGeom {
    bar: RECT,
    circles: Vec<RECT>,
    labels: Vec<RECT>,
    cells: Vec<RECT>,
    cust_circle: RECT,
    cust_label: RECT,
    cust_cell: RECT,
}

fn appbar_layout_with_bh(w: i32, top: i32, bh: i32, scale: f32, n_left: usize) -> BarGeom {
    let l = |v: i32| rl(v, scale);
    let bar = RECT { left: 0, top, right: w, bottom: top + bh };
    let d = l(36);
    let pitch = l(90);
    let left0 = l(28);
    let ctop = bar.top + l(13);
    let mut circles = Vec::with_capacity(n_left);
    let mut labels = Vec::with_capacity(n_left);
    let mut cells = Vec::with_capacity(n_left);
    for i in 0..n_left {
        let cl = left0 + (i as i32) * pitch;
        let c = RECT { left: cl, top: ctop, right: cl + d, bottom: ctop + d };
        labels.push(RECT { left: cl + d / 2 - l(44), top: c.bottom + l(2), right: cl + d / 2 + l(44), bottom: bar.bottom - l(2) });
        cells.push(RECT { left: cl - l(14), top: bar.top, right: cl - l(14) + pitch, bottom: bar.bottom });
        circles.push(c);
    }
    let ccx = w - l(48);
    let cust_circle = RECT { left: ccx - d / 2, top: ctop, right: ccx + d / 2, bottom: ctop + d };
    let cust_label = RECT { left: ccx - l(48), top: cust_circle.bottom + l(2), right: ccx + l(48), bottom: bar.bottom - l(2) };
    let cust_cell = RECT { left: ccx - l(54), top: bar.top, right: w, bottom: bar.bottom };
    BarGeom { bar, circles, labels, cells, cust_circle, cust_label, cust_cell }
}

/// Pure app bar layout (Shots 1/32: left command circles diameter ~54 px at pitch ~140 px physical, right white Customize).
fn appbar_layout(w: i32, h: i32, scale: f32, n_left: usize) -> BarGeom {
    let bh = appbar_height(h, scale);
    appbar_layout_with_bh(w, h - bh, bh, scale, n_left)
}

/// Accent pastel for Apps group headings and `by name ˅` (Shot 1 headings are ~halfway from accent to white).
fn pastel_accent(accent: u32) -> u32 {
    mix(accent, WHITE, 0.48)
}

/// Deep darkened accent background for the Apps view (Shot 1 body `#2F1663` under `#4617B5` bar: lightness x ~0.52).
fn apps_bg_color(accent: u32) -> u32 {
    crate::winaccent::dark_accent_surface(accent, 0.52)
}

/// Canonical lowercase selection key; Desktop's several representations collapse to one key.
/// Resolves a lowercased selection key back to the app list's real on-disk path casing so `topbar-start.txt` stores
/// the canonical path instead of an all-lowercase string.
fn canonical_key_path(apps: &[(String, Vec<u16>)], key: &str) -> String {
    if key == DESKTOP_PIN_PATH {
        return key.to_string();
    }
    for a in apps {
        let p = Data::path_of(a);
        if p.eq_ignore_ascii_case(key) {
            return p;
        }
    }
    key.to_string()
}

fn selection_key_for(path: &str, is_desktop: bool) -> String {
    if is_desktop || path.eq_ignore_ascii_case("desktop") || path.eq_ignore_ascii_case(DESKTOP_PIN_PATH) {
        DESKTOP_PIN_PATH.to_string()
    } else {
        path.to_lowercase()
    }
}

fn selection_key_of(d: &Data, a: Act) -> Option<String> {
    match a {
        Act::Desktop => Some(selection_key_for(DESKTOP_PIN_PATH, true)),
        Act::Item(l, i) => {
            let app = d.item(l, i)?;
            Some(selection_key_for(&Data::path_of(app), l == LIST_DESKTOP))
        }
        _ => None,
    }
}

/// Only desktop file apps (`.exe` / `.lnk`, never `shell:` Store ids or internal URLs) can pin to the taskbar.
fn taskbar_capable_path(path: &str) -> bool {
    let l = path.to_lowercase();
    !l.is_empty() && !l.starts_with("shell:") && !l.starts_with("winrust:") && (l.ends_with(".exe") || l.ends_with(".lnk"))
}

/// Pure toggle of `key` in `keys`; returns true when `key` is now selected (false = it was removed).
fn sel_toggle(keys: &mut Vec<String>, key: &str) -> bool {
    if let Some(i) = keys.iter().position(|k| k == key) {
        keys.remove(i);
        false
    } else {
        if keys.len() < 64 {
            keys.push(key.to_string());
        }
        true
    }
}

fn sel_has(keys: &[String], key: &str) -> bool {
    keys.iter().any(|k| k == key)
}

/// Pure tap-on-item outcome while no bar is open vs while the selection bar is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemTap {
    Launch,
    ToggledKeepBar,
    ToggledBarEmpty,
}

fn decide_item_tap(sel: &mut Vec<String>, key: &str) -> ItemTap {
    if sel.is_empty() {
        return ItemTap::Launch;
    }
    sel_toggle(sel, key);
    if sel.is_empty() { ItemTap::ToggledBarEmpty } else { ItemTap::ToggledKeepBar }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarCmd {
    PinStart,
    UnpinStart,
    PinTaskbar,
    UnpinTaskbar,
    Resize,
    NewGroup,
    CustomIcon,
    ResetIcon,
    CustomLive,
    RunAdmin,
    Uninstall,
    ClearSelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BarInput {
    apps_view: bool,
    count: usize,
    all_pinned: bool,
    all_taskbar_capable: bool,
    all_taskbar_pinned: bool,
    can_run_admin: bool,
    can_uninstall: bool,
    has_custom_icon: bool,
}

/// Left-side app bar commands for a selection context (right-side `Customize` is separate and always shown).
/// In Home `customize` mode with no selection, offers `New group` in the same unified bottom bar.
fn bar_commands(input: &BarInput, customize: bool) -> Vec<BarCmd> {
    if customize {
        return if !input.apps_view && input.count == 0 {
            vec![BarCmd::NewGroup]
        } else {
            Vec::new()
        };
    }
    if input.count == 0 {
        return Vec::new();
    }
    let mut v = Vec::with_capacity(6);
    if input.apps_view {
        if input.all_pinned { v.push(BarCmd::UnpinStart) } else { v.push(BarCmd::PinStart) }
        if input.all_taskbar_capable {
            if input.all_taskbar_pinned { v.push(BarCmd::UnpinTaskbar) } else { v.push(BarCmd::PinTaskbar) }
        }
        if input.count == 1 && input.can_uninstall {
            v.push(BarCmd::CustomIcon);
            if input.has_custom_icon {
                v.push(BarCmd::ResetIcon);
            }
            v.push(BarCmd::CustomLive);
        }
        if input.count == 1 && input.can_run_admin {
            v.push(BarCmd::RunAdmin);
        }
        if input.count == 1 && input.can_uninstall {
            v.push(BarCmd::Uninstall);
        }
        if input.count >= 2 {
            v.push(BarCmd::ClearSelection);
        }
    } else {
        v.push(BarCmd::UnpinStart);
        if input.all_taskbar_capable {
            if input.all_taskbar_pinned { v.push(BarCmd::UnpinTaskbar) } else { v.push(BarCmd::PinTaskbar) }
        }
        if input.count == 1 {
            v.push(BarCmd::Resize);
            v.push(BarCmd::NewGroup);
            if input.can_uninstall {
                v.push(BarCmd::CustomIcon);
                if input.has_custom_icon {
                    v.push(BarCmd::ResetIcon);
                }
                v.push(BarCmd::CustomLive);
            }
            if input.can_run_admin {
                v.push(BarCmd::RunAdmin);
            }
            if input.can_uninstall {
                v.push(BarCmd::Uninstall);
            }
        } else {
            v.push(BarCmd::NewGroup);
        }
        if input.count >= 2 {
            v.push(BarCmd::ClearSelection);
        }
    }
    v
}

fn bar_cmd_code(c: BarCmd) -> u16 {
    match c {
        BarCmd::PinStart => M_AB_PIN_START,
        BarCmd::UnpinStart => M_AB_UNPIN_START,
        BarCmd::PinTaskbar => M_AB_PIN_TB,
        BarCmd::UnpinTaskbar => M_AB_UNPIN_TB,
        BarCmd::Resize => M_AB_RESIZE,
        BarCmd::NewGroup => M_AB_NEW_GROUP_SEL,
        BarCmd::CustomIcon => M_AB_ICON,
        BarCmd::ResetIcon => M_AB_ICON_RESET,
        BarCmd::CustomLive => M_AB_LIVE,
        BarCmd::RunAdmin => M_AB_RUN_ADMIN,
        BarCmd::Uninstall => M_AB_UNINSTALL,
        BarCmd::ClearSelection => M_AB_CLEAR,
    }
}

fn code_to_bar_cmd(n: u16) -> Option<BarCmd> {
    match n {
        M_AB_PIN_START => Some(BarCmd::PinStart),
        M_AB_UNPIN_START => Some(BarCmd::UnpinStart),
        M_AB_PIN_TB => Some(BarCmd::PinTaskbar),
        M_AB_UNPIN_TB => Some(BarCmd::UnpinTaskbar),
        M_AB_RESIZE => Some(BarCmd::Resize),
        M_AB_NEW_GROUP_SEL => Some(BarCmd::NewGroup),
        M_AB_ICON => Some(BarCmd::CustomIcon),
        M_AB_ICON_RESET => Some(BarCmd::ResetIcon),
        M_AB_LIVE => Some(BarCmd::CustomLive),
        M_AB_RUN_ADMIN => Some(BarCmd::RunAdmin),
        M_AB_UNINSTALL => Some(BarCmd::Uninstall),
        M_AB_CLEAR => Some(BarCmd::ClearSelection),
        _ => None,
    }
}

fn bar_cmd_label(c: BarCmd) -> &'static str {
    match c {
        BarCmd::PinStart => t8!("Закрепить на начальном экране", "Pin to Start"),
        BarCmd::UnpinStart => t8!("Открепить от начального экрана", "Unpin from Start"),
        BarCmd::PinTaskbar => t8!("Закрепить на панели задач", "Pin to taskbar"),
        BarCmd::UnpinTaskbar => t8!("Открепить от панели задач", "Unpin from taskbar"),
        BarCmd::Resize => t8!("Изменить размер", "Resize"),
        BarCmd::NewGroup => t8!("Новая группа", "New group"),
        BarCmd::CustomIcon => t8!("Значок плитки", "Tile icon"),
        BarCmd::ResetIcon => t8!("Сбросить значок", "Reset icon"),
        BarCmd::CustomLive => t8!("Живая плитка", "Live tile"),
        BarCmd::RunAdmin => t8!("Запуск от админа", "Run as admin"),
        BarCmd::Uninstall => t8!("Удалить", "Uninstall"),
        BarCmd::ClearSelection => t8!("Снять выделение", "Clear selection"),
    }
}

fn t_customize() -> &'static str {
    t8!("Настроить", "Customize")
}

fn t_name_group() -> &'static str {
    t8!("Имя группы", "Name group", ja: "グループ名", pt: "Nome do grupo", zh: "分组名称")
}

// ---------- live selection / menu state (in-memory only; never touches disk on its own) ----------

pub(super) fn appbar_open() -> bool {
    SEL_KEYS.with_borrow(|k| !k.is_empty()) || CUSTOMIZE_MODE.get() || GROUP_BAR.get().is_some()
}

pub(super) fn clear_selection() {
    SEL_KEYS.with_borrow_mut(|k| k.clear());
    CUSTOMIZE_MODE.set(false);
    SIZE_MENU_OPEN.set(false);
    LIVE_MENU_OPEN.set(false);
    if super::start::group_pick_active() {
        super::start::cancel_group_pick();
    }
    GROUP_BAR.set(None);
}

fn sel_for_path(path_key: &str) -> bool {
    SEL_KEYS.with_borrow(|k| sel_has(k, path_key))
}

pub(super) fn outside_tap_if_win81() {
    if super::start::model() != i18n::style::StartMenu::Win81 || personalizing() {
        return;
    }
    if appbar_open() {
        // The tile picker stays open on background taps so the finger can keep choosing tiles; other group bars dismiss.
        if !matches!(GROUP_BAR.get(), Some(GroupBar::PickNewGroup)) {
            clear_selection();
        }
    }
    if SORT_MENU_OPEN.get() {
        SORT_MENU_OPEN.set(false);
    }
}

/// Right-click / touch-hold context on a tile or Apps row: selects (or toggles when already selecting in the same view)
/// and opens the bottom accent app bar. Never opens a native popup and never closes Start.
pub(super) fn select_context(a: Act) {
    if GROUP_BAR.get().is_some() {
        clear_selection();
    }
    let d = unsafe { Data::now() };
    let Some(key) = selection_key_of(d.as_ref(), a) else { return };
    let in_apps = APPS_MODE.get();
    let cross_view = appbar_open() && SEL_APPS.get() != in_apps;
    if !appbar_open() || cross_view {
        SEL_KEYS.with_borrow_mut(|k| {
            k.clear();
            k.push(key);
        });
        SEL_APPS.set(in_apps);
        CUSTOMIZE_MODE.set(false);
        SIZE_MENU_OPEN.set(false);
        LIVE_MENU_OPEN.set(false);
    } else {
        CUSTOMIZE_MODE.set(false);
        SEL_KEYS.with_borrow_mut(|k| {
            sel_toggle(k, &key);
        });
    }
    SORT_MENU_OPEN.set(false);
    set_power_open(false);
    if SEL_KEYS.with_borrow(|k| k.is_empty()) {
        clear_selection();
    }
}

fn bar_input_now(view_is_apps: bool) -> BarInput {
    let keys = SEL_KEYS.with_borrow(|k| k.clone());
    let count = keys.len();
    let all_pinned = count > 0 && keys.iter().all(|k| super::start_pinned(k));
    let taskbar_keys: Vec<&String> = keys.iter().filter(|k| taskbar_capable_path(k)).collect();
    let all_taskbar_capable = count > 0 && taskbar_keys.len() == count;
    let all_taskbar_pinned = all_taskbar_capable && taskbar_keys.iter().all(|k| unsafe { crate::taskbar_pin_active(k) });
    let single = if count == 1 { Some(keys[0].as_str()) } else { None };
    let can_run_admin = single.is_some_and(|k| k != DESKTOP_PIN_PATH && !k.starts_with("shell:") && !k.starts_with("winrust:"));
    let can_uninstall = single.is_some_and(|k| k != DESKTOP_PIN_PATH && !k.starts_with("winrust:"));
    let has_custom_icon = single.is_some_and(|k| {
        if k == DESKTOP_PIN_PATH || k.starts_with("winrust:") { return false; }
        let apps = unsafe { Data::now() }.apps.clone();
        let p = canonical_key_path(&apps, k);
        super::custom::has_override(&p)
    });
    BarInput { apps_view: view_is_apps, count, all_pinned, all_taskbar_capable, all_taskbar_pinned, can_run_admin, can_uninstall, has_custom_icon }
}

/// Side-effectful commands (pin writes / taskbar shortcut files / elevated launch) are isolated here and NEVER called from unit tests.
/// Returns `true` when Start should close after the command.
unsafe fn run_bar_cmd(cmd: BarCmd) -> bool {
    match cmd {
        BarCmd::ClearSelection => clear_selection(),
        BarCmd::Resize => {
            LIVE_MENU_OPEN.set(false);
            SIZE_MENU_OPEN.set(!SIZE_MENU_OPEN.get());
        }
        BarCmd::NewGroup => {
            let keys = SEL_KEYS.with_borrow(|k| k.clone());
            if keys.is_empty() {
                super::start::begin_group_pick();
                set_group_bar(GroupBar::PickNewGroup);
            } else {
                let apps = Data::now().apps.clone();
                let paths: Vec<String> = keys.into_iter().map(|k| {
                    if k == DESKTOP_PIN_PATH { k } else { canonical_key_path(&apps, &k) }
                }).collect();
                let _ = super::start::move_pins_to_new_group(&paths);
                clear_selection();
            }
        }
        BarCmd::CustomIcon => {
            let apps = Data::now().apps.clone();
            let key = SEL_KEYS.with_borrow(|k| k.first().cloned());
            if let Some(k) = key.filter(|k| k != DESKTOP_PIN_PATH && !k.starts_with("winrust:")) {
                let p = canonical_key_path(&apps, &k);
                let owner = super::FH.get();
                let types = [("Icons & Images (*.ico;*.png;*.jpg;*.bmp;*.exe)", "*.ico;*.png;*.jpg;*.bmp;*.exe"), ("All files (*.*)", "*.*")];
                if let winrust_common::pick::Picked::File(ic) = winrust_common::pick::open_file(owner, t8!("Значок плитки", "Tile icon"), &types) {
                    super::custom::set_icon(&p, Some(&ic.to_string_lossy()));
                    super::start::evict_icon(&p);
                }
            }
            clear_selection();
        }
        BarCmd::ResetIcon => {
            let apps = Data::now().apps.clone();
            let key = SEL_KEYS.with_borrow(|k| k.first().cloned());
            if let Some(k) = key.filter(|k| k != DESKTOP_PIN_PATH && !k.starts_with("winrust:")) {
                let p = canonical_key_path(&apps, &k);
                super::custom::clear(&p);
                super::start::evict_icon(&p);
            }
            clear_selection();
        }
        BarCmd::CustomLive => {
            SIZE_MENU_OPEN.set(false);
            LIVE_MENU_OPEN.set(!LIVE_MENU_OPEN.get());
        }
        BarCmd::PinStart => {
            let apps = Data::now().apps.clone();
            let keys = SEL_KEYS.with_borrow(|k| k.clone());
            super::start::input_trace(&format!("bar pin-start count={} keys={keys:?}", keys.len()));
            let mut show_desktop = false;
            for k in keys {
                if k == DESKTOP_PIN_PATH {
                    let was_hidden = desktop_hidden();
                    desktop_hide(false);
                    show_desktop = show_desktop || was_hidden;
                    super::start::input_trace(&format!("bar pin-start desktop: was_hidden={was_hidden} now_pinned={}", super::start_pinned(super::start::DESKTOP_PIN_PATH)));
                } else {
                    let p = canonical_key_path(&apps, &k);
                    let added = if !super::start_pinned(&p) { super::start_pin(&p) } else { false };
                    super::start::input_trace(&format!("bar pin-start path={p} added={added} now_pinned={}", super::start_pinned(&p)));
                }
            }
            clear_selection();
            if show_desktop {
                // Desktop tile lands at pin index 0 on Home: show Home so the newly pinned Desktop tile is immediately visible.
                super::start::switch_view_now(View::Home);
            }
        }
        BarCmd::UnpinStart => {
            let apps = Data::now().apps.clone();
            let keys = SEL_KEYS.with_borrow(|k| k.clone());
            for k in keys {
                if k == DESKTOP_PIN_PATH {
                    desktop_hide(true);
                } else {
                    let p = canonical_key_path(&apps, &k);
                    if super::start_pinned(&p) {
                        super::start_toggle(&p);
                    }
                }
            }
            clear_selection();
        }
        BarCmd::PinTaskbar => {
            let apps = Data::now().apps.clone();
            let keys = SEL_KEYS.with_borrow(|k| k.clone());
            for k in keys {
                let p = canonical_key_path(&apps, &k);
                if taskbar_capable_path(&p) {
                    crate::taskbar_pin_path(&p);
                }
            }
            clear_selection();
        }
        BarCmd::UnpinTaskbar => {
            let apps = Data::now().apps.clone();
            let keys = SEL_KEYS.with_borrow(|k| k.clone());
            for k in keys {
                let p = canonical_key_path(&apps, &k);
                if taskbar_capable_path(&p) {
                    crate::taskbar_unpin_path(&p);
                }
            }
            clear_selection();
        }
        BarCmd::RunAdmin => {
            let apps = Data::now().apps.clone();
            let key = SEL_KEYS.with_borrow(|k| k.first().cloned());
            clear_selection();
            if let Some(k) = key {
                if k != DESKTOP_PIN_PATH && !k.starts_with("shell:") && !k.starts_with("winrust:") {
                    let p = canonical_key_path(&apps, &k);
                    let _ = winrust_common::launch::run_as_admin(null_mut(), std::path::Path::new(&p), None, None);
                    return true;
                }
            }
        }
        BarCmd::Uninstall => {
            let apps = Data::now().apps.clone();
            let key = SEL_KEYS.with_borrow(|k| k.first().cloned());
            clear_selection();
            if let Some(k) = key {
                if k != DESKTOP_PIN_PATH && !k.starts_with("winrust:") {
                    let p = canonical_key_path(&apps, &k);
                    if p.to_ascii_lowercase().starts_with("shell:") {
                        winrust_common::settings::open("ms-settings:appsfeatures");
                    } else {
                        let _ = winrust_common::launch::program("appwiz.cpl");
                    }
                    return true;
                }
            }
        }
    }
    false
}

/// Pure group-naming mode toggle for `Customize` (in-memory only; switches Apps -> Home so group boxes show).
fn toggle_customize_mode() {
    GROUP_BAR.set(None);
    super::start::cancel_group_pick();
    if CUSTOMIZE_MODE.get() {
        clear_selection();
        return;
    }
    SEL_KEYS.with_borrow_mut(|k| k.clear());
    SEL_APPS.set(false);
    CUSTOMIZE_MODE.set(true);
    SIZE_MENU_OPEN.set(false);
    LIVE_MENU_OPEN.set(false);
    if APPS_MODE.get() {
        set_view(View::Home);
    }
}

fn apply_size_choice(i: usize) {
    if i >= TILE_SIZES.len() {
        return;
    }
    let size = TILE_SIZES[i];
    let keys = SEL_KEYS.with_borrow(|k| k.clone());
    let paths: Vec<String> = keys.iter().map(|k| if k == DESKTOP_PIN_PATH { "desktop".to_string() } else { k.clone() }).collect();
    if !resize_cascade(&paths, size) {
        for path in &paths {
            set_tile_size(path, size);
        }
    }
    clear_selection();
}

/// Click/tap router for Win81 Start (called before `fly::run_act`; true = consumed, never run the normal action).
pub(super) unsafe fn tap_intercept(a: Act, _rc: RECT) -> bool {
    if super::start::model() != i18n::style::StartMenu::Win81 || personalizing() {
        return false;
    }
    if group_pick_active() {
        return false; // picker taps and group-bar buttons go to request_item / start81::act
    }
    match a {
        Act::Model(n) => {
            // App bar codes and group-name boxes run through start81::act / model_act (which return false = stay open).
            if n == M_AB_BG || n == M_AB_CUSTOMIZE || is_group_bar_code(n) || code_to_bar_cmd(n).is_some() || (M_AB_SIZE0..M_AB_SIZE0 + 4).contains(&n) || (M_AB_LIVE0..M_AB_LIVE0 + 10).contains(&n) || n >= M_GROUP {
                return false;
            }
            if appbar_open() {
                clear_selection();
            }
            SORT_MENU_OPEN.set(false);
            false
        }
        Act::Item(..) | Act::Desktop => {
            if !appbar_open() {
                return false; // no bar open: ordinary launch / Desktop switch
            }
            let d = unsafe { Data::now() };
            if let Some(key) = selection_key_of(d.as_ref(), a) {
                let mut next = SEL_KEYS.with_borrow(|k| k.clone());
                match decide_item_tap(&mut next, &key) {
                    ItemTap::Launch => return false,
                    ItemTap::ToggledKeepBar => SEL_KEYS.with_borrow_mut(|k| *k = next),
                    ItemTap::ToggledBarEmpty => clear_selection(),
                }
            } else {
                clear_selection();
            }
            true
        }
        _ => {
            if appbar_open() {
                clear_selection();
            }
            if SORT_MENU_OPEN.get() {
                SORT_MENU_OPEN.set(false);
            }
            false
        }
    }
}

fn win81_blur_on() -> bool {
    let _part = i18n::glass::scope(i18n::glass::Part::Panels);
    i18n::glass::per_pixel_now() || backdrop_glass()
}

/// Apps view backdrop: ONE BitBlt per paint. Blur on = cached pre-blurred wallpaper + darkened accent veil bitmap
/// (rebuilt only when size / accent / background color changes); blur off = precomputed solid darkened accent fill.
/// Pure veil alpha over the Apps backdrop: lighter over the personalized pattern so its artwork shows instead of
/// reading as a flat solid colour, deeper over plain blurred wallpaper.
fn apps_veil_alpha(pattern_art: bool, blur_on: bool) -> u8 {
    if pattern_art { 170 } else if blur_on { 214 } else { 190 }
}

#[cfg(test)]
mod kit85_bg_cache_tests {
    use super::*;

    #[test]
    fn veil_is_lighter_over_pattern_art_than_plain_blur() {
        assert!(apps_veil_alpha(true, true) < apps_veil_alpha(false, true));
        assert!(apps_veil_alpha(true, false) < apps_veil_alpha(false, false));
        assert!(apps_veil_alpha(false, true) >= 200);
    }

    #[test]
    fn key_invalidation_keeps_last_good_pattern_bitmap_alive() {
        let g0 = DLL_GEN.get();
        PATTERN_BG.set((800, 600, 33101, 1, 2, g0, 4242));
        clear_resource_bitmaps();
        assert_ne!(DLL_GEN.get(), g0, "DLL_GEN bumped so next compose refreshes");
        assert_eq!(PATTERN_BG.get().6, 4242, "last good DIB kept for fallback blit (never zeroed/deleted)");
        assert_eq!(PATTERN_BG_RETRY.get(), 0);
        PATTERN_BG.set((0, 0, 0, 0, 0, 0, 0)); // restore (sentinel was never a real GDI handle)
    }

    #[test]
    fn drag_group_expansion_is_capped_at_two_small_tiles_and_never_runs_away() {
        assert_eq!(clamp_drag_group_cols(4, 0, None), 4, "no active drag leaves natural width untouched");
        assert_eq!(clamp_drag_group_cols(4, 6, Some(4)), 6, "cross-group append opens at most +2 small cells");
        assert_eq!(clamp_drag_group_cols(10, 10, Some(4)), 6, "group expansion during drag never exceeds base_cols + 2");
        assert_eq!(clamp_drag_target_col(12, 4), 4, "target col clamps to group's right edge without phantom empty strips");
        assert_eq!(clamp_drag_target_col(-3, 4), 0);
        assert_eq!(clamp_drag_target_col(5, 0), 0, "single-tile group keeps col 0 instead of stretching rightward");
    }
}

/// Ensures the cached Apps background bitmap matches the current personalization/accent/blur and returns its handle
/// (0 when no bitmap could be created; caller falls back to direct drawing). Built offscreen and atomically swapped.
unsafe fn apps_bg_bitmap(dc: HDC, cx: &Ctx, bgc: u32) -> isize {
    let p = PERSON.get();
    let blur = win81_blur_on();
    // Both imported DLL patterns and built-in/custom patterns (pattern != 0) use the lighter veil so the
    // selected 8.1 style shows through in All Apps instead of reading as a flat opaque dark colour.
    let art = !p.desktop && p.pattern != 0;
    let veil = if p.blur_only { 96 } else { apps_veil_alpha(art, blur) };
    let acc = accent();
    let dark = apps_bg_color(acc);
    let full = RECT { left: 0, top: 0, right: cx.w, bottom: cx.h };
    let cur = APPS_BG.get();
    let akey = (p.pattern as u32, DLL_GEN.get(), blur, p.desktop);
    thread_local! {
        static APPS_BG_EXTRA: Cell<(bool, u64, u32)> = const { Cell::new((false, 0, 0)) };
    }
    let extra = (p.blur_only, cached_background_key(), if p.blur_only { i18n::glass::live_gen() } else { 0 });
    let key_differs = (cur.0, cur.1, cur.2, cur.3) != (cx.w, cx.h, acc, bgc)
        || APPS_KEY.get() != akey
        || APPS_BG_EXTRA.get() != extra;
    if cur.4 <= 0 || key_differs {
        let tmp_dc = CreateCompatibleDC(dc);
        let bmp = if cx.w > 0 && cx.h > 0 { CreateCompatibleBitmap(dc, cx.w, cx.h) } else { std::ptr::null_mut() };
        let mut next_h: isize = 0;
        if !tmp_dc.is_null() && !bmp.is_null() {
            let old = SelectObject(tmp_dc, bmp as _);
            background(tmp_dc, cx, bgc); // personalized pattern / wallpaper backdrop (cached)
            fill_a(tmp_dc, full, dark, veil, 0);
            SelectObject(tmp_dc, old);
            next_h = bmp as isize;
        } else if !bmp.is_null() {
            DeleteObject(bmp as _);
        }
        if !tmp_dc.is_null() {
            DeleteDC(tmp_dc);
        }
        if next_h > 0 {
            APPS_BG.set((cx.w, cx.h, acc, bgc, next_h));
            APPS_KEY.set(akey);
            APPS_BG_EXTRA.set(extra);
            if cur.4 > 0 && cur.4 != next_h {
                DeleteObject(cur.4 as _);
            }
        }
    }
    APPS_BG.get().4
}

/// Blits the cached Apps background into `dst` (full screen rect for normal paints, exposed strip only for scroll-shift
/// frames). `dc` already carries the paint's clip region so only dirty pixels are written.
unsafe fn paint_apps_bg_rect(dc: HDC, cx: &Ctx, bgc: u32, dst: RECT, handle: isize) {
    if backdrop_glass() {
        return; // keep the per-pixel matte background glass, not the cached opaque wallpaper/veil
    }
    if handle > 0 {
        let src = CreateCompatibleDC(dc);
        if !src.is_null() {
            let old = SelectObject(src, handle as _);
            BitBlt(dc, dst.left, dst.top, dst.right - dst.left, dst.bottom - dst.top, src, dst.left, dst.top, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
        }
    } else {
        let full = RECT { left: 0, top: 0, right: cx.w, bottom: cx.h };
        let p = PERSON.get();
        let art = !p.desktop && p.pattern != 0;
        let veil = if p.blur_only { 96 } else { apps_veil_alpha(art, win81_blur_on()) };
        background(dc, cx, bgc);
        fill_a(dc, full, apps_bg_color(accent()), veil, 0);
    }
}

// ---------- small vector glyphs (GDI+ anti-aliased, explicit pen/brush lifetimes, ignore tile square-corner setting) ----------

unsafe fn with_gdip_pen(dc: HDC, col: u32, wpx: f32, f: impl FnOnce(*mut GpGraphics, *mut windows_sys::Win32::Graphics::GdiPlus::GpPen)) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let shared = crate::paint_g_for(dc);
    let mut own: *mut GpGraphics = null_mut();
    let g = if !shared.is_null() {
        shared
    } else if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() {
        return;
    } else {
        own
    };
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut p: *mut GpPen = null_mut();
    let argb = 0xFF00_0000 | (col & 255) << 16 | (col & 0xFF00) | (col >> 16 & 255);
    if GdipCreatePen1(argb, wpx.max(1.0), UnitPixel, &mut p) == 0 && !p.is_null() {
        f(g, p);
        GdipDeletePen(p);
    }
    if !own.is_null() {
        GdipDeleteGraphics(own);
    }
}

unsafe fn fill_disc(dc: HDC, rc: RECT, col: u32, alpha: u8) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let shared = crate::paint_g_for(dc);
    let mut own: *mut GpGraphics = null_mut();
    let g = if !shared.is_null() {
        shared
    } else if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() {
        return;
    } else {
        own
    };
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut br: *mut windows_sys::Win32::Graphics::GdiPlus::GpSolidFill = null_mut();
    let argb = ((alpha as u32) << 24) | (col & 255) << 16 | (col & 0xFF00) | (col >> 16 & 255);
    if GdipCreateSolidFill(argb, &mut br) == 0 && !br.is_null() {
        GdipFillEllipse(g, br as *mut windows_sys::Win32::Graphics::GdiPlus::GpBrush, rc.left as f32, rc.top as f32, (rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32);
        GdipDeleteBrush(br as *mut windows_sys::Win32::Graphics::GdiPlus::GpBrush);
    }
    if !own.is_null() {
        GdipDeleteGraphics(own);
    }
}

unsafe fn draw_desktop_monitor_glyph(dc: HDC, x: i32, y: i32, px: i32, scale: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLine, GdipDrawRectangleI};
    fill_a(dc, RECT { left: x, top: y, right: x + px, bottom: y + px }, WHITE, 30, 0);
    let (lft, t, rgt, btm) = (x + px * 12 / 100, y + px * 14 / 100, x + px * 88 / 100, y + px * 72 / 100);
    let cxm = (lft + rgt) / 2;
    with_gdip_pen(dc, WHITE, (1.9 * scale).max(1.5), move |g, p| {
        GdipDrawRectangleI(g, p, lft, t, rgt - lft, btm - t);
        GdipDrawLine(g, p, cxm as f32, btm as f32, cxm as f32, (y + px * 88 / 100) as f32);
        GdipDrawLine(g, p, (x + px * 28 / 100) as f32, (y + px * 88 / 100) as f32, (x + px * 72 / 100) as f32, (y + px * 88 / 100) as f32);
    });
}

unsafe fn draw_check(dc: HDC, cx: i32, cy: i32, r: i32, col: u32, wpx: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let (lx, ly) = (cx - r * 55 / 100, cy - r * 4 / 100);
    let (mx, my) = (cx - r * 14 / 100, cy + r * 40 / 100);
    let (tx, ty) = (cx + r * 58 / 100, cy - r * 44 / 100);
    with_gdip_pen(dc, col, wpx, |g, p| {
        GdipDrawLine(g, p, lx as f32, ly as f32, mx as f32, my as f32);
        GdipDrawLine(g, p, mx as f32, my as f32, tx as f32, ty as f32);
    });
}

unsafe fn draw_magnifier_glyph(dc: HDC, cx: i32, cy: i32, r: i32, col: u32, wpx: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawEllipse, GdipDrawLine};
    // Glass circle centered slightly up-left; handle starts ON its perimeter at 45 deg down-right.
    let rad = r * 60 / 100;
    let ccx = cx - r * 20 / 100;
    let ccy = cy - r * 20 / 100;
    let d = rad * 2;
    let (x0, y0) = (ccx + rad * 71 / 100, ccy + rad * 71 / 100);
    let (x1, y1) = (ccx + rad * 132 / 100, ccy + rad * 132 / 100);
    with_gdip_pen(dc, col, wpx, |g, p| {
        GdipDrawEllipse(g, p, (ccx - rad) as f32, (ccy - rad) as f32, d as f32, d as f32);
        GdipDrawLine(g, p, x0 as f32, y0 as f32, x1 as f32, y1 as f32);
    });
}

unsafe fn draw_pin_glyph(dc: HDC, cx: i32, cy: i32, r: i32, slash: bool) {
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let s = r * 42 / 100;
    // Pushpin head tilted 45 degrees (diamond) + needle.
    with_gdip_pen(dc, WHITE, (r as f32 * 0.20).max(1.4), |g, p| {
        let (x0, y0) = (cx - s, cy);
        let (x1, y1) = (cx, cy - s);
        let (x2, y2) = (cx + s, cy);
        let (x3, y3) = (cx, cy + s);
        GdipDrawLine(g, p, x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        GdipDrawLine(g, p, x1 as f32, y1 as f32, x2 as f32, y2 as f32);
        GdipDrawLine(g, p, x2 as f32, y2 as f32, x3 as f32, y3 as f32);
        GdipDrawLine(g, p, x3 as f32, y3 as f32, x0 as f32, y0 as f32);
        GdipDrawLine(g, p, (cx + s / 2) as f32, (cy - s / 2) as f32, (cx + s) as f32, (cy - s) as f32);
        GdipDrawLine(g, p, cx as f32, cy as f32, (cx - r * 55 / 100) as f32, (cy + r * 55 / 100) as f32);
    });
    if slash {
        with_gdip_pen(dc, WHITE, (r as f32 * 0.22).max(1.6), |g, p| {
            let d = r * 62 / 100;
            GdipDrawLine(g, p, (cx - d) as f32, (cy + d) as f32, (cx + d) as f32, (cy - d) as f32);
        });
    }
}

unsafe fn draw_resize_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let a = r * 52 / 100;
    let b = r * 22 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.20).max(1.5), |g, p| {
        for &(sx, sy) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
            let px = cx + sx * a;
            let py = cy + sy * a;
            GdipDrawLine(g, p, px as f32, py as f32, (px - sx * b) as f32, py as f32);
            GdipDrawLine(g, p, px as f32, py as f32, px as f32, (py - sy * b) as f32);
        }
    });
}

unsafe fn draw_taskbar_glyph(dc: HDC, cx: i32, cy: i32, r: i32, slash: bool) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLine, GdipDrawRectangleI};
    let w = r * 54 / 100;
    let top = cy - r * 12 / 100;
    let bot = cy + r * 50 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.19).max(1.4), |g, p| {
        GdipDrawRectangleI(g, p, (cx - w) as i32, top as i32, (w * 2) as i32, (bot - top) as i32);
        GdipDrawLine(g, p, (cx - w - r * 12 / 100) as f32, (bot + r * 20 / 100) as f32, (cx + w + r * 12 / 100) as f32, (bot + r * 20 / 100) as f32);
        GdipDrawLine(g, p, cx as f32, (top - r * 42 / 100) as f32, cx as f32, (top - r * 8 / 100) as f32);
        GdipDrawLine(g, p, (cx - r * 22 / 100) as f32, (top - r * 30 / 100) as f32, (cx + r * 22 / 100) as f32, (top - r * 30 / 100) as f32);
    });
    if slash {
        with_gdip_pen(dc, WHITE, (r as f32 * 0.22).max(1.6), |g, p| {
            let d = r * 62 / 100;
            GdipDrawLine(g, p, (cx - d) as f32, (cy + d) as f32, (cx + d) as f32, (cy - d) as f32);
        });
    }
}

unsafe fn draw_clear_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawArc, GdipDrawLine};
    let a = r * 56 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.20).max(1.5), |g, p| {
        GdipDrawArc(g, p, (cx - a) as f32, (cy - a) as f32, (2 * a) as f32, (2 * a) as f32, 35.0, 295.0);
        // Arrowhead at arc start (35 deg).
        let (hx, hy) = (cx + (a as f32 * 0.82) as i32, cy - (a as f32 * 0.57) as i32);
        GdipDrawLine(g, p, hx as f32, (hy - r * 22 / 100) as f32, hx as f32, hy as f32);
        GdipDrawLine(g, p, hx as f32, hy as f32, (hx - r * 22 / 100) as f32, hy as f32);
    });
}

unsafe fn draw_admin_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let w = r * 44 / 100;
    let top = cy - r * 48 / 100;
    let mid = cy + r * 6 / 100;
    let bot = cy + r * 52 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.19).max(1.4), |g, p| {
        // Shield outline + inner cross
        GdipDrawLine(g, p, cx as f32, top as f32, (cx + w) as f32, (top + r * 14 / 100) as f32);
        GdipDrawLine(g, p, (cx + w) as f32, (top + r * 14 / 100) as f32, (cx + w) as f32, mid as f32);
        GdipDrawLine(g, p, (cx + w) as f32, mid as f32, cx as f32, bot as f32);
        GdipDrawLine(g, p, cx as f32, bot as f32, (cx - w) as f32, mid as f32);
        GdipDrawLine(g, p, (cx - w) as f32, mid as f32, (cx - w) as f32, (top + r * 14 / 100) as f32);
        GdipDrawLine(g, p, (cx - w) as f32, (top + r * 14 / 100) as f32, cx as f32, top as f32);
        GdipDrawLine(g, p, cx as f32, (top + r * 12 / 100) as f32, cx as f32, (bot - r * 8 / 100) as f32);
        GdipDrawLine(g, p, (cx - w * 70 / 100) as f32, cy as f32, (cx + w * 70 / 100) as f32, cy as f32);
    });
}

unsafe fn draw_uninstall_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLine, GdipDrawRectangleI};
    let w = r * 40 / 100;
    let lid_y = cy - r * 30 / 100;
    let bot = cy + r * 48 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.19).max(1.4), |g, p| {
        // Lid + handle + bin body + two vertical ribs
        GdipDrawLine(g, p, (cx - w - r * 10 / 100) as f32, lid_y as f32, (cx + w + r * 10 / 100) as f32, lid_y as f32);
        GdipDrawLine(g, p, (cx - w / 2) as f32, (lid_y - r * 16 / 100) as f32, (cx + w / 2) as f32, (lid_y - r * 16 / 100) as f32);
        GdipDrawRectangleI(g, p, (cx - w) as i32, lid_y as i32, (w * 2) as i32, (bot - lid_y) as i32);
        GdipDrawLine(g, p, (cx - w / 3) as f32, (lid_y + r * 16 / 100) as f32, (cx - w / 3) as f32, (bot - r * 14 / 100) as f32);
        GdipDrawLine(g, p, (cx + w / 3) as f32, (lid_y + r * 16 / 100) as f32, (cx + w / 3) as f32, (bot - r * 14 / 100) as f32);
    });
}

unsafe fn draw_live_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLine, GdipDrawRectangleI};
    let w = r * 48 / 100;
    let h = r * 40 / 100;
    with_gdip_pen(dc, WHITE, (r as f32 * 0.19).max(1.4), |g, p| {
        GdipDrawRectangleI(g, p, cx - w, cy - h, w * 2, h * 2);
        GdipDrawLine(g, p, (cx - w * 55 / 100) as f32, (cy - h * 25 / 100) as f32, (cx + w * 55 / 100) as f32, (cy - h * 25 / 100) as f32);
        GdipDrawLine(g, p, (cx - w * 55 / 100) as f32, (cy + h * 25 / 100) as f32, (cx + w * 25 / 100) as f32, (cy + h * 25 / 100) as f32);
    });
}

unsafe fn draw_new_group_glyph(dc: HDC, cx: i32, cy: i32, r: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let arm = (r * 42 / 100).max(4);
    with_gdip_pen(dc, WHITE, (r as f32 * 0.21).max(1.6), |g, p| {
        GdipDrawLine(g, p, (cx - arm) as f32, cy as f32, (cx + arm) as f32, cy as f32);
        GdipDrawLine(g, p, cx as f32, (cy - arm) as f32, cx as f32, (cy + arm) as f32);
    });
}

/// Selected tile frame: accent border frame (stroke ~sc(4)) + accent square badge with white checkmark at top-right.
unsafe fn paint_selected_tile_overlay(dc: HDC, rc: RECT, accent: u32, scale: f32) {
    let l = |v: i32| rl(v, scale);
    let pad = l(2);
    let fr = RECT { left: rc.left - pad, top: rc.top - pad, right: rc.right + pad, bottom: rc.bottom + pad };
    // Drawn with square corners on purpose (8.1 selection frame is a crisp rectangle; `stroke_a` honors square style).
    let wpx = (l(4) as f32).max(2.0);
    let (lft, t, rgt, btm) = (fr.left, fr.top, fr.right, fr.bottom);
    with_gdip_pen(dc, accent, wpx, move |g, p| {
        use windows_sys::Win32::Graphics::GdiPlus::GdipDrawRectangleI;
        GdipDrawRectangleI(g, p, lft, t, rgt - lft, btm - t);
    });
    let b = l(28).max(18);
    let badge = RECT { left: rc.right - b + pad, top: rc.top - pad, right: rc.right + pad, bottom: rc.top - pad + b };
    fill(dc, badge, accent, 0);
    draw_check(dc, (badge.left + badge.right) / 2, (badge.top + badge.bottom) / 2, b * 36 / 100, WHITE, (scale * 2.3).max(1.6));
}

/// `Name group` box above a selected (or customize-mode) group (Shots 32/33: translucent light box, accent underline).
unsafe fn paint_name_group_box(dc: HDC, f: &Fonts, rc: RECT, gi: usize, title: &str, accent: u32, scale: f32) {
    fill_a(dc, rc, WHITE, 40, 0);
    fill(dc, RECT { left: rc.left, right: rc.right, top: rc.bottom - rl(2, scale).max(2), bottom: rc.bottom }, accent, 0);
    SelectObject(dc, f.get(15, 300, false));
    let tr = RECT { left: rc.left + rl(8, scale), right: rc.right - rl(8, scale), ..rc };
    if let Some(t) = renaming(gi) {
        text(dc, &t, tr, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let tw = text_size(dc, f.get(15, 300, false), &t).0;
        let x = (tr.left + tw).min(tr.right - 1);
        fill(dc, RECT { left: x, top: rc.top + rl(5, scale), right: x + rl(1, scale).max(1), bottom: rc.bottom - rl(5, scale) }, WHITE, 0);
    } else {
        let label = if title.is_empty() { t_name_group() } else { title };
        text(dc, label, tr, mix(WHITE, accent, 0.12), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }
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
    key: (i32, i32, i32, i32, u64, u32, u32, u32),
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
    key: (u8, usize, i32, u64, u32),
    ents: Vec<(i32, i32, u8, usize)>, // column, row, list, index (in column order)
    heads: Vec<(i32, i32, char)>,     // letter headings: column, row, letter
    focus: Vec<Act>,                  // keyboard focus list for `ents`, built once per layout instead of per frame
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
        if d.pinned[i] == DESKTOP_PIN_IDX {
            // 8.1's stock Desktop tile is the wide 2-column wallpaper tile (unless the user resized it explicitly).
            items.push((LIST_DESKTOP, 0, tile_size_or("desktop", TileSize::Wide)));
        } else {
            items.push((LIST_PINNED, i, tile_size(&Data::path_of(app))));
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
    // An active drag preview overrides saved cells for its target group only; nothing is persisted until drop.
    let preview = preview_positions(group);
    for (k, item) in items.iter().enumerate() {
        let Some(id) = item_pin_id(item) else { continue };
        let Some(&(_, col, row)) = preview.iter().find(|&&(pid, _, _)| pid == id) else { continue };
        let (w, h) = item.2.cells();
        if col >= 0 && row >= 0 && row + h <= rows {
            out[k] = (col, row);
            occupy(&mut occupied, col, row, w, h);
            settled[k] = true;
        }
    }
    for (k, item) in items.iter().enumerate() {
        if settled[k] {
            continue;
        }
        let Some(app) = d.item(item.0, item.1) else { continue };
        let saved = if item.0 == LIST_DESKTOP { tile_position(DESKTOP_PIN_PATH).or_else(|| tile_position("desktop")) } else { tile_position(&Data::path_of(app)) };
        let Some((saved_group, col, row)) = saved else { continue };
        let (w, h) = item.2.cells();
        let aligned = item.2 == TileSize::Small || row.rem_euclid(2) == 0;
        if saved_group == group && aligned && col >= 0 && col <= 1024 && row >= 0 && row + h <= rows && free(&occupied, col, row, w, h) {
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
fn build_apps(d: &Data, searching: bool, by_used: bool, rows: i32, admin_tools: bool) -> AppsLay {
    let n = if searching { d.results.len() } else { d.apps.len() };
    let mut seq: Vec<(u8, usize)> = Vec::with_capacity(n + 1);
    if searching {
        seq.extend((0..n).map(|k| (LIST_RESULTS, k)));
    } else if by_used {
        let mut k: Vec<(u32, usize)> = d.apps.iter().enumerate().map(|(i, a)| (uses(&a.0.to_lowercase()), i)).collect();
        k.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1))); // most launched first, the rest A to Z
        seq.push((LIST_DESKTOP, 0));
        seq.extend(k.into_iter().map(|x| (LIST_ALL, x.1)));
    } else {
        // Shot 1: Desktop sits alphabetically under D between C and E entries.
        seq.push((LIST_DESKTOP, 0));
        seq.extend((0..n).map(|k| (LIST_ALL, k)));
        seq.sort_by_cached_key(|&(list, i)| if list == LIST_DESKTOP { "desktop".to_string() } else { d.item(list, i).map(|a| a.0.to_lowercase()).unwrap_or_default() });
    }
    let mut lay = AppsLay { ents: Vec::with_capacity(n + 1), ..Default::default() };
    let (mut col, mut row, mut last) = (0i32, 0, '\0');
    for (list, i) in seq {
        let Some(app) = d.item(list, i) else { continue };
        if !crate::charms::settings::admin_tools_item_visible(list == LIST_DESKTOP, &String::from_utf16_lossy(&app.1), admin_tools) { continue; }
        if !searching && !by_used {
            let l = if list == LIST_DESKTOP { 'D' } else { letter_of(&app.0) };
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

/// Selecting an imported 8.1 style also adopts its measured default background and accent pair (like Windows 8.1
/// Personalize, where picking a swatch changes background + accent together). Built-in and Windows 8 styles keep the
/// current background/accent so independent color choices stay independent for them.
fn apply_style_defaults(mut next: i18n::style::Start81Personalization) -> i18n::style::Start81Personalization {
    if let Some((bg, accent)) = art_default_colors(next.pattern) {
        next.background = bg;
        next.accent = accent;
        return next;
    }
    if let Some(preview) = imported_id(next.pattern).filter(|id| (20_000..=22_200).contains(id)) {
        if let Some((bg, accent)) = super::start81dll::default_colors(preview) {
            next.background = bg;
            next.accent = accent;
        }
    }
    next
}

/// Applies one pane command to a value, with no persistence or drawing. Keeping this separate makes the independent
/// background / accent choices directly testable.
fn personalization_choice(mut p: i18n::style::Start81Personalization, n: u16) -> Option<i18n::style::Start81Personalization> {
    match n {
        n if (M_PATTERN..=M_PATTERN + i18n::style::Start81Personalization::MAX_PATTERN).contains(&n) => p.pattern = n - M_PATTERN,
        n if n >= M_PATTERN && imported_id(n - M_PATTERN).is_some() => p.pattern = n - M_PATTERN,
        n if (M_BACKGROUND..=M_BACKGROUND + 15).contains(&n) => p.background = PERSON_COLORS[(n - M_BACKGROUND) as usize],
        n if (M_ACCENT..=M_ACCENT + 15).contains(&n) => p.accent = PERSON_COLORS[(n - M_ACCENT) as usize],
        M_DESKTOP_BG => p.desktop = !p.desktop,
        M_BLUR_ONLY => p.blur_only = !p.blur_only,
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
        n if art_label(n).is_some() => return art_label(n).unwrap().to_string(),
        n if imported_id(n).is_some() => return if dll_pattern_available(n) { format!("Pattern {}", imported_id(n).unwrap()) } else { "Pattern".into() },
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
    // Same crisp vector circle-arrow back button as Charm Settings subpages (not a font chevron glyph).
    let scale = (sc(100) as f32 / 100.0).max(1.0);
    lit(dc, cx, Act::Model(M_PERSON_BACK), HK + 500, back, back.right - back.left);
    rings_draw(dc, &[back], WHITE, (1.5 * scale).max(1.2));
    with_gdip_pen(dc, WHITE, (2.0 * scale).max(1.6), |g, p| {
        use windows_sys::Win32::Graphics::GdiPlus::{GdipDrawLine, GdipDrawLines, GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap, LineCapRound, LineJoinRound, PointF};
        GdipSetPenStartCap(p, LineCapRound);
        GdipSetPenEndCap(p, LineCapRound);
        GdipSetPenLineJoin(p, LineJoinRound);
        let (chev, s0, s1) = crate::charms::draw::back_arrow_geom(((back.left + back.right) as f32) * 0.5, ((back.top + back.bottom) as f32) * 0.5, scale);
        let pts = [PointF { X: chev[0].0, Y: chev[0].1 }, PointF { X: chev[1].0, Y: chev[1].1 }, PointF { X: chev[2].0, Y: chev[2].1 }];
        GdipDrawLines(g, p, pts.as_ptr(), 3);
        GdipDrawLine(g, p, s0.0, s0.1, s1.0, s1.1);
    });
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
        let y2 = y + sc(60);
        let btoggle = RECT { left: inner.left, top: y2, right: inner.right, bottom: (y2 + sc(52)).min(cx.h - sc(12)) };
        if btoggle.bottom > btoggle.top + sc(20) {
            lit(dc, cx, Act::Model(M_BLUR_ONLY), HK + 701, btoggle, 0);
            let bcheck = RECT { left: btoggle.left, top: btoggle.top + sc(10), right: btoggle.left + sc(30), bottom: btoggle.top + sc(40) };
            fill(dc, bcheck, if p.blur_only { p.accent } else { mix(p.background, WHITE, 0.16) }, 0);
            SelectObject(dc, f.get(17, 400, true));
            if p.blur_only { text(dc, "\u{E73E}", bcheck, ink_on(p.accent), DT_CENTER); }
            SelectObject(dc, f.get(14, 400, false));
            text(dc, t!("Только размытие (стекло без фона и узора)", "Blur only (glass, no pattern or color)", ja: "ぼかしのみ（背景・模様なし）", pt: "Só desfoque (sem padrão ou cor)", zh: "仅模糊（无图案或纯色背景）"), RECT { left: bcheck.right + sc(12), top: btoggle.top, right: btoggle.right, bottom: btoggle.bottom }, WHITE, DT_LEFT | DT_WORDBREAK);
            hits.push((btoggle, Act::Model(M_BLUR_ONLY)));
            focus.push(Act::Model(M_BLUR_ONLY));
        }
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
    // Old line-drawn default styles removed per user direction; our 8 bundled art styles are the preset styles now.
    paint_pattern_grid(dc, cx, f, hits, focus, content, inner, &mut y, t!("Арт-стили", "Art styles", ja: "アートスタイル", pt: "Estilos artísticos", zh: "艺术风格"), &ART_PATTERNS, p);
    let imported = dll_patterns();
    if !imported.is_empty() {
        paint_pattern_grid(dc, cx, f, hits, focus, content, inner, &mut y, &format!("{} ({})", t!("Из вашего DLL", "From your DLL", ja: "DLL から", pt: "Da sua DLL", zh: "来自您的 DLL"), imported.len()), &imported, p);
    }
    RestoreDC(dc, saved);
    scroll_content(1, y + scroll - content.top);
}


unsafe fn paint_footer_arrow(dc: HDC, cx: &Ctx, lm: i32, h: i32, scale: f32, apps_view: bool, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    let a = if apps_view { Act::Back } else { Act::AllApps };
    let rc = footer_arrow_rect(lm, h, scale);
    lit(dc, cx, a, HK + 4, rc, rc.right - rc.left);
    rings_draw(dc, &[rc], WHITE, (1.5 * scale).max(1.2));
    use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
    let (x, y) = ((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2);
    let l = |v: i32| rl(v, scale);
    with_gdip_pen(dc, WHITE, (1.8 * scale).max(1.4), |g, p| {
        if apps_view {
            // Up arrow (back to Start from Apps).
            GdipDrawLine(g, p, x as f32, (y + l(7)) as f32, x as f32, (y - l(7)) as f32);
            GdipDrawLine(g, p, (x - l(5)) as f32, (y - l(2)) as f32, x as f32, (y - l(7)) as f32);
            GdipDrawLine(g, p, x as f32, (y - l(7)) as f32, (x + l(5)) as f32, (y - l(2)) as f32);
        } else {
            // Down arrow (open Apps from Start) — thin vertical arrow like Shot 2.
            GdipDrawLine(g, p, x as f32, (y - l(7)) as f32, x as f32, (y + l(7)) as f32);
            GdipDrawLine(g, p, (x - l(5)) as f32, (y + l(2)) as f32, x as f32, (y + l(7)) as f32);
            GdipDrawLine(g, p, x as f32, (y + l(7)) as f32, (x + l(5)) as f32, (y + l(2)) as f32);
        }
    });
    fring(dc, cx, focus.len(), rc);
    focus.push(a);
    v.push((footer_arrow_touch_rect(lm, h, scale), a));
}

fn t_size_label(s: TileSize) -> &'static str {
    match s {
        TileSize::Small => t8!("Мелкий", "Small", ja: "小", pt: "Pequeno", zh: "小"),
        TileSize::Medium => t8!("Средний", "Medium", ja: "中", pt: "Médio", zh: "中"),
        TileSize::Wide => t8!("Широкий", "Wide", ja: "横長", pt: "Largo", zh: "宽"),
        TileSize::Large => t8!("Крупный", "Large", ja: "大", pt: "Grande", zh: "大"),
    }
}

/// Bottom accent app bar (Shots 1/31/32/33) + optional inline Resize flyout above it. Pushes hit rects LAST so bar hits
/// always beat tiles/rows underneath; the bar strip absorber (`M_AB_BG`) prevents gap taps from reaching tiles below.
unsafe fn paint_group_bar_overlay(dc: HDC, cx: &Ctx, f: &Fonts, scale: f32, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>, mode: GroupBar) {
    let (w, h) = (cx.w, cx.h);
    let acc = accent();
    let blur = win81_blur_on();
    let items = group_bar_items(mode);
    let g = appbar_layout(w, h, scale, items.len());
    if blur {
        fill_a(dc, g.bar, acc, appbar_fill_alpha(true), 0);
    } else {
        fill(dc, g.bar, acc, 0);
    }
    v.push((g.bar, Act::Model(M_AB_BG)));
    let l = |x: i32| rl(x, scale);
    // Explain the choices in a one-line strip above the circles (labels stay short enough to fit the circles).
    let hint_rc = RECT { left: l(28), top: g.bar.top - l(30), right: (w - l(140)).max(l(228)).min(w - l(8)), bottom: g.bar.top - l(3) };
    fill_a(dc, hint_rc, acc, 215, l(6));
    SelectObject(dc, f.get(11, 500, false));
    text(dc, &group_bar_hint(mode, super::start::group_pick_count()), RECT { left: hint_rc.left + l(10), right: hint_rc.right - l(8), ..hint_rc }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

    for (i, (code, label)) in items.iter().enumerate() {
        let c = g.circles[i];
        if cx.over == Some(Act::Model(*code)) {
            fill_a(dc, c, WHITE, 52, c.right - c.left);
        }
        let sym = match *code {
            M_AB_GRP_ONLY => "-",
            M_AB_GRP_TILES | M_AB_GRP_CANCEL => "×",
            M_AB_GRP_NAME => "Aa",
            _ => "+",
        };
        SelectObject(dc, f.get(if sym == "Aa" { 15 } else { 22 }, 500, false));
        text(dc, sym, c, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        rings_draw(dc, &[c], WHITE, (1.5 * scale).max(1.2));
        SelectObject(dc, f.get(11, 400, false));
        text(dc, label, g.labels[i], WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        let act = Act::Model(*code);
        fring(dc, cx, focus.len(), c);
        focus.push(act);
        v.push((g.cells[i], act));
    }

    // Right-aligned Customize circle (same as the ordinary app bar).
    fill_disc(dc, g.cust_circle, WHITE, 255);
    let sq = l(8);
    let gap = l(2);
    let total = 2 * sq + gap;
    let x0 = (g.cust_circle.left + g.cust_circle.right) / 2 - total / 2;
    let y0 = (g.cust_circle.top + g.cust_circle.bottom) / 2 - total / 2;
    for (dx, dy) in [(0, 0), (sq + gap, 0), (0, sq + gap), (sq + gap, sq + gap)] {
        fill(dc, RECT { left: x0 + dx, top: y0 + dy, right: x0 + dx + sq, bottom: y0 + dy + sq }, acc, 0);
    }
    SelectObject(dc, f.get(11, 400, false));
    text(dc, t_customize(), g.cust_label, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    rings_draw(dc, &[g.cust_circle], WHITE, (1.5 * scale).max(1.2));
    fring(dc, cx, focus.len(), g.cust_circle);
    focus.push(Act::Model(M_AB_CUSTOMIZE));
    v.push((g.cust_cell, Act::Model(M_AB_CUSTOMIZE)));
}

unsafe fn paint_appbar_overlay(dc: HDC, cx: &Ctx, f: &Fonts, scale: f32, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    if let Some(mode) = GROUP_BAR.get() {
        paint_group_bar_overlay(dc, cx, f, scale, v, focus, mode);
        return;
    }
    let bh = appbar_height(cx.h, scale);
    paint_appbar_overlay_at(dc, cx, f, scale, cx.h - bh, bh, v, focus);
}

unsafe fn paint_appbar_overlay_at(dc: HDC, cx: &Ctx, f: &Fonts, scale: f32, top: i32, bh: i32, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    let w = cx.w;
    let acc = accent();
    let blur = win81_blur_on();
    let input = bar_input_now(SEL_APPS.get());
    let cmds = bar_commands(&input, CUSTOMIZE_MODE.get());
    let g = appbar_layout_with_bh(w, top, bh, scale, cmds.len());
    if blur {
        fill_a(dc, g.bar, acc, appbar_fill_alpha(true), 0); // accent-dominant glass over the blurred wallpaper already drawn
    } else {
        fill(dc, g.bar, acc, 0); // pure accent solid when Windows blur is off
    }
    // 1) Absorber first (lowest priority within the bar, still above everything painted earlier).
    v.push((g.bar, Act::Model(M_AB_BG)));

    // 2) Inline Resize strip above the bar (no native popup, no Start close).
    if SIZE_MENU_OPEN.get() {
        let l = |x: i32| rl(x, scale);
        let left = g.cells.first().map(|c| c.left).unwrap_or(l(28));
        let cw = l(92);
        let strip = RECT { left, top: g.bar.top - l(96), right: left + 4 * cw, bottom: g.bar.top - l(4) };
        fill_a(dc, strip, acc, if blur { 240 } else { 255 }, 0);
        stroke_a(dc, strip, WHITE, 110, 0, 1.0);
        v.push((strip, Act::Model(M_AB_BG)));
        let cur_now = SEL_KEYS.with_borrow(|k| k.first().cloned()).map(|k| if k == DESKTOP_PIN_PATH { tile_size_or("desktop", TileSize::Wide) } else { tile_size(&k) });
        for (i, s) in TILE_SIZES.iter().enumerate() {
            let cell = RECT { left: strip.left + i as i32 * cw, top: strip.top, right: strip.left + (i as i32 + 1) * cw, bottom: strip.bottom };
            let chosen = cur_now == Some(*s);
            if chosen {
                fill_a(dc, cell, WHITE, 42, 0);
            }
            let sq = l(16).max(10);
            let gx = (cell.left + cell.right) / 2 - sq / 2;
            let gy = strip.top + l(12);
            let icon_rc = match s {
                TileSize::Small => RECT { left: gx + sq / 4, top: gy, right: gx + sq * 3 / 4, bottom: gy + sq },
                TileSize::Medium => RECT { left: gx, top: gy, right: gx + sq, bottom: gy + sq },
                TileSize::Wide => RECT { left: gx, top: gy + sq / 5, right: gx + sq, bottom: gy + sq * 4 / 5 },
                TileSize::Large => RECT { left: gx, top: gy - sq / 8, right: gx + sq, bottom: gy + sq * 9 / 8 },
            };
            let b = CreateSolidBrush(WHITE);
            FrameRect(dc, &icon_rc, b);
            DeleteObject(b as _);
            SelectObject(dc, f.get(11, 400, false));
            text(dc, t_size_label(*s), RECT { top: gy + sq + l(4), ..cell }, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let act = Act::Model(M_AB_SIZE0 + i as u16);
            v.push((cell, act));
            focus.push(act);
        }
    }

    // 2b) Inline Custom Live Tile strip above the bar (2 rows x 5 cols).
    if LIVE_MENU_OPEN.get() {
        let l = |x: i32| rl(x, scale);
        let live_pos = cmds.iter().position(|c| *c == BarCmd::CustomLive).unwrap_or(0);
        let cols = 5i32;
        let rows = 2i32;
        let cw = l(104);
        let ch = l(46);
        let left = g.cells.get(live_pos).map(|c| c.left).unwrap_or(l(28)).min((w - cols * cw - l(12)).max(l(12)));
        let strip = RECT { left, top: g.bar.top - rows * ch - l(4), right: left + cols * cw, bottom: g.bar.top - l(4) };
        fill_a(dc, strip, acc, if blur { 240 } else { 255 }, 0);
        stroke_a(dc, strip, WHITE, 110, 0, 1.0);
        v.push((strip, Act::Model(M_AB_BG)));
        let labels = [
            t8!("Сейчас играет", "Now Playing"),
            t8!("Галерея", "Pictures"),
            t8!("Часы", "Clock"),
            t8!("Календарь", "Calendar"),
            t8!("CPU / RAM", "Sys Monitor"),
            t8!("Батарея", "Battery"),
            t8!("Диск C:", "Storage"),
            t8!("Сеть", "Network"),
            t8!("Вкл / Выкл", "On / Off"),
            t8!("Сбросить", "Clear"),
        ];
        for (i, lbl) in labels.iter().enumerate() {
            let col = (i as i32) % cols;
            let row = (i as i32) / cols;
            let cell = RECT {
                left: strip.left + col * cw,
                top: strip.top + row * ch,
                right: strip.left + (col + 1) * cw,
                bottom: strip.top + (row + 1) * ch,
            };
            let act = Act::Model(M_AB_LIVE0 + i as u16);
            if cx.over == Some(act) {
                fill_a(dc, cell, WHITE, 48, 0);
            }
            SelectObject(dc, f.get(12, 400, false));
            text(dc, lbl, cell, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            v.push((cell, act));
            focus.push(act);
        }
    }

    // 3) Command circles + labels (drawn with one shared ring pen pass for all circles).
    let mut ring_rects: Vec<RECT> = g.circles.clone();
    for (i, cmd) in cmds.iter().enumerate() {
        let c = g.circles[i];
        if cx.over == Some(Act::Model(bar_cmd_code(*cmd))) {
            fill_a(dc, c, WHITE, 52, c.right - c.left);
        }
    }
    for (i, cmd) in cmds.iter().enumerate() {
        let c = g.circles[i];
        let (mx, my, r) = ((c.left + c.right) / 2, (c.top + c.bottom) / 2, (c.right - c.left) / 2);
        match cmd {
            BarCmd::PinStart => draw_pin_glyph(dc, mx, my, r, false),
            BarCmd::UnpinStart => draw_pin_glyph(dc, mx, my, r, true),
            BarCmd::Resize => draw_resize_glyph(dc, mx, my, r),
            BarCmd::NewGroup => draw_new_group_glyph(dc, mx, my, r),
            BarCmd::CustomIcon => draw_live_glyph(dc, mx, my, r),
            BarCmd::ResetIcon => draw_clear_glyph(dc, mx, my, r),
            BarCmd::CustomLive => draw_live_glyph(dc, mx, my, r),
            BarCmd::PinTaskbar => draw_taskbar_glyph(dc, mx, my, r, false),
            BarCmd::UnpinTaskbar => draw_taskbar_glyph(dc, mx, my, r, true),
            BarCmd::RunAdmin => draw_admin_glyph(dc, mx, my, r),
            BarCmd::Uninstall => draw_uninstall_glyph(dc, mx, my, r),
            BarCmd::ClearSelection => draw_clear_glyph(dc, mx, my, r),
        }
        SelectObject(dc, f.get(11, 400, false));
        text(dc, bar_cmd_label(*cmd), g.labels[i], WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        let act = Act::Model(bar_cmd_code(*cmd));
        fring(dc, cx, focus.len(), c);
        focus.push(act);
        v.push((g.cells[i], act));
    }
    // 3b) Selection count badge between the left commands and right-aligned Customize.
    if !CUSTOMIZE_MODE.get() && input.count > 0 {
        let l = |x: i32| rl(x, scale);
        let count_left = g.cells.last().map(|c| c.right + l(12)).unwrap_or(l(28));
        let count_right = g.cust_cell.left - l(12);
        if count_right - count_left >= l(76) {
            let label = if EN_LABELS.get() || !t!("ru", "en").eq("ru") {
                format!("{} selected", input.count)
            } else {
                format!("Выбрано: {}", input.count)
            };
            let badge = RECT { left: count_left, top: g.bar.top, right: count_right, bottom: g.bar.bottom };
            SelectObject(dc, f.get(13, 500, false));
            text(dc, &label, badge, WHITE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
    }
    // 4) Right-aligned Customize: solid white filled circle + accent 4-square glyph + white label (Shots 1/32/33).
    fill_disc(dc, g.cust_circle, WHITE, 255);
    {
        let l = |x: i32| rl(x, scale);
        let sq = l(8);
        let gap = l(2);
        let total = 2 * sq + gap;
        let x0 = (g.cust_circle.left + g.cust_circle.right) / 2 - total / 2;
        let y0 = (g.cust_circle.top + g.cust_circle.bottom) / 2 - total / 2;
        for (dx, dy) in [(0, 0), (sq + gap, 0), (0, sq + gap), (sq + gap, sq + gap)] {
            fill(dc, RECT { left: x0 + dx, top: y0 + dy, right: x0 + dx + sq, bottom: y0 + dy + sq }, acc, 0);
        }
    }
    SelectObject(dc, f.get(11, 400, false));
    text(dc, t_customize(), g.cust_label, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    ring_rects.push(g.cust_circle);
    // Draw all thin white command rings in one pass (after glyphs so rings sit cleanly on top edges).
    rings_draw(dc, &ring_rects, WHITE, (1.5 * scale).max(1.2));
    fring(dc, cx, focus.len(), g.cust_circle);
    focus.push(Act::Model(M_AB_CUSTOMIZE));
    v.push((g.cust_cell, Act::Model(M_AB_CUSTOMIZE)));
}

fn rect_covers(o: &RECT, i: &RECT) -> bool {
    o.left <= i.left && o.top <= i.top && o.right >= i.right && o.bottom >= i.bottom
}

fn rc_overlaps(a: &RECT, b: &RECT) -> bool {
    a.right > b.left && a.left < b.right && a.bottom > b.top && a.top < b.bottom
}

/// Restores only the stationary Home backdrop exposed by a horizontal tile-body shift.
unsafe fn home_background_rect(dc: HDC, cx: &Ctx, bgc: u32, rc: RECT) {
    let saved = SaveDC(dc);
    IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
    background(dc, cx, bgc);
    RestoreDC(dc, saved);
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let _profile = start_profile::span(start_profile::Phase::Win81);
    if drain_desktop_bg() {
        HOME_SHIFT.set(None);
    }
    let (w, h) = (cx.w, cx.h);
    let screen_rc = RECT { left: 0, top: 0, right: w, bottom: h };
    let bgc = bg_color();
    let dim = mix(WHITE, bgc, 0.32);
    // Dirty clip of this paint: skip per-tile / per-row GDI+ drawing for items outside it (hover and lifted-sprite moves
    // invalidate only a small rectangle). Hit rects and keyboard focus lists are still populated identically.
    let mut paint_clip: RECT = std::mem::zeroed();
    if GetClipBox(dc, &mut paint_clip) == 0 || paint_clip.right <= paint_clip.left || paint_clip.bottom <= paint_clip.top {
        paint_clip = RECT { left: 0, top: 0, right: w, bottom: h };
    }
    let in_dirty = |r: &RECT| r.right > paint_clip.left && r.left < paint_clip.right && r.bottom > paint_clip.top && r.top < paint_clip.bottom;
    if item_launching() {
        // Windows 8.1 launch flip: pure Start background + 3D Y-axis card flip (60 FPS on GPU when active, GDI fallback otherwise).
        invalidate_scroll_reuse();
        if (super::host::has_opaque_gpu() || super::host::alpha_gpu_steady()) && try_gpu_launch_flip(cx, f) {
            return (Vec::new(), Vec::new(), 4);
        }
        paint_item_launch(dc, cx, f);
        return (Vec::new(), Vec::new(), 4);
    }
    let voff = view_slide_offset();
    let vswipe_vis = view_swipe_visual_active();
    let searching = !d.query.is_empty();
    let apps_view = !searching && cx.view == View::AllApps;
    let apps_mode = searching || apps_view;
    if !apps_mode {
        // Home may shift the old pixels below. Its background is painted only after that decision, never before the blit.
        APPS_SHIFT.set(None);
    } else {
        HOME_SHIFT.set(None);
    }
    let mut v: Vec<(RECT, Act)> = Vec::with_capacity(512);
    let mut focus: Vec<Act> = Vec::with_capacity(512);
    if APPS_MODE.replace(apps_mode) != apps_mode && !i18n::style::reduce_motion() && !vswipe_vis {
        SWITCH.set(Some(std::time::Instant::now()));
    }
    let slide = if apps_mode && !vswipe_vis {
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
    let scale = sc(100) as f32 / 100.0;
    let bar_open = appbar_open();
    let gpu_eligible = (super::host::has_opaque_gpu() || super::host::alpha_gpu_steady())
        && !personalizing()
        && !item_launching()
        && !SORT_MENU_OPEN.get()
        && !cx.user
        && !cx.power;

    // ---- the body: the Apps view or the results (columns of rows), else the tile groups
    if searching || apps_view {
        let top = sc(LIST_TOP);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let tiles_cfg = crate::charms::settings::tiles_flags();
        let (colw, rowh) = (sc(COL_W), sc(crate::charms::settings::apps_row_pitch(tiles_cfg.more_apps)));
        let rows = ((foot_top - top) / rowh).max(2);
        let by_used = apps_view && SORT.get() == 1;
        let n = if searching { d.results.len() } else { d.apps.len() };
        let key = (if searching { 2 } else { by_used as u8 }, n, rows, d.serial, (rowh as u32) | ((tiles_cfg.admin_tools as u32) << 24));
        let mut lay = LAY.take();
        if lay.key != key || (lay.ents.is_empty() && n > 0) {
            let _profile = start_profile::span(start_profile::Phase::Layout81);
            lay = build_apps(d, searching, by_used, rows, tiles_cfg.admin_tools);
            lay.key = key;
            lay.focus = lay.ents.iter().map(|e| Act::Item(e.2, e.3)).collect();
        }
        let content_w = lm + lay.ncols * colw + lm / 2;
        if let Some(letter) = JUMP.take() {
            if let Some(position) = lay.jump_position(letter, colw, content_w - w) {
                scroll_to(0, position);
            }
        }
        let scroll = scroll_area(0, area, true);
        if gpu_eligible {
            if let Some(cols) = try_gpu_apps(dc, cx, d, f, &lay, searching, apps_view, scroll, slide, voff, bgc, lm, rm, top, foot_top, colw, rowh, content_w, scale, &mut v, &mut focus) {
                LAY.set(lay);
                super::host::mark_gpu_frame_presented();
                return (v, focus, cols);
            }
        }
        // Blit-scroll reuse: when only `scroll` moved since a complete Apps body paint, shift MEM's already-drawn body
        // horizontally with one BitBlt and redraw only the newly exposed column strip. Hit rects and focus list are still
        // built identically below; only GDI icon/text/hover draws are skipped outside the exposed strip.
        let body_box = RECT { left: area.left, top: area.top, right: area.right, bottom: foot_top - sc(2) };
        let clip_covers_body = rect_covers(&paint_clip, &body_box);
        let bg_h = if backdrop_glass() { 0 } else { apps_bg_bitmap(dc, cx, bgc) };
        let bg_key = (cx.w, cx.h, accent(), bgc, APPS_KEY.get());
        let plain_chrome = n > 0
            && !bar_open
            && !SORT_MENU_OPEN.get()
            && !alphabet_open()
            && !personalizing()
            && !item_launching()
            && !cx.user
            && GROUP_BAR.get().is_none()
            && lifted().is_none()
            && slide == 0
            && voff == 0;
        let mut shift_strip: Option<RECT> = None;
        let mut shift_blt: Option<(i32, i32, i32)> = None; // (dst_x, src_x, w) at body_box.top..body_box.bottom
        // `apps_bg_bitmap` composites `background()` under a translucent veil (`veil < 255`), so self-blitting `dc`
        // horizontally is exact only when the underlying backdrop is spatially uniform (`pattern == 0` plain solid).
        let uniform_apps_bg = !backdrop_glass() && !PERSON.get().blur_only && !PERSON.get().desktop && !see_through() && PERSON.get().pattern == 0;
        if plain_chrome && !icons_pending() && super::hv_idle() && clip_covers_body && uniform_apps_bg {
            if let Some(prev) = APPS_SHIFT.get() {
                let geo = (body_box.left, body_box.top, body_box.right, body_box.bottom);
                if prev.full
                    && prev.key == key
                    && prev.geo == geo
                    && prev.colw == colw
                    && prev.rowh == rowh
                    && prev.lm == lm
                    && prev.focus == cx.focus
                    && prev.over == cx.over
                    && prev.bg_h == bg_h
                    && prev.bg_h > 0
                    && prev.bg_key == bg_key
                {
                    if let Some((s, dst_x, src_x, blt_w)) = winrust_common::scroll::hscroll_shift(geo, prev.scroll, scroll) {
                        shift_strip = Some(RECT { left: s.0, top: s.1, right: s.2, bottom: s.3 });
                        shift_blt = Some((dst_x, src_x, blt_w));
                    }
                }
            }
        }
        let mut next_full_body = clip_covers_body;
        if let (Some((dst_x, src_x, blt_w)), Some(strip)) = (shift_blt, shift_strip) {
            let hgt = body_box.bottom - body_box.top;
            let sg = crate::paint_g_for(dc);
            if !sg.is_null() {
                use windows_sys::Win32::Graphics::GdiPlus::{FlushIntentionFlush, GdipFlush};
                GdipFlush(sg, FlushIntentionFlush);
            }
            GdiFlush();
            if BitBlt(dc, dst_x, body_box.top, blt_w, hgt, dc, src_x, body_box.top, SRCCOPY) != 0 {
                GdiFlush();
                paint_apps_bg_rect(dc, cx, bgc, strip, bg_h);
            } else {
                shift_strip = None; // self-BitBlt failed: redraw the whole body into MEM instead
            }
        }
        if shift_strip.is_none() {
            paint_apps_bg_rect(dc, cx, bgc, screen_rc, bg_h);
            next_full_body = clip_covers_body;
        }
        let draw_clip = shift_strip.unwrap_or(paint_clip);
        let ipx = sc(26); // ~39 physical px icons (spec: 40x40-ish)
        let rc_of = |col: i32, row: i32| {
            let x = lm + col * colw - scroll + slide;
            RECT { left: x, top: top + row * rowh + voff, right: x + colw - sc(12), bottom: top + (row + 1) * rowh + voff - sc(2) }
        };
        let hit_clip = if voff != 0 { area } else { screen_rc };
        let body_clip = SaveDC(dc);
        IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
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
            // Hit box spans the full column pitch and row height (contiguous with neighbours, no overlap); drawing
            // still uses `rc` with its visual 12px right inset. Device clicks at x=1341 (the old 1332..1350 strip)
            // now activate the row instead of falling through to None.
            push_clipped(&mut v, apps_row_hit_rect(rc), hit_clip, a);
            if shift_strip.is_some() {
                if !rc_overlaps(&draw_clip, &rc) { continue; }
            } else if !in_dirty(&rc) {
                continue; // outside dirty clip: keep hit rect above, skip GDI+ hover / icon / text drawing
            }
            let key = selection_key_of(d, a);
            let selected = key.as_deref().is_some_and(|k| sel_for_path(k));
            if selected {
                // Full row accent fill highlight + white checkmark at right (Shots 1/31).
                fill_a(dc, rc, accent(), 255, 0);
            } else {
                lit(dc, cx, a, HK + 100_000 + e.2 as i32 * 1_000_000 + e.3 as i32, rc, 0);
            }
            if cx.focus == k && focus_shown() {
                stroke_a(dc, rc, WHITE, 220, 0, sc(2) as f32);
            }
            if e.2 == LIST_DESKTOP {
                draw_desktop_monitor_glyph(dc, rc.left + sc(6), (rc.top + rc.bottom - ipx) / 2, ipx, scale);
            } else {
                icon_at(dc, &app.1, rc.left + sc(6), (rc.top + rc.bottom - ipx) / 2, ipx);
            }
            let label: &str = if e.2 == LIST_DESKTOP { t8!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面") } else { app.0.as_str() };
            let fg = if bar_open && !selected { mix(WHITE, apps_bg_color(accent()), 0.28) } else { WHITE };
            SelectObject(dc, f.get(14, 400, false));
            text(dc, label, RECT { left: rc.left + sc(44), right: rc.right - sc(30), ..rc }, fg, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            if selected {
                draw_check(dc, rc.right - sc(18), (rc.top + rc.bottom) / 2, sc(9).max(5), WHITE, (scale * 2.1).max(1.6));
            }
        }
        if let Some(e) = lay.ents.get(cx.focus) {
            let rc = rc_of(e.0, e.1);
            if voff == 0 {
                keep_in_view(cx, cx.focus, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
            }
        }
        if !lay.heads.is_empty() {
            let first = lay.heads.partition_point(|head| head.0 < lo);
            for (index, &(col, row, letter)) in lay.heads.iter().enumerate().skip(first).take_while(|(_, head)| head.0 <= hi) {
                let rect = rc_of(col, row);
                if rect.right <= 0 || rect.left >= w { continue; }
                let action = Act::Model(A_HEAD + index as u16);
                push_clipped(&mut v, rect, hit_clip, action);
                if shift_strip.is_some() {
                    if !rc_overlaps(&draw_clip, &rect) { continue; }
                } else if !in_dirty(&rect) { continue; }
                lit(dc, cx, action, HK + 200 + index as i32, rect, 0);
                SelectObject(dc, f.get(20, 300, false));
                text(dc, &letter.to_string(), RECT { left: rect.left + sc(6), ..rect }, pastel_accent(accent()), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
        }
        if n == 0 {
            SelectObject(dc, f.get(16, 300, false));
            text(dc, t_none(), RECT { left: lm, top, right: w - rm, bottom: top + rowh }, dim, DT_LEFT);
        }
        RestoreDC(dc, body_clip);
        scroll_content(0, content_w);
        focus.extend_from_slice(&lay.focus);
        LAY.set(lay);
        APPS_SHIFT.set(Some(AppsShiftPrev {
            key,
            scroll,
            geo: (body_box.left, body_box.top, body_box.right, body_box.bottom),
            colw,
            rowh,
            lm,
            focus: cx.focus,
            over: cx.over,
            bg_h,
            bg_key,
            full: next_full_body && plain_chrome && !icons_pending() && super::hv_idle(),
        }));
        if searching {
            let (y0, y1) = (sc(HEAD + 2), sc(HEAD + 2 + BTN));
            SelectObject(dc, f.get(16, 300, false));
            text(dc, &format!("{} ({})", t_apps(), d.results.len()), RECT { left: lm, top: y0, right: w / 2, bottom: y1 }, dim, DT_LEFT);
        }
    } else {
        // home: the tile groups
        let tiles_cfg = crate::charms::settings::tiles_flags();
        let (step_l, gap_l) = crate::charms::settings::tile_grid(tiles_cfg.more_tiles);
        let step = sc(step_l);
        let gap = sc(gap_l);
        let zone_top = sc(HEAD) + sc(CAP);
        let avail = foot_top - zone_top;
        let rows = home_rows(avail, step, gap, tiles_cfg.more_tiles);
        let content_h = rows * step - gap;
        let ty = zone_top + ((avail - content_h) / 2).max(0);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let scroll = scroll_area(0, area, true);

        // The layout (sizes, packing, groups and free cells) is kept between paints. A position / caption revision
        // invalidates it immediately; tile sizes are also compared every 400 ms because they live in the shared core.
        let key = (rows, ty, lm, step, (fnv(&d.pinned, &d.used) ^ (tiles_ver() as u64) << 40) ^ (desktop_hidden() as u64) << 41, positions_ver(), groups_ver(), drag_ver());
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
                let layout_cols = drag_group_layout_cols(gi, ncols);
                let width = layout_cols.max(1) * step - gap;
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
        scroll_content(0, lay.end + lm / 2);

        if gpu_eligible && try_gpu_home(dc, cx, d, f, &lay, scroll, voff, bgc, lm, rm, ty, foot_top, step, gap, scale, &mut v, &mut focus) {
            lift_scroll(0);
            HOME.set(lay);
            super::host::mark_gpu_frame_presented();
            return (v, focus, 1);
        }

        let named_groups = lay.caps.iter().filter(|cap| cap.group.is_some()).count();
        let sel_keys = if bar_open { SEL_KEYS.with_borrow(|k| k.clone()) } else { Vec::new() };
        let max_group = lay.groups.iter().map(|g| g.group).max().map_or(0, |m| m + 1);
        let mut group_has_sel = vec![false; max_group.max(1)];
        for p in &lay.placed {
            if p.group == usize::MAX || p.group >= group_has_sel.len() {
                continue;
            }
            if selection_key_of(d, p.a).is_some_and(|k| sel_has(&sel_keys, &k)) {
                group_has_sel[p.group] = true;
            }
        }

        // Home gets the same retained-pixel scrolling as Apps: shift the last complete tile body and redraw only the
        // exposed strip. Any live-face turn, hover/fade, pending icon, overlay or layout change takes the full path.
        let body_box = RECT { left: area.left, top: area.top, right: area.right, bottom: foot_top - sc(2) };
        let clip_covers_body = rect_covers(&paint_clip, &body_box);
        let plain_chrome = !bar_open
            && !personalizing()
            && !item_launching()
            && !cx.user
            && !cx.power
            && !SORT_MENU_OPEN.get()
            && !alphabet_open()
            && GROUP_BAR.get().is_none()
            && lifted().is_none()
            // A plain finger press has no pixels of its own: keep blit-scrolling during the drag, as Apps already does.
            // Hold-selection and tile lifting still take the full path through the guards above.
            && voff == 0
            && !super::livetile::turning_now();
        let mut shift_strip: Option<RECT> = None;
        let mut shift_blt: Option<(i32, i32, i32)> = None;
        // Self-blitting `dc` horizontally shifts the backdrop between/around tiles too, so it is exact only when the
        // backdrop inside `body_box` is spatially uniform (plain solid `pattern == 0`, not art/DLL/wallpaper/glass/own-blur).
        let uniform_home_bg = !backdrop_glass() && !PERSON.get().blur_only && !PERSON.get().desktop && !see_through() && PERSON.get().pattern == 0;
        if plain_chrome && !icons_pending() && super::hv_idle() && clip_covers_body && uniform_home_bg {
            if let Some(prev) = HOME_SHIFT.get() {
                let geo = (body_box.left, body_box.top, body_box.right, body_box.bottom);
                if prev.full && prev.key == lay.key && prev.geo == geo && prev.focus == cx.focus && prev.focus_mark == focus_shown() && prev.over == cx.over && prev.bgc == bgc && prev.accent == accent() {
                    if let Some((s, dst_x, src_x, blt_w)) = winrust_common::scroll::hscroll_shift(geo, prev.scroll, scroll) {
                        shift_strip = Some(RECT { left: s.0, top: s.1, right: s.2, bottom: s.3 });
                        shift_blt = Some((dst_x, src_x, blt_w));
                    }
                }
            }
        }
        if let (Some((dst_x, src_x, blt_w)), Some(strip)) = (shift_blt, shift_strip) {
            let sg = crate::paint_g_for(dc);
            if !sg.is_null() {
                GdipFlush(sg, FlushIntentionFlush);
            }
            GdiFlush();
            if BitBlt(dc, dst_x, body_box.top, blt_w, body_box.bottom - body_box.top, dc, src_x, body_box.top, SRCCOPY) != 0 {
                GdiFlush();
                #[cfg(test)]
                HOME_SCROLL_BLITS.set(HOME_SCROLL_BLITS.get() + 1);
                home_background_rect(dc, cx, bgc, strip);
            } else {
                shift_strip = None;
            }
        }
        if shift_strip.is_none() {
            background(dc, cx, bgc);
        }
        let draw_clip = shift_strip.unwrap_or(paint_clip);
        let hit_clip = if voff != 0 { area } else { screen_rc };
        let body_clip = SaveDC(dc);
        IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
        if let Some(strip) = shift_strip {
            // An item crossing the strip must not blend its retained half a second time (notably caption glyphs).
            IntersectClipRect(dc, strip.left, strip.top, strip.right, strip.bottom);
        }
        for cap in &lay.caps {
            let l = cap.x - scroll;
            if l + cap.w <= 0 || l >= w {
                continue;
            }
            let rect = RECT { left: l, top: ty - sc(CAP) + voff, right: l + cap.w, bottom: ty - sc(4) + voff };
            let draw_cap = if shift_strip.is_some() { rc_overlaps(&draw_clip, &rect) } else { in_dirty(&rect) };
            if let Some(gi) = cap.group {
                if GROUP_BAR.get() == Some(GroupBar::Caption(gi)) {
                    stroke_a(dc, rect, WHITE, 235, sc(4), sc(2) as f32);
                }
                if bar_open && (CUSTOMIZE_MODE.get() || group_has_sel.get(gi).copied().unwrap_or(false)) {
                    // Name group inline edit box above selected group (or all groups in Customize mode).
                    let box_rc = RECT { left: l, top: rect.top - sc(2), right: (l + cap.w.min(sc(267))).min(w), bottom: rect.bottom };
                    paint_name_group_box(dc, f, box_rc, gi, "", accent(), scale);
                    push_clipped(&mut v, box_rc, hit_clip, Act::Model(M_GROUP + gi as u16));
                    continue;
                }
                let default = if named_groups > 1 && gi > 0 { format!("{} {}", t_pinned(), gi + 1) } else { t_pinned().to_string() };
                if draw_cap {
                    SelectObject(dc, f.get(16, 300, false));
                    group_caption(dc, cx, f.get(16, 300, false), rect, gi, &cap.title, &default, dim);
                }
                push_clipped(&mut v, rect, hit_clip, Act::Model(M_GROUP + gi as u16));
            } else if draw_cap {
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
                let mut r = RECT { left: hl, top: ty + voff, right: hl + hint_w, bottom: ty + 3 * step + voff };
                let wh = wide(hint);
                DrawTextW(dc, wh.as_ptr(), -1, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
        }
        // A cross-group drag previews its landing cell inside the target group; same-group previews use the lifted tile's
        // own placed slot (drawn as `lift_slot` in the loop below).
        if let Some(ph) = cross_group_placeholder(&lay, step, gap, ty, scroll, voff) {
            if rc_overlaps(&draw_clip, &ph) {
                lift_slot(dc, ph);
            }
        }
        for (k, p) in lay.placed.iter().enumerate() {
            let rc = RECT { left: p.x - scroll, top: p.y + voff, right: p.x - scroll + p.w, bottom: p.y + p.h + voff };
            if is_launch_action(p.a) {
                continue; // paint_item_launch retains and transforms this tile above the fading surroundings
            }
            if cx.focus == k && voff == 0 {
                keep_in_view(cx, k, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
            }
            if rc.right > 0 && rc.left < w {
                // `fring` extends three logical pixels beyond the tile, so include that outline at a strip boundary.
                let draw_rc = RECT { left: rc.left - sc(3), top: rc.top - sc(3), right: rc.right + sc(3), bottom: rc.bottom + sc(3) };
                if p.list == LIST_DESKTOP {
                    push_clipped(&mut v, rc, hit_clip, Act::Desktop);
                    if rc_overlaps(&draw_clip, &draw_rc) {
                        let desktop_lifted = lifted().is_some() && super::pin_index(super::start::DESKTOP_PIN_PATH) == lifted();
                        if desktop_lifted {
                            lift_slot(dc, rc);
                        } else {
                            desktop_tile(dc, cx, f, rc);
                            if selection_key_of(d, Act::Desktop).is_some_and(|key| sel_has(&sel_keys, &key)) {
                                paint_selected_tile_overlay(dc, rc, accent(), scale);
                            }
                            fring(dc, cx, k, rc);
                        }
                    }
                    continue;
                }
                if let Some(app) = d.item(p.list, p.i) {
                    push_clipped(&mut v, rc, hit_clip, p.a);
                    if rc_overlaps(&draw_clip, &draw_rc) {
                        if lifted() == Some(p.i) && p.list == LIST_PINNED {
                            lift_slot(dc, rc);
                        } else {
                            tile(dc, cx, f, p.a, Some(k), rc, app, p.size);
                        }
                        if selection_key_of(d, p.a).is_some_and(|key| sel_has(&sel_keys, &key)) {
                            paint_selected_tile_overlay(dc, rc, accent(), scale);
                        }
                        fring(dc, cx, k, rc); // white, so it shows in the light style too
                    }
                }
            }
        }
        RestoreDC(dc, body_clip);
        focus.extend_from_slice(&lay.focus);
        lift_draw(dc, cx, f, d, step, gap);
        lift_scroll(0);
        HOME_SHIFT.set(Some(HomeShiftPrev {
            key: lay.key,
            scroll,
            geo: (body_box.left, body_box.top, body_box.right, body_box.bottom),
            focus: cx.focus,
            focus_mark: focus_shown(),
            over: cx.over,
            bgc,
            accent: accent(),
            full: clip_covers_body && plain_chrome && !icons_pending() && super::hv_idle() && !super::livetile::turning_now(),
        }));
        HOME.set(lay);
    }

    // ---- header: `Start` light title; right = `[user name + thin ring avatar]` + search magnifier rightmost (NO power).
    // On the Apps view the right side is the wide inline search box with a magnifier inside on its right (Shots 1/31).
    let title_font = f.get(42, 300, false);
    SelectObject(dc, title_font);
    text(dc, if searching { t_search() } else if apps_view { t_apps() } else { t_start() }, RECT { left: lm, top: sc(28), right: w / 2, bottom: sc(92) }, WHITE, DT_LEFT);
    let mut sort_dd_anchor: Option<RECT> = None;
    if apps_mode {
        let sb = header_search_rect(w, scale);
        fill_a(dc, sb, WHITE, 28, 0);
        let text_left = sb.left + sc(12);
        if !d.query.is_empty() {
            SelectObject(dc, f.get(14, 300, false));
            text(dc, &d.query, RECT { left: text_left, right: sb.right - sc(34), ..sb }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
        draw_magnifier_glyph(dc, sb.right - sc(17), (sb.top + sb.bottom) / 2, sc(7).max(4), WHITE, (1.8 * scale).max(1.4));
        fring(dc, cx, focus.len(), sb);
        focus.push(Act::SearchField);
        v.push((sb, Act::SearchField));
        if apps_view {
            // `by name ˅` (or current sort label) next to the Apps title in pastel accent, with chevron.
            let tw = text_size(dc, title_font, t_apps()).0;
            let font = f.get(20, 300, false);
            let slabel = if SORT.get() == 1 { t_by_used() } else { t_by_name() };
            let sw = text_size(dc, font, slabel).0;
            let sx0 = lm + tw + sc(22);
            let srect = RECT { left: sx0 - sc(8), top: sc(52), right: sx0 + sw + sc(34), bottom: sc(96) };
            lit(dc, cx, Act::Model(M_SORT_MENU), HK + 10, srect, 0);
            SelectObject(dc, font);
            text(dc, slabel, RECT { left: sx0, right: sx0 + sw + sc(4), ..srect }, pastel_accent(accent()), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            use windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine;
            let cx0 = sx0 + sw + sc(20);
            let cy0 = (srect.top + srect.bottom) / 2;
            let chc = pastel_accent(accent());
            with_gdip_pen(dc, chc, (2.0 * scale).max(1.5), |g, p| {
                GdipDrawLine(g, p, (cx0 - sc(6)) as f32, (cy0 - sc(3)) as f32, cx0 as f32, (cy0 + sc(3)) as f32);
                GdipDrawLine(g, p, cx0 as f32, (cy0 + sc(3)) as f32, (cx0 + sc(6)) as f32, (cy0 - sc(3)) as f32);
            });
            fring(dc, cx, focus.len(), srect);
            focus.push(Act::Model(M_SORT_MENU));
            v.push((srect, Act::Model(M_SORT_MENU)));
            sort_dd_anchor = Some(srect);
        }
    } else {
        let name = user_name();
        let nfont = f.get(20, 300, false);
        let nw = if name.is_empty() { 0 } else { text_size(dc, nfont, &name).0.min(sc(200)) };
        let hl = header_layout(w, scale, nw);
        lit(dc, cx, Act::User, HK + 1, hl.user, 0);
        if nw > 0 {
            SelectObject(dc, nfont);
            text(dc, &name, RECT { left: hl.user.left, top: hl.avatar_ring.top, right: hl.avatar_ring.left - sc(10), bottom: hl.avatar_ring.bottom }, WHITE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        }
        let av_in = RECT {
            left: hl.avatar_ring.left + sc(5),
            top: hl.avatar_ring.top + sc(5),
            right: hl.avatar_ring.right - sc(5),
            bottom: hl.avatar_ring.bottom - sc(5),
        };
        avatar(dc, f, av_in);
        rings_draw(dc, &[hl.avatar_ring], WHITE, (1.4 * scale).max(1.2)); // thin ring avatar
        fring(dc, cx, focus.len(), hl.user);
        focus.push(Act::User);
        v.push((hl.user, Act::User));
        // Search magnifier rightmost: clean vector magnifying glass (no power button, no box).
        draw_magnifier_glyph(dc, (hl.magnifier.left + hl.magnifier.right) / 2, (hl.magnifier.top + hl.magnifier.bottom) / 2, sc(10).max(6), WHITE, (2.4 * scale).max(1.6));
        fring(dc, cx, focus.len(), hl.magnifier);
        focus.push(Act::Model(M_HDR_SEARCH));
        v.push((hl.magnifier, Act::Model(M_HDR_SEARCH)));
        if cx.user {
            v.extend(user_card(dc, cx, f, hl.user, true));
        }
    }

    // ---- bottom-left thin-ring arrow (hidden while the bottom selection app bar covers that corner, as in Shots 32/33).
    let by = h - sc(FOOT) + sc(16);
    let note_left = if !searching && !bar_open {
        paint_footer_arrow(dc, cx, lm, h, scale, apps_view, &mut v, &mut focus);
        lm + sc(44)
    } else {
        lm
    };
    if !cx.note.is_empty() && !bar_open {
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: note_left, top: by, right: w - rm, bottom: by + sc(BTN) }, dim, DT_LEFT);
    }
    let cols = if apps_view && SORT.get() == 0 && alphabet_open() {
        LAY.with_borrow(|lay| paint_alphabet(dc, cx, f, RECT { top: sc(HEAD), bottom: foot_top, ..screen_rc },
            lay.heads.iter().map(|head| head.2), &mut v, &mut focus))
    } else { 1 };
    // Sort dropdown menu (drawn over the Apps list, pushed after row hits so it wins hit testing).
    if let Some(anchor) = sort_dd_anchor {
        if SORT_MENU_OPEN.get() && !personalizing() {
            let wrow = rl(196, scale);
            let hrow = rl(36, scale);
            let panel = RECT { left: anchor.left, top: anchor.bottom + rl(2, scale), right: (anchor.left + wrow).min(w), bottom: (anchor.bottom + rl(2, scale) + 2 * hrow).min(appbar_top_or_bottom(h, scale, bar_open)) };
            let blur = win81_blur_on();
            fill_a(dc, panel, apps_bg_color(accent()), if blur { 246 } else { 255 }, 0);
            stroke_a(dc, panel, pastel_accent(accent()), 160, 0, 1.0);
            for (i, (label, code, chosen)) in [(t_by_name(), M_NAME, SORT.get() == 0), (t_by_used(), M_USED, SORT.get() == 1)].into_iter().enumerate() {
                let r = RECT { left: panel.left, top: panel.top + i as i32 * hrow, right: panel.right, bottom: panel.top + (i as i32 + 1) * hrow };
                lit(dc, cx, Act::Model(code), HK + 30 + i as i32, r, 0);
                SelectObject(dc, f.get(14, 400, false));
                text(dc, label, RECT { left: r.left + rl(12, scale), right: r.right - rl(36, scale), ..r }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                if chosen {
                    draw_check(dc, r.right - rl(20, scale), (r.top + r.bottom) / 2, rl(9, scale), WHITE, (1.8 * scale).max(1.4));
                }
                v.push((r, Act::Model(code)));
                focus.push(Act::Model(code));
            }
        }
    }
    paint_item_launch(dc, cx, f);
    if personalizing() {
        paint_customization(dc, cx, f, &mut v, &mut focus);
        return (v, focus, 4);
    }
    if bar_open {
        paint_appbar_overlay(dc, cx, f, scale, &mut v, &mut focus);
    }
    (v, focus, cols)
}

fn gpu_hash_u16(s: &[u16]) -> u64 {
    s.iter().fold(0xcbf29ce484222325u64, |h, &u| (h ^ u as u64).wrapping_mul(0x100000001b3))
}

fn gpu_hash_act(a: Option<Act>) -> u64 {
    match a {
        None => 0,
        Some(Act::Item(l, i)) => super::gpu::tiles::hash_words(&[1, l as u64, i as u64]),
        Some(Act::Model(m)) => super::gpu::tiles::hash_words(&[2, m as u64]),
        Some(Act::User) => 3,
        Some(Act::Desktop) => 4,
        Some(Act::SearchField) => 5,
        _ => 6,
    }
}

unsafe fn paint_gpu_foot(dc: HDC, cx: &Ctx, f: &Fonts, cw: i32, ch: i32, bgc: u32, lm: i32, rm: i32, scale: f32, apps_view: bool, searching: bool, foot_focused: bool) {
    let _g = super::host::host_begin_paint_g(dc);
    let dim = mix(WHITE, bgc, 0.32);
    let foot_cx = Ctx {
        w: cx.w, h: cx.h, view: cx.view,
        focus: if foot_focused { 0 } else { usize::MAX },
        power: cx.power, user: cx.user, over: cx.over, confirm: cx.confirm, note: String::new(),
    };
    let mut dummy_v = Vec::new();
    let mut dummy_f = Vec::new();
    let note_left = if !searching {
        paint_footer_arrow(dc, &foot_cx, lm, ch, scale, apps_view, &mut dummy_v, &mut dummy_f);
        lm + sc(44)
    } else {
        lm
    };
    if !cx.note.is_empty() {
        let by = ch - sc(FOOT) + sc(16);
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: note_left, top: by, right: cw - rm, bottom: by + sc(BTN) }, dim, DT_LEFT);
    }
}

enum GpuOverlayKind {
    None,
    Size(Option<TileSize>),
    Live,
    GroupHint(GroupBar),
    Alphabet(super::start::AlphabetLayout),
}

unsafe fn paint_size_strip_local(dc: HDC, f: &Fonts, scale: f32, cur_now: Option<TileSize>, sw: i32, sh: i32) {
    let acc = accent();
    let blur = win81_blur_on();
    let l = |x: i32| rl(x, scale);
    let strip = RECT { left: 0, top: 0, right: sw, bottom: sh };
    fill_a(dc, strip, acc, if blur { 240 } else { 255 }, 0);
    stroke_a(dc, strip, WHITE, 110, 0, 1.0);
    let cw = l(92);
    for (i, s) in TILE_SIZES.iter().enumerate() {
        let cell = RECT { left: i as i32 * cw, top: 0, right: (i as i32 + 1) * cw, bottom: sh };
        if cur_now == Some(*s) {
            fill_a(dc, cell, WHITE, 42, 0);
        }
        let sq = l(16).max(10);
        let gx = (cell.left + cell.right) / 2 - sq / 2;
        let gy = l(12);
        let icon_rc = match s {
            TileSize::Small => RECT { left: gx + sq / 4, top: gy, right: gx + sq * 3 / 4, bottom: gy + sq },
            TileSize::Medium => RECT { left: gx, top: gy, right: gx + sq, bottom: gy + sq },
            TileSize::Wide => RECT { left: gx, top: gy + sq / 5, right: gx + sq, bottom: gy + sq * 4 / 5 },
            TileSize::Large => RECT { left: gx, top: gy - sq / 8, right: gx + sq, bottom: gy + sq * 9 / 8 },
        };
        let b = CreateSolidBrush(WHITE);
        FrameRect(dc, &icon_rc, b);
        DeleteObject(b as _);
        SelectObject(dc, f.get(11, 400, false));
        text(dc, t_size_label(*s), RECT { top: gy + sq + l(4), ..cell }, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
}

unsafe fn paint_live_strip_local(dc: HDC, f: &Fonts, scale: f32, sw: i32, sh: i32) {
    let acc = accent();
    let blur = win81_blur_on();
    let l = |x: i32| rl(x, scale);
    let strip = RECT { left: 0, top: 0, right: sw, bottom: sh };
    fill_a(dc, strip, acc, if blur { 240 } else { 255 }, 0);
    stroke_a(dc, strip, WHITE, 110, 0, 1.0);
    let cols = 5i32;
    let cw = l(104);
    let ch = l(46);
    let labels = [
        t8!("Сейчас играет", "Now Playing"),
        t8!("Галерея", "Pictures"),
        t8!("Часы", "Clock"),
        t8!("Календарь", "Calendar"),
        t8!("CPU / RAM", "Sys Monitor"),
        t8!("Батарея", "Battery"),
        t8!("Диск C:", "Storage"),
        t8!("Сеть", "Network"),
        t8!("Вкл / Выкл", "On / Off"),
        t8!("Сбросить", "Clear"),
    ];
    SelectObject(dc, f.get(12, 400, false));
    for (i, lbl) in labels.iter().enumerate() {
        let col = (i as i32) % cols;
        let row = (i as i32) / cols;
        let cell = RECT { left: col * cw, top: row * ch, right: (col + 1) * cw, bottom: (row + 1) * ch };
        text(dc, lbl, cell, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    }
}

unsafe fn paint_group_hint_local(dc: HDC, f: &Fonts, scale: f32, mode: GroupBar, sw: i32, sh: i32) {
    let acc = accent();
    let l = |x: i32| rl(x, scale);
    let hint_rc = RECT { left: 0, top: 0, right: sw, bottom: sh };
    fill_a(dc, hint_rc, acc, 215, l(6));
    SelectObject(dc, f.get(11, 500, false));
    text(dc, &group_bar_hint(mode, super::start::group_pick_count()), RECT { left: l(10), top: 0, right: sw - l(8), bottom: sh }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
}

unsafe fn paint_group_bar_only_at(dc: HDC, f: &Fonts, scale: f32, w: i32, sh: i32, mode: GroupBar) {
    let acc = accent();
    let blur = win81_blur_on();
    let items = group_bar_items(mode);
    let g = appbar_layout_with_bh(w, 0, sh, scale, items.len());
    if blur {
        fill_a(dc, g.bar, acc, appbar_fill_alpha(true), 0);
    } else {
        fill(dc, g.bar, acc, 0);
    }
    let l = |x: i32| rl(x, scale);
    for (i, (code, label)) in items.iter().enumerate() {
        let c = g.circles[i];
        let sym = match *code {
            M_AB_GRP_ONLY => "-",
            M_AB_GRP_TILES | M_AB_GRP_CANCEL => "×",
            M_AB_GRP_NAME => "Aa",
            _ => "+",
        };
        SelectObject(dc, f.get(if sym == "Aa" { 15 } else { 22 }, 500, false));
        text(dc, sym, c, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        rings_draw(dc, &[c], WHITE, (1.5 * scale).max(1.2));
        SelectObject(dc, f.get(11, 400, false));
        text(dc, label, g.labels[i], WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    }
    fill_disc(dc, g.cust_circle, WHITE, 255);
    let sq = l(8);
    let gap = l(2);
    let total = 2 * sq + gap;
    let x0 = (g.cust_circle.left + g.cust_circle.right) / 2 - total / 2;
    let y0 = (g.cust_circle.top + g.cust_circle.bottom) / 2 - total / 2;
    for (dx, dy) in [(0, 0), (sq + gap, 0), (0, sq + gap), (sq + gap, sq + gap)] {
        fill(dc, RECT { left: x0 + dx, top: y0 + dy, right: x0 + dx + sq, bottom: y0 + dy + sq }, acc, 0);
    }
    SelectObject(dc, f.get(11, 400, false));
    text(dc, t_customize(), g.cust_label, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    rings_draw(dc, &[g.cust_circle], WHITE, (1.5 * scale).max(1.2));
}

/// Builds hit rects, focus entries, hover/focus GPU highlights, and any floating submenu/hint overlay for Start 8.1's
/// bottom bar without baking hover/focus into `foot_key` (so hovering bar buttons triggers 0 CPU re-rasterization).
fn build_gpu_bar(
    w: i32,
    h: i32,
    scale: f32,
    cx: &Ctx,
    v: &mut Vec<(RECT, Act)>,
    focus: &mut Vec<Act>,
) -> (u64, Option<(i32, i32, i32, i32, f32)>, Option<(i32, i32, i32, i32)>, Option<super::gpu::scene::SceneOverlay>, GpuOverlayKind) {
    use super::gpu::scene::SceneOverlay;
    use super::gpu::tiles::hash_words;

    let mut foot_hover: Option<(i32, i32, i32, i32, f32)> = None;
    let mut foot_focus: Option<(i32, i32, i32, i32)> = None;
    let l = |x: i32| rl(x, scale);
    let acc = accent();
    let blur = win81_blur_on();

    if let Some(mode) = GROUP_BAR.get() {
        let items = group_bar_items(mode);
        let g = appbar_layout(w, h, scale, items.len());
        v.push((g.bar, Act::Model(M_AB_BG)));
        let mut hsh = 700u64;
        for (i, (code, _)) in items.iter().enumerate() {
            hsh = hsh.wrapping_mul(31).wrapping_add(*code as u64);
            let act = Act::Model(*code);
            let c = g.circles[i];
            if cx.over == Some(act) {
                foot_hover = Some((c.left, c.top, c.right - c.left, c.bottom - c.top, (c.right - c.left) as f32 * 0.5));
            }
            if cx.focus == focus.len() && focus_shown() {
                foot_focus = Some((c.left, c.top, c.right - c.left, c.bottom - c.top));
            }
            focus.push(act);
            v.push((g.cells[i], act));
        }
        let cust_act = Act::Model(M_AB_CUSTOMIZE);
        if cx.focus == focus.len() && focus_shown() {
            let c = g.cust_circle;
            foot_focus = Some((c.left, c.top, c.right - c.left, c.bottom - c.top));
        }
        focus.push(cust_act);
        v.push((g.cust_cell, cust_act));
        let hint_rc = RECT { left: l(28), top: g.bar.top - l(30), right: (w - l(140)).max(l(228)).min(w - l(8)), bottom: g.bar.top - l(3) };
        let hw = (hint_rc.right - hint_rc.left).max(1);
        let hh = (hint_rc.bottom - hint_rc.top).max(1);
        let mode_tag = match mode {
            GroupBar::Caption(gi) => 1u64 | ((gi as u64) << 8),
            GroupBar::Empty => 2,
            GroupBar::PickNewGroup => 3,
            GroupBar::DropNewGroup(n) => 4u64 | ((n as u64) << 8),
        };
        let ov = SceneOverlay {
            key: hash_words(&[81, hw as u64, hh as u64, mode_tag, super::start::group_pick_count() as u64, acc as u64]),
            x: hint_rc.left,
            y: hint_rc.top,
            w: hw,
            h: hh,
            scale: 1.0,
            hover_rect: None,
            focus_rect: None,
        };
        return (hsh, foot_hover, foot_focus, Some(ov), GpuOverlayKind::GroupHint(mode));
    }

    let input = bar_input_now(SEL_APPS.get());
    let cmds = bar_commands(&input, CUSTOMIZE_MODE.get());
    let g = appbar_layout(w, h, scale, cmds.len());
    v.push((g.bar, Act::Model(M_AB_BG)));
    let mut ov_opt: Option<SceneOverlay> = None;
    let mut ov_kind = GpuOverlayKind::None;

    if SIZE_MENU_OPEN.get() {
        let left = g.cells.first().map(|c| c.left).unwrap_or(l(28));
        let cw = l(92);
        let strip = RECT { left, top: g.bar.top - l(96), right: left + 4 * cw, bottom: g.bar.top - l(4) };
        v.push((strip, Act::Model(M_AB_BG)));
        let cur_now = SEL_KEYS.with_borrow(|k| k.first().cloned()).map(|k| if k == DESKTOP_PIN_PATH { tile_size_or("desktop", TileSize::Wide) } else { tile_size(&k) });
        let mut hover_rect = None;
        let mut focus_rect = None;
        for i in 0..TILE_SIZES.len() {
            let cell = RECT { left: strip.left + i as i32 * cw, top: strip.top, right: strip.left + (i as i32 + 1) * cw, bottom: strip.bottom };
            let act = Act::Model(M_AB_SIZE0 + i as u16);
            if cx.over == Some(act) {
                hover_rect = Some((cell.left, cell.top, cell.right - cell.left, cell.bottom - cell.top, WHITE, 48.0 / 255.0));
            }
            if cx.focus == focus.len() && focus_shown() {
                focus_rect = Some((cell.left, cell.top, cell.right - cell.left, cell.bottom - cell.top, WHITE));
            }
            v.push((cell, act));
            focus.push(act);
        }
        let sw = (strip.right - strip.left).max(1);
        let sh = (strip.bottom - strip.top).max(1);
        ov_opt = Some(SceneOverlay {
            key: hash_words(&[82, sw as u64, sh as u64, cur_now.map_or(99, |s| s as u64), acc as u64, blur as u64]),
            x: strip.left,
            y: strip.top,
            w: sw,
            h: sh,
            scale: 1.0,
            hover_rect,
            focus_rect,
        });
        ov_kind = GpuOverlayKind::Size(cur_now);
    } else if LIVE_MENU_OPEN.get() {
        let live_pos = cmds.iter().position(|c| *c == BarCmd::CustomLive).unwrap_or(0);
        let cols = 5i32;
        let rows = 2i32;
        let cw = l(104);
        let ch = l(46);
        let left = g.cells.get(live_pos).map(|c| c.left).unwrap_or(l(28)).min((w - cols * cw - l(12)).max(l(12)));
        let strip = RECT { left, top: g.bar.top - rows * ch - l(4), right: left + cols * cw, bottom: g.bar.top - l(4) };
        v.push((strip, Act::Model(M_AB_BG)));
        let mut hover_rect = None;
        let mut focus_rect = None;
        for i in 0..10usize {
            let col = (i as i32) % cols;
            let row = (i as i32) / cols;
            let cell = RECT {
                left: strip.left + col * cw,
                top: strip.top + row * ch,
                right: strip.left + (col + 1) * cw,
                bottom: strip.top + (row + 1) * ch,
            };
            let act = Act::Model(M_AB_LIVE0 + i as u16);
            if cx.over == Some(act) {
                hover_rect = Some((cell.left, cell.top, cell.right - cell.left, cell.bottom - cell.top, WHITE, 48.0 / 255.0));
            }
            if cx.focus == focus.len() && focus_shown() {
                focus_rect = Some((cell.left, cell.top, cell.right - cell.left, cell.bottom - cell.top, WHITE));
            }
            v.push((cell, act));
            focus.push(act);
        }
        let sw = (strip.right - strip.left).max(1);
        let sh = (strip.bottom - strip.top).max(1);
        ov_opt = Some(SceneOverlay {
            key: hash_words(&[83, sw as u64, sh as u64, acc as u64, blur as u64]),
            x: strip.left,
            y: strip.top,
            w: sw,
            h: sh,
            scale: 1.0,
            hover_rect,
            focus_rect,
        });
        ov_kind = GpuOverlayKind::Live;
    }

    let mut ab_cmd_hash = 0u64;
    for (i, cmd) in cmds.iter().enumerate() {
        let code = bar_cmd_code(*cmd);
        ab_cmd_hash = ab_cmd_hash.wrapping_mul(31).wrapping_add(code as u64);
        let act = Act::Model(code);
        let c = g.circles[i];
        if cx.over == Some(act) {
            foot_hover = Some((c.left, c.top, c.right - c.left, c.bottom - c.top, (c.right - c.left) as f32 * 0.5));
        }
        if cx.focus == focus.len() && focus_shown() {
            foot_focus = Some((c.left, c.top, c.right - c.left, c.bottom - c.top));
        }
        focus.push(act);
        v.push((g.cells[i], act));
    }
    let cust_act = Act::Model(M_AB_CUSTOMIZE);
    if cx.focus == focus.len() && focus_shown() {
        let c = g.cust_circle;
        foot_focus = Some((c.left, c.top, c.right - c.left, c.bottom - c.top));
    }
    focus.push(cust_act);
    v.push((g.cust_cell, cust_act));
    (ab_cmd_hash, foot_hover, foot_focus, ov_opt, ov_kind)
}

unsafe fn paint_gpu_bar_foot(sdc: HDC, sw: i32, sh: i32, cx: &Ctx, f: &Fonts, scale: f32) {
    let _g = super::host::host_begin_paint_g(sdc);
    if let Some(mode) = GROUP_BAR.get() {
        paint_group_bar_only_at(sdc, f, scale, sw, sh, mode);
    } else {
        // Temporarily mask SIZE/LIVE menus so foot_bmp contains ONLY the static bar strip (submenus live in SceneOverlay).
        let sz_was = SIZE_MENU_OPEN.replace(false);
        let lv_was = LIVE_MENU_OPEN.replace(false);
        let bar_cx = Ctx { w: sw, h: sh, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() };
        let mut dv = Vec::new();
        let mut df = Vec::new();
        paint_appbar_overlay_at(sdc, &bar_cx, f, scale, 0, sh, &mut dv, &mut df);
        SIZE_MENU_OPEN.set(sz_was);
        LIVE_MENU_OPEN.set(lv_was);
    }
}

unsafe fn paint_gpu_overlay(sdc: HDC, sw: i32, sh: i32, f: &Fonts, scale: f32, kind: &GpuOverlayKind) {
    let _g = super::host::host_begin_paint_g(sdc);
    match kind {
        GpuOverlayKind::None => {}
        GpuOverlayKind::Size(cur) => paint_size_strip_local(sdc, f, scale, *cur, sw, sh),
        GpuOverlayKind::Live => paint_live_strip_local(sdc, f, scale, sw, sh),
        GpuOverlayKind::GroupHint(mode) => paint_group_hint_local(sdc, f, scale, *mode, sw, sh),
        GpuOverlayKind::Alphabet(al) => super::start::paint_alphabet_static(sdc, f, al),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn try_gpu_apps(
    dc: HDC,
    cx: &Ctx,
    d: &Data,
    f: &Fonts,
    lay: &AppsLay,
    searching: bool,
    apps_view: bool,
    scroll: i32,
    slide: i32,
    voff: i32,
    bgc: u32,
    lm: i32,
    rm: i32,
    top: i32,
    foot_top: i32,
    colw: i32,
    rowh: i32,
    content_w: i32,
    scale: f32,
    v: &mut Vec<(RECT, Act)>,
    focus: &mut Vec<Act>,
) -> Option<usize> {
    use super::gpu::applist::{render_apps, AppHeadQuad, AppRowQuad, AppsScene};
    use super::gpu::tiles::{hash_bytes, hash_words};

    let (w, h) = (cx.w, cx.h);
    let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
    let screen_rc = RECT { left: 0, top: 0, right: w, bottom: h };
    let hit_clip = if voff != 0 { area } else { screen_rc };
    let ipx = sc(26);
    let rc_of = |col: i32, row: i32| {
        let x = lm + col * colw - scroll + slide;
        RECT { left: x, top: top + row * rowh + voff, right: x + colw - sc(12), bottom: top + (row + 1) * rowh + voff - sc(2) }
    };

    let (lo, hi) = super::gpu::applist::visible_col_range(scroll, lm, colw, w);
    let s0 = lay.ents.partition_point(|e| e.0 < lo);
    let mut rows = Vec::new();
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
        push_clipped(v, apps_row_hit_rect(rc), hit_clip, a);
        let has_icon = e.2 == LIST_DESKTOP || !super::start::icon(&app.1, ipx).is_null();
        let selected = selection_key_of(d, a).as_deref().is_some_and(sel_for_path);
        let rw = (rc.right - rc.left).max(0);
        let rh = (rc.bottom - rc.top).max(0);
        let key = hash_words(&[
            10,
            e.2 as u64,
            gpu_hash_u16(&app.1),
            hash_bytes(0, app.0.as_bytes()),
            selected as u64,
            has_icon as u64,
            rw as u64,
            rh as u64,
            accent() as u64,
            bgc as u64,
        ]);
        rows.push(AppRowQuad {
            key,
            idx: k,
            x: rc.left,
            y: rc.top,
            w: rw,
            h: rh,
            selected,
            hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
            focus_ring: cx.focus == k && focus_shown(),
        });
    }
    if let Some(e) = lay.ents.get(cx.focus) {
        let rc = rc_of(e.0, e.1);
        if voff == 0 {
            keep_in_view(cx, cx.focus, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
        }
    }
    let mut heads = Vec::new();
    if !lay.heads.is_empty() {
        let first = lay.heads.partition_point(|head| head.0 < lo);
        for (index, &(col, row, letter)) in lay.heads.iter().enumerate().skip(first).take_while(|(_, head)| head.0 <= hi) {
            let rect = rc_of(col, row);
            if rect.right <= 0 || rect.left >= w {
                continue;
            }
            let action = Act::Model(A_HEAD + index as u16);
            push_clipped(v, rect, hit_clip, action);
            let hw = (rect.right - rect.left).max(0);
            let hh = (rect.bottom - rect.top).max(0);
            let key = hash_words(&[11, letter as u64, hw as u64, hh as u64, accent() as u64, bgc as u64]);
            heads.push(AppHeadQuad {
                key,
                idx: index,
                x: rect.left,
                y: rect.top,
                w: hw,
                h: hh,
                hover_alpha: if cx.over == Some(action) { 0.08 } else { 0.0 },
            });
        }
    }
    scroll_content(0, content_w);
    focus.extend_from_slice(&lay.focus);

    let sb = header_search_rect(w, scale);
    focus.push(Act::SearchField);
    v.push((sb, Act::SearchField));
    let mut sort_rect = None;
    if apps_view {
        let title_font = f.get(42, 300, false);
        let tw = text_size(dc, title_font, t_apps()).0;
        let font = f.get(20, 300, false);
        let slabel = if SORT.get() == 1 { t_by_used() } else { t_by_name() };
        let sw = text_size(dc, font, slabel).0;
        let sx0 = lm + tw + sc(22);
        let srect = RECT { left: sx0 - sc(8), top: sc(52), right: sx0 + sw + sc(34), bottom: sc(96) };
        focus.push(Act::Model(M_SORT_MENU));
        v.push((srect, Act::Model(M_SORT_MENU)));
        sort_rect = Some(srect);
    }
    let bar_open = appbar_open();
    let ab_h = if bar_open { appbar_height(h, scale) } else { 0 };
    let effective_foot_top = if bar_open { h - ab_h } else { foot_top };
    let (ab_cmd_hash, bar_hover, bar_focus, mut overlay, mut overlay_kind) = if bar_open {
        build_gpu_bar(w, h, scale, cx, v, focus)
    } else {
        if !searching {
            let a = if apps_view { Act::Back } else { Act::AllApps };
            v.push((footer_arrow_touch_rect(lm, h, scale), a));
            focus.push(a);
        }
        (0u64, None, None, None, GpuOverlayKind::None)
    };
    let mut alpha_cols = 1usize;
    let mut bar_hover = bar_hover;
    let mut bar_focus = bar_focus;
    if apps_view && SORT.get() == 0 && alphabet_open() {
        bar_hover = None;
        bar_focus = None;
        let al = super::start::alphabet_layout(cx, RECT { top: sc(HEAD), bottom: foot_top, ..screen_rc }, lay.heads.iter().map(|head| head.2), v, focus);
        alpha_cols = al.cols;
        let pw = (al.panel.right - al.panel.left).max(1);
        let ph = (al.panel.bottom - al.panel.top).max(1);
        overlay = Some(super::gpu::scene::SceneOverlay {
            key: hash_words(&[84, pw as u64, ph as u64, al.avail_mask, pal().bg as u64, pal().text as u64, accent() as u64]),
            x: al.panel.left,
            y: al.panel.top,
            w: pw,
            h: ph,
            scale: al.zoom_scale,
            hover_rect: al.hover_rect.map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top, pal().text, 0.18)),
            focus_rect: al.focus_rect.map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top, pal().accent)),
        });
        overlay_kind = GpuOverlayKind::Alphabet(al);
    }

    let p_now = PERSON.get();
    if !p_now.desktop && !p_now.blur_only && !see_through() && imported_id(p_now.pattern).is_some() && PATTERN_BG.get().6 == 0 {
        sync_dll();
        sync_dll8();
    }
    let ak = (p_now.pattern as u32, DLL_GEN.get(), win81_blur_on(), p_now.desktop);
    let live = if p_now.blur_only { i18n::glass::live_gen() as u64 } else { 0 };
    let bg_key = hash_words(&[
        1, w as u64, h as u64, bgc as u64, accent() as u64,
        ak.0 as u64, ak.1 as u64, ak.2 as u64, ak.3 as u64,
        p_now.background as u64, p_now.blur_only as u64, see_through() as u64,
        cached_background_key(), live, pattern_gen() as u64, PATTERN_BG.get().6 as u64,
    ]);
    let head_over = match cx.over {
        Some(a @ (Act::SearchField | Act::Model(M_SORT_MENU))) => Some(a),
        _ => None,
    };
    let head_focus = focus.get(cx.focus).is_some_and(|a| matches!(a, Act::SearchField | Act::Model(M_SORT_MENU)));
    let head_key = hash_words(&[
        2,
        w as u64,
        apps_view as u64,
        searching as u64,
        SORT.get() as u64,
        hash_bytes(0, d.query.as_bytes()),
        head_focus as u64,
        if head_focus { cx.focus as u64 } else { 0 },
        gpu_hash_act(head_over),
        d.results.len() as u64,
        accent() as u64,
        bgc as u64,
    ]);
    let foot_over = match cx.over {
        Some(a @ (Act::Back | Act::AllApps)) => Some(a),
        _ => None,
    };
    let foot_focus = !bar_open && focus.get(cx.focus).is_some_and(|a| matches!(a, Act::Back | Act::AllApps));
    let foot_focused = foot_focus && focus_shown();
    let foot_key = if bar_open {
        hash_words(&[4, w as u64, ab_h as u64, ab_cmd_hash, CUSTOMIZE_MODE.get() as u64, GROUP_BAR.get().is_some() as u64, SEL_KEYS.with_borrow(|k| k.len()) as u64, accent() as u64, win81_blur_on() as u64])
    } else {
        hash_words(&[
            3,
            w as u64,
            h as u64,
            apps_view as u64,
            searching as u64,
            hash_bytes(0, cx.note.as_bytes()),
            foot_focused as u64,
            gpu_hash_act(foot_over),
            bgc as u64,
        ])
    };
    let empty_hint = (d.apps.is_empty() && !searching || (searching && d.results.is_empty()))
        .then(|| (hash_words(&[12, w as u64, rowh as u64, bgc as u64]), lm, top, (w - rm - lm).max(1), rowh.max(1)));

    let scene = AppsScene {
        screen_w: w,
        screen_h: h,
        body_clip: (area.left, area.top, area.right, effective_foot_top - sc(2)),
        head_h: sc(HEAD),
        foot_top: effective_foot_top,
        bg_key,
        head_key,
        foot_key,
        foot_hover: bar_hover,
        foot_focus: bar_focus,
        overlay,
        accent: accent(),
        focus_stroke: sc(2) as f32,
        rows,
        heads,
        empty_hint,
    };

    let clean_cx = Ctx { w: cx.w, h: cx.h, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() };
    let res = super::host::with_gpu(|p| {
        render_apps(
            p,
            &scene,
            |sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                let bg_h = if backdrop_glass() { 0 } else { apps_bg_bitmap(dc, cx, bgc) };
                paint_apps_bg_rect(sdc, &clean_cx, bgc, RECT { left: 0, top: 0, right: sw, bottom: sh }, bg_h);
            },
            |idx, sdc, rw, rh| {
                let Some(e) = lay.ents.get(idx) else { return };
                let Some(app) = d.item(e.2, e.3) else { return };
                let _g = super::host::host_begin_paint_g(sdc);
                if e.2 == LIST_DESKTOP {
                    draw_desktop_monitor_glyph(sdc, sc(6), (rh - ipx) / 2, ipx, scale);
                } else {
                    icon_at(sdc, &app.1, sc(6), (rh - ipx) / 2, ipx);
                }
                let label: &str = if e.2 == LIST_DESKTOP {
                    t8!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面")
                } else {
                    app.0.as_str()
                };
                SelectObject(sdc, f.get(14, 400, false));
                text(sdc, label, RECT { left: sc(44), top: 0, right: rw - sc(30), bottom: rh }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                if selection_key_of(d, Act::Item(e.2, e.3)).as_deref().is_some_and(sel_for_path) {
                    draw_check(sdc, rw - sc(18), rh / 2, sc(9).max(5), WHITE, (scale * 2.1).max(1.6));
                }
            },
            |idx, sdc, hw, hh| {
                let Some(&(_, _, letter)) = lay.heads.get(idx) else { return };
                let _g = super::host::host_begin_paint_g(sdc);
                let rc = RECT { left: 0, top: 0, right: hw, bottom: hh };
                SelectObject(sdc, f.get(20, 300, false));
                text(sdc, &letter.to_string(), RECT { left: sc(6), ..rc }, pastel_accent(accent()), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            },
            |sdc, ew, eh| {
                let _g = super::host::host_begin_paint_g(sdc);
                SelectObject(sdc, f.get(16, 300, false));
                text(sdc, t_none(), RECT { left: 0, top: 0, right: ew, bottom: eh }, mix(WHITE, bgc, 0.32), DT_LEFT);
            },
            |sdc, sw, _| {
                let _g = super::host::host_begin_paint_g(sdc);
                SelectObject(sdc, f.get(42, 300, false));
                text(sdc, if searching { t_search() } else { t_apps() }, RECT { left: lm, top: sc(28), right: sw / 2, bottom: sc(92) }, WHITE, DT_LEFT);
                fill_a(sdc, sb, WHITE, 28, 0);
                if !d.query.is_empty() {
                    SelectObject(sdc, f.get(14, 300, false));
                    text(sdc, &d.query, RECT { left: sb.left + sc(12), right: sb.right - sc(34), ..sb }, WHITE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                }
                draw_magnifier_glyph(sdc, sb.right - sc(17), (sb.top + sb.bottom) / 2, sc(7).max(4), WHITE, (1.8 * scale).max(1.4));
                if let Some(srect) = sort_rect {
                    let slabel = if SORT.get() == 1 { t_by_used() } else { t_by_name() };
                    let font = f.get(20, 300, false);
                    let sw_t = text_size(sdc, font, slabel).0;
                    let sx0 = srect.left + sc(8);
                    lit(sdc, cx, Act::Model(M_SORT_MENU), HK + 10, srect, 0);
                    SelectObject(sdc, font);
                    text(sdc, slabel, RECT { left: sx0, right: sx0 + sw_t + sc(4), ..srect }, pastel_accent(accent()), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                    let cx0 = sx0 + sw_t + sc(20);
                    let cy0 = (srect.top + srect.bottom) / 2;
                    with_gdip_pen(sdc, pastel_accent(accent()), (2.0 * scale).max(1.5), |g, pen| {
                        windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine(g, pen, (cx0 - sc(6)) as f32, (cy0 - sc(3)) as f32, cx0 as f32, (cy0 + sc(3)) as f32);
                        windows_sys::Win32::Graphics::GdiPlus::GdipDrawLine(g, pen, cx0 as f32, (cy0 + sc(3)) as f32, (cx0 + sc(6)) as f32, (cy0 - sc(3)) as f32);
                    });
                }
            },
            |sdc, sw, sh| {
                if bar_open {
                    paint_gpu_bar_foot(sdc, sw, sh, cx, f, scale);
                } else {
                    paint_gpu_foot(sdc, cx, f, sw, sh, apps_bg_color(accent()), lm, rm, scale, apps_view, searching, foot_focused);
                }
            },
            |sdc, sw, sh| {
                paint_gpu_overlay(sdc, sw, sh, f, scale, &overlay_kind);
            },
        )
    });
    match res {
        Some(Ok(())) => Some(alpha_cols),
        Some(Err(e)) => {
            super::start::open_trace(&format!("gpu-apps-error {e} fallback=gdi"));
            super::host::drop_gpu_presenter();
            v.clear();
            focus.clear();
            None
        }
        None => {
            v.clear();
            focus.clear();
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn try_gpu_home(
    dc: HDC,
    cx: &Ctx,
    d: &Data,
    f: &Fonts,
    lay: &HomeLay,
    scroll: i32,
    voff: i32,
    bgc: u32,
    lm: i32,
    rm: i32,
    ty: i32,
    foot_top: i32,
    step: i32,
    gap: i32,
    scale: f32,
    v: &mut Vec<(RECT, Act)>,
    focus: &mut Vec<Act>,
) -> bool {
    use super::gpu::scene::{render_home, HomeScene, SceneCaption, SceneQuad};
    use super::gpu::tiles::{hash_bytes, hash_words};

    drain_desktop_bg();
    let wp_only = crate::charms::settings::tiles_flags().desktop_wallpaper_only;
    if DESKTOP_WP_MODE.get() != wp_only {
        refresh_desktop_bg_sync();
    }
    let desktop_gen = DESKTOP_GEN.get() as u64;
    let (w, h) = (cx.w, cx.h);
    let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
    let screen_rc = RECT { left: 0, top: 0, right: w, bottom: h };
    let hit_clip = if voff != 0 { area } else { screen_rc };
    let named_groups = lay.caps.iter().filter(|cap| cap.group.is_some()).count();
    let dim = mix(WHITE, bgc, 0.32);

    let mut captions = Vec::new();
    for (ci, cap) in lay.caps.iter().enumerate() {
        let l = cap.x - scroll;
        if l + cap.w <= 0 || l >= w {
            continue;
        }
        let rect = RECT { left: l, top: ty - sc(CAP) + voff, right: l + cap.w, bottom: ty - sc(4) + voff };
        if let Some(gi) = cap.group {
            push_clipped(v, rect, hit_clip, Act::Model(M_GROUP + gi as u16));
        }
        let cw = (rect.right - rect.left).max(0);
        let ch = (rect.bottom - rect.top).max(0);
        let customize_box = CUSTOMIZE_MODE.get() && cap.group.is_some();
        let ren = cap.group.and_then(renaming);
        let key = hash_words(&[
            20,
            ci as u64,
            hash_bytes(0, cap.title.as_bytes()),
            cw as u64,
            ch as u64,
            bgc as u64,
            named_groups as u64,
            customize_box as u64,
            if customize_box { accent() as u64 } else { 0 },
            ren.is_some() as u64,
            ren.as_deref().map_or(0, |s| hash_bytes(1, s.as_bytes())),
        ]);
        captions.push(SceneCaption {
            key,
            idx: ci,
            x: rect.left,
            y: rect.top,
            w: cw,
            h: ch,
            active_bar: cap.group.is_some_and(|gi| GROUP_BAR.get() == Some(GroupBar::Caption(gi))),
        });
    }

    let alpha_glass = super::host::alpha_gpu_steady();
    let bar_open = appbar_open();
    let sel_keys = if bar_open { SEL_KEYS.with_borrow(|k| k.clone()) } else { Vec::new() };
    let desktop_lifted = lifted().is_some() && super::pin_index(super::start::DESKTOP_PIN_PATH) == lifted();
    let mut tiles = Vec::new();
    for (k, p) in lay.placed.iter().enumerate() {
        let rc = RECT { left: p.x - scroll, top: p.y + voff, right: p.x - scroll + p.w, bottom: p.y + p.h + voff };
        if k == cx.focus && voff == 0 {
            keep_in_view(cx, k, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
        }
        if rc.right <= 0 || rc.left >= w {
            continue;
        }
        if p.list == LIST_DESKTOP {
            push_clipped(v, rc, hit_clip, Act::Desktop);
            let desk_selected = bar_open && sel_has(&sel_keys, DESKTOP_PIN_PATH);
            let key = hash_words(&[21, p.w as u64, p.h as u64, bgc as u64, accent() as u64, desktop_hidden() as u64, alpha_glass as u64, tile_rad() as u64, desktop_gen]);
            let desk_tilt = if !desktop_lifted && crate::charms::settings::tiles_flags().press_tilt {
                super::start::pressed_point()
                    .filter(|&(px, py)| px >= rc.left && px < rc.right && py >= rc.top && py < rc.bottom)
                    .map(|(px, py)| {
                        let hw = ((rc.right - rc.left) as f32 * 0.5).max(1.0);
                        let hh = ((rc.bottom - rc.top) as f32 * 0.5).max(1.0);
                        (((px as f32 - (rc.left as f32 + hw)) / hw).clamp(-1.0, 1.0), ((py as f32 - (rc.top as f32 + hh)) / hh).clamp(-1.0, 1.0))
                    })
            } else {
                None
            };
            tiles.push(SceneQuad {
                key,
                idx: k,
                x: rc.left,
                y: rc.top,
                w: p.w,
                h: p.h,
                scale: if desk_tilt.is_some() { 0.97 } else { 1.0 },
                tilt: desk_tilt,
                opacity: 1.0,
                placeholder: desktop_lifted,
                focus_ring: cx.focus == k && focus_shown(),
                selected: desk_selected,
                hover_alpha: if cx.over == Some(Act::Desktop) && !desktop_lifted { 0.08 } else { 0.0 },
            });
            continue;
        }
        let Some(app) = d.item(p.list, p.i) else { continue };
        push_clipped(v, rc, hit_clip, p.a);
        let placeholder = lifted() == Some(p.i) && p.list == LIST_PINNED;
        let has_icon = !placeholder && !super::start::icon(&app.1, super::start::tile_icon_px(p.size)).is_null();
        let tile_selected = bar_open && selection_key_of(d, p.a).is_some_and(|sk| sel_has(&sel_keys, &sk));
        let live_state = if placeholder { 0 } else { super::livetile::gpu_tile_state(app, p.size) };
        let logo_ok = !placeholder
            && super::custom::icon_override(&Data::path_of(app)).is_none()
            && super::livetile::lookup(app).uwp_aumid().is_some_and(|a| super::uwptile::logo_ready(a, p.w, p.h));
        let tile_icon_color = crate::opt(crate::Opt::StartTileIconColor) != 0;
        let key = hash_words(&[
            22,
            p.list as u64,
            gpu_hash_u16(&app.1),
            p.size as u64,
            p.w as u64,
            p.h as u64,
            has_icon as u64,
            tile_glass() as u64,
            tile_rad() as u64,
            alpha_glass as u64,
            accent() as u64,
            bgc as u64,
            live_state,
            logo_ok as u64,
            super::custom::rev(),
            tile_icon_color as u64,
        ]);
        let tile_tilt = if !placeholder && crate::charms::settings::tiles_flags().press_tilt {
            super::start::pressed_point()
                .filter(|&(px, py)| px >= rc.left && px < rc.right && py >= rc.top && py < rc.bottom)
                .map(|(px, py)| {
                    let hw = ((rc.right - rc.left) as f32 * 0.5).max(1.0);
                    let hh = ((rc.bottom - rc.top) as f32 * 0.5).max(1.0);
                    (((px as f32 - (rc.left as f32 + hw)) / hw).clamp(-1.0, 1.0), ((py as f32 - (rc.top as f32 + hh)) / hh).clamp(-1.0, 1.0))
                })
        } else {
            None
        };
        tiles.push(SceneQuad {
            key,
            idx: k,
            x: rc.left,
            y: rc.top,
            w: p.w,
            h: p.h,
            scale: if tile_tilt.is_some() { 0.97 } else { 1.0 },
            tilt: tile_tilt,
            opacity: 1.0,
            placeholder,
            focus_ring: cx.focus == k && focus_shown(),
            selected: tile_selected,
            hover_alpha: if cx.over == Some(p.a) && !placeholder { 0.08 } else { 0.0 },
        });
    }
    focus.extend_from_slice(&lay.focus);

    let lift_data = super::start::lift_info(d, step, gap, w, h);
    let lifted_quad = lift_data.as_ref().and_then(|&(lk, is_desk, lsize, lrc)| {
        let lw = (lrc.right - lrc.left).max(0);
        let lh = (lrc.bottom - lrc.top).max(0);
        let key = if is_desk {
            hash_words(&[23, lw as u64, lh as u64, bgc as u64, accent() as u64, desktop_gen])
        } else {
            let app = d.item(LIST_PINNED, lk)?;
            let has_icon = !super::start::icon(&app.1, super::start::tile_icon_px(lsize)).is_null();
            let logo_ok = super::custom::icon_override(&Data::path_of(app)).is_none()
                && super::livetile::lookup(app).uwp_aumid().is_some_and(|a| super::uwptile::logo_ready(a, lw, lh));
            let tile_icon_color = crate::opt(crate::Opt::StartTileIconColor) != 0;
            hash_words(&[24, gpu_hash_u16(&app.1), lsize as u64, lw as u64, lh as u64, has_icon as u64, logo_ok as u64, accent() as u64, bgc as u64, tile_icon_color as u64])
        };
        Some(SceneQuad {
            key,
            idx: lay.placed.len(), // lifted face is painted outside the placed tile array
            x: lrc.left,
            y: lrc.top,
            w: lw,
            h: lh,
            scale: 1.05,
            tilt: None,
            opacity: 0.92,
            placeholder: false,
            focus_ring: true,
            selected: false,
            hover_alpha: 0.0,
        })
    });

    let name = user_name();
    let nfont = f.get(20, 300, false);
    let dummy_dc = dc;
    let _ = dummy_dc;
    let nw = if name.is_empty() { 0 } else { text_size(dc, nfont, &name).0.min(sc(200)) };
    let hl = header_layout(w, scale, nw);
    focus.push(Act::User);
    v.push((hl.user, Act::User));
    focus.push(Act::Model(M_HDR_SEARCH));
    v.push((hl.magnifier, Act::Model(M_HDR_SEARCH)));
    let ab_h = if bar_open { appbar_height(h, scale) } else { 0 };
    let effective_foot_top = if bar_open { h - ab_h } else { foot_top };
    let (ab_cmd_hash, bar_hover, bar_focus, overlay, overlay_kind) = if bar_open {
        build_gpu_bar(w, h, scale, cx, v, focus)
    } else {
        v.push((footer_arrow_touch_rect(lm, h, scale), Act::AllApps));
        focus.push(Act::AllApps);
        (0u64, None, None, None, GpuOverlayKind::None)
    };

    let p_now = PERSON.get();
    if !p_now.desktop && !p_now.blur_only && !see_through() && imported_id(p_now.pattern).is_some() && PATTERN_BG.get().6 == 0 {
        sync_dll();
        sync_dll8();
    }
    let live = if p_now.blur_only { i18n::glass::live_gen() as u64 } else { 0 };
    let bg_key = hash_words(&[
        30, w as u64, h as u64, bgc as u64, accent() as u64,
        p_now.pattern as u64, p_now.background as u64,
        p_now.desktop as u64, p_now.blur_only as u64, see_through() as u64,
        cached_background_key(), live, pattern_gen() as u64, PATTERN_BG.get().6 as u64,
    ]);
    let head_over = match cx.over {
        Some(a @ (Act::User | Act::Model(M_HDR_SEARCH))) => Some(a),
        _ => None,
    };
    let head_focus = focus.get(cx.focus).is_some_and(|a| matches!(a, Act::User | Act::Model(M_HDR_SEARCH)));
    let head_key = hash_words(&[
        31, w as u64, hash_bytes(0, name.as_bytes()),
        head_focus as u64, if head_focus { cx.focus as u64 } else { 0 },
        gpu_hash_act(head_over), accent() as u64, bgc as u64,
    ]);
    let foot_over = match cx.over {
        Some(a @ Act::AllApps) => Some(a),
        _ => None,
    };
    let foot_focus = !bar_open && focus.get(cx.focus).is_some_and(|a| matches!(a, Act::AllApps));
    let foot_focused = foot_focus && focus_shown();
    let foot_key = if bar_open {
        hash_words(&[33, w as u64, ab_h as u64, ab_cmd_hash, CUSTOMIZE_MODE.get() as u64, GROUP_BAR.get().is_some() as u64, sel_keys.len() as u64, accent() as u64, win81_blur_on() as u64])
    } else {
        hash_words(&[
            32, w as u64, h as u64, hash_bytes(0, cx.note.as_bytes()),
            foot_focused as u64,
            gpu_hash_act(foot_over), bgc as u64,
        ])
    };
    let ph = cross_group_placeholder(lay, step, gap, ty, scroll, voff)
        .map(|r| (r.left, r.top, (r.right - r.left).max(0), (r.bottom - r.top).max(0)));

    let alpha_tiles = alpha_glass || tile_glass() || tile_rad() > 0;
    let scene = HomeScene {
        screen_w: w,
        screen_h: h,
        body_clip: (area.left, area.top, area.right, effective_foot_top - sc(2)),
        head_h: sc(HEAD),
        foot_top: effective_foot_top,
        bg_key,
        head_key,
        foot_key,
        foot_hover: bar_hover,
        foot_focus: bar_focus,
        overlay,
        accent: accent(),
        focus_stroke: sc(2) as f32,
        alpha_tiles,
        placeholder: ph,
        captions,
        tiles,
        lifted: lifted_quad,
    };

    let clean_cx = Ctx { w: cx.w, h: cx.h, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() };
    let res = super::host::with_gpu(|p| {
        render_home(
            p,
            &scene,
            |sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                background(sdc, &Ctx { w: sw, h: sh, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() }, bgc);
            },
            |ci, sdc, cw, ch| {
                let Some(cap) = lay.caps.get(ci) else { return };
                let _g = super::host::host_begin_paint_g(sdc);
                let rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
                SelectObject(sdc, f.get(16, 300, false));
                if let Some(gi) = cap.group {
                    if CUSTOMIZE_MODE.get() {
                        let box_rc = RECT { left: 0, top: 0, right: cw.min(sc(267)), bottom: ch };
                        paint_name_group_box(sdc, f, box_rc, gi, "", accent(), scale);
                    } else {
                        let default = if named_groups > 1 && gi > 0 { format!("{} {}", t_pinned(), gi + 1) } else { t_pinned().to_string() };
                        group_caption(sdc, cx, f.get(16, 300, false), rc, gi, &cap.title, &default, dim);
                    }
                } else {
                    text(sdc, &cap.title, rc, dim, DT_LEFT);
                }
            },
            |idx, sdc, tw, th| {
                let _g = super::host::host_begin_paint_g(sdc);
                let rc = RECT { left: 0, top: 0, right: tw, bottom: th };
                if !alpha_tiles {
                    fill(sdc, rc, bgc, 0);
                }
                if alpha_glass {
                    super::start::set_per_pixel_tiles(false);
                }
                if let Some(p) = lay.placed.get(idx) {
                    if p.list == LIST_DESKTOP {
                        desktop_tile(sdc, &clean_cx, f, rc);
                    } else if let Some(app) = d.item(p.list, p.i) {
                        tile(sdc, &clean_cx, f, p.a, None, rc, app, p.size);
                    }
                } else if let Some((lk, is_desk, lsize, _)) = lift_data {
                    if is_desk {
                        desktop_tile_lift(sdc, f, rc);
                    } else if let Some(app) = d.item(LIST_PINNED, lk) {
                        tile(sdc, &clean_cx, f, Act::Nop, None, rc, app, lsize);
                    }
                }
                if alpha_glass {
                    super::start::set_per_pixel_tiles(true);
                }
            },
            |sdc, sw, _| {
                let _g = super::host::host_begin_paint_g(sdc);
                SelectObject(sdc, f.get(42, 300, false));
                text(sdc, t_start(), RECT { left: lm, top: sc(28), right: sw / 2, bottom: sc(92) }, WHITE, DT_LEFT);
                lit(sdc, cx, Act::User, HK + 1, hl.user, 0);
                if nw > 0 {
                    SelectObject(sdc, nfont);
                    text(sdc, &name, RECT { left: hl.user.left, top: hl.avatar_ring.top, right: hl.avatar_ring.left - sc(10), bottom: hl.avatar_ring.bottom }, WHITE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                }
                let av_in = RECT { left: hl.avatar_ring.left + sc(5), top: hl.avatar_ring.top + sc(5), right: hl.avatar_ring.right - sc(5), bottom: hl.avatar_ring.bottom - sc(5) };
                avatar(sdc, f, av_in);
                rings_draw(sdc, &[hl.avatar_ring], WHITE, (1.4 * scale).max(1.2));
                draw_magnifier_glyph(sdc, (hl.magnifier.left + hl.magnifier.right) / 2, (hl.magnifier.top + hl.magnifier.bottom) / 2, sc(10).max(6), WHITE, (2.4 * scale).max(1.6));
            },
            |sdc, sw, sh| {
                if bar_open {
                    paint_gpu_bar_foot(sdc, sw, sh, cx, f, scale);
                } else {
                    paint_gpu_foot(sdc, cx, f, sw, sh, bgc, lm, rm, scale, false, false, foot_focused);
                }
            },
            |sdc, sw, sh| {
                paint_gpu_overlay(sdc, sw, sh, f, scale, &overlay_kind);
            },
        )
    });
    match res {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            super::start::open_trace(&format!("gpu-home-error {e} fallback=gdi"));
            super::host::drop_gpu_presenter();
            v.clear();
            focus.clear();
            false
        }
        None => {
            v.clear();
            focus.clear();
            false
        }
    }
}

fn appbar_top_or_bottom(h: i32, scale: f32, bar_open: bool) -> i32 {
    if bar_open { h - appbar_height(h, scale) } else { h }
}

/// Home small-cell row count (even, minimum 4): with Show more tiles on (`tile_grid(true)` step 58 / gap 4 logical) a
/// 1080p Surface Start zone (`avail = 765` physical px) fits 8 small rows = 4 medium-tile rows instead of 6.
fn home_rows(avail: i32, step: i32, gap: i32, more_tiles: bool) -> i32 {
    (((avail + gap).max(0) / step.max(1)) & !1).clamp(4, if more_tiles { 20 } else { 16 })
}

/// Pure: true when `pointer` lies farther than `margin` from every `[left, right]` group span (far outside its group).
fn far_outside_groups(spans: &[(i32, i32)], pointer: i32, margin: i32) -> bool {
    if spans.is_empty() {
        return false;
    }
    let d = spans.iter().map(|&(l, r)| if pointer < l { l - pointer } else if pointer > r { pointer - r } else { 0 }).min().unwrap_or(0);
    d > margin.max(1)
}

/// Client-space dirty rect covering a lifted tile's old and new positions when it moves within the same target cell.
pub(super) fn lift_dirty_rect(old_x: i32, old_y: i32, x: i32, y: i32, gx: i32, gy: i32, k: usize) -> Option<RECT> {
    let d = unsafe { Data::now() };
    let app = d.item(LIST_PINNED, k)?;
    let is_desktop = d.pinned.get(k).copied() == Some(super::start::DESKTOP_PIN_IDX);
    let size = if is_desktop { tile_size_or("desktop", TileSize::Wide) } else { tile_size(&Data::path_of(app)) };
    let (cw, ch) = size.cells();
    let (step_l, gap_l) = crate::charms::settings::tile_grid(crate::charms::settings::tiles_flags().more_tiles);
    let step = sc(step_l);
    let gap = sc(gap_l);
    let (w, h) = (cw * step - gap, ch * step - gap);
    let (client_w, client_h) = super::start::client_wh();
    let a = super::start::lift_box(old_x, old_y, gx, gy, w, h, client_w, client_h);
    let b = super::start::lift_box(x, y, gx, gy, w, h, client_w, client_h);
    let u = RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) };
    let pad = sc(10);
    Some(RECT { left: (u.left - pad).max(0), top: (u.top - pad).max(0), right: (u.right + pad).min(client_w), bottom: (u.bottom + pad).min(client_h) })
}

/// Pure free-cell search over a per-column occupied-row bitmask: identical tie-breaking to scanning `col` then `row`
/// with `score = |col-target_col|*100 + |row-target_row|` (`score < best`), without re-scanning every placed tile per cell.
fn nearest_free_cell(occ: &[u32], rows: i32, cw: i32, ch: i32, target_col: i32, target_row: i32, max_col: i32) -> Option<(i32, i32)> {
    if cw <= 0 || ch <= 0 || rows - ch < 0 || max_col < 0 {
        return None;
    }
    let span: u32 = if ch >= 32 { u32::MAX } else { (1u32 << ch) - 1 };
    let mut best: Option<(i32, i32, i32)> = None;
    for col in 0..=max_col {
        for row in 0..=(rows - ch) {
            let mask = span << row;
            let mut free = true;
            for x in 0..cw as usize {
                let bits = occ.get(col as usize + x).copied().unwrap_or(0);
                if bits & mask != 0 {
                    free = false;
                    break;
                }
            }
            if !free {
                continue;
            }
            let score = (col - target_col).abs() * 100 + (row - target_row).abs();
            if best.is_none_or(|(_, _, old)| score < old) {
                best = Some((col, row, score));
            }
        }
    }
    best.map(|(c, r, _)| (c, r))
}

use super::tile_motion::{self as tm, Flow, Group as GridGroup, Tile as GridTile};

#[derive(Clone, Debug)]
struct SnapTile {
    id: usize,
    path: String,
    w: i32,
    h: i32,
    col: i32,
    row: i32,
}

#[derive(Clone, Debug)]
struct SnapGroup {
    group: usize,
    base_cols: i32,
    tiles: Vec<SnapTile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewTile {
    id: usize,
    path: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DragPreview {
    group: usize,
    tiles: Vec<PreviewTile>,
}

/// Frozen layout captured at lift start; `preview` is recomputed from it on each drag frame, never persisted.
struct DragState {
    k: usize,
    path: String,
    source_group: usize,
    rows: i32,
    step: i32,
    gap: i32,
    ty: i32,
    groups: Vec<SnapGroup>,
    preview: Option<DragPreview>,
}

thread_local! {
    static DRAG: RefCell<Option<DragState>> = const { RefCell::new(None) };
    static DRAG_VER: Cell<u32> = const { Cell::new(0) };
    static DRAG_FAR_OUTSIDE: Cell<bool> = const { Cell::new(false) };
}

fn drag_ver() -> u32 {
    DRAG_VER.get()
}

fn bump_drag_ver() {
    DRAG_VER.set(DRAG_VER.get().wrapping_add(1));
}

fn item_pin_id(item: &(u8, usize, TileSize)) -> Option<usize> {
    match item.0 {
        LIST_DESKTOP => super::pin_index(DESKTOP_PIN_PATH),
        LIST_PINNED => Some(item.1),
        _ => None,
    }
}

fn preview_positions(group: usize) -> Vec<(usize, i32, i32)> {
    DRAG.with_borrow(|slot| {
        slot.as_ref().and_then(|st| st.preview.as_ref()).filter(|p| p.group == group)
            .map(|p| p.tiles.iter().map(|t| (t.id, t.x, t.y)).collect()).unwrap_or_default()
    })
}

/// Maximum column shift of a group during an active drag: at most +2 Small tile cells (1 Medium width) beyond its
/// pre-drag `base_cols`, so dragging a tile rightward never pushes the next group endlessly away from the cursor while
/// still opening a 2-small-tile append pocket for a cross-group tile.
const MAX_DRAG_GROUP_EXPAND_CELLS: i32 = 2;

fn clamp_drag_group_cols(raw_cols: i32, preview_cols: i32, base_cols: Option<i32>) -> i32 {
    match base_cols {
        Some(bc) => raw_cols.max(preview_cols).min(bc.max(2) + MAX_DRAG_GROUP_EXPAND_CELLS),
        None => raw_cols,
    }
}

fn clamp_drag_target_col(target_col: i32, other_cols: i32) -> i32 {
    target_col.clamp(0, other_cols.max(0))
}

fn drag_group_layout_cols(group: usize, raw_cols: i32) -> i32 {
    DRAG.with_borrow(|slot| {
        let Some(st) = slot.as_ref() else { return raw_cols };
        let base_cols = st.groups.iter().find(|g| g.group == group).map(|g| g.base_cols);
        let preview_cols = st.preview.as_ref().filter(|p| p.group == group)
            .and_then(|p| p.tiles.iter().map(|t| t.x + t.w).max()).unwrap_or(0);
        clamp_drag_group_cols(raw_cols, preview_cols, base_cols)
    })
}

/// Captures the committed layout before a drag starts. Called from `lift_begin` on the UI thread.
pub(super) fn drag_begin(k: usize) {
    let d = unsafe { Data::now() };
    let state = HOME.with_borrow(|lay| {
        let (rows, step, ty, groups) = capture_home_groups(d.as_ref(), lay)?;
        let (_, gap_l) = crate::charms::settings::tile_grid(crate::charms::settings::tiles_flags().more_tiles);
        let gap = sc(gap_l);
        let source_group = groups.iter().find(|g| g.tiles.iter().any(|t| t.id == k))?.group;
        let path = groups.iter().flat_map(|g| g.tiles.iter()).find(|t| t.id == k).map(|t| t.path.clone())
            .or_else(|| super::pins().get(k).cloned())?;
        Some(DragState { k, path, source_group, rows, step, gap, ty, groups, preview: None })
    });
    let changed = state.is_some();
    DRAG_FAR_OUTSIDE.set(false);
    let prev = DRAG.with_borrow_mut(|slot| std::mem::replace(&mut *slot, state));
    if changed || prev.is_some() {
        bump_drag_ver();
    }
}

/// Clears an active preview without touching persisted positions (release without movement, cancel, view change).
pub(super) fn drag_cancel() {
    DRAG_FAR_OUTSIDE.set(false);
    let had = DRAG.with_borrow_mut(|slot| slot.take().is_some());
    if had {
        bump_drag_ver();
    }
}

/// One drag frame: recompute the target group's preview from the frozen snapshot only. Returns true when the preview
/// layout changed; nothing is written to disk here.
pub(super) fn lift_place(k: usize, gx: i32, gy: i32, x: i32, y: i32) -> bool {
    let (rows, ty, step, gap, scroll, regions) = HOME.with_borrow(|lay| {
        let (_, gap_l) = crate::charms::settings::tile_grid(crate::charms::settings::tiles_flags().more_tiles);
        (lay.key.0, lay.key.1, lay.key.3, sc(gap_l), scroll_of(0), lay.groups.clone())
    });
    if regions.is_empty() || rows <= 0 || step <= 0 {
        return false;
    }
    let Some((cw, ch)) = DRAG.with_borrow(|slot| {
        let st = slot.as_ref()?;
        let t = st.groups.iter().flat_map(|g| g.tiles.iter()).find(|t| t.id == k)?;
        Some((t.w, t.h))
    }) else {
        return false;
    };
    let pointer = x + scroll;
    let spans: Vec<(i32, i32)> = regions.iter().map(|r| (r.x, r.x + r.w)).collect();
    if far_outside_groups(&spans, pointer, 2 * step) {
        // Keep GROUP_BAR = None during drag so the GPU 60 FPS path stays active; dropping here creates a new group directly.
        let far_changed = !DRAG_FAR_OUTSIDE.replace(true);
        let preview_changed = DRAG.with_borrow_mut(|slot| {
            let Some(st) = slot.as_mut() else { return false };
            if st.preview.take().is_some() {
                bump_drag_ver();
                true
            } else {
                false
            }
        });
        return preview_changed || far_changed;
    }
    let Some(region) = regions.iter().min_by_key(|region| {
        if pointer < region.x { region.x - pointer } else if pointer > region.x + region.w { pointer - region.x - region.w } else { 0 }
    }).copied() else {
        return false;
    };
    let mut bar_changed = DRAG_FAR_OUTSIDE.replace(false);
    if matches!(GROUP_BAR.get(), Some(GroupBar::DropNewGroup(_))) {
        GROUP_BAR.set(None);
        bar_changed = true;
    }
    let group = region.group;
    let center_x = (x - gx + scroll) as f32 + (cw * step - gap) as f32 * 0.5;
    let center_y = (y - gy) as f32 + (ch * step - gap) as f32 * 0.5;
    let target_col = ((center_x - region.x as f32) / step as f32 - cw as f32 * 0.5).round() as i32;
    let target_row = ((center_y - ty as f32) / step as f32 - ch as f32 * 0.5).round() as i32;
    let preview_changed = DRAG.with_borrow_mut(|slot| {
        let Some(st) = slot.as_mut() else { return false };
        let (other, origin) = if group == st.source_group {
            let Some(src) = st.groups.iter().find(|g| g.group == group) else { return false };
            let others: Vec<GridTile> = src.tiles.iter().filter(|t| t.id != k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
            let origin = src.tiles.iter().find(|t| t.id == k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h));
            (others, origin)
        } else {
            let Some(dst) = st.groups.iter().find(|g| g.group == group) else { return false };
            (dst.tiles.iter().map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect(), None)
        };
        let other_cols = other.iter().map(|t| t.x + t.w).max().unwrap_or(0);
        let clamped_col = clamp_drag_target_col(target_col, other_cols);
        let grid = GridGroup::new(Flow::Horizontal, rows, 0, other, origin);
        let Some(solved) = grid.solve(k, cw, ch, clamped_col, target_row) else { return false };
        let mut tiles = Vec::with_capacity(solved.len());
        for t in solved {
            let path = if t.id == k {
                st.path.clone()
            } else {
                st.groups.iter().flat_map(|g| g.tiles.iter()).find(|s| s.id == t.id).map(|s| s.path.clone()).unwrap_or_default()
            };
            tiles.push(PreviewTile { id: t.id, path, x: t.x, y: t.y, w: t.w, h: t.h });
        }
        let next = DragPreview { group, tiles };
        if st.preview.as_ref() == Some(&next) {
            return false;
        }
        st.preview = Some(next);
        bump_drag_ver();
        true
    });
    preview_changed || bar_changed
}

/// Commits the preview once on drop, compacts the target group (and a source group the tile left), and clears the drag
/// state. Persistence (`pins_save` / `groups_save` / `positions_save`) stays with the caller.
pub(super) fn drag_commit() -> bool {
    let far_outside = DRAG_FAR_OUTSIDE.replace(false);
    let Some(mut st) = DRAG.with_borrow_mut(|slot| slot.take()) else { return false };
    bump_drag_ver();
    let pin_k = super::pin_index(&st.path).unwrap_or(st.k);
    let drag_sel_key = selection_key_for(&st.path, st.path == DESKTOP_PIN_PATH);
    let multi_sel: Vec<String> = SEL_KEYS.with_borrow(|k| {
        if k.len() > 1 && sel_has(k, &drag_sel_key) { k.clone() } else { Vec::new() }
    });
    if far_outside {
        if !multi_sel.is_empty() {
            let apps = unsafe { Data::now() }.apps.clone();
            let paths: Vec<String> = multi_sel.into_iter().map(|k| {
                if k == DESKTOP_PIN_PATH { k } else { canonical_key_path(&apps, &k) }
            }).collect();
            let _ = super::start::move_pins_to_new_group(&paths);
            clear_selection();
        } else {
            super::start::move_pin_to_new_group(pin_k);
        }
        return true;
    }
    let Some(preview) = st.preview.take() else { return false };
    let target_group = preview.group;
    let mut changed = false;
    if target_group != st.source_group {
        if !super::start::move_pin_to_group(pin_k, target_group) {
            return false;
        }
        changed = true;
        if !multi_sel.is_empty() {
            let apps = unsafe { Data::now() }.apps.clone();
            for sk in &multi_sel {
                if *sk == drag_sel_key {
                    continue;
                }
                let p = if sk == DESKTOP_PIN_PATH { sk.clone() } else { canonical_key_path(&apps, sk) };
                if let Some(k_now) = super::pin_index(&p) {
                    let _ = super::start::move_pin_to_group(k_now, target_group);
                }
            }
            clear_selection();
        }
        if let Some(src) = st.groups.iter().find(|g| g.group == st.source_group) {
            let src_tiles: Vec<GridTile> = src.tiles.iter().filter(|t| t.id != st.k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
            let compacted = tm::compact(Flow::Horizontal, &src_tiles);
            for t in compacted {
                let Some(path) = src.tiles.iter().find(|s| s.id == t.id).map(|s| s.path.clone()) else { continue };
                let Some(k_now) = super::pin_index(&path) else { continue };
                let Some(grp) = super::start::pin_group_ordinal(k_now) else { continue };
                if set_tile_position(&path, grp, t.x, t.y) {
                    changed = true;
                }
            }
        }
    }
    let raw: Vec<GridTile> = preview.tiles.iter().map(|t| GridTile::new(t.id, t.x, t.y, t.w, t.h)).collect();
    let compacted = tm::compact(Flow::Horizontal, &raw);
    for t in compacted {
        let Some(path) = preview.tiles.iter().find(|s| s.id == t.id).map(|s| s.path.clone()) else { continue };
        let Some(k_now) = super::pin_index(&path) else { continue };
        let Some(grp) = super::start::pin_group_ordinal(k_now) else { continue };
        if set_tile_position(&path, grp, t.x, t.y) {
            changed = true;
        }
    }
    changed
}

/// Snapshot of every named group from the last painted Home layout (cell coordinates relative to its group region).
fn capture_home_groups(d: &Data, lay: &HomeLay) -> Option<(i32, i32, i32, Vec<SnapGroup>)> {
    if lay.groups.is_empty() || lay.key.0 <= 0 || lay.key.3 <= 0 {
        return None;
    }
    let (rows, ty, step) = (lay.key.0, lay.key.1, lay.key.3);
    let mut groups: Vec<SnapGroup> = Vec::new();
    for region in &lay.groups {
        let mut tiles = Vec::new();
        for p in &lay.placed {
            if p.group != region.group {
                continue;
            }
            let (id, path) = if p.list == LIST_DESKTOP {
                let Some(id) = super::pin_index(DESKTOP_PIN_PATH) else { continue };
                (id, DESKTOP_PIN_PATH.to_string())
            } else if p.list == LIST_PINNED {
                let Some(app) = d.item(p.list, p.i) else { continue };
                (p.i, Data::path_of(app))
            } else {
                continue;
            };
            tiles.push(SnapTile { id, path, w: p.size.cells().0, h: p.size.cells().1, col: (p.x - region.x) / step, row: (p.y - ty) / step });
        }
        if !tiles.is_empty() {
            let base_cols = tiles.iter().map(|t| t.col + t.w).max().unwrap_or(0).max(2);
            groups.push(SnapGroup { group: region.group, base_cols, tiles });
        }
    }
    Some((rows, step, ty, groups))
}

fn resize_pin_id(path: &str) -> Option<usize> {
    if path == "desktop" || path.eq_ignore_ascii_case(DESKTOP_PIN_PATH) {
        super::pin_index(DESKTOP_PIN_PATH)
    } else {
        super::pin_index(path)
    }
}

/// Resizes selected tiles in place: each tile keeps its cell (snapped to even coordinates and clamped inside the
/// group's rows), overlapping neighbours cascade forward along the horizontal flow, then empty strips compact and the
/// settled cells are persisted. Returns false when the painted layout is unavailable (caller then falls back to a plain
/// size change and the next paint packs the group).
pub(super) fn resize_cascade(paths: &[String], size: TileSize) -> bool {
    let d = unsafe { Data::now() };
    let snap = HOME.with_borrow(|lay| match capture_home_groups(d.as_ref(), lay) {
        Some((rows, _step, _ty, groups)) => Some((rows, groups)),
        None => None,
    });
    let Some((rows, mut groups)) = snap else { return false };
    let (nw, nh) = size.cells();
    let mut touched: Vec<usize> = Vec::new();
    let mut changed_any = false;
    for path in paths {
        let Some(id) = resize_pin_id(path) else { continue };
        let Some(gi) = groups.iter().position(|g| g.tiles.iter().any(|t| t.id == id)) else { continue };
        let Some(cur) = groups[gi].tiles.iter().find(|t| t.id == id).cloned() else { continue };
        if cur.w == nw && cur.h == nh {
            continue;
        }
        let others: Vec<GridTile> = groups[gi].tiles.iter().filter(|t| t.id != id).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
        let grid = GridGroup::new(Flow::Horizontal, rows, 0, others, None);
        let Some(solved) = grid.solve(id, nw, nh, cur.col, cur.row) else { continue };
        let compacted = tm::compact(Flow::Horizontal, &solved);
        for t in &compacted {
            if let Some(s) = groups[gi].tiles.iter_mut().find(|s| s.id == t.id) {
                s.col = t.x;
                s.row = t.y;
                s.w = t.w;
                s.h = t.h;
            }
        }
        if !touched.contains(&gi) {
            touched.push(gi);
        }
        changed_any = true;
    }
    for gi in touched {
        let grp = groups[gi].group;
        for t in &groups[gi].tiles {
            let Some(k_now) = super::pin_index(&t.path) else { continue };
            let g = super::start::pin_group_ordinal(k_now).unwrap_or(grp);
            set_tile_position(&t.path, g, t.col, t.row);
        }
    }
    if changed_any {
        for path in paths {
            set_tile_size(path, size);
        }
    }
    changed_any
}

/// Drop-target placeholder for a cross-group drag (same-group placements use the lifted tile's own `Placed` slot).
fn cross_group_placeholder(lay: &HomeLay, step: i32, gap: i32, ty: i32, scroll: i32, voff: i32) -> Option<RECT> {
    DRAG.with_borrow(|slot| {
        let st = slot.as_ref()?;
        let pv = st.preview.as_ref()?;
        if pv.group == st.source_group {
            return None;
        }
        let region = lay.groups.iter().find(|r| r.group == pv.group)?;
        let t = pv.tiles.iter().find(|t| t.id == st.k)?;
        let (w, h) = (t.w * step - gap, t.h * step - gap);
        let (left, top) = (region.x + t.x * step - scroll, ty + t.y * step + voff);
        Some(RECT { left, top, right: left + w, bottom: top + h })
    })
}

/// Start opened: this model's own state starts fresh (the background is read again: the wallpaper may have changed).
pub(super) fn begin() {
    invalidate_scroll_reuse();
    clear_selection();
    DRAG_FAR_OUTSIDE.set(false);
    SORT_MENU_OPEN.set(false);
    // Keep cached APPS_BG and PATTERN_BG bitmaps across opens: keys (size, accent, bg, pattern, blur, DLL_GEN) decide
    // validity, so an unchanged Start blits its backdrop on frame 1 instead of flashing solid.
    clear_item_launch();
    PERSONALIZING.set(false);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
    PERSON.set(i18n::style::start81_personalization());
    unload_dll_keep_cache();
    BG_KEY.set(None); // background() re-validates BG by (w, h, bgc, background_key) and keeps the 8 MB bitmap if unchanged
    drop_see_composed();
    // Refresh desktop thumbnail on open (only if not hidden) without discarding warm LAY/HOME/CUSTOM caches.
    refresh_desktop_bg_sync();
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
    SORT.set(0);
    JUMP.set(None);
    CHECK.set(None);
}

/// Start closed: the screen-sized background (8 MB at 1920 x 1080) and the layouts go; the next open makes them again.
pub(super) unsafe fn prewarm_background() {
    PERSON.set(i18n::style::start81_personalization());
    let p = PERSON.get();
    if !p.desktop && !p.blur_only && !see_through() {
        if let Some(id) = imported_id(p.pattern) {
            sync_dll();
            sync_dll8();
            let [ml, mt, mr, mb] = crate::barmon::rect();
            let (w, h) = ((mr - ml).max(1), (mb - mt).max(1));
            let dc = CreateCompatibleDC(null_mut());
            if !dc.is_null() {
                let bmp = CreateCompatibleBitmap(dc, 1, 1);
                if !bmp.is_null() {
                    let old = SelectObject(dc, bmp as _);
                    paint_imported_background(dc, w, h, p.pattern, id, bg_color(), accent(), bg_color());
                    SelectObject(dc, old);
                    DeleteObject(bmp as _);
                }
                DeleteDC(dc);
            }
        }
    }
    if !desktop_hidden() {
        refresh_desktop_bg_sync();
    }
}

pub(super) fn end() {
    invalidate_scroll_reuse();
    clear_selection();
    DRAG_FAR_OUTSIDE.set(false);
    SORT_MENU_OPEN.set(false);
    // Keep cached APPS_BG, CUSTOM, LAY, and HOME across closes (all self-validate by key/serial) for instant warm opens.
    clear_item_launch();
    // Unload the DLL module/catalog handles, but KEEP the already-rendered PATTERN_BG bitmap and its DLL_GEN so the next
    // Start open paints the imported pattern from cache on its very first frame (never a solid colour flash while GDI+
    // recomposes 1920x1080). Bounded: one screen-sized DIB (~8 MB), invalidated by clear_resource_bitmaps on DLL path
    // change or explicit cache clear.
    DLL.take();
    DLL_READY.set(false);
    DLL_ERROR.set(false);
    PATTERN_BG_RETRY.set(0);
    PERSONALIZING.set(false);
    PERSON_PAGE.set(0);
    COLOR_DRAG.set(None);
    BG_KEY.set(None);
    drop_see_composed();
    // Keep cached DESKTOP_BG and key-validated BG wallpaper bitmap across closes too.
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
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
        let next = apply_style_defaults(next);
        update_personalization(|p| *p = next);
        return false;
    }
    if is_group_bar_code(n) {
        run_group_bar_cmd(n);
        return false;
    }
    match n {
        M_NAME | M_USED => {
            SORT_MENU_OPEN.set(false);
            SORT.set(if n == M_USED { 1 } else { 0 });
            JUMP.set(None);
            set_view(View::AllApps);
        }
        M_SORT_MENU => {
            SORT_MENU_OPEN.set(!SORT_MENU_OPEN.get());
        }
        M_HDR_SEARCH => {
            crate::charms::open_search_charm();
            winrust_common::touch::field_focus();
        }
        M_AB_CUSTOMIZE => {
            toggle_customize_mode();
        }
        n if code_to_bar_cmd(n).is_some() => {
            if let Some(c) = code_to_bar_cmd(n) {
                return run_bar_cmd(c);
            }
        }
        n if (M_AB_SIZE0..M_AB_SIZE0 + 4).contains(&n) => {
            apply_size_choice((n - M_AB_SIZE0) as usize);
        }
        n if (M_AB_LIVE0..M_AB_LIVE0 + 10).contains(&n) => {
            let apps = Data::now().apps.clone();
            let key = SEL_KEYS.with_borrow(|k| k.first().cloned());
            if let Some(k) = key.filter(|k| k != DESKTOP_PIN_PATH && !k.starts_with("winrust:")) {
                let p = canonical_key_path(&apps, &k);
                match n - M_AB_LIVE0 {
                    0 => super::livetile::set_custom_feed(&p, Some("builtin=nowplaying")),
                    1 => {
                        let pics = std::env::var_os("USERPROFILE")
                            .map(|u| std::path::PathBuf::from(u).join("Pictures").to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if !pics.is_empty() {
                            super::livetile::set_custom_feed(&p, Some(&format!("gallery={pics}")));
                        }
                    }
                    2 => super::livetile::set_custom_feed(&p, Some("builtin=clock")),
                    3 => super::livetile::set_custom_feed(&p, Some("builtin=calendar")),
                    4 => super::livetile::set_custom_feed(&p, Some("builtin=sysmon")),
                    5 => super::livetile::set_custom_feed(&p, Some("builtin=battery")),
                    6 => super::livetile::set_custom_feed(&p, Some("builtin=storage")),
                    7 => super::livetile::set_custom_feed(&p, Some("builtin=network")),
                    8 => super::livetile::toggle(&p),
                    _ => super::livetile::set_custom_feed(&p, None),
                }
            }
            clear_selection();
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
    use super::{apply_style_defaults, remap_straight_rgb, AppsLay, COLOR_WORK, M_ACCENT, M_BACKGROUND, M_DESKTOP_BG, M_GROUP, M_PATTERN, M_USER, PERSON, PERSONALIZING, PERSON_COLORS, PERSON_PAGE, alphabet_heading_command, artwork_size, band_part_y, choose_custom_color, color_at, color_editor_layout, color_hex, color_palette_layout, color_with_channel, cover_crop, first_free, free, edge_bands, imported_id, imported_pattern, nearest_free_cell, recolor_pixels, launch_geometry, leave_custom_color, occupy, owns, personalization_choice, sc};

    #[test]
    fn imported_style_selection_adopts_its_default_colors_and_accent_remaps_follow_shading() {
        let base = winrust_common::style::Start81Personalization::DEFAULT;
        let mut p = base;
        p.pattern = imported_pattern(21_201).unwrap(); // warm swirl style
        p.background = 0x0011_2233;
        p.accent = 0x0044_5566;
        let chosen = apply_style_defaults(p);
        assert_eq!(chosen.background, super::super::start81dll::default_colors(21_201).unwrap().0);
        assert_eq!(chosen.accent, super::super::start81dll::default_colors(21_201).unwrap().1);
        assert_ne!(chosen.accent, base.accent);

        // Windows 8 styles and built-in patterns leave independent colors untouched.
        p.pattern = imported_pattern(10_101).unwrap();
        assert_eq!(apply_style_defaults(p), p);
        p.pattern = 7;
        assert_eq!(apply_style_defaults(p), p);

        // AccentCb remap: accent itself maps to accent, half-shade maps darker, white highlight stays white.
        use super::super::start81dll::LayerTint;
        let cb = 0x0046_17B4;
        let (mr, mg, mb) = (cb & 255, (cb >> 8) & 255, (cb >> 16) & 255);
        let lum = |r: u32, g: u32, b: u32| (r * 299 + g * 587 + b * 114) / 1000;
        assert_eq!(remap_straight_rgb(mr, mg, mb, LayerTint::AccentCb(cb), 0, cb), (mr, mg, mb));
        let accent = 0x00D4_3F8E; // R=0x8E, G=0x3F, B=0xD4
        let (r2, g2, b2) = remap_straight_rgb(mr / 2, mg / 2, mb / 2, LayerTint::AccentCb(cb), 0, accent);
        assert!(lum(r2, g2, b2) < lum(0x8E, 0x3F, 0xD4));
        assert_eq!(remap_straight_rgb(255, 255, 255, LayerTint::AccentCb(cb), 0, accent), (255, 255, 255));

        // BgMono moves dark masks into the background/accent teal family (never grey or magenta).
        let bg_teal = 0x0044_3F00; // R=0x00, G=0x3F, B=0x44
        let accent_teal = 0x0094_8C10; // R=0x10, G=0x8C, B=0x94
        let (tr, tg, tb) = remap_straight_rgb(20, 20, 20, LayerTint::BgMono, bg_teal, accent_teal);
        assert!(tb > tr && tg > tr, "octopus tint stays in the teal family: {tr},{tg},{tb}");
    }

    #[test]
    fn imported_patterns_compose_offscreen_with_true_alpha_and_no_gdi_leak() {
        use super::*;
        use std::ffi::c_void;
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS};
        let Ok(path) = std::env::var("WINRUST_TEST_PATTERN_DLL") else { return };
        let Some(catalog) = (unsafe { super::super::start81dll::Catalog::open(std::path::Path::new(&path)) }) else { return };
        let previews = catalog.preview_ids(150);
        assert_eq!(previews.len(), 19);
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0, "GdiplusStartup failed");
        }
        DLL.with_borrow_mut(|d| *d = Some(catalog));
        DLL_READY.set(true);

        // Memory DIB target only (no window, no activation, no server desktop pixels).
        let (w, h) = (1280i32, 720i32);
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB as u32,
            ..unsafe { std::mem::zeroed() }
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = unsafe { CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
        assert!(!dib.is_null() && !bits.is_null());
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        let old = unsafe { SelectObject(dc, dib as _) };
        let px = unsafe { std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize) };

        // Uncached direct draw into GDI+ graphics checks every layer's decode/lock/bitmap/draw status is 0.
        for preview in &previews {
            if *preview == 20_001 { continue; }
            let (bg, accent) = super::super::start81dll::default_colors(*preview).unwrap_or((0x0016_2f2f, 0x00b4_1746));
            unsafe {
                fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, bg, 0);
                let mut g: *mut GpGraphics = null_mut();
                assert_eq!(GdipCreateFromHDC(dc, &mut g), 0);
                let res = DLL.with_borrow(|d| d.as_ref().map(|c| super::draw_plan_into(g, c, *preview, bg, accent, w, h)));
                if !g.is_null() { GdipDeleteGraphics(g); }
                if let Some((drawn, worst)) = res {
                    assert!(worst == 0, "layer draw status {worst} for {preview} ({drawn} drawn)");
                    if *preview != 20_001 {
                        let bg_rgb = colorref_to_dib_pixel(bg) & 0x00FF_FFFF;
                        let changed = px.iter().filter(|p| (**p & 0x00FF_FFFF) != bg_rgb).count();
                        assert!(changed * 100 > (w * h) as usize, "preview {preview} direct draw too faint: {changed} px");
                    }
                }
            }
        }

        // Warm GDI+'s internal bitmap caches via full cached pipeline once across all styles.
        for preview in &previews {
            let (bg, accent) = super::super::start81dll::default_colors(*preview).unwrap_or((0x0016_2f2f, 0x00b4_1746));
            super::PATTERN_BG_RETRY.set(0);
            unsafe {
                super::paint_imported_background(dc, w, h, imported_pattern(*preview).unwrap(), *preview, bg, accent, bg);
                super::paint_imported_thumbnail(dc, RECT { left: 10, top: 10, right: 150, bottom: 90 }, *preview, bg);
            }
        }
        let g0 = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };

        let mut pass_deltas = [0i32; 2];
        for pass in 0..2 {
            let pass_start_g = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            for preview in previews.iter().copied() {
                let (bg, accent) = super::super::start81dll::default_colors(preview).unwrap_or((0x0016_2f2f, 0x00b4_1746));
                let pattern = imported_pattern(preview).unwrap();
                super::PATTERN_BG_RETRY.set(0);
                unsafe { super::paint_imported_background(dc, w, h, pattern, preview, bg, accent, bg) };
                let bg_dib = colorref_to_dib_pixel(bg) & 0x00FF_FFFF;
                let changed_first = px.iter().filter(|p| (**p & 0x00FF_FFFF) != bg_dib).count();
                if preview != 20_001 {
                    assert!(changed_first * 100 > (w * h) as usize, "preview {preview} drew almost nothing: {changed_first} changed px");
                }
                if pass == 0 {
                    if let Ok(dir) = std::env::var("WINRUST_PATTERN_SHOT_DIR") {
                        let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
                        std::fs::write(std::path::Path::new(&dir).join(format!("rust_{preview}_{w}x{h}.bgra")), bytes).unwrap();
                    }
                }

                // Second paint must come from the cached PATTERN_BG DIB (blit) and produce identical output.
                unsafe { std::ptr::write_bytes(bits, 0xFF, (w * h) as usize * 4) };
                unsafe { super::paint_imported_background(dc, w, h, pattern, preview, bg, accent, bg) };
                let changed_second = px.iter().filter(|p| (**p & 0x00FF_FFFF) != bg_dib).count();
                assert_eq!(changed_first, changed_second, "cached blit differs for {preview}");

                // Thumbnail path uses official 102x102 preview over style bg, clipped to rect, leaving outside untouched.
                for p in px.iter_mut() { *p = 0xFF12_3456; }
                unsafe { super::paint_imported_thumbnail(dc, RECT { left: 10, top: 10, right: 150, bottom: 90 }, preview, bg) };
                assert_eq!(px[0], 0xFF12_3456, "thumbnail bled outside its rectangle for {preview}");
                assert!(px.iter().any(|p| *p != 0xFF12_3456), "thumbnail empty for {preview}");
            }
            let pass_end_g = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            pass_deltas[pass] = pass_end_g as i32 - pass_start_g as i32;
        }

        clear_resource_bitmaps();
        unsafe { SelectObject(dc, old); DeleteDC(dc); DeleteObject(dib as _); }
        DLL.with_borrow_mut(|d| { *d = None; });
        DLL_READY.set(false);
        // GDI+ warms internal caches on the first pass; the next identical pass must plateau (no per-draw leak).
        // Process-wide GDI count also absorbs parallel test threads, so allow a modest bound above zero.
        assert!(pass_deltas[1] <= 32, "GDI object leak on steady-state pass: warm={g0} pass-deltas={pass_deltas:?}");
    }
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
        for command in [M_USER, 60100u16, M_GROUP, M_GROUP + 200] { // 60100 overlaps imported pattern ids
            assert!(owns(command), "the pane did not claim imported command {command}");
            assert!(personalization_choice(winrust_common::style::Start81Personalization::DEFAULT, command).is_some());
        }
        assert!(!owns(65_000));
        PERSONALIZING.set(false);
        assert!(!owns(M_GROUP), "a closed pane must leave Start's core commands alone");
    }

    #[test]
    fn more_tiles_gives_four_medium_rows_on_1080p_and_far_outside_group_detects() {
        use super::{far_outside_groups, group_bar_items, home_rows, is_group_bar_code, GroupBar};
        // Surface 1920x1080 at 150%: Home zone avail = 765 physical px. step/gap are physical px here.
        assert_eq!(home_rows(765, 120, 15, false), 6, "Show more tiles off: 3 medium-tile rows (6 small rows)");
        assert_eq!(home_rows(765, 87, 6, true), 8, "Show more tiles on: 4 medium-tile rows (8 small rows)");
        let spans = [(100, 400), (460, 760)];
        assert!(!far_outside_groups(&spans, 200, 200));
        assert!(!far_outside_groups(&spans, 430, 100), "in the small 60px gap between groups is not far outside");
        assert!(far_outside_groups(&spans, 1100, 200), "well past the last group is far outside");
        assert!(!far_outside_groups(&[], 1100, 200));
        for m in [GroupBar::Caption(0), GroupBar::Empty, GroupBar::PickNewGroup, GroupBar::DropNewGroup(1)] {
            for (code, label) in group_bar_items(m) {
                assert!(is_group_bar_code(code));
                assert!(!label.is_empty());
            }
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
        assert_eq!((first.cx, first.cy, first.half_w, first.half_h, first.angle_rad, first.show_back), (175.0, 275.0, 75.0, 75.0, 0.0, false));
        let pre_flip = launch_geometry(rect, 1280, 720, 0.3);
        assert!(!pre_flip.show_back && pre_flip.angle_rad > 0.0 && pre_flip.angle_rad < std::f32::consts::FRAC_PI_2);
        let middle = launch_geometry(rect, 1280, 720, 0.5);
        assert!(middle.show_back && middle.angle_rad < 0.0);
        assert!(middle.half_w > first.half_w, "the tile expands upright without mirroring");
        assert!(middle.half_h > first.half_h, "the tile expands while moving to centre");
        assert!(middle.cx > first.cx && middle.cy > first.cy);
        let last = launch_geometry(rect, 1280, 720, 1.0);
        assert_eq!((last.cx, last.cy, last.half_w, last.half_h, last.angle_rad, last.show_back), (640.0, 360.0, 640.0, 360.0, 0.0, true));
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

    #[test]
    fn nearest_free_cell_matches_reference_brute_force_on_random_layouts() {
        // Deterministic xorshift so failures reproduce exactly.
        let mut seed: u32 = 0x9E37_79B9;
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
        for _case in 0..600 {
            let rows: i32 = (4 + (next() % 8) as i32) & !1; // even 4..=18 like the real clamp
            let cw: i32 = 1 + (next() % 4) as i32;
            let ch: i32 = 1 + (next() % 4) as i32;
            if ch > rows { continue; }
            let max_col: i32 = (next() % 20) as i32;
            // Rectangles (col, row, w, h) acting as `placed` boxes in cell units.
            let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
            for _ in 0..(next() % 35) {
                rects.push(((next() % 16) as i32, (next() % rows.max(1) as u32) as i32, 1 + (next() % 4) as i32, 1 + (next() % 3) as i32));
            }
            // Reference brute-force overlap exactly as original `lift_place` wrote it.
            let target_col = (next() % (max_col as u32 + 6)) as i32 - 3;
            let target_row = (next() % (rows.max(1) as u32)) as i32;
            let mut best: Option<(i32, i32, i32)> = None;
            for col in 0..=max_col.max(0) {
                for row in 0..=(rows - ch).max(0) {
                    let blocked = rects.iter().any(|&(pc, pr, pw, ph)| col < pc + pw && col + cw > pc && row < pr + ph && row + ch > pr);
                    if blocked { continue; }
                    let score = (col - target_col).abs() * 100 + (row - target_row).abs();
                    if best.is_none_or(|(_, _, old)| score < old) { best = Some((col, row, score)); }
                }
            }
            let want = best.map(|(c, r, _)| (c, r));
            let mut occ = vec![0u32; (max_col + cw).max(1) as usize + 2];
            for &(pc, pr, pw, ph) in &rects {
                for c in pc.max(0)..(pc + pw).max(0) {
                    if let Some(slot) = occ.get_mut(c as usize) {
                        for r in pr.max(0)..(pr + ph).min(32) { *slot |= 1u32 << r; }
                    }
                }
            }
            assert_eq!(nearest_free_cell(&occ, rows, cw, ch, target_col, target_row, max_col), want,
                "parity mismatch rows={rows} cw={cw} ch={ch} target=({target_col},{target_row}) max_col={max_col}");
        }
    }
}



#[cfg(test)]
mod phase3_tests {
    use super::*;
    use std::ffi::c_void;

    fn in_bounds(inner: RECT, outer: RECT) -> bool {
        inner.left >= outer.left && inner.top >= outer.top && inner.right <= outer.right && inner.bottom <= outer.bottom
    }

    #[test]
    fn header_layout_has_magnifier_rightmost_and_no_power_action() {
        for scale in [1.0f32, 1.5] {
            let w = (1280.0 * scale).round() as i32;
            let h = (720.0 * scale).round() as i32;
            for nw in [0, (80.0 * scale) as i32, (200.0 * scale) as i32] {
                let hl = header_layout(w, scale, nw);
                assert_eq!(hl.magnifier.right, w - rl(40, scale));
                assert!(hl.user.right < hl.magnifier.left, "user and magnifier must not overlap (user.right={}, magnifier.left={})", hl.user.right, hl.magnifier.left);
                assert!(hl.avatar_ring.left >= hl.user.left && hl.avatar_ring.right <= hl.user.right);
                assert_eq!(hl.avatar_ring.right - hl.avatar_ring.left, rl(38, scale));
                assert!(hl.user.left >= w / 2);
            }
            // Header hit actions produced for Home contain User and Model(M_HDR_SEARCH), never Act::PowerMenu.
            let hl = header_layout(w, scale, rl(70, scale));
            let header_hits = vec![(hl.user, Act::User), (hl.magnifier, Act::Model(M_HDR_SEARCH))];
            assert!(header_hits.iter().all(|(_, a)| *a != Act::PowerMenu));
            assert_eq!(header_hits.last().map(|x| x.1), Some(Act::Model(M_HDR_SEARCH)));
            // Footer ring sits near bottom-left and stays inside window at both scales.
            let lm = rl(LM, scale).min(w / 10).max(rl(24, scale));
            let fr = footer_arrow_rect(lm, h, scale);
            assert!(fr.left >= 0 && fr.top >= sc(HEAD) && fr.right < w && fr.bottom < h);
        }
    }

    #[test]
    fn appbar_geometry_and_command_mapping_cover_all_contexts() {
        assert_eq!(appbar_fill_alpha(false), 255);
        assert_eq!(appbar_fill_alpha(true), 202);
        for scale in [1.0f32, 1.5] {
            let w = (1280.0 * scale).round() as i32;
            let h = (720.0 * scale).round() as i32;
            if scale == 1.5 {
                assert_eq!(appbar_height(h, scale), 124); // 124 physical px at 1080p like Shots 1/31/32
            }
            for n in 0..=4usize {
                let g = appbar_layout(w, h, scale, n);
                assert!(in_bounds(g.bar, RECT { left: 0, top: 0, right: w, bottom: h }));
                assert_eq!(g.circles.len(), n);
                assert_eq!(g.cells.len(), n);
                for i in 0..n {
                    assert!(in_bounds(g.circles[i], g.bar) && in_bounds(g.labels[i], g.bar) && in_bounds(g.cells[i], g.bar));
                    assert!(g.labels[i].top >= g.circles[i].bottom);
                    if i + 1 < n {
                        assert!(g.circles[i].right < g.circles[i + 1].left, "circles overlap");
                        assert!(g.cells[i].right <= g.cells[i + 1].left, "command hit cells overlap");
                    }
                    assert!(g.cells[i].right <= g.cust_cell.left, "left command cell collides with Customize cell");
                }
                assert!(in_bounds(g.cust_circle, g.bar) && in_bounds(g.cust_label, g.bar));
                assert!(g.cust_circle.right <= g.cust_cell.right && g.cust_circle.left >= g.cust_cell.left);
            }
        }

        // Start single pinned desktop tile: Unpin from Start + Pin to taskbar + Resize + New group + Tile icon + Live tile + Run as admin + Uninstall; Customize on right.
        let s1 = bar_commands(&BarInput { apps_view: false, count: 1, all_pinned: true, all_taskbar_capable: true, all_taskbar_pinned: false, can_run_admin: true, can_uninstall: true, has_custom_icon: false }, false);
        assert_eq!(s1, vec![BarCmd::UnpinStart, BarCmd::PinTaskbar, BarCmd::Resize, BarCmd::NewGroup, BarCmd::CustomIcon, BarCmd::CustomLive, BarCmd::RunAdmin, BarCmd::Uninstall]);
        // Start Desktop tile (not taskbar-capable, no admin/uninstall): Unpin from Start + Resize + New group.
        let sd = bar_commands(&BarInput { apps_view: false, count: 1, all_pinned: true, all_taskbar_capable: false, all_taskbar_pinned: false, can_run_admin: false, can_uninstall: false, has_custom_icon: false }, false);
        assert_eq!(sd, vec![BarCmd::UnpinStart, BarCmd::Resize, BarCmd::NewGroup]);
        // Start multi-selection: Unpin + New group + Clear selection (no Resize/RunAdmin/Uninstall).
        let sm = bar_commands(&BarInput { apps_view: false, count: 2, all_pinned: true, all_taskbar_capable: false, all_taskbar_pinned: false, can_run_admin: false, can_uninstall: false, has_custom_icon: false }, false);
        assert_eq!(sm, vec![BarCmd::UnpinStart, BarCmd::NewGroup, BarCmd::ClearSelection]);
        // Apps single unpinned desktop file app: Pin to Start + Pin to taskbar + Tile icon + Live tile + Run as admin + Uninstall.
        let a1 = bar_commands(&BarInput { apps_view: true, count: 1, all_pinned: false, all_taskbar_capable: true, all_taskbar_pinned: false, can_run_admin: true, can_uninstall: true, has_custom_icon: false }, false);
        assert_eq!(a1, vec![BarCmd::PinStart, BarCmd::PinTaskbar, BarCmd::CustomIcon, BarCmd::CustomLive, BarCmd::RunAdmin, BarCmd::Uninstall]);
        // Apps single already-pinned taskbar-capable app: Unpin from Start + Unpin from taskbar + Tile icon + Reset icon + Live tile + Run as admin + Uninstall.
        let ap = bar_commands(&BarInput { apps_view: true, count: 1, all_pinned: true, all_taskbar_capable: true, all_taskbar_pinned: true, can_run_admin: true, can_uninstall: true, has_custom_icon: true }, false);
        assert_eq!(ap, vec![BarCmd::UnpinStart, BarCmd::UnpinTaskbar, BarCmd::CustomIcon, BarCmd::ResetIcon, BarCmd::CustomLive, BarCmd::RunAdmin, BarCmd::Uninstall]);
        // Apps Desktop row (not taskbar-capable, no admin/uninstall): only Pin to Start when unpinned (Shot 31).
        let ad = bar_commands(&BarInput { apps_view: true, count: 1, all_pinned: false, all_taskbar_capable: false, all_taskbar_pinned: false, can_run_admin: false, can_uninstall: false, has_custom_icon: false }, false);
        assert_eq!(ad, vec![BarCmd::PinStart]);
        // Apps multi-select: Pin + Pin to taskbar + Clear selection (Shot 1 three left commands).
        let am = bar_commands(&BarInput { apps_view: true, count: 2, all_pinned: false, all_taskbar_capable: true, all_taskbar_pinned: false, can_run_admin: false, can_uninstall: false, has_custom_icon: false }, false);
        assert_eq!(am, vec![BarCmd::PinStart, BarCmd::PinTaskbar, BarCmd::ClearSelection]);
        // Customize-only bar state has zero left commands.
        assert!(bar_commands(&BarInput { apps_view: true, count: 3, all_pinned: false, all_taskbar_capable: true, all_taskbar_pinned: false, can_run_admin: false, can_uninstall: false, has_custom_icon: false }, true).is_empty());

        for c in [BarCmd::PinStart, BarCmd::UnpinStart, BarCmd::PinTaskbar, BarCmd::UnpinTaskbar, BarCmd::Resize, BarCmd::NewGroup, BarCmd::CustomIcon, BarCmd::ResetIcon, BarCmd::CustomLive, BarCmd::RunAdmin, BarCmd::Uninstall, BarCmd::ClearSelection] {
            let code = bar_cmd_code(c);
            assert_eq!(code_to_bar_cmd(code), Some(c));
            // model_act routes 3..=19 and 85..=98 straight to start81::act (below A_LETTER, not M_NAME/M_USED).
            assert!(((3..20).contains(&code) || (85..99).contains(&code)) && code != M_NAME && code != M_USED && code < A_LETTER);
        }
        assert_ne!(M_HDR_SEARCH, M_AB_SIZE0 + 3);
        assert!((M_AB_SIZE0..M_AB_SIZE0 + 4).all(|n| code_to_bar_cmd(n).is_none()));
    }

    #[test]
    fn selection_reducer_keys_taskbar_eligibility_and_accent_colors() {
        let mut sel = Vec::new();
        assert_eq!(decide_item_tap(&mut sel, "a.lnk"), ItemTap::Launch);
        assert!(sel.is_empty());

        let mut bar_sel = vec!["a.lnk".to_string()];
        assert_eq!(decide_item_tap(&mut bar_sel, "b.lnk"), ItemTap::ToggledKeepBar);
        assert_eq!(bar_sel.len(), 2);
        assert_eq!(decide_item_tap(&mut bar_sel, "a.lnk"), ItemTap::ToggledKeepBar);
        assert_eq!(bar_sel, vec!["b.lnk".to_string()]);
        assert_eq!(decide_item_tap(&mut bar_sel, "b.lnk"), ItemTap::ToggledBarEmpty);
        assert!(bar_sel.is_empty());

        assert_eq!(selection_key_for("Desktop", true), DESKTOP_PIN_PATH);
        assert_eq!(selection_key_for(DESKTOP_PIN_PATH, false), DESKTOP_PIN_PATH);
        assert_eq!(selection_key_for("C:\\Apps\\NotePad.LNK", false), "c:\\apps\\notepad.lnk");

        assert!(taskbar_capable_path("C:\\Windows\\System32\\notepad.exe"));
        assert!(taskbar_capable_path("C:\\Users\\Public\\Desktop\\App.lnk"));
        assert!(!taskbar_capable_path("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert!(!taskbar_capable_path(DESKTOP_PIN_PATH));
        assert!(!taskbar_capable_path("desktop"));
        assert!(!taskbar_capable_path(""));

        let purple = crate::start81_swatches::colorref_of_hex(0x4617B4);
        let lime = crate::start81_swatches::colorref_of_hex(0x8ACC00);
        for acc in [purple, lime] {
            let p = pastel_accent(acc);
            let d = apps_bg_color(acc);
            assert_ne!(d, 0x00FF_FFFF);
            assert_ne!(d, 0x0000_0000);
            let lum = |c: u32| ((c & 255) as u32 + ((c >> 8) & 255) as u32 + ((c >> 16) & 255) as u32) / 3;
            assert!(lum(p) > lum(acc) && lum(d) < lum(acc), "pastel lighter and apps bg darker than accent: {p:x} {d:x} vs {acc:x}");
        }
    }

    unsafe fn make_solid_font(px: i32) -> HFONT {
        let face = wide("Segoe UI");
        CreateFontW(-px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr())
    }

    /// Original procedural ribbon-gradient wallpaper for the Desktop tile (no Microsoft image, no server screen read).
    unsafe fn synthetic_wallpaper_bmp(w: i32, h: i32) -> (isize, i32, i32) {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB as u32,
            ..std::mem::zeroed()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            return (0, 0, 0);
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let u = x as f32 / w as f32;
                let v = y as f32 / h as f32;
                let wave = ((u * 5.0 + v * 2.5).sin() * 0.5 + 0.5) * 0.55 + (v * 0.4);
                let wave2 = ((u * 9.0 - v * 3.0 + 1.4).sin() * 0.5 + 0.5) * 0.3;
                let r = (28.0 + 135.0 * wave + 55.0 * wave2) as u32;
                let g = (8.0 + 32.0 * wave + 40.0 * wave2) as u32;
                let b = (78.0 + 160.0 * wave + 25.0 * wave2) as u32;
                // DIB memory pixel is 0x00RRGGBB in u32 on little-endian GDI.
                let idx = (y * w + x) as usize;
                px[idx] = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
            }
        }
        GdiFlush();
        (dib as isize, w, h)
    }

    unsafe fn save_bmp(dir: &std::path::Path, name: &str, w: i32, h: i32, bits: *const u32) {
        let dir = dir.to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let px = std::slice::from_raw_parts(bits, (w * h) as usize);
        let mut out = Vec::with_capacity(54 + (w * h * 4) as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54u32 + w as u32 * h as u32 * 4).to_le_bytes());
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&(-h).to_le_bytes()); // top-down DIB
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 24]);
        for &p in px {
            out.extend_from_slice(&(p | 0xFF00_0000).to_le_bytes());
        }
        std::fs::write(dir.join(name), out).unwrap();
    }

    fn real_exes() -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(r"C:\Windows\System32") {
            let mut all: Vec<String> = rd.flatten().filter_map(|e| {
                let p = e.path();
                if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) { Some(p.to_string_lossy().to_string()) } else { None }
            }).collect();
            all.sort();
            if all.len() >= 24 {
                return all.into_iter().take(40).collect();
            }
        }
        for cand in [
            r"C:\Windows\System32\notepad.exe",
            r"C:\Windows\System32\calc.exe",
            r"C:\Windows\System32\mspaint.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\System32\iexplore.exe",
            r"C:\Windows\System32\taskmgr.exe",
            r"C:\Windows\System32\cleanmgr.exe",
            r"C:\Windows\System32\charmap.exe",
            r"C:\Windows\System32\dxdiag.exe",
            r"C:\Windows\System32\mstsc.exe",
            r"C:\Windows\System32\winver.exe",
            r"C:\Windows\System32\perfmon.exe",
            r"C:\Windows\System32\resmon.exe",
            r"C:\Windows\System32\odbcad32.exe",
            r"C:\Windows\System32\control.exe",
            r"C:\Windows\System32\rundll32.exe",
        ] {
            if std::path::Path::new(cand).exists() {
                out.push(cand.to_string());
            }
        }
        if out.is_empty() {
            if let Ok(rd) = std::fs::read_dir(r"C:\Windows\System32") {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) {
                        out.push(p.to_string_lossy().to_string());
                        if out.len() >= 16 {
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    #[test]
    fn win81_phase3_full_paint_offscreen_renders_and_hit_lists() {
        static GP: std::sync::Once = std::sync::Once::new();
        GP.call_once(|| unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);
        });
        if let Ok(dll_path) = std::env::var("WINRUST_TEST_PATTERN_DLL") {
            open_dll_for_preview_test(&dll_path);
        }
        let shot_dir = std::env::var_os("WINRUST_START_SHOT_DIR").map(std::path::PathBuf::from);

        unsafe {
            let old_scale = crate::SCALE.get();
            crate::SCALE.set(1.5);
            EN_LABELS.set(true);
            SEE_THROUGH.set(Some(false)); // never capture server screen in background()
            DESKTOP_MIGRATED.set(true); // skip legacy migration file read/write branch
            let saved_person = PERSON.get();
            let saved_sort = SORT.get();

            // 1920x1080 memory DIB at 1.5 scale (logical 1280x720, true physical-pixel parity with reference shots).
            let (w, h) = (1920i32, 1080i32);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB as u32,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            assert!(!dib.is_null() && !bits.is_null());
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let old_obj = SelectObject(dc, dib as _);

            let base_fonts = [
                make_solid_font(16), make_solid_font(16), make_solid_font(16), make_solid_font(16),
                make_solid_font(16), make_solid_font(16), make_solid_font(16), make_solid_font(16),
            ];
            {
                let f = Fonts::new(base_fonts[0], base_fonts[1], base_fonts[2], base_fonts[3], base_fonts[4], base_fonts[5], base_fonts[6], base_fonts[7]);

                let exes = real_exes();
                assert!(exes.len() >= 4, "need local system executables for icon rendering");
                assert!(exes.len() >= 24, "need 24 distinct local system executables");
                let mut apps: Vec<(String, Vec<u16>)> = Vec::new();
                for (i, path) in exes.iter().take(28).enumerate() {
                    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| format!("App{i}"));
                    let mut label = stem;
                    if let Some(c) = label.get_mut(0..1) { c.make_ascii_uppercase(); }
                    apps.push((label, wide(path)));
                }
                
                apps.sort_by(|a, b| a.0.cmp(&b.0));
                // Desktop tile sits in pin index 0 (sentinel DESKTOP_PIN_IDX); 10 pinned apps after it.
                let mut pinned = vec![DESKTOP_PIN_IDX];
                for i in 0..10.min(apps.len()) {
                    pinned.push(i);
                }
                let base_data = Data {
                    apps,
                    pinned,
                    used: vec![],
                    results: vec![],
                    added: vec![],
                    recent: vec![],
                    query: String::new(),
                    serial: 9001,
                };

                let dt_bmp = synthetic_wallpaper_bmp(960, 540);
                assert_ne!(dt_bmp.0, 0);
                DESKTOP_BG.set(dt_bmp);
                let purple_acc = crate::start81_swatches::colorref_of_hex(0x4617B4);
                let lime_acc = crate::start81_swatches::colorref_of_hex(0x8ACC00);
                let home_bg = crate::start81_swatches::colorref_of_hex(0x5A1F7A);

                let mut p = i18n::style::Start81Personalization::DEFAULT;
                p.pattern = imported_pattern(22_001).unwrap_or(11);
                p.background = home_bg;
                p.accent = purple_acc;
                p.desktop = false;

                // Desktop key is pinned index 0 of LIST_PINNED; first non-desktop pinned app key:

                // ---- Scene A: Home default (no bar, Desktop wide wallpaper tile, header magnifier rightmost).
                PERSON.set(p);
                clear_selection();
                SORT_MENU_OPEN.set(false);
                APPS_MODE.set(false);
                SWITCH.set(None);
                BUSY.set(false);
                LAY.take();
                HOME.take();
                scroll_to(0, 0);
                super::super::start::set_icon_budget_for_test(2000);
                let cx_home = Ctx { w, h, view: View::Home, focus: usize::MAX, power: false, user: false, over: None, confirm: -1, note: String::new() };
                let (v, _focus, _cols) = paint(dc, &cx_home, &base_data, &f);
                assert!(v.iter().all(|(_, a)| *a != Act::PowerMenu), "8.1 header must not contain PowerMenu");
                assert!(v.iter().any(|(_, a)| *a == Act::Desktop));
                assert!(v.iter().any(|(_, a)| *a == Act::AllApps));
                assert!(v.iter().any(|(_, a)| *a == Act::User));
                assert!(v.iter().any(|(_, a)| *a == Act::Model(M_HDR_SEARCH)));
                let mg = v.iter().find(|(_, a)| *a == Act::Model(M_HDR_SEARCH)).unwrap().0;
                let usr = v.iter().find(|(_, a)| *a == Act::User).unwrap().0;
                assert!(usr.right < mg.left && mg.right > w - sc(50), "magnifier rightmost after username/avatar");
                GdiFlush();
                // Bottom-left thin-ring arrow center interior is dark (ring is an outline, not a filled button).
                if let Some(dir) = &shot_dir {
                    save_bmp(dir, "start_home_header_desktop.bmp", w, h, bits as *const u32);
                }

                // A narrow Home viewport forces horizontal content off screen. Reuse one frame's pixels for the scroll,
                // then render the identical state from scratch and require exact pixels in the real paint entry point.
                let narrow_w = 640;
                let cx_narrow = Ctx { w: narrow_w, note: cx_home.note.clone(), ..cx_home };
                HOME.take();
                invalidate_scroll_reuse();
                scroll_to(0, 0);
                super::super::start::set_icon_budget_for_test(2000);
                paint(dc, &cx_narrow, &base_data, &f);
                GdipFlush(crate::paint_g_for(dc), FlushIntentionFlush);
                GdiFlush();
                assert!(HOME_SHIFT.get().is_some_and(|p| p.full && p.scroll == 0), "initial narrow Home frame must be reusable");
                // Only the body is reused; the account picture in the fixed header may arrive between these paints.
                let body_top = sc(HEAD);
                let body_bottom = h - sc(FOOT);
                let copy_narrow = || -> Vec<u32> {
                    let src = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
                    (body_top..body_bottom).flat_map(|y| src[(y * w) as usize..(y * w + narrow_w) as usize].iter().copied()).collect()
                };
                let initial = copy_narrow();
                // A real finger pan keeps PRESS set until release. Home must retain the same pixel-reuse path as Apps
                // during that drag; hold-selection and lifting are separate states and still disable reuse.
                super::super::start::press(sc(20), sc(HEAD) + sc(20), true);
                assert!(super::super::start::pressing());
                let blits_before = HOME_SCROLL_BLITS.get();
                scroll_to(0, 120);
                paint(dc, &cx_narrow, &base_data, &f);
                assert_eq!(HOME_SCROLL_BLITS.get(), blits_before + 1, "Home finger-drag paint must take the BitBlt scroll reuse path");
                GdipFlush(crate::paint_g_for(dc), FlushIntentionFlush);
                GdiFlush();
                let shifted = copy_narrow();
                if let Some(dir) = &shot_dir { save_bmp(dir, "home-scroll-shifted.bmp", w, h, bits as *const u32); }
                assert_eq!(HOME_SHIFT.get().map(|p| p.scroll), Some(120));
                invalidate_scroll_reuse();
                paint(dc, &cx_narrow, &base_data, &f);
                GdipFlush(crate::paint_g_for(dc), FlushIntentionFlush);
                GdiFlush();
                let fresh = copy_narrow();
                if let Some(dir) = &shot_dir { save_bmp(dir, "home-scroll-fresh.bmp", w, h, bits as *const u32); }
                if let Some(i) = shifted.iter().zip(&fresh).position(|(a, b)| a != b) {
                    let x = i % narrow_w as usize;
                    panic!("Home blit-scroll body differs at x={}, y={}: {:08x} != {:08x}; old source {:08x}", x, body_top as usize + i / narrow_w as usize, shifted[i], fresh[i], initial[i + 120]);
                }
                super::super::start::clear_press();
                HOME.take();
                invalidate_scroll_reuse();
                scroll_to(0, 0);

                // ---- Scene B: Start selection (Desktop tile selected) -> lime accent bar (Unpin, Resize, Customize) + Name group.
                let mut p2 = p;
                p2.accent = lime_acc;
                PERSON.set(p2);
                SEL_KEYS.with_borrow_mut(|k| k.clear());
                SEL_KEYS.with_borrow_mut(|k| k.push(DESKTOP_PIN_PATH.to_string()));
                SEL_APPS.set(false);
                CUSTOMIZE_MODE.set(false);
                SIZE_MENU_OPEN.set(false);
                APPS_MODE.set(false);
                SWITCH.set(None);
                HOME.take();
                super::super::start::set_icon_budget_for_test(2000);
                let (vb, _fb, _) = paint(dc, &cx_home, &base_data, &f);
                for want in [M_AB_UNPIN_START, M_AB_RESIZE, M_AB_CUSTOMIZE, M_AB_BG] {
                    assert!(vb.iter().any(|(_, a)| *a == Act::Model(want)), "selection bar missing action {want}");
                }
                assert!(!vb.iter().any(|(_, a)| *a == Act::AllApps), "bottom-left arrow hidden behind selection bar");
                assert!(vb.iter().all(|(_, a)| *a != Act::PowerMenu));
                // Name group box for Desktop's group (group 0) present above tiles, and reverse hit lookup inside bar circle works.
                assert!(vb.iter().any(|(_, a)| *a == Act::Model(M_GROUP)));
                let bar_c = appbar_layout(w, h, 1.5, 2).circles[0];
                let hit_bar: Option<Act> = vb.iter().rev().find(|(r, _)| in_bounds_bar(bar_c, *r)).map(|x| x.1);
                assert_eq!(hit_bar, Some(Act::Model(M_AB_UNPIN_START)), "bar circle hit resolves to command, not underlying tiles");
                GdiFlush();
                if let Some(dir) = &shot_dir {
                    save_bmp(dir, "start_selected_appbar_namegroup.bmp", w, h, bits as *const u32);
                }

                // ---- Scene C: Apps view clean (dark accent backdrop, pastel headings, by name chevron, top-right search box).
                clear_selection();
                let mut p3 = p;
                p3.accent = purple_acc;
                PERSON.set(p3);
                APPS_MODE.set(true);
                SWITCH.set(None);
                BUSY.set(false);
                LAY.take();
                scroll_to(0, 0);
                let mut data_c = base_data.clone_for_preview_test(9002);
                let cx_apps = Ctx { view: View::AllApps, ..cx_home };
                super::super::start::set_icon_budget_for_test(2000);
                let (vc, _, _) = paint(dc, &cx_apps, &data_c, &f);
                assert!(vc.iter().all(|(_, a)| *a != Act::PowerMenu));
                assert!(vc.iter().any(|(_, a)| *a == Act::Model(M_SORT_MENU)));
                assert!(vc.iter().any(|(_, a)| *a == Act::SearchField));
                assert!(vc.iter().any(|(_, a)| *a == Act::Back));
                assert!(vc.iter().any(|(_, a)| *a == Act::Item(LIST_DESKTOP, 0)), "Desktop row present in Apps view");
                GdiFlush();
                if let Some(dir) = &shot_dir {
                    save_bmp(dir, "apps_view_clean_accent.bmp", w, h, bits as *const u32);
                }

                // ---- Scene D: Apps view multi-select bar (Shot 1 style: Pin to Start, Pin to taskbar, Clear selection, Customize).
                let k1 = selection_key_for(&Data::path_of(base_data.item(LIST_ALL, 0).unwrap()), false);
                let k2 = selection_key_for(&Data::path_of(base_data.item(LIST_ALL, 1).unwrap()), false);
                SEL_KEYS.with_borrow_mut(|k| {
                    k.clear();
                    k.push(k1.clone());
                    k.push(k2.clone());
                });
                SEL_APPS.set(true);
                CUSTOMIZE_MODE.set(false);
                data_c = base_data.clone_for_preview_test(9003);
                APPS_MODE.set(true);
                SWITCH.set(None);
                super::super::start::set_icon_budget_for_test(2000);
                let (vd, _, _) = paint(dc, &cx_apps, &data_c, &f);
                for want in [M_AB_PIN_START, M_AB_PIN_TB, M_AB_CLEAR, M_AB_CUSTOMIZE] {
                    assert!(vd.iter().any(|(_, a)| *a == Act::Model(want)), "Apps multi-select bar missing {want}");
                }
                // Bar strip absorber beats underlying row hit rects in reverse scan order.
                let g3 = appbar_layout(w, h, 1.5, 3); let gap_pt_x = (g3.cells.last().unwrap().right + g3.cust_cell.left) / 2;
                let bar_top = h - appbar_height(h, 1.5);
                let found_absorber = vd.iter().rev().find(|(r, _)| gap_pt_x >= r.left && gap_pt_x < r.right && (bar_top + 10) >= r.top && (bar_top + 10) < r.bottom).map(|x| x.1);
                assert_eq!(found_absorber, Some(Act::Model(M_AB_BG)), "bar background absorbs taps instead of clicking rows beneath");
                GdiFlush();
                if let Some(dir) = &shot_dir {
                    save_bmp(dir, "apps_selected_multibar.bmp", w, h, bits as *const u32);
                }

                // Cleanup thread-local caches and bitmaps we created so nothing dangles for other tests.
                clear_selection();
                SORT_MENU_OPEN.set(false);
                LAY.take();
                HOME.take();
                APPS_MODE.set(false);
                SWITCH.set(None);
                SEE_THROUGH.set(None);
                PERSON.set(saved_person);
                SORT.set(saved_sort);
                EN_LABELS.set(false);
                let dt_old = DESKTOP_BG.replace((0, 0, 0));
                if dt_old.0 != 0 {
                    DeleteObject(dt_old.0 as _);
                }
                let ap_old = APPS_BG.replace((0, 0, 0, 0, 0));
                if ap_old.4 > 0 {
                    DeleteObject(ap_old.4 as _);
                }
                let bg_old = BG.replace((0, 0, 0, 0, 0));
                if bg_old.4 > 0 {
                    DeleteObject(bg_old.4 as _);
                }
                crate::SCALE.set(old_scale);
            }

            for hf in base_fonts {
                DeleteObject(hf as _);
            }
            SelectObject(dc, old_obj);
            DeleteObject(dib as _);
            DeleteDC(dc);
        }
    }

    fn in_bounds_bar(pt: RECT, outer: RECT) -> bool {
        let cx = (pt.left + pt.right) / 2;
        let cy = (pt.top + pt.bottom) / 2;
        cx >= outer.left && cx < outer.right && cy >= outer.top && cy < outer.bottom
    }

    #[test]
    fn capture_start81_art_design_previews() {
        let Some(dir) = std::env::var_os("WINRUST_K89C_SHOT_DIR").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&dir).ok();
        static GP: std::sync::Once = std::sync::Once::new();
        GP.call_once(|| unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);
        });
        struct Guard {
            person: i18n::style::Start81Personalization, scale: f32, see: Option<bool>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                PERSON.set(self.person);
                crate::SCALE.set(self.scale);
                SEE_THROUGH.set(self.see);
                EN_LABELS.set(false);
                APPS_MODE.set(false);
                CUSTOMIZE_MODE.set(false);
                clear_resource_bitmaps();
                LAY.take();
                HOME.take();
                scroll_to(0, 0);
            }
        }
        unsafe {
            let _g = Guard { person: PERSON.get(), scale: crate::SCALE.get(), see: SEE_THROUGH.get() };
            crate::SCALE.set(1.5);
            EN_LABELS.set(true);
            SEE_THROUGH.set(Some(false)); // never capture server desktop
            DESKTOP_MIGRATED.set(true);
            clear_resource_bitmaps();

            let (w, h) = (1920i32, 1080i32);
            let mk_dib = || -> (isize, HDC, *mut c_void, *mut c_void) {
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32,
                    ..std::mem::zeroed()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let dib = CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                assert!(!dib.is_null() && !bits.is_null());
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                let oldb = SelectObject(dc, dib as _);
                (dib as isize, dc, bits, oldb)
            };

            // 06: Real full Start screen on the new DEFAULT (Violet Waves pattern 34_300 + violet bg/accent), tiles included.
            let (dib0, dc0, bits0, old0) = mk_dib();
            let base_fonts = [
                make_solid_font(16), make_solid_font(16), make_solid_font(16), make_solid_font(16),
                make_solid_font(16), make_solid_font(16), make_solid_font(16), make_solid_font(16),
            ];
            {
                let f = Fonts::new(base_fonts[0], base_fonts[1], base_fonts[2], base_fonts[3], base_fonts[4], base_fonts[5], base_fonts[6], base_fonts[7]);
                let exes = real_exes();
                let mut apps: Vec<(String, Vec<u16>)> = Vec::new();
                for (i, path) in exes.iter().take(20).enumerate() {
                    let mut label = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| format!("App{i}"));
                    if let Some(c) = label.get_mut(0..1) { c.make_ascii_uppercase(); }
                    apps.push((label, wide(path)));
                }
                apps.sort_by(|a, b| a.0.cmp(&b.0));
                let mut pinned = vec![DESKTOP_PIN_IDX];
                for i in 0..12.min(apps.len()) { pinned.push(i); }
                let data = Data { apps, pinned, used: vec![], results: vec![], added: vec![], recent: vec![], query: String::new(), serial: 9101 };
                DESKTOP_BG.set(synthetic_wallpaper_bmp(960, 540));
                let def = i18n::style::Start81Personalization::DEFAULT;
                assert_eq!(def.pattern, 34_300);
                PERSON.set(def);
                clear_selection();
                APPS_MODE.set(false);
                CUSTOMIZE_MODE.set(false);
                SEL_KEYS.with_borrow_mut(|k| k.clear());
                SWITCH.set(None);
                BUSY.set(false);
                LAY.take();
                HOME.take();
                scroll_to(0, 0);
                super::super::start::set_icon_budget_for_test(2000);
                let cx_home = Ctx { w, h, view: View::Home, focus: usize::MAX, power: false, user: false, over: None, confirm: -1, note: String::new() };
                paint(dc0, &cx_home, &data, &f);
                GdiFlush();
                save_bmp(&dir, "06-start81-default-violet-waves.bmp", w, h, bits0 as *const u32);
            }
            for hf in base_fonts { DeleteObject(hf as _); }
            SelectObject(dc0, old0);
            DeleteDC(dc0);
            DeleteObject(dib0 as _);
            DeleteObject(dib0 as _);

            // 07: All 8 bundled art styles over a neutral backdrop at their curated default (bg, accent) + labels.
            let (cw, ch) = (1800i32, 1360i32);
            let mut bmi2: BITMAPINFO = std::mem::zeroed();
            bmi2.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: cw, biHeight: -ch, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB as u32, ..std::mem::zeroed() };
            let mut bits2: *mut c_void = null_mut();
            let dib2 = CreateDIBSection(null_mut(), &bmi2, DIB_RGB_COLORS, &mut bits2, null_mut(), 0);
            let dc2 = CreateCompatibleDC(null_mut());
            let old2 = SelectObject(dc2, dib2 as _);
            fill(dc2, RECT { left: 0, top: 0, right: cw, bottom: ch }, 0x0014_1418, 0);
            let label_f = make_solid_font(22);
            for (i, &pat) in ART_PATTERNS.iter().enumerate() {
                let col = (i % 2) as i32;
                let row = (i / 2) as i32;
                let x0 = 30 + col * 880;
                let y0 = 30 + row * 330;
                let (bg, acc) = art_default_colors(pat).unwrap();
                // Render each style's cover-cropped recolored full-screen look (same code path as background()).
                if let Some(dib_s) = decode_art_screen_dib(i, 860, 268, bg, acc) {
                    let src = CreateCompatibleDC(dc2);
                    SelectObject(src, dib_s as _);
                    BitBlt(dc2, x0, y0, 860, 268, src, 0, 0, SRCCOPY);
                    SelectObject(src, old2);
                    DeleteDC(src);
                    DeleteObject(dib_s as _);
                }
                SelectObject(dc2, label_f);
                text(dc2, &format!("{}   bg {} / accent {}", pattern_label(pat), color_hex(bg), color_hex(acc)), RECT { left: x0 + 6, top: y0 + 272, right: x0 + 854, bottom: y0 + 320 }, WHITE, DT_LEFT | DT_END_ELLIPSIS);
            }
            DeleteObject(label_f as _);
            GdiFlush();
            save_bmp(&dir, "07-start81-eight-art-styles.bmp", cw, ch, bits2 as *const u32);
            SelectObject(dc2, old2);
            DeleteDC(dc2);
            DeleteObject(dib2 as _);
        }
    }
}


#[cfg(test)]
impl Data {
    /// Test-only clone with a fresh layout cache serial (`serial` drives LAY cache invalidation).
    pub fn clone_for_preview_test(&self, serial: u64) -> Data {
        Data {
            apps: self.apps.clone(),
            pinned: self.pinned.clone(),
            used: self.used.clone(),
            results: self.results.clone(),
            added: self.added.clone(),
            recent: self.recent.clone(),
            query: self.query.clone(),
            serial,
        }
    }
}

#[cfg(test)]
mod kit83_phase4_tests {
    use super::*;
    use super::start::wide_path_eq;

    fn point_in(r: RECT, x: i32, y: i32) -> bool {
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }

    #[test]
    fn footer_arrow_touch_zone_hits_all_device_near_misses_and_visual_box() {
        let (w, h, scale) = (1920i32, 1080i32, 1.5f32);
        let lm = rl(LM, scale).min(w / 10).max(rl(24, scale));
        let visual = footer_arrow_rect(lm, h, scale);
        let touch = footer_arrow_touch_rect(lm, h, scale);
        // Original visual box points still hit and lie inside the touch zone.
        for y in [visual.top, (visual.top + visual.bottom) / 2, visual.bottom - 1] {
            for x in [visual.left, (visual.left + visual.right) / 2, visual.right - 1] {
                assert!(point_in(touch, x, y), "visual point ({x},{y}) inside touch zone");
            }
        }
        assert!(visual.right <= touch.right && visual.top >= touch.top && visual.bottom <= touch.bottom);
        // Coordinates of the missed device arrow taps from Kit 82 start-input.log (y=1033..1046, x=133..162).
        let missed = [
            (184, 1040), (176, 1036), (196, 1037), (187, 1033), (158, 1020), (204, 1031),
            (192, 1041), (185, 1036), (133, 1030), (172, 1031), (162, 1046), (182, 1037),
        ];
        for (x, y) in missed {
            assert!(!point_in(visual, x, y), "({x},{y}) was indeed outside the old 28px ring");
            assert!(point_in(touch, x, y), "near-miss ({x},{y}) now hits the footer arrow target");
        }
        assert!(!point_in(touch, 700, 1040), "distant background tap still misses the arrow target");
    }

    #[test]
    fn apps_hit_rects_tile_columns_and_rows_without_dead_gaps() {
        let colw = sc(COL_W); // 390 at scale 1.5
        let lm = sc(LM);
        let top = sc(LIST_TOP);
        let rowh = sc(34);
        // Mimic rc_of layout for adjacent columns and rows.
        let rc2 = RECT { left: lm + 2 * colw, top: top + rowh, right: lm + 2 * colw + colw - sc(12), bottom: top + 2 * rowh - sc(2) };
        let rc3 = RECT { left: lm + 3 * colw, top: top + rowh, right: lm + 3 * colw + colw - sc(12), bottom: top + 2 * rowh - sc(2) };
        let rc2_below = RECT { left: rc2.left, top: top + 2 * rowh, right: rc2.right, bottom: top + 3 * rowh - sc(2) };
        let h2 = apps_row_hit_rect(rc2);
        let h3 = apps_row_hit_rect(rc3);
        let hb = apps_row_hit_rect(rc2_below);
        assert_eq!(h2.right, h3.left, "adjacent column hit rects touch with zero dead strip");
        assert_eq!(h2.bottom, hb.top, "adjacent row hit rects touch with zero dead strip");
        // Device miss coordinate (1341, 591) equivalent in client coordinates:
        let probe_x = h2.right - 9; // inside old 1332..1350 strip
        let probe_y = (h2.top + h2.bottom) / 2;
        assert!(point_in(h2, probe_x, probe_y));
        assert!(!point_in(h3, probe_x, probe_y));
        assert!(!point_in(hb, probe_x, probe_y), "gap belongs to the row above only (contiguous, no double hit)");
    }

    #[test]
    fn canonical_key_path_restores_real_casing() {
        let apps = vec![
            ("Notepad".to_string(), wide("C:\\Windows\\System32\\notepad.exe")),
            ("My App".to_string(), wide("C:\\Tools\\MyApp.exe")),
        ];
        assert_eq!(canonical_key_path(&apps, "c:\\tools\\myapp.exe"), "C:\\Tools\\MyApp.exe");
        assert_eq!(canonical_key_path(&apps, "shell:AppsFolder\\foo"), "shell:AppsFolder\\foo");
        assert!(wide_path_eq(wide("C:\\Tools\\MyApp.exe").as_slice(), wide("c:\\tools\\myapp.exe").as_slice()));
    }

    #[test]
    fn art_style_ids_labels_colors_and_recolor_are_pure_and_consistent() {
        assert_eq!(ART_PATTERNS[0], winrust_common::style::Start81Personalization::ART_PATTERN_VIOLET_WAVES);
        assert_eq!(winrust_common::style::Start81Personalization::DEFAULT.pattern, ART_PATTERNS[0]);
        assert_eq!(winrust_common::style::Start81Personalization::MAX_PATTERN, 34_307);
        for (i, &id) in ART_PATTERNS.iter().enumerate() {
            assert_eq!(art_index(id), Some(i));
            assert_eq!(imported_id(id), None, "art ID must not alias imported DLL IDs");
            assert!(!art_label(id).unwrap().is_empty());
            let (bg, acc) = art_default_colors(id).unwrap();
            assert!(bg <= 0x00FF_FFFF && acc <= 0x00FF_FFFF);
            assert_ne!(bg, acc, "style bg and accent differ");
            let cmd = M_PATTERN + id;
            assert!((cmd as u32) <= u16::MAX as u32);
            assert!(!alphabet_heading_command(cmd));
            let before = winrust_common::style::Start81Personalization::DEFAULT;
            let chosen = apply_style_defaults(personalization_choice(before, cmd).unwrap());
            assert_eq!((chosen.pattern, chosen.background, chosen.accent, chosen.desktop), (id, bg, acc, false));
            // Background and accent remain independently changeable after picking a style.
            let nb = personalization_choice(chosen, M_BACKGROUND + 2).unwrap();
            assert_eq!((nb.background, nb.accent, nb.pattern), (PERSON_COLORS[2], acc, id));
            let na = personalization_choice(nb, M_ACCENT + 9).unwrap();
            assert_eq!((na.background, na.accent, na.pattern), (PERSON_COLORS[2], PERSON_COLORS[9], id));
            let nd = personalization_choice(na, M_DESKTOP_BG).unwrap();
            assert!(nd.desktop && nd.pattern == id, "desktop background toggle preserved");
        }
        assert_eq!(art_default_colors(ART_PATTERNS[0]), Some((winrust_common::style::Start81Personalization::DEFAULT_BG_VIOLET, winrust_common::style::Start81Personalization::DEFAULT_ACCENT_VIOLET)));
        assert_eq!(art_default_colors(99), None);

        // Pure recolor: source bg pixels become exact `background`, detail pixels become brighter accent shades.
        let bg = 0x0063_162F;
        let accent = 0x00B4_1746;
        let mut px = vec![0xFF1A_0510u32; 2048];
        for p in px.iter_mut().skip(1800) { *p = 0xFF60_80D0; } // 12% brighter purple detail (mode stays source bg)
        art_recolor_pixels(&mut px, bg, accent);
        let exp_bg_dib = colorref_to_dib_pixel(bg);
        assert_eq!(px[0], exp_bg_dib, "dominant source bg maps exactly to chosen background");
        let detail_r = (px[2000] >> 16) & 255;
        let detail_b = px[2000] & 255;
        let bg_r = (exp_bg_dib >> 16) & 255;
        assert!(detail_b > bg_r && (px[2000] >> 24) == 255, "detail maps to accent family and stays opaque (r={detail_r} b={detail_b})");
    }

    #[test]
    fn embedded_art_jpegs_decode_offscreen_via_memory_stream() {
        static GP: std::sync::Once = std::sync::Once::new();
        GP.call_once(|| unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);
        });
        unsafe {
            for idx in 0..ART_JPEGS.len() {
                let si = load_stream_image(art_bytes(idx)).expect("embedded JPEG loads from memory stream");
                let (mut iw, mut ih) = (0u32, 0u32);
                GdipGetImageWidth(si.img, &mut iw);
                GdipGetImageHeight(si.img, &mut ih);
                assert!(iw >= 1000 && ih >= 500, "art JPEG {idx} decoded dimensions {iw}x{ih}");
                let (dib, bits) = draw_image_cover_dib(si.img, 240, 135).expect("cover DIB");
                art_recolor_pixels(std::slice::from_raw_parts_mut(bits, 240 * 135), 0x0063_162F, 0x00B4_1746);
                DeleteObject(dib as _);
            }
            assert!(load_stream_image(b"not an image at all....").is_none());
        }
    }


}
