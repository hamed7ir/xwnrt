//! Windows 8.1 Settings charm pane (context-aware Start/Desktop items + 6-icon quick grid + glass Volume/Brightness/Power
//! popup cards + in-pane `Personalize`, `Tiles` and `Networks` views) on compact `sc(324)` accent-tinted glass (never a
//! white pane), over Start (Start stays open and keeps focus; this window is `WS_EX_NOACTIVATE` and returns
//! `MA_NOACTIVATE`). Personalize shows the 5x4 (20-slot) pattern grid (20th = current wallpaper thumbnail), 3x6 background
//! shades + 18-chip hue strip, 2x6 accent shades + 18-chip hue strip, and an inline custom RGB slider editor (never a
//! separate modal color window). Changing a style applies its default (bg, accent); changing an accent syncs Windows'
//! system accent and WinRust's topbar accent without feedback loops.

use super::{draw::{self, rc}, gicons, qcards::{self, CardMode}};
use crate::{fly::start81, start81_swatches as sw, winaccent};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    sync::Mutex,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Gdi::*,
        GdiPlus::{
            FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath,
            GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
            GdipDrawEllipse, GdipDrawLine, GdipDrawLines, GdipDrawPath, GdipDrawRectangleI, GdipFillEllipse, GdipFillPath,
            GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap, GdipSetSmoothingMode, GpBrush, GpGraphics, GpPath, GpPen, GpSolidFill, SmoothingModeAntiAlias, UnitPixel,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{GetCapture, GetFocus, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN},
        WindowsAndMessaging::*,
    },
};
use winrust_common::{
    glass,
    style::{self, Start81Personalization},
};

const CLS: &str = "winrust_charms_settings";
const T_ANIM: usize = 1;
const PANE_W_L: i32 = draw::PANE_W; // 324 logical
const HEADER_L: i32 = 76;
const MX: i32 = 18;

// Offscreen previews are unit tests, where `lang!()` forces Russian (`common::lang!`). Only test renders flip this
// thread-local override so preview PNGs can show English labels; device painting always uses `t!`.
thread_local! {
    static EN_PREVIEW_LABELS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn lbl(en: &'static str, localized: &'static str) -> &'static str {
    if EN_PREVIEW_LABELS.get() { en } else { localized }
}

/// Test-only switch so offscreen preview PNGs render English labels under `cfg(test)` (device always false).
#[cfg(test)]
pub(crate) fn set_en_preview_labels(on: bool) {
    EN_PREVIEW_LABELS.set(on);
}
const CONTENT_BOTTOM_L: i32 = 912; // body-relative logical bottom (content bottom at HEADER_L + this below header)
const WHITE: u32 = 0x00FF_FFFF;
const SOFT_TEXT: u32 = 0x00F2_F2F2;
const MUTED_TEXT: u32 = 0x00D8_D8D8;
const NETWORK_SETTINGS_URI: &str = "ms-settings:network-wifi";
const HELP_TARGET: &str = r"C:\Windows\Help";
const T_NOTE: usize = 3;
const T_QUICK: usize = 4;
const T_SCROLL: usize = 5;
const T_WHEEL: usize = 6;
const T_SWITCH: usize = 7;
const T_WIFI_SETTLE: usize = 8;
const SCROLL_DUR_MS: u32 = 170;

/// Personalize default tab: plain (`0`) + our 8 bundled art styles (old line-drawn default styles removed from pickers).
/// The user's own custom wallpaper comes from the `Custom image…` button below (`pattern == 8`), and `Wallpaper` tile
/// keeps desktop background as Start background.
const DEFAULT_TAB_PATTERNS: [u16; 9] = [0, 34_300, 34_301, 34_302, 34_303, 34_304, 34_305, 34_306, 34_307];
const SLOTS_PER_PAGE: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Settings,
    Personalize,
    Tiles,
    Networks,
    QuickActions,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ctx {
    Start,
    Desktop,
}

/// Pure Settings charm context: Start when 8.1 Start is open or Start-as-desktop is active and shown, else Desktop.
pub(crate) fn settings_context(start_open: bool, start_desktop_shown: bool) -> Ctx {
    if start_open || start_desktop_shown { Ctx::Start } else { Ctx::Desktop }
}

pub(crate) fn current_context() -> Ctx {
    settings_context(crate::xstart::host::is_open(), crate::fly::start_desktop_visible())
}

fn ctx_label(ctx: Ctx) -> &'static str {
    match ctx {
        Ctx::Start => lbl("Start", t!("Пуск", "Start", ja: "スタート", pt: "Iniciar", zh: "开始")),
        Ctx::Desktop => lbl("Desktop", t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RootItem {
    Personalize,
    Tiles,
    Help,
    ControlPanel,
    Personalization,
    PcInfo,
}

const START_ITEMS: [RootItem; 3] = [RootItem::Personalize, RootItem::Tiles, RootItem::Help];
const DESKTOP_ITEMS: [RootItem; 4] = [RootItem::ControlPanel, RootItem::Personalization, RootItem::PcInfo, RootItem::Help];

pub(crate) fn root_items(ctx: Ctx) -> &'static [RootItem] {
    match ctx {
        Ctx::Start => &START_ITEMS,
        Ctx::Desktop => &DESKTOP_ITEMS,
    }
}

pub(crate) fn root_item_label(it: RootItem) -> &'static str {
    match it {
        RootItem::Personalize => lbl("Personalize", t!("Персонализация", "Personalize", ja: "パーソナライズ", pt: "Personalizar", zh: "个性化")),
        RootItem::Tiles => lbl("Tiles", t!("Плитки", "Tiles", ja: "タイル", pt: "Mosaicos", zh: "磁贴")),
        RootItem::Help => lbl("Help", t!("Справка", "Help", ja: "ヘルプ", pt: "Ajuda", zh: "帮助")),
        RootItem::ControlPanel => lbl("Control Panel", t!("Панель управления", "Control Panel", ja: "コントロール パネル", pt: "Painel de controlo", zh: "控制面板")),
        RootItem::Personalization => lbl("Personalization", t!("Персонализация", "Personalization", ja: "個人設定", pt: "Personalização", zh: "个性化")),
        RootItem::PcInfo => lbl("PC info", t!("Сведения о ПК", "PC info", ja: "PC 情報", pt: "Informações do PC", zh: "电脑信息")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RootAction {
    View(View),
    Program(&'static str, &'static [&'static str]),
    OpenUri(&'static str),
}

/// Pure mapping of root menu items to actions. Executing Program/OpenUri is runtime-only (never done in tests).
pub(crate) fn root_action(it: RootItem) -> RootAction {
    match it {
        RootItem::Personalize => RootAction::View(View::Personalize),
        RootItem::Tiles => RootAction::View(View::Tiles),
        RootItem::Help => RootAction::OpenUri(HELP_TARGET),
        RootItem::ControlPanel => RootAction::Program("control.exe", &[]),
        RootItem::Personalization => RootAction::View(View::Personalize),
        RootItem::PcInfo => RootAction::Program("control.exe", &["/name", "Microsoft.System"]),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum QuickItem {
    Wifi,
    Volume,
    Screen,
    Notifications,
    Power,
    Keyboard,
    Bluetooth,
    Airplane,
    EnergySaver,
    NightLight,
    Hotspot,
    Accessibility,
    Project,
    LiveCaptions,
}

/// The default 3x2 Settings charm quick grid (unchanged default; customizable via `quick_slots`).
pub(crate) const QUICK_ITEMS: [QuickItem; 6] = [QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen, QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard];
/// Every quick button the user can add to the Settings charm grid — the native Settings 6 plus the topbar Quick tile set.
pub(crate) const QUICK_POOL: [QuickItem; 14] = [
    QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen, QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard,
    QuickItem::Bluetooth, QuickItem::Airplane, QuickItem::EnergySaver, QuickItem::NightLight,
    QuickItem::Hotspot, QuickItem::Accessibility, QuickItem::Project, QuickItem::LiveCaptions,
];
/// Grid holds 1..=9 buttons (one to three 3-column rows; default 6 = 2 rows).
pub(crate) const MAX_QUICK_SLOTS: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum QuickActionKind {
    NetworksSubpage,
    VolumePopup,
    BrightnessPopup,
    NotificationsPane,
    PowerPopup,
    TouchKeyboard,
    ToggleBluetooth,
    ToggleAirplane,
    ToggleEnergySaver,
    ToggleNightLight,
    ToggleHotspot,
    AccessibilityMenu,
    ProjectDisplay,
    LiveCaptions,
}

pub(crate) fn quick_action_kind(q: QuickItem) -> QuickActionKind {
    match q {
        QuickItem::Wifi => QuickActionKind::NetworksSubpage,
        QuickItem::Volume => QuickActionKind::VolumePopup,
        QuickItem::Screen => QuickActionKind::BrightnessPopup,
        QuickItem::Notifications => QuickActionKind::NotificationsPane,
        QuickItem::Power => QuickActionKind::PowerPopup,
        QuickItem::Keyboard => QuickActionKind::TouchKeyboard,
        QuickItem::Bluetooth => QuickActionKind::ToggleBluetooth,
        QuickItem::Airplane => QuickActionKind::ToggleAirplane,
        QuickItem::EnergySaver => QuickActionKind::ToggleEnergySaver,
        QuickItem::NightLight => QuickActionKind::ToggleNightLight,
        QuickItem::Hotspot => QuickActionKind::ToggleHotspot,
        QuickItem::Accessibility => QuickActionKind::AccessibilityMenu,
        QuickItem::Project => QuickActionKind::ProjectDisplay,
        QuickItem::LiveCaptions => QuickActionKind::LiveCaptions,
    }
}

/// WinRust Settings page URI opened when right-clicking a quick-grid button in the Settings charm pane.
pub(crate) fn quick_settings_uri(q: QuickItem) -> Option<&'static str> {
    match q {
        QuickItem::Wifi => Some("ms-settings:network-wifi"),
        QuickItem::Bluetooth => Some("ms-settings:bluetooth"),
        QuickItem::Airplane => Some("ms-settings:network-airplanemode"),
        QuickItem::Volume => Some("ms-settings:sound"),
        QuickItem::Screen => Some("ms-settings:display"),
        QuickItem::NightLight => Some("ms-settings:nightlight"),
        QuickItem::Power | QuickItem::EnergySaver => Some("ms-settings:batterysaver"),
        QuickItem::Hotspot => Some("ms-settings:network-mobilehotspot"),
        QuickItem::Project => Some("ms-settings:project"),
        QuickItem::Keyboard => Some("ms-settings:shortcuts"),
        QuickItem::Notifications | QuickItem::Accessibility | QuickItem::LiveCaptions => None,
    }
}

/// Index into the topbar Quick 9-tile set (`fly::run_quick_tile`) for shared-action kinds; None for native Settings actions.
pub(crate) fn topbar_tile_for(kind: QuickActionKind) -> Option<u8> {
    match kind {
        QuickActionKind::ToggleBluetooth => Some(1),
        QuickActionKind::ToggleAirplane => Some(2),
        QuickActionKind::AccessibilityMenu => Some(3),
        QuickActionKind::ToggleEnergySaver => Some(4),
        QuickActionKind::LiveCaptions => Some(5),
        QuickActionKind::ToggleHotspot => Some(6),
        QuickActionKind::ToggleNightLight => Some(7),
        QuickActionKind::ProjectDisplay => Some(8),
        _ => None,
    }
}

fn quick_token(q: QuickItem) -> &'static str {
    match q {
        QuickItem::Wifi => "wifi",
        QuickItem::Volume => "volume",
        QuickItem::Screen => "screen",
        QuickItem::Notifications => "notifications",
        QuickItem::Power => "power",
        QuickItem::Keyboard => "keyboard",
        QuickItem::Bluetooth => "bluetooth",
        QuickItem::Airplane => "airplane",
        QuickItem::EnergySaver => "energy",
        QuickItem::NightLight => "night",
        QuickItem::Hotspot => "hotspot",
        QuickItem::Accessibility => "access",
        QuickItem::Project => "project",
        QuickItem::LiveCaptions => "captions",
    }
}

fn quick_from_token(s: &str) -> Option<QuickItem> {
    let s = s.trim();
    QUICK_POOL.iter().copied().find(|&q| quick_token(q).eq_ignore_ascii_case(s))
}

/// Pure text serialization of the chosen grid slots (comma-separated stable tokens).
pub(crate) fn format_quick_slots(slots: &[QuickItem]) -> String {
    slots.iter().map(|&q| quick_token(q)).collect::<Vec<_>>().join(",")
}

/// Pure parser: keeps known unique tokens in order, capped at `MAX_QUICK_SLOTS`; None if no valid token found.
pub(crate) fn parse_quick_slots(text: &str) -> Option<Vec<QuickItem>> {
    let mut out = Vec::new();
    for tok in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()) {
        if let Some(q) = quick_from_token(tok) {
            if !out.contains(&q) {
                out.push(q);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        out.truncate(MAX_QUICK_SLOTS);
        Some(out)
    }
}

/// Pure reducer: appends a pool item if not already on the grid and grid has fewer than MAX_QUICK_SLOTS buttons.
pub(crate) fn quick_slots_add(slots: &mut Vec<QuickItem>, q: QuickItem) -> bool {
    if slots.len() >= MAX_QUICK_SLOTS || slots.contains(&q) {
        return false;
    }
    slots.push(q);
    true
}

/// Pure reducer: removes a grid item, always keeping at least one button on the grid.
pub(crate) fn quick_slots_remove(slots: &mut Vec<QuickItem>, q: QuickItem) -> bool {
    if slots.len() <= 1 {
        return false;
    }
    let before = slots.len();
    slots.retain(|&x| x != q);
    slots.len() != before
}

/// Pure reorder reducer: moves the item at `index` by `delta` positions (±1 for Up/Down buttons). Returns false if
/// the index is out of bounds or the move would go past either end of the list.
pub(crate) fn quick_slots_move(slots: &mut Vec<QuickItem>, index: usize, delta: isize) -> bool {
    if index >= slots.len() || delta == 0 {
        return false;
    }
    let target = index as isize + delta;
    if target < 0 || target >= slots.len() as isize {
        return false;
    }
    slots.swap(index, target as usize);
    true
}

static QUICK_SLOTS_SHARED: Mutex<Vec<QuickItem>> = Mutex::new(Vec::new());

/// Current grid items (memory snapshot; empty shared cache means the unchanged default 6). Never touches disk.
pub(crate) fn quick_slots() -> Vec<QuickItem> {
    let v = QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if v.is_empty() { QUICK_ITEMS.to_vec() } else { v }
}

fn quick_slots_file() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join(r"WinRust\charm-quick-slots.txt"))
}

/// Runtime-only load of custom grid slots from `%ProgramData%\WinRust\charm-quick-slots.txt`. Never called in tests.
pub(crate) fn load_quick_slots_from_disk() {
    let loaded = quick_slots_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| parse_quick_slots(&t))
        .unwrap_or_else(|| QUICK_ITEMS.to_vec());
    *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = loaded;
}

/// Runtime-only persistence from a real Settings quick-editor tap. Never called in tests.
fn save_quick_slots_runtime(slots: Vec<QuickItem>) {
    let slots = if slots.is_empty() { QUICK_ITEMS.to_vec() } else { slots };
    *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = slots.clone();
    if let Some(p) = quick_slots_file() {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        std::fs::write(p, format_quick_slots(&slots)).ok();
    }
}

/// Touch keyboard target name (handled by `fly::touch_keyboard` -> `winrust_common::touch::toggle` / TabTip).

/// Quick-grid label strings (icon drawn above label by `paint_content`): SSID (fallback `Networks`), volume % number,
/// `Screen` / `Notifications`, `Power`, `Keyboard`. Pure string mapping, no endpoint reads.
#[cfg(test)]
pub(crate) fn quick_labels(ssid: &str, vol_pct: i32) -> [String; 6] {
    let net_lbl = if ssid.trim().is_empty() {
        lbl("Networks", t!("Сети", "Networks", ja: "ネットワーク", pt: "Redes", zh: "网络")).to_string()
    } else {
        ssid.trim().to_string()
    };
    let vol_lbl = if vol_pct < 0 { "--".to_string() } else { vol_pct.clamp(0, 100).to_string() };
    [
        net_lbl,
        vol_lbl,
        lbl("Screen", t!("Экран", "Screen", ja: "画面", pt: "Ecrã", zh: "屏幕")).to_string(),
        lbl("Notifications", t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知")).to_string(),
        lbl("Power", t!("Питание", "Power", ja: "電源", pt: "Alimentação", zh: "电源")).to_string(),
        lbl("Keyboard", t!("Клавиатура", "Keyboard", ja: "キーボード", pt: "Teclado", zh: "键盘")).to_string(),
    ]
}

/// Returns `Some(true)` / `Some(false)` for toggleable quick-grid buttons so the pane can show a clear ON/OFF state,
/// or `None` for stateless action buttons (Volume, Screen, Power, Keyboard, Project, Captions).
pub(crate) fn quick_is_on(q: QuickItem, wifi_on: bool) -> Option<bool> {
    match q {
        QuickItem::Wifi => Some(wifi_on),
        QuickItem::Bluetooth => crate::quick::bluetooth(),
        QuickItem::Airplane => crate::quick::airplane(),
        QuickItem::EnergySaver => Some(crate::quick::energy_saver()),
        QuickItem::NightLight => winrust_common::night_light::on(),
        QuickItem::Hotspot => crate::quick::hotspot(),
        QuickItem::Accessibility => Some(crate::quick::accessibility_on()),
        QuickItem::Volume
        | QuickItem::Screen
        | QuickItem::Notifications
        | QuickItem::Power
        | QuickItem::Keyboard
        | QuickItem::Project
        | QuickItem::LiveCaptions => None,
    }
}

/// Short label under a grid icon for any of the 14 pool items (same labels as the default 6 for default items).
pub(crate) fn quick_label(q: QuickItem, ssid: &str, vol_pct: i32) -> String {
    match q {
        QuickItem::Wifi => {
            if ssid.trim().is_empty() { lbl("Networks", t!("Сети", "Networks", ja: "ネットワーク", pt: "Redes", zh: "网络")).to_string() } else { ssid.trim().to_string() }
        }
        QuickItem::Volume => {
            if vol_pct < 0 { "--".to_string() } else { vol_pct.clamp(0, 100).to_string() }
        }
        QuickItem::Screen => lbl("Screen", t!("Экран", "Screen", ja: "画面", pt: "Ecrã", zh: "屏幕")).to_string(),
        QuickItem::Notifications => lbl("Notifications", t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知")).to_string(),
        QuickItem::Power => lbl("Power", t!("Питание", "Power", ja: "電源", pt: "Alimentação", zh: "电源")).to_string(),
        QuickItem::Keyboard => lbl("Keyboard", t!("Клавиатура", "Keyboard", ja: "キーボード", pt: "Teclado", zh: "键盘")).to_string(),
        QuickItem::Bluetooth => lbl("Bluetooth", t!("Bluetooth", "Bluetooth", ja: "Bluetooth", pt: "Bluetooth", zh: "蓝牙")).to_string(),
        QuickItem::Airplane => lbl("Airplane", t!("Авиарежим", "Airplane", ja: "機内モード", pt: "Avião", zh: "飞行模式")).to_string(),
        QuickItem::EnergySaver => lbl("Energy saver", t!("Энергосбережение", "Energy saver", ja: "省エネ", pt: "Poupança", zh: "节能")).to_string(),
        QuickItem::NightLight => lbl("Night light", t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式")).to_string(),
        QuickItem::Hotspot => lbl("Hotspot", t!("Мобильный хот-спот", "Hotspot", ja: "モバイルホットスポット", pt: "Hotspot móvel", zh: "移动热点")).to_string(),
        QuickItem::Accessibility => lbl("Accessibility", t!("Спец. возможности", "Accessibility", ja: "アクセシビリティ", pt: "Acessibilidade", zh: "辅助功能")).to_string(),
        QuickItem::Project => lbl("Project", t!("Проецировать", "Project", ja: "表示", pt: "Projetar", zh: "投影")).to_string(),
        QuickItem::LiveCaptions => lbl("Captions", t!("Субтитры", "Captions", ja: "ライブキャプション", pt: "Legendas", zh: "实时字幕")).to_string(),
    }
}

/// Full descriptive name used on the quick-action editor rows.
pub(crate) fn quick_full_label(q: QuickItem) -> &'static str {
    match q {
        QuickItem::Wifi => lbl("Wi-Fi & networks", t!("Wi-Fi и сети", "Wi-Fi & networks", ja: "Wi-Fi とネットワーク", pt: "Wi-Fi e redes", zh: "Wi-Fi 和网络")),
        QuickItem::Volume => lbl("Volume", t!("Громкость", "Volume", ja: "音量", pt: "Volume", zh: "音量")),
        QuickItem::Screen => lbl("Screen brightness", t!("Яркость экрана", "Screen brightness", ja: "画面の明るさ", pt: "Brilho do ecrã", zh: "屏幕亮度")),
        QuickItem::Notifications => lbl("Notifications", t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知")),
        QuickItem::Power => lbl("Power", t!("Питание", "Power", ja: "電源", pt: "Alimentação", zh: "电源")),
        QuickItem::Keyboard => lbl("Touch keyboard", t!("Сенсорная клавиатура", "Touch keyboard", ja: "タッチキーボード", pt: "Teclado virtual", zh: "触摸键盘")),
        QuickItem::Bluetooth => lbl("Bluetooth", t!("Bluetooth", "Bluetooth", ja: "Bluetooth", pt: "Bluetooth", zh: "蓝牙")),
        QuickItem::Airplane => lbl("Airplane mode", t!("Авиарежим", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式")),
        QuickItem::EnergySaver => lbl("Energy saver", t!("Энергосбережение", "Energy saver", ja: "省エネ", pt: "Poupança de energia", zh: "节能模式")),
        QuickItem::NightLight => lbl("Night light", t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式")),
        QuickItem::Hotspot => lbl("Mobile hotspot", t!("Мобильная точка доступа", "Mobile hotspot", ja: "モバイルホットスポット", pt: "Hotspot móvel", zh: "移动热点")),
        QuickItem::Accessibility => lbl("Accessibility", t!("Спец. возможности", "Accessibility", ja: "アクセシビリティ", pt: "Acessibilidade", zh: "辅助功能")),
        QuickItem::Project => lbl("Project (display)", t!("Проецировать экран", "Project (display)", ja: "画面の投影", pt: "Projetar (ecrã)", zh: "投影 (显示器)")),
        QuickItem::LiveCaptions => lbl("Live captions", t!("Субтитры (live captions)", "Live captions", ja: "ライブキャプション", pt: "Legendas ao vivo", zh: "实时字幕")),
    }
}

/// Segoe icon-font glyph for the extra topbar-style quick items; None = drawn with the Settings vector `gicons` icons.
/// Every quick-grid button draws a vector `gicons` icon on the same 24-unit grid and stroke weight as the original six.
pub(crate) fn quick_kind(q: QuickItem) -> gicons::Kind {
    match q {
        QuickItem::Wifi => gicons::Kind::Wifi,
        QuickItem::Volume => gicons::Kind::Speaker,
        QuickItem::Screen => gicons::Kind::Screen,
        QuickItem::Notifications => gicons::Kind::Notifications,
        QuickItem::Power => gicons::Kind::Power,
        QuickItem::Keyboard => gicons::Kind::Keyboard,
        QuickItem::Bluetooth => gicons::Kind::Bluetooth,
        QuickItem::Airplane => gicons::Kind::Airplane,
        QuickItem::EnergySaver => gicons::Kind::EnergySaver,
        QuickItem::NightLight => gicons::Kind::NightLight,
        QuickItem::Hotspot => gicons::Kind::Hotspot,
        QuickItem::Accessibility => gicons::Kind::Accessibility,
        QuickItem::Project => gicons::Kind::Project,
        QuickItem::LiveCaptions => gicons::Kind::LiveCaptions,
    }
}

/// Pure layout plan (logical y offsets below HEADER_L) for the `QuickActions` editor view.
pub(crate) struct QuickEditorPlan {
    pub sec_a_cap_top: i32,
    pub remove_tops: Vec<i32>,
    pub sec_b_cap_top: i32,
    pub add_rows: Vec<(usize, i32)>,
    pub full_hint: bool,
    pub reset_top: i32,
    pub reset_bottom: i32,
    pub content_bottom: i32,
}

pub(crate) fn quick_editor_plan(slots: &[QuickItem]) -> QuickEditorPlan {
    let n = slots.len();
    let sec_a_cap_top = 6;
    let remove_tops: Vec<i32> = (0..n).map(|i| 34 + i as i32 * 58).collect();
    let after_a = 34 + n as i32 * 58;
    let sec_b_cap_top = after_a + 12;
    let full_hint = n >= MAX_QUICK_SLOTS;
    let add_rows: Vec<(usize, i32)> = if full_hint {
        Vec::new()
    } else {
        QUICK_POOL.iter().enumerate().filter(|(_, q)| !slots.contains(q)).enumerate().map(|(k, (pi, _))| (pi, sec_b_cap_top + 34 + k as i32 * 56)).collect()
    };
    let reset_top = match add_rows.last() {
        Some(&(_, t)) => t + 48 + 16,
        None => sec_b_cap_top + 36,
    };
    let reset_bottom = reset_top + 44;
    let content_bottom = reset_bottom + 18;
    QuickEditorPlan { sec_a_cap_top, remove_tops, sec_b_cap_top, add_rows, full_hint, reset_top, reset_bottom, content_bottom }
}

// ---- Tiles sub-page flags & persistence (pure parse/format/reducers; file IO is runtime-only) ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TilesFlags {
    pub more_tiles: bool,
    pub more_apps: bool,
    pub admin_tools: bool,
    pub desktop_wallpaper_only: bool,
    pub launch_anim: bool,
    pub press_tilt: bool,
    pub staggered_flips: bool,
    pub livetile_3d: bool,
}

impl TilesFlags {
    /// Defaults: more tiles off, more apps on, administrative tools on, desktop wallpaper-only off,
    /// 3D launch flip animation on, tile press tilt on, staggered live tile flips on, 3D live tile flip on.
    pub(crate) const DEFAULT: Self = Self {
        more_tiles: false,
        more_apps: true,
        admin_tools: true,
        desktop_wallpaper_only: false,
        launch_anim: true,
        press_tilt: true,
        staggered_flips: true,
        livetile_3d: true,
    };
}

pub(crate) fn parse_tiles_flags(s: &str) -> TilesFlags {
    let mut f = TilesFlags::DEFAULT;
    for line in s.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let on = v.trim() != "0";
            match k.trim() {
                "more_tiles" => f.more_tiles = on,
                "more_apps" => f.more_apps = on,
                "admin_tools" => f.admin_tools = on,
                "desktop_wallpaper_only" => f.desktop_wallpaper_only = on,
                "launch_anim" => f.launch_anim = on,
                "press_tilt" => f.press_tilt = on,
                "staggered_flips" => f.staggered_flips = on,
                "livetile_3d" => f.livetile_3d = on,
                _ => {}
            }
        }
    }
    f
}

pub(crate) fn format_tiles_flags(f: TilesFlags) -> String {
    format!(
        "more_tiles={}\nmore_apps={}\nadmin_tools={}\ndesktop_wallpaper_only={}\nlaunch_anim={}\npress_tilt={}\nstaggered_flips={}\nlivetile_3d={}\n",
        if f.more_tiles { 1 } else { 0 },
        if f.more_apps { 1 } else { 0 },
        if f.admin_tools { 1 } else { 0 },
        if f.desktop_wallpaper_only { 1 } else { 0 },
        if f.launch_anim { 1 } else { 0 },
        if f.press_tilt { 1 } else { 0 },
        if f.staggered_flips { 1 } else { 0 },
        if f.livetile_3d { 1 } else { 0 },
    )
}

pub(crate) fn toggle_tile_flag(f: &mut TilesFlags, idx: usize) -> bool {
    let slot = match idx {
        0 => &mut f.more_tiles,
        1 => &mut f.more_apps,
        2 => &mut f.admin_tools,
        3 => &mut f.desktop_wallpaper_only,
        4 => &mut f.launch_anim,
        5 => &mut f.press_tilt,
        6 => &mut f.staggered_flips,
        7 => &mut f.livetile_3d,
        _ => return false,
    };
    *slot = !*slot;
    *slot
}

pub(crate) fn tile_flag(f: TilesFlags, idx: usize) -> bool {
    match idx {
        0 => f.more_tiles,
        1 => f.more_apps,
        2 => f.admin_tools,
        3 => f.desktop_wallpaper_only,
        4 => f.launch_anim,
        5 => f.press_tilt,
        6 => f.staggered_flips,
        _ => f.livetile_3d,
    }
}

fn yes_no(on: bool) -> &'static str {
    if on {
        lbl("Yes", t!("Да", "Yes", ja: "はい", pt: "Sim", zh: "是"))
    } else {
        lbl("No", t!("Нет", "No", ja: "いいえ", pt: "Não", zh: "否"))
    }
}

/// Pure Start Apps view row pitch driven by `Show more apps in Apps view`.
pub(crate) fn apps_row_pitch(more_apps: bool) -> i32 {
    if more_apps { 38 } else { 46 }
}

/// Pure Start Home grid `(step, gap)` logical values driven by `Show more tiles on the Start screen`: with the setting on
/// small cells shrink enough for 8 small rows (4 medium-tile rows) to fit the 1080p Start zone instead of rounding to 6.
pub(crate) fn tile_grid(more_tiles: bool) -> (i32, i32) {
    if more_tiles { (58, 4) } else { (80, 10) }
}

/// Pure Start 10 group grid width in small cells driven by `Show more tiles`: 6 cells (3 medium tiles per row) normally,
/// 8 cells (4 medium tiles per row) when enabled.
pub(crate) fn group_cell_cols(more_tiles: bool) -> i32 {
    if more_tiles { 8 } else { 6 }
}

/// Pure predicate for Administrative Tools shortcuts in the Start menu apps list.
pub(crate) fn is_admin_tool_path(path: &str) -> bool {
    let l = path.to_lowercase();
    l.contains("\\administrative tools\\") || l.starts_with("administrative tools\\")
}

/// Pure visibility rule for Apps list entries under the `Show administrative tools` Tiles toggle:
/// Desktop-list items and non-admin paths always show; admin-tool shortcuts show only when enabled.
pub(crate) fn admin_tools_item_visible(in_desktop_list: bool, path: &str, admin_tools_on: bool) -> bool {
    admin_tools_on || in_desktop_list || !is_admin_tool_path(path)
}

static TILES_SHARED: Mutex<TilesFlags> = Mutex::new(TilesFlags::DEFAULT);

/// Pure in-memory snapshot of the current Tiles toggles (never touches disk). Safe on hot Start paint paths.
pub(crate) fn tiles_flags() -> TilesFlags {
    *TILES_SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

fn tiles_file() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join(r"WinRust\start81-tiles.txt"))
}

/// Runtime-only load of Tiles toggles from `%ProgramData%\WinRust\start81-tiles.txt` into memory. Never called in tests.
pub(crate) fn load_tiles_flags_from_disk() {
    let loaded = tiles_file().and_then(|p| std::fs::read_to_string(p).ok()).map_or(TilesFlags::DEFAULT, |t| parse_tiles_flags(&t));
    *TILES_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = loaded;
}

/// Runtime-only persistence from a real Settings toggle tap. Never called in tests.
fn save_tiles_flags_runtime(f: TilesFlags) {
    *TILES_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = f;
    if let Some(p) = tiles_file() {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        std::fs::write(p, format_tiles_flags(f)).ok();
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NetRow {
    pub ssid: String,
    pub q: i32,
    pub connected: bool,
    pub secure: bool,
}

/// In-pane per-network page shown when tapping a Wi-Fi row in Networks (mirrors WinRust's Wi-Fi flyout actions).
#[derive(Clone, Debug)]
struct NetDetail {
    ssid: String,
    connected: bool,
    secure: bool,
    has_profile: bool,
    auto_connect: bool,
    pass: String,
    show_pass: bool,
    note: String,
}

thread_local! {
    static NET_ROWS: RefCell<Vec<NetRow>> = const { RefCell::new(Vec::new()) };
    static NET_DETAIL: RefCell<Option<NetDetail>> = const { RefCell::new(None) };
    static NET_PASS_FOCUS: Cell<bool> = const { Cell::new(false) };
    static NETS_LAST_GEN: Cell<usize> = const { Cell::new(0) };
    static NET_PREV_FG: Cell<isize> = const { Cell::new(0) };
    static QUICK_STATUS: RefCell<(String, i32, i32)> = const { RefCell::new((String::new(), 0, 50)) }; // (ssid, wifi_q, vol_pct)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    Back,
    PcSettings,
    Root(RootItem),
    Quick(QuickItem),
    QuickEdit,
    QuickMoveUp(usize),
    QuickMoveDown(usize),
    QuickSlotRemove(usize),
    QuickPoolAdd(usize),
    QuickReset,
    TileToggle(usize),
    TileNamesToggle,
    TileRoundToggle,
    TileGlassToggle,
    TileIconColorToggle,
    ClearTiles,
    ViewConnSettings,
    WifiToggle,
    NetRow(usize),
    NetAuto,
    NetPass,
    NetPassEye,
    NetConn,
    NetDisc,
    NetForget,
    Slot(usize),
    PatTab(u8),
    PatPrev,
    PatNext,
    CustomImage,
    ImportDll,
    BgCell(usize),
    BgHue(usize),
    BgCustom,
    AccCell(usize),
    AccHue(usize),
    AccCustom,
    GlobalAccent,
    BlurOnlyBtn,
    BlurOnlySwitch,
    Track(u8),
}

impl Hit {
    fn is_header(self) -> bool {
        matches!(self, Hit::Back | Hit::PatTab(_))
    }
}

#[derive(Clone, Copy)]
struct Model {
    p: Start81Personalization,
    bg_hue: usize,
    acc_hue: usize,
    custom_accent: bool,
    view: View,
    ctx: Ctx,
    tiles: TilesFlags,
    tiles_cleared: bool,
    wifi_on: bool,
    global_accent: bool,
    pat_tab: u8,
    pat_page: usize,
}

impl Model {
    fn from_person(p: Start81Personalization, view: View) -> Self {
        Self {
            p,
            bg_hue: sw::nearest_hue(p.background),
            acc_hue: sw::nearest_hue(p.accent),
            custom_accent: false,
            view,
            ctx: Ctx::Desktop,
            tiles: TilesFlags::DEFAULT,
            tiles_cleared: false,
            wifi_on: true,
            global_accent: true, // pure default; runtime model refreshes read winaccent::global_accent_enabled()
            pat_tab: initial_pat_tab(&p),
            pat_page: 0,
        }
    }

    fn target_color(&self) -> u32 {
        if self.custom_accent { self.p.accent } else { self.p.background }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Eff {
    changed: bool,
    accent_changed: bool,
}

fn color_with_channel(color: u32, channel: u8, value: u8) -> u32 {
    match channel {
        0 => (color & 0x00FF_FF00) | value as u32,
        1 => (color & 0x00FF_00FF) | (value as u32) << 8,
        _ => (color & 0x0000_FFFF) | (value as u32) << 16,
    }
}

fn color_at(track: RECT, x: i32, color: u32, channel: u8) -> u32 {
    let span = (track.right - track.left - 1).max(1);
    let value = ((x - track.left).clamp(0, span) * 255 / span) as u8;
    color_with_channel(color, channel, value)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotTile {
    Pattern(u16),  // built-in procedural pattern ID (0 = plain); painted with the user's background/accent
    Preview(u16),  // DLL catalog preview ID; pattern value comes from imported_pattern(preview)
    Wallpaper,     // current desktop wallpaper (sets p.desktop = true)
    BlurOnly,      // real glass blur only (sets p.blur_only = true, no pattern or solid fill)
}

#[derive(Clone, Copy, Debug)]
struct PatGeom {
    count: usize,
    page: usize,
    pages: usize,
    tab: u8,
}

/// Pure initial tab when Personalize opens: whatever kind the current pattern belongs to (so the selected style's tab is
/// immediately visible without scrolling).
fn initial_pat_tab(p: &Start81Personalization) -> u8 {
    if p.blur_only || p.desktop || p.pattern == 8 {
        return 0;
    }
    // Imported pattern IDs are 30_000..31_999 (Win 8) and 32_000..=34_200 (8.1); art styles 34_300.. are in tab 0.
    if (30_000..32_000).contains(&p.pattern) {
        2
    } else if (32_000..=34_200).contains(&p.pattern) {
        1
    } else {
        0
    }
}

/// Pure ordered tiles of a style tab before pagination.
fn tab_tiles(tab: u8, p81: &[u16], pw8: &[u16]) -> Vec<SlotTile> {
    match tab {
        1 => p81.iter().map(|&pv| SlotTile::Preview(pv)).collect(),
        2 => pw8.iter().map(|&pv| SlotTile::Preview(pv)).collect(),
        _ => DEFAULT_TAB_PATTERNS.iter().map(|&pat| SlotTile::Pattern(pat)).chain([SlotTile::Wallpaper, SlotTile::BlurOnly]).collect(),
    }
}

/// Pure current-page window: `(tiles_on_page, clamped_page, page_count)`, always <= 20 tiles so pages never scroll.
fn page_window(tiles: &[SlotTile], page: usize) -> (Vec<SlotTile>, usize, usize) {
    let pages = ((tiles.len() + SLOTS_PER_PAGE - 1) / SLOTS_PER_PAGE).max(1);
    let cur = page.min(pages - 1);
    let start = (cur * SLOTS_PER_PAGE).min(tiles.len());
    let end = (start + SLOTS_PER_PAGE).min(tiles.len());
    (tiles[start..end].to_vec(), cur, pages)
}

fn slot_page_for(m: &Model, p81: &[u16], pw8: &[u16]) -> (PatGeom, Vec<SlotTile>) {
    let (page_tiles, cur, pages) = page_window(&tab_tiles(m.pat_tab, p81, pw8), m.pat_page);
    (PatGeom { count: page_tiles.len(), page: cur, pages, tab: m.pat_tab.min(2) }, page_tiles)
}

fn runtime_slot_page(m: &Model) -> (PatGeom, Vec<SlotTile>) {
    let (p81, pw8) = start81::pane_preview_lists();
    slot_page_for(m, &p81, &pw8)
}

fn slot_selected(t: SlotTile, p: &Start81Personalization) -> bool {
    match t {
        SlotTile::BlurOnly => p.blur_only,
        SlotTile::Wallpaper => !p.blur_only && p.desktop,
        SlotTile::Pattern(pat) => !p.blur_only && !p.desktop && p.pattern == pat,
        SlotTile::Preview(pv) => !p.blur_only && !p.desktop && start81::pattern_for_preview(pv) == Some(p.pattern),
    }
}

/// Pure Personalize transition for a pattern thumbnail tile. Bundled art styles adopt their curated (bg, accent); other
/// background/accent (and remain selectable even with both DLLs imported!); 8.1 catalog previews adopt their measured
/// default (bg, accent) pair like 8.1; Win 8 previews keep current colors (like legacy apply_style_defaults).
fn apply_slot_tile(m: &mut Model, tile: SlotTile) -> Eff {
    let before = m.p;
    match tile {
        SlotTile::BlurOnly => m.p.blur_only = true,
        SlotTile::Wallpaper => { m.p.desktop = true; m.p.blur_only = false; },
        SlotTile::Pattern(pat) => {
            m.p.blur_only = false;
            m.p.pattern = pat;
            m.p.desktop = false;
            // Art styles adopt their matching default (background, accent) pair like 8.1 styles; both stay editable.
            if let Some((bg, acc)) = start81::art_default_colors(pat) {
                m.p.background = bg;
                m.p.accent = acc;
                m.bg_hue = sw::nearest_hue(bg);
                m.acc_hue = sw::nearest_hue(acc);
            }
        }
        SlotTile::Preview(pv) => {
            m.p.blur_only = false;
            if let Some(pat) = start81::pattern_for_preview(pv) {
                m.p.pattern = pat;
                m.p.desktop = false;
                if (20_000..=22_200).contains(&pv) {
                    if let Some((bg, acc)) = start81::default_colors_for_preview(pv) {
                        m.p.background = bg;
                        m.p.accent = acc;
                    }
                    m.bg_hue = sw::nearest_hue(m.p.background);
                    m.acc_hue = sw::nearest_hue(m.p.accent);
                }
            }
        }
    }
    Eff { changed: m.p != before, accent_changed: m.p.accent != before.accent }
}

/// Pure Personalize state transition for a discrete choice or one custom-color channel step. No Win32 / files / registry.
fn apply_choice(m: &mut Model, hit: Hit, track_step: Option<(u8, u8)>) -> Eff {
    let before = m.p;
    match hit {
        Hit::BgCell(i) => {
            m.p.background = sw::bg_shade_colorref(m.bg_hue, i);
        }
        Hit::BgHue(h) => {
            m.bg_hue = h.min(17);
            m.p.background = sw::bg_shade_colorref(m.bg_hue, sw::DEFAULT_BG_SHADE);
        }
        Hit::AccCell(i) => {
            m.p.accent = sw::acc_shade_colorref(m.acc_hue, i);
        }
        Hit::AccHue(h) => {
            m.acc_hue = h.min(17);
            m.p.accent = sw::acc_shade_colorref(m.acc_hue, sw::DEFAULT_ACC_SHADE);
        }
        Hit::BgCustom => m.custom_accent = false,
        Hit::AccCustom => m.custom_accent = true,
        Hit::Track(ch) => {
            if let Some((_, val)) = track_step {
                if m.custom_accent {
                    m.p.accent = color_with_channel(m.p.accent, ch.min(2), val);
                } else {
                    m.p.background = color_with_channel(m.p.background, ch.min(2), val);
                }
            }
        }
        _ => {}
    }
    Eff { changed: m.p != before || matches!(hit, Hit::BgCustom | Hit::AccCustom), accent_changed: m.p.accent != before.accent }
}

/// Pure layout: all item rects (`(rect, Hit)`) and viewport metrics in scaled pixels. Painter and hit testing both use
/// these exact rects so draw and click never diverge. Scroll is applied to body items only; header stays fixed.
struct Meta {
    header_h: i32,
    body_top: i32,
    body_bottom: i32,
    scroll: i32,
}

/// Root menu row geometry bottom (`div_y` separator above the 3x2 quick grid): anchored near the bottom like Shots 4/36
/// and pushed below the menu rows if a very short screen would collide.
fn root_grid_rows(slot_count: usize) -> i32 {
    ((slot_count.clamp(1, MAX_QUICK_SLOTS) + 2) / 3) as i32
}

fn root_div_y(scale: f32, h: i32, ctx: Ctx) -> i32 {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    let n = root_items(ctx).len() as i32;
    let menu_bottom = l(116 + n * 48 - 12);
    // 2 rows reserve the exact historical 264 logical px; a 3rd row shifts the grid block up so links + PC settings still fit.
    (h - l(112 + root_grid_rows(quick_slots().len()) * 76)).max(menu_bottom + l(12))
}

pub(crate) fn tile_switch_rect(scale: f32, right: i32, row_top: i32, offset_y: i32) -> RECT {
    let l = |v: i32| (v as f32 * scale).round() as i32;
    rc(right - l(52), row_top + l(offset_y), right - l(4), row_top + l(offset_y) + l(22))
}

/// Pure pill switch geometry at progress `t` (0 = off left, 1 = on right). Square box for the circular GDI+ thumb.
pub(crate) fn switch_thumb_rect_t(track: RECT, t: f32) -> RECT {
    let h = (track.bottom - track.top).max(6);
    let w = (track.right - track.left).max(6);
    let pad = (h / 11).max(1);
    let side = (h - 2 * pad).max(4).min(w);
    let travel = (w - side - 2 * pad).max(0) as f32;
    let left = track.left + pad + (travel * t.clamp(0.0, 1.0)).round() as i32;
    rc(left, track.top + pad, left + side, track.top + pad + side)
}

/// Pure switch thumb geometry at rest: thumb left when off, right when on, always inside the track.
#[cfg(test)]
pub(crate) fn switch_thumb_rect(track: RECT, on: bool) -> RECT {
    switch_thumb_rect_t(track, if on { 1.0 } else { 0.0 })
}

thread_local! {
    static SWITCH_ANIM: RefCell<std::collections::HashMap<u32, (f32, Instant)>> = RefCell::new(std::collections::HashMap::new());
    static SWITCH_MOVING: Cell<bool> = const { Cell::new(false) };
    static WHEEL_CHASE: RefCell<Option<(f32, f32, Instant)>> = const { RefCell::new(None) };
    static WIFI_SETTLE_COUNT: Cell<u8> = const { Cell::new(0) };
}

/// Pure exponential thumb progress step (time constant 45 ms): returns `(next_t, still_moving)`.
fn switch_progress_step(cur: f32, target: f32, dt_ms: f32) -> (f32, bool) {
    let target = target.clamp(0.0, 1.0);
    let next = winrust_common::scroll::chase_step(cur, target, dt_ms, 45.0).clamp(0.0, 1.0);
    if (target - next).abs() < 0.01 { (target, false) } else { (next, true) }
}

/// Pure wheel chase target accumulation in px, clamped to [0, max_s].
fn wheel_target_next(cur_target: f32, delta_px: f32, max_s: f32) -> f32 {
    (cur_target + delta_px).clamp(0.0, max_s.max(0.0))
}

fn stop_wheel_chase(h: HWND) {
    unsafe { KillTimer(h, T_WHEEL) };
    WHEEL_CHASE.with_borrow_mut(|c| *c = None);
}

/// Pure layout: all item rects (`(rect, Hit)`) and viewport metrics in scaled pixels. Painter and hit testing both use
/// these exact rects so draw and click never diverge. Scroll is applied to body items only; sub-page header stays fixed.
struct InlineRows {
    auto_top: i32,
    pass_top: Option<i32>,
    btn_top: i32,
    forget_top: Option<i32>,
    height: i32,
}

/// Inline controls directly below a selected network row: checkbox above, then optional password field,
/// then Connect and Disconnect side by side in one row, then optional Forget network button.
fn net_inline_rows_l(needs_password: bool, can_forget: bool) -> InlineRows {
    let auto_top = 4;
    let mut y = auto_top + 32;
    let pass_top = if needs_password {
        let p = y + 6;
        y = p + 44;
        Some(p)
    } else {
        None
    };
    let btn_top = y + 8;
    y = btn_top + 44;
    let forget_top = if can_forget {
        let f = y + 8;
        y = f + 44;
        Some(f)
    } else {
        None
    };
    InlineRows { auto_top, pass_top, btn_top, forget_top, height: y + 10 }
}

/// Pure helper: which row index is expanded and its layout flags (`selected, needs_password, can_forget`).
fn net_expand_args(rows: &[NetRow], detail: &Option<NetDetail>, net_count: usize) -> Option<(usize, bool, bool)> {
    let d = detail.as_ref()?;
    let sel = rows.iter().position(|r| r.ssid == d.ssid)?;
    if sel >= net_count { return None; }
    Some((sel, d.secure && !d.has_profile && !d.connected, d.has_profile || d.connected))
}

struct NetListPlan {
    tops: Vec<i32>,
    heights: Vec<i32>,
    label_y: Option<i32>,
    // (top_l, bottom_l) relative to HEADER_L, un-scrolled; None when no network is expanded.
    inline_auto: Option<(i32, i32)>,
    inline_pass: Option<(i32, i32)>,
    inline_conn: Option<(i32, i32)>,
    inline_forget: Option<(i32, i32)>,
    link_y: i32,
    content_bottom: i32,
}

/// Pure list layout with the selected network's controls expanded inline right below its own row.
/// `expand` = `(selected_index, needs_password, can_forget)`.
fn net_list_plan(conn_flags: &[bool], expand: Option<(usize, bool, bool)>) -> NetListPlan {
    let mut y = 78i32;
    let mut tops = Vec::with_capacity(conn_flags.len());
    let mut heights = Vec::with_capacity(conn_flags.len());
    let mut label = None;
    let mut inline_auto = None;
    let mut inline_pass = None;
    let mut inline_conn = None;
    let mut inline_forget = None;
    for (i, &conn) in conn_flags.iter().enumerate() {
        if !conn && label.is_none() {
            label = Some(y);
            y += 26;
        }
        let h = if conn { 60 } else { 46 };
        let row_top = y;
        tops.push(row_top);
        heights.push(h);
        y = row_top + h;
        if let Some((_, needs_pass, can_forget)) = expand.filter(|(sel, _, _)| *sel == i) {
            let lay = net_inline_rows_l(needs_pass, can_forget);
            let base = y + 4;
            inline_auto = Some((base + lay.auto_top, base + lay.auto_top + 32));
            if let Some(pt) = lay.pass_top {
                inline_pass = Some((base + pt, base + pt + 40));
            }
            inline_conn = Some((base + lay.btn_top, base + lay.btn_top + 44));
            if let Some(ft) = lay.forget_top {
                inline_forget = Some((base + ft, base + ft + 44));
            }
            y = base + lay.height;
        } else if conn {
            y += 14;
        }
    }
    let link_y = y + if conn_flags.is_empty() { 64 } else { 12 };
    NetListPlan { tops, heights, label_y: label, inline_auto, inline_pass, inline_conn, inline_forget, link_y, content_bottom: link_y + 44 }
}

#[allow(clippy::too_many_arguments)]
fn geometry(scale: f32, w: i32, h: i32, view: View, ctx: Ctx, net_count: usize, scroll: i32, bg_hue: usize, acc_hue: usize, pg: PatGeom, out: &mut Vec<(RECT, Hit)>) -> Meta {
    let l = |v: i32| -> i32 { (v as f32 * scale).round() as i32 };
    let mx = l(MX);
    let right = w - mx;
    out.clear();
    if view == View::Settings {
        for (i, &it) in root_items(ctx).iter().enumerate() {
            let y = 116 + i as i32 * 48;
            out.push((rc(mx, l(y), right, l(y + 36)), Hit::Root(it)));
        }
        let div_y = root_div_y(scale, h, ctx);
        let col_w = ((right - mx) / 3).max(1);
        let slots = quick_slots();
        for (q, &qi) in slots.iter().take(MAX_QUICK_SLOTS).enumerate() {
            let (row, col) = (q / 3, q % 3);
            let y0 = div_y + l(28 + row as i32 * 76);
            let x0 = mx + col as i32 * col_w;
            let x1 = if col == 2 { right } else { mx + (col as i32 + 1) * col_w };
            out.push((rc(x0, y0, x1, y0 + l(60)), Hit::Quick(qi)));
        }
        // Small edit pencil icon on the right end of the divider above the quick grid (hover box in paint_content).
        let ew = l(32);
        out.push((rc(right - ew, div_y - l(10), right, div_y + l(12)), Hit::QuickEdit));
        out.push((rc(mx, h - l(52), right, h - l(26)), Hit::PcSettings));
        return Meta { header_h: 0, body_top: 0, body_bottom: h, scroll: 0 };
    }
    out.push((rc(mx, l(20), mx + l(36), l(56)), Hit::Back));
    if matches!(view, View::Tiles | View::Networks | View::QuickActions) {
        let header_h = l(HEADER_L);
        let by = |y: i32| -> i32 { l(HEADER_L + y) };
        let mut body: Vec<(RECT, Hit)> = Vec::new();
        let content_bottom_l: i32;
        if view == View::Tiles {
            for i in 0..8usize {
                body.push((rc(mx, by(16 + i as i32 * 60), right, by(16 + i as i32 * 60 + 52)), Hit::TileToggle(i)));
            }
            body.push((rc(mx, by(496), right, by(548)), Hit::TileNamesToggle));
            body.push((rc(mx, by(556), right, by(608)), Hit::TileRoundToggle));
            body.push((rc(mx, by(616), right, by(668)), Hit::TileGlassToggle));
            body.push((rc(mx, by(676), right, by(728)), Hit::TileIconColorToggle));
            body.push((rc(mx, by(776), mx + l(100), by(808)), Hit::ClearTiles));
            content_bottom_l = 824;
        } else if view == View::Networks {
            // Flyout replica: Wi-Fi switch card at top, rows, and the selected row's controls inline below it.
            body.push((rc(mx, by(0), right, by(68)), Hit::WifiToggle));
            let detail = NET_DETAIL.with_borrow(|d| d.clone());
            let plan = NET_ROWS.with_borrow(|rows| {
                let nets_conn: Vec<bool> = (0..net_count).map(|i| rows.get(i).is_some_and(|r| r.connected)).collect();
                net_list_plan(&nets_conn, net_expand_args(rows, &detail, net_count))
            });
            for (i, &t) in plan.tops.iter().enumerate() {
                body.push((rc(mx, by(t), right, by(t + plan.heights[i])), Hit::NetRow(i)));
            }
            let full_w = right - mx;
            let gap = l(10);
            let half = (full_w - gap) / 2;
            if let Some((t, b)) = plan.inline_auto {
                body.push((rc(mx, by(t), right, by(b)), Hit::NetAuto));
            }
            if let Some((t, b)) = plan.inline_pass {
                let eye_w = l(36).min((right - mx) / 3);
                body.push((rc(mx, by(t), right - eye_w, by(b)), Hit::NetPass));
                body.push((rc(right - eye_w, by(t), right, by(b)), Hit::NetPassEye));
            }
            if let Some((t, b)) = plan.inline_conn {
                body.push((rc(mx, by(t), mx + half, by(b)), Hit::NetConn));
                body.push((rc(mx + half + gap, by(t), right, by(b)), Hit::NetDisc));
            }
            if let Some((t, b)) = plan.inline_forget {
                body.push((rc(mx, by(t), right, by(b)), Hit::NetForget));
            }
            body.push((rc(mx, by(plan.link_y), right, by(plan.link_y + 36)), Hit::ViewConnSettings));
            content_bottom_l = plan.content_bottom;
        } else {
            let slots = quick_slots();
            let plan = quick_editor_plan(&slots);
            for (i, &t) in plan.remove_tops.iter().enumerate().take(slots.len()) {
                body.push((rc(right - l(126), by(t), right - l(94), by(t + 50)), Hit::QuickMoveUp(i)));
                body.push((rc(right - l(90), by(t), right - l(58), by(t + 50)), Hit::QuickMoveDown(i)));
                body.push((rc(right - l(54), by(t + 8), right, by(t + 42)), Hit::QuickSlotRemove(i)));
            }
            for &(pi, t) in &plan.add_rows {
                body.push((rc(mx, by(t), right, by(t + 48)), Hit::QuickPoolAdd(pi)));
            }
            body.push((rc(mx, by(plan.reset_top), mx + l(140), by(plan.reset_bottom)), Hit::QuickReset));
            content_bottom_l = plan.content_bottom;
        }
        let max_s = (l(HEADER_L + content_bottom_l) - h).max(0);
        let s = scroll.clamp(0, max_s);
        for (r, hit) in body {
            out.push((rc(r.left, r.top - s, r.right, r.bottom - s), hit));
        }
        return Meta { header_h, body_top: header_h, body_bottom: h, scroll: s };
    }
    let header_h = l(HEADER_L);
    // Fixed style tab strip (never scrolled) between the header title row and the scrollable body: Default | 8.1 | 8.
    let tab_col_w = (right - mx) / 3;
    for t in 0..3usize {
        let x0 = mx + t as i32 * tab_col_w;
        let x1 = if t == 2 { right } else { x0 + tab_col_w - l(4) };
        out.push((rc(x0, l(HEADER_L + 2), x1, l(HEADER_L + 34)), Hit::PatTab(t as u8)));
    }
    // Body items in logical coordinates relative to HEADER_L; `by` maps them to absolute logical Y.
    let by = |y: i32| -> i32 { l(HEADER_L + y) };
    let mut body: Vec<(RECT, Hit)> = Vec::with_capacity(96);
    // 5x4 pattern thumbnails: 52 px cells, 7 px gaps -> 5*52 + 4*7 = 288 inner width, one page per view without scrolling.
    for i in 0..pg.count.min(20) {
        let (col, row) = (i % 5, i / 5);
        let (x0, y0) = (MX + (col as i32) * 59, 42 + (row as i32) * 59);
        body.push((rc(l(x0), by(y0), l(x0 + 52), by(y0 + 52)), Hit::Slot(i)));
    }
    // Pager controls (only when there are multiple pages) sit right below the 4-row grid.
    if pg.pages > 1 {
        body.push((rc(l(MX), by(278), l(MX + 44), by(306)), Hit::PatPrev));
        body.push((rc(right - l(44), by(278), right, by(306)), Hit::PatNext));
    }
    // Compact import / custom image / blur-only buttons and the imageres.dll note.
    if pg.tab == 0 {
        body.push((rc(l(MX), by(312), l(MX + 140), by(342)), Hit::CustomImage));
        body.push((rc(l(MX + 148), by(312), l(324 - MX), by(342)), Hit::ImportDll));
    } else {
        body.push((rc(l(MX), by(312), l(MX + 132), by(342)), Hit::BlurOnlyBtn));
        body.push((rc(l(MX + 140), by(312), l(324 - MX), by(342)), Hit::ImportDll));
    }
    // Background color: label row 386..408, 3x6 grid (48x32) 412..508, 18-chip hue strip 512..534.
    body.push((rc(right - l(58), by(386), right, by(408)), Hit::BgCustom));
    for i in 0..18 {
        let (col, row) = (i % 6, i / 6);
        body.push((rc(l(MX + (col as i32) * 48), by(412 + (row as i32) * 32), l(MX + (col as i32 + 1) * 48), by(444 + (row as i32) * 32)), Hit::BgCell(i)));
    }
    for i in 0..18 {
        let hgt = if i == bg_hue.min(17) { 22 } else { 14 };
        body.push((rc(l(MX + (i as i32) * 16), by(512), l(MX + (i as i32 + 1) * 16), by(512 + hgt)), Hit::BgHue(i)));
    }
    // Accent color: label row 546..568, 2x6 grid 572..636, 18-chip hue strip 640..662.
    body.push((rc(right - l(58), by(546), right, by(568)), Hit::AccCustom));
    for i in 0..12 {
        let (col, row) = (i % 6, i / 6);
        body.push((rc(l(MX + (col as i32) * 48), by(572 + (row as i32) * 32), l(MX + (col as i32 + 1) * 48), by(604 + (row as i32) * 32)), Hit::AccCell(i)));
    }
    for i in 0..18 {
        let hgt = if i == acc_hue.min(17) { 22 } else { 14 };
        body.push((rc(l(MX + (i as i32) * 16), by(640), l(MX + (i as i32 + 1) * 16), by(640 + hgt)), Hit::AccHue(i)));
    }
    // Global accent switch row: 666..698; clears AccHue strip bottom (654).
    body.push((rc(l(MX), by(674), right, by(706)), Hit::GlobalAccent));
    // Inline custom color editor: 3 RGB tracks at 770, 804, 838 (14 px visual + 4 px touch pad -> 22 px pitch footprint).
    for ch in 0..3 {
        body.push((rc(l(MX), by(782 + ch * 34) - l(4), l(324 - MX), by(796 + ch * 34) + l(4)), Hit::Track(ch as u8)));
    }
    // Blur-only background switch row (always reachable regardless of Default / 8.1 / 8 tab).
    body.push((rc(l(MX), by(874), right, by(906)), Hit::BlurOnlySwitch));
    let body_top = l(HEADER_L + 38);
    let body_bottom = h;
    let max_s = (l(HEADER_L + CONTENT_BOTTOM_L) - body_bottom).max(0);
    let s = scroll.clamp(0, max_s);
    for (r, hit) in body {
        out.push((rc(r.left, r.top - s, r.right, r.bottom - s), hit));
    }
    Meta { header_h, body_top, body_bottom, scroll: s }
}

fn track_visual(padded: RECT, _ch: u8) -> RECT {
    let vis_h = (padded.bottom - padded.top) * 14 / 22;
    let top = (padded.top + padded.bottom - vis_h) / 2;
    rc(padded.left, top, padded.right, top + vis_h)
}

fn find_item(items: &[(RECT, Hit)], want: Hit) -> Option<RECT> {
    items.iter().find(|(_, h)| *h == want).map(|(r, _)| *r)
}

fn hit_at(items: &[(RECT, Hit)], meta: &Meta, x: i32, y: i32) -> Hit {
    for &(r, hit) in items.iter().rev() {
        if hit.is_header() {
            if draw::inside(&r, x, y) {
                return hit;
            }
        } else if y >= meta.body_top && y < meta.body_bottom && draw::inside(&r, x, y) {
            return hit;
        }
    }
    Hit::None
}

// ---------- Drawing ----------

fn gpargb(c: u32, a: u32) -> u32 {
    (a << 24) | ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

fn mkfont(scale: f32, px: i32, weight: i32) -> HFONT {
    unsafe { CreateFontW(-((px as f32 * scale).round() as i32).max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, draw::wide("Segoe UI").as_ptr()) }
}

#[derive(Clone, Copy)]
struct Fonts {
    light: HFONT,
    title: HFONT,
    mid: HFONT,
    label: HFONT,
    body: HFONT,
    small: HFONT,
    tiny: HFONT,
}

thread_local! {
    // Per-thread cache of the 7 paint fonts by scale: creating and DeleteObject-ing 7 HFONTs on every paint frame churned
    // the GDI heap; one cached set per thread is bounded memory and reused across frames.
    static FONT_CACHE: RefCell<Option<(u32, Fonts)>> = const { RefCell::new(None) };
    static GLYPH_FONT_CACHE: RefCell<Option<(u32, isize)>> = const { RefCell::new(None) };
}

/// Cached MDL2 / Fluent icon font for the current scale (owned by thread_local, never leaks per paint).
fn small_glyph_font(_dc: HDC, scale: f32) -> HFONT {
    let key = scale.to_bits();
    if let Some((k, h)) = GLYPH_FONT_CACHE.with(|c| *c.borrow()) {
        if k == key {
            return h as HFONT;
        }
        unsafe { DeleteObject(h as _) };
    }
    let h = unsafe { draw::font(19, 400, style::icon_face()) } as isize;
    GLYPH_FONT_CACHE.with(|c| *c.borrow_mut() = Some((key, h)));
    h as HFONT
}

impl Fonts {
    unsafe fn new(scale: f32) -> Self {
        let key = scale.to_bits();
        if let Some(f) = FONT_CACHE.with(|c| c.borrow().as_ref().and_then(|(k, f)| if *k == key { Some(*f) } else { None })) {
            return f;
        }
        let fresh = Self { light: mkfont(scale, 22, 300), title: mkfont(scale, 20, 400), mid: mkfont(scale, 17, 300), label: mkfont(scale, 13, 600), body: mkfont(scale, 13, 400), small: mkfont(scale, 12, 400), tiny: mkfont(scale, 10, 400) };
        FONT_CACHE.with(|c| {
            if let Some((_, old)) = c.borrow_mut().replace((key, fresh)) {
                unsafe { old.free(); } // previous paint finished: safe to release the old scale's set
            }
        });
        fresh
    }
    unsafe fn free(&self) {
        for f in [self.light, self.title, self.mid, self.label, self.body, self.small, self.tiny] {
            DeleteObject(f as _);
        }
    }
}

unsafe fn checkmark(g: *mut GpGraphics, p_white: *mut GpPen, p_halo: *mut GpPen, r: RECT, scale: f32) {
    let (cx, cy) = ((r.left + r.right) as f32 * 0.5, (r.top + r.bottom) as f32 * 0.5);
    let s = scale;
    for pen in [p_halo, p_white] {
        GdipDrawLine(g, pen, cx - 7.0 * s, cy + 0.5 * s, cx - 2.0 * s, cy + 5.5 * s);
        GdipDrawLine(g, pen, cx - 2.0 * s, cy + 5.5 * s, cx + 8.0 * s, cy - 5.5 * s);
    }
}

unsafe fn ring_arrow(g: *mut GpGraphics, pen_ring: *mut GpPen, pen_line: *mut GpPen, r: RECT, scale: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::{LineCapRound, LineJoinRound, PointF};
    let inset = (scale * 1.5).max(1.0);
    GdipDrawEllipse(g, pen_ring, r.left as f32 + inset, r.top as f32 + inset, (r.right - r.left) as f32 - 2.0 * inset, (r.bottom - r.top) as f32 - 2.0 * inset);
    // Centered left arrow: one joined round-cap chevron polyline plus round-cap shaft (no square stubs or shifted tip).
    GdipSetPenStartCap(pen_line, LineCapRound);
    GdipSetPenEndCap(pen_line, LineCapRound);
    GdipSetPenLineJoin(pen_line, LineJoinRound);
    let (cx, cy) = ((r.left + r.right) as f32 * 0.5, (r.top + r.bottom) as f32 * 0.5);
    let (chev, s0, s1) = draw::back_arrow_geom(cx, cy, scale);
    let pts = [
        PointF { X: chev[0].0, Y: chev[0].1 },
        PointF { X: chev[1].0, Y: chev[1].1 },
        PointF { X: chev[2].0, Y: chev[2].1 },
    ];
    GdipDrawLines(g, pen_line, pts.as_ptr(), 3);
    GdipDrawLine(g, pen_line, s0.0, s0.1, s1.0, s1.1);
}

thread_local! {
    static THUMB_STRIP: Cell<(isize, i32, u64)> = const { Cell::new((0, 0, 0)) }; // HBITMAP, cell side px, content key hash
}

fn thumb_cache_key(pg: PatGeom, pgen: u32, bg: u32, acc: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in [pg.tab as u64, pg.page as u64, pgen as u64, bg as u64, acc as u64] {
        h = (h ^ v).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Cached 20-cell thumbnail strip for the current style tab page: hover/slider repaints never re-decode PNGs; rebuilt only
/// when tab/page/size/DLL generation or the theme background/accent changes (built-in swatches recolor live).
unsafe fn thumb_strip(dc: HDC, side: i32, pg: PatGeom, tiles: &[SlotTile], bg: u32, acc: u32) -> isize {
    let key = thumb_cache_key(pg, start81::pattern_gen(), bg, acc);
    let cur = THUMB_STRIP.get();
    if cur.0 != 0 && cur.1 == side && cur.2 == key {
        return cur.0;
    }
    let side = side.max(8);
    let hbmp = CreateCompatibleBitmap(dc, side * SLOTS_PER_PAGE as i32, side);
    if hbmp.is_null() {
        return 0;
    }
    let mdc = CreateCompatibleDC(dc);
    let old = SelectObject(mdc, hbmp as _);
    for i in 0..SLOTS_PER_PAGE {
        let area = rc(i as i32 * side, 0, (i as i32 + 1) * side, side);
        match tiles.get(i) {
            Some(SlotTile::Wallpaper) => start81::paint_wallpaper_swatch(mdc, area, 0x002A_2A2A),
            Some(SlotTile::BlurOnly) => start81::paint_blur_swatch(mdc, area, bg, acc),
            Some(SlotTile::Pattern(pat)) => {
                let (sbg, sacc) = start81::art_default_colors(*pat).unwrap_or((bg, acc));
                start81::paint_swatch_pair(mdc, area, *pat, sbg, sacc);
            }
            Some(SlotTile::Preview(pv)) => {
                let (sbg, sacc) = if (20_000..=22_200).contains(pv) {
                    start81::default_colors_for_preview(*pv).unwrap_or((bg, acc))
                } else {
                    (bg, acc)
                };
                if let Some(pat) = start81::pattern_for_preview(*pv) {
                    start81::paint_swatch_pair(mdc, area, pat, sbg, sacc);
                } else {
                    draw::fill(mdc, area, sbg);
                }
            }
            None => draw::fill(mdc, area, bg),
        }
    }
    SelectObject(mdc, old);
    DeleteDC(mdc);
    if cur.0 != 0 {
        DeleteObject(cur.0 as _);
    }
    THUMB_STRIP.set((hbmp as isize, side, key));
    hbmp as isize
}

/// Seam-free rounded stadium path (one left cap arc + one right cap arc + closed top/bottom chords).
unsafe fn capsule_path(r: RECT) -> *mut GpPath {
    let mut path: *mut GpPath = null_mut();
    if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
        return null_mut();
    }
    let x = r.left as f32;
    let y = r.top as f32;
    let w = (r.right - r.left).max(1) as f32;
    let h = (r.bottom - r.top).max(1) as f32;
    let d = h.min(w);
    GdipAddPathArc(path, x, y, d, d, 90.0, 180.0);
    if w > d {
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 180.0);
    }
    GdipClosePathFigure(path);
    path
}

/// Rounded pill switch with animated circular white thumb and colour/alpha crossfade (one fill + one stroke per layer,
/// no seams and no per-frame GDI+ leaks). `key` identifies the switch so its animation persists across repaints.
unsafe fn paint_switch_anim(g: *mut GpGraphics, key: u32, track: RECT, on: bool, accent: u32, scale: f32) {
    if g.is_null() {
        return;
    }
    let target = if on { 1.0f32 } else { 0.0f32 };
    let now = Instant::now();
    let (t_cur, moving) = SWITCH_ANIM.with_borrow_mut(|m| {
        match m.get_mut(&key) {
            None => {
                // First sight (e.g. pane just opened): start at rest position, never animate from 0 on open.
                m.insert(key, (target, now));
                (target, false)
            }
            Some(e) => {
                let dt = e.1.elapsed().as_secs_f32() * 1000.0;
                let dt = dt.clamp(1.0, 64.0);
                e.1 = now;
                let (nt, mv) = switch_progress_step(e.0, target, dt);
                e.0 = nt;
                (nt, mv)
            }
        }
    });
    SWITCH_MOVING.set(SWITCH_MOVING.get() || moving);

    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let track_col = style::mix(0x0048_4848, accent, t_cur);
    let track_alpha = (150.0 + 85.0 * t_cur).round() as u32;
    let path = capsule_path(track);
    if !path.is_null() {
        let mut br: *mut GpSolidFill = null_mut();
        if GdipCreateSolidFill(gicons::gpargb(track_col, track_alpha), &mut br) == 0 && !br.is_null() {
            GdipFillPath(g, br as *mut GpBrush, path);
            GdipDeleteBrush(br as *mut GpBrush);
        }
        let mut pen: *mut GpPen = null_mut();
        if GdipCreatePen1(gicons::gpargb(WHITE, 150), scale.max(1.0), UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipDrawPath(g, pen, path);
            GdipDeletePen(pen);
        }
        GdipDeletePath(path);
    }
    let th = switch_thumb_rect_t(track, t_cur);
    let mut wb: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(gicons::gpargb(WHITE, 255), &mut wb) == 0 && !wb.is_null() {
        GdipFillEllipse(g, wb as *mut GpBrush, th.left as f32, th.top as f32, (th.right - th.left) as f32, (th.bottom - th.top) as f32);
        GdipDeleteBrush(wb as *mut GpBrush);
    }
}

/// Paints the whole pane body (no background fills except control pills/swatches: the caller owns background + header
/// glass so per-pixel matte keeps the glass translucent behind white text and controls).
#[allow(clippy::too_many_arguments)]
unsafe fn paint_content(dc: HDC, w: i32, h: i32, scale: f32, m: &Model, hot: Hit, scroll: i32, items: &mut Vec<(RECT, Hit)>) -> Meta {
    let l = |v: i32| -> i32 { (v as f32 * scale).round() as i32 };
    let mx = l(MX);
    let right = w - mx;
    let net_count = if m.view == View::Networks { NET_ROWS.with_borrow(|n| n.len()) } else { 0 };
    let (pg, page_tiles) = runtime_slot_page(m);
    let meta = geometry(scale, w, h, m.view, m.ctx, net_count, scroll, m.bg_hue, m.acc_hue, pg, items);
    let p = &m.p;

    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return meta;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let pen_of = |cref: u32, width: f32| -> *mut GpPen {
        let mut pen: *mut GpPen = null_mut();
        GdipCreatePen1(gpargb(cref, 255), width.max(1.0), UnitPixel, &mut pen);
        pen
    };
    let pen_ring = pen_of(WHITE, 1.5 * scale);
    let pen_line = pen_of(WHITE, 2.0 * scale);
    let pen_check = pen_of(WHITE, 2.2 * scale);
    let pen_halo = pen_of(0x0018_1818, 4.5 * scale);
    let pen_sel = pen_of(p.accent, (3.0 * scale).max(2.0));
    let pen_sel_halo = pen_of(0x0018_1818, (1.5 * scale).max(1.0));

    let fonts = Fonts::new(scale);
    let body_tint = style::pal().bg;

    // Crisp accent left seam.
    // Left edge stays seamless with the pane glass (no accent stripe).

    // Scrollable / context body clipped below the header.
    let saved = SaveDC(dc);
    IntersectClipRect(dc, 0, meta.body_top, w, h);
    let in_view = |r: &RECT| r.bottom > meta.body_top && r.top < meta.body_bottom;

    if m.view == View::Settings {
        draw::text(dc, lbl("Settings", t!("Параметры", "Settings", ja: "設定", pt: "Definições", zh: "设置")), rc(mx, l(32), right, l(64)), WHITE, fonts.light, DT_LEFT);
        draw::text(dc, ctx_label(m.ctx), rc(mx, l(80), right, l(104)), MUTED_TEXT, fonts.body, DT_LEFT);
        for &(r, hit) in items.iter() {
            if let Hit::Root(it) = hit {
                if hot == hit {
                    gicons::fill_alpha(g, r, WHITE, 24);
                }
                draw::text(dc, root_item_label(it), rc(r.left + l(2), r.top, r.right - l(4), r.bottom), WHITE, fonts.body, DT_LEFT);
            }
        }
        let div_y = root_div_y(scale, h, m.ctx);
        let div_right = find_item(items, Hit::QuickEdit).map(|er| er.left - l(8)).unwrap_or(right);
        gicons::fill_alpha(g, rc(mx, div_y, div_right, div_y + l(1).max(1)), WHITE, 85);
        let (ssid, net_lit) = QUICK_STATUS.with_borrow(|q| (q.0.clone(), gicons::wifi_lit_bars(q.1)));
        let vol_pct = QUICK_STATUS.with_borrow(|q| q.2);
        let wifi_on = crate::fly::charm_wifi_on();
        let acc_col = style::pal().accent;
        for &(r, hit) in items.iter() {
            if let Hit::Quick(qi) = hit {
                let state = quick_is_on(qi, wifi_on);
                let pad_r = rc(r.left + l(4), r.top + l(2), r.right - l(4), r.bottom - l(2));
                match state {
                    Some(true) => {
                        gicons::fill_alpha(g, pad_r, acc_col, if hot == hit { 195 } else { 155 });
                    }
                    Some(false) | None => {
                        if hot == hit {
                            gicons::fill_alpha(g, pad_r, WHITE, 24);
                        }
                    }
                }
                let ib = l(27);
                let ix = (r.left + r.right - ib) / 2;
                let icon_rc = rc(ix, r.top + l(5), ix + ib, r.top + l(5) + ib);
                let icon_ink = if state == Some(false) { MUTED_TEXT } else { WHITE };
                let lbl_ink = if state == Some(false) { MUTED_TEXT } else { WHITE };
                let param = if matches!(qi, QuickItem::Wifi) { net_lit } else { 0 };
                gicons::draw(g, quick_kind(qi), icon_rc, icon_ink, param, scale);
                let qlbl = quick_label(qi, &ssid, vol_pct);
                draw::text(dc, &qlbl, rc(r.left + l(1), r.top + l(35), r.right - l(1), r.bottom - l(1)), lbl_ink, fonts.small, DT_CENTER | DT_END_ELLIPSIS);
            }
        }
        if let Some(er) = find_item(items, Hit::QuickEdit) {
            if hot == Hit::QuickEdit {
                gicons::fill_alpha(g, er, WHITE, 42);
                gicons::stroke_alpha(g, er, WHITE, 120, scale.max(1.0));
            }
            draw::text(dc, "\u{E70F}", er, if hot == Hit::QuickEdit { style::mix(style::pal().accent, WHITE, 0.12) } else { style::mix(WHITE, style::pal().bg, 0.22) }, small_glyph_font(dc, scale), DT_CENTER);
        }
        if let Some(pc) = find_item(items, Hit::PcSettings) {
            let label = lbl("Change PC settings", t!("Изменение параметров компьютера", "Change PC settings", ja: "PC 設定の変更", pt: "Alterar as definições do PC", zh: "更改电脑设置"));
            draw::text(dc, label, rc(pc.left, pc.top, pc.right - l(2), pc.bottom), WHITE, fonts.body, DT_RIGHT);
            if hot == Hit::PcSettings {
                let underline_w = (pc.right - pc.left) / 2;
                gicons::fill_alpha(g, rc(pc.right - underline_w, pc.bottom - l(7), pc.right, pc.bottom - l(6)), WHITE, 200);
            }
        }
        RestoreDC(dc, saved);
    } else if m.view == View::Tiles {
        let caps = [
            lbl("Show more tiles on the Start screen", t!("Показывать больше плиток на начальном экране", "Show more tiles on the Start screen", ja: "スタート画面にタイルをさらに表示", pt: "Mostrar mais mosaicos no ecrã Iniciar", zh: "在开始屏幕上显示更多磁贴")),
            lbl("Show more apps in Apps view", t!("Показывать больше приложений в списке приложений", "Show more apps in Apps view", ja: "アプリ ビューでアプリをさらに表示", pt: "Mostrar mais aplicações na vista Aplicações", zh: "在应用视图中显示更多应用")),
            lbl("Show administrative tools", t!("Показывать средства администрирования", "Show administrative tools", ja: "管理ツールを表示", pt: "Mostrar ferramentas administrativas", zh: "显示管理工具")),
            lbl("Desktop tile: wallpaper only", t!("Плитка рабочего стола: только обои", "Desktop tile: wallpaper only", ja: "デスクトップ タイル: 壁紙のみ", pt: "Mosaico Ambiente de Trabalho: só papel de parede", zh: "桌面磁贴：仅显示壁纸")),
            lbl("App launch flip animation", t!("Анимация переворота при запуске", "App launch flip animation", ja: "アプリ起動の反転アニメーション", pt: "Animação de rotação ao iniciar", zh: "应用启动翻转动画")),
            lbl("Tile press tilt", t!("Наклон плитки при нажатии", "Tile press tilt", ja: "タイル押下時の傾き", pt: "Inclinação ao premir mosaico", zh: "磁贴按压倾斜")),
            lbl("Staggered live tile flips", t!("Разнесённый переворот живых плиток", "Staggered live tile flips", ja: "ライブタイルの時間差反転", pt: "Rotação escalonada dos mosaicos", zh: "错峰翻转动态磁贴")),
            lbl("3D live tile flip", t!("3D-переворот живых плиток", "3D live tile flip", ja: "ライブタイルの3D反転", pt: "Rotação 3D dos mosaicos", zh: "动态磁贴 3D 翻转")),
        ];
        for &(r, hit) in items.iter() {
            if !in_view(&r) {
                continue;
            }
            match hit {
                Hit::TileToggle(i) => {
                    let on = tile_flag(m.tiles, i);
                    draw::text(dc, caps[i.min(7)], rc(mx, r.top, r.right - l(60), r.top + l(24)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    draw::text(dc, yes_no(on), rc(mx, r.top + l(24), r.right - l(60), r.bottom), WHITE, fonts.label, DT_LEFT);
                    let sr = tile_switch_rect(scale, right, r.top, 26);
                    paint_switch_anim(g, 10 + i as u32, sr, on, p.accent, scale);
                }
                Hit::TileNamesToggle => {
                    let on = crate::opt(crate::Opt::TileNames) != 0;
                    draw::text(dc, lbl("Show app names on tiles", t!("Показывать названия приложений на плитках", "Show app names on tiles", ja: "タイルにアプリ名を表示", pt: "Mostrar nomes das aplicações nos mosaicos", zh: "在磁贴上显示应用名称")), rc(mx, r.top, r.right - l(60), r.top + l(24)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    draw::text(dc, yes_no(on), rc(mx, r.top + l(24), r.right - l(60), r.bottom), WHITE, fonts.label, DT_LEFT);
                    let sr = tile_switch_rect(scale, right, r.top, 26);
                    paint_switch_anim(g, 18, sr, on, p.accent, scale);
                }
                Hit::TileRoundToggle => {
                    let on = style::start_tile_round();
                    draw::text(dc, lbl("Rounded tile corners", t!("Скруглённые углы плиток", "Rounded tile corners", ja: "タイルの角を丸くする", pt: "Cantos arredondados dos mosaicos", zh: "圆角磁贴")), rc(mx, r.top, r.right - l(60), r.top + l(24)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    draw::text(dc, yes_no(on), rc(mx, r.top + l(24), r.right - l(60), r.bottom), WHITE, fonts.label, DT_LEFT);
                    let sr = tile_switch_rect(scale, right, r.top, 26);
                    paint_switch_anim(g, 19, sr, on, p.accent, scale);
                }
                Hit::TileGlassToggle => {
                    let on = style::start_tile_glass();
                    draw::text(dc, lbl("Transparent Start tiles", t!("Прозрачные плитки «Пуск»", "Transparent Start tiles", ja: "透明なスタート タイル", pt: "Mosaicos transparentes", zh: "透明开始磁贴")), rc(mx, r.top, r.right - l(60), r.top + l(24)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    draw::text(dc, yes_no(on), rc(mx, r.top + l(24), r.right - l(60), r.bottom), WHITE, fonts.label, DT_LEFT);
                    let sr = tile_switch_rect(scale, right, r.top, 26);
                    paint_switch_anim(g, 20, sr, on, p.accent, scale);
                }
                Hit::TileIconColorToggle => {
                    let on = crate::opt(crate::Opt::StartTileIconColor) != 0;
                    draw::text(dc, lbl("Tile color from app icon", t!("Цвет плитки по значку", "Tile color from app icon", ja: "アイコンからタイル色を取得", pt: "Cor do bloco pelo ícone", zh: "从应用图标取色")), rc(mx, r.top, r.right - l(60), r.top + l(24)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    draw::text(dc, yes_no(on), rc(mx, r.top + l(24), r.right - l(60), r.bottom), WHITE, fonts.label, DT_LEFT);
                    let sr = tile_switch_rect(scale, right, r.top, 26);
                    paint_switch_anim(g, 21, sr, on, p.accent, scale);
                }
                Hit::ClearTiles => {
                    let a = if hot == hit { 95 } else { 52 };
                    gicons::fill_alpha(g, r, WHITE, a);
                    gicons::stroke_alpha(g, r, WHITE, 95, scale.max(1.0));
                    draw::text(dc, lbl("Clear", t!("Очистить", "Clear", ja: "クリア", pt: "Limpar", zh: "清除")), r, WHITE, fonts.body, DT_CENTER);
                }
                _ => {}
            }
        }
        let by = |y: i32| -> i32 { l(HEADER_L + y) - meta.scroll };
        draw::text(dc, lbl("Clear personal info from my tiles", t!("Очистить личные данные на плитках", "Clear personal info from my tiles", ja: "タイルの個人情報をクリア", pt: "Limpar informações pessoais dos mosaicos", zh: "清除磁贴中的个人信息")), rc(mx, by(744), right, by(768)), MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
        if m.tiles_cleared {
            draw::text(dc, lbl("Cleared", t!("Очищено", "Cleared", ja: "クリアしました", pt: "Limpo", zh: "已清除")), rc(mx + l(110), by(776), right, by(808)), SOFT_TEXT, fonts.small, DT_LEFT);
        }
        RestoreDC(dc, saved);
        if let Some(br) = find_item(items, Hit::Back) {
            ring_arrow(g, pen_ring, pen_line, br, scale);
        }
        draw::text(dc, lbl("Tiles", t!("Плитки", "Tiles", ja: "タイル", pt: "Mosaicos", zh: "磁贴")), rc(mx + l(48), 0, right, meta.header_h), WHITE, fonts.light, DT_LEFT);
    } else if m.view == View::Networks {
        let nets = NET_ROWS.with_borrow(|n| n.clone());
        let detail = NET_DETAIL.with_borrow(|d| d.clone());
        let by = |y: i32| -> i32 { l(HEADER_L + y) - meta.scroll };
        let inline_union: Option<RECT> = {
            let mut acc: Option<RECT> = None;
            for &(r, hit) in items.iter() {
                if matches!(hit, Hit::NetAuto | Hit::NetPass | Hit::NetConn | Hit::NetDisc | Hit::NetForget) {
                    acc = Some(match acc {
                        None => r,
                        Some(u) => rc(u.left.min(r.left), u.top.min(r.top), u.right.max(r.right), u.bottom.max(r.bottom)),
                    });
                }
            }
            acc.map(|u| rc(u.left, u.top - l(2), u.right, u.bottom + l(4)))
        };
        if let Some(u) = inline_union {
            if in_view(&u) {
                gicons::fill_alpha(g, u, WHITE, 18);
                gicons::fill_alpha(g, rc(u.left, u.top, u.left + l(3).max(1), u.bottom), p.accent, 230);
            }
        }
        for &(r, hit) in items.iter() {
            if !in_view(&r) {
                continue;
            }
            match hit {
                Hit::WifiToggle => {
                    gicons::fill_alpha(g, r, WHITE, if m.wifi_on { 38 } else { 22 });
                    let sub = if !m.wifi_on {
                        lbl("Turned off", t!("Выключен", "Turned off", ja: "オフ", pt: "Desligado", zh: "已关闭")).to_string()
                    } else if let Some(conn) = nets.iter().find(|n| n.connected) {
                        format!("{}: {}", lbl("Connected", t!("Подключено", "Connected", ja: "接続済み", pt: "Ligado", zh: "已连接")), conn.ssid)
                    } else {
                        lbl("Not connected", t!("Не подключено", "Not connected", ja: "未接続", pt: "Não ligado", zh: "未连接")).to_string()
                    };
                    draw::text(dc, lbl("Wi-Fi", t!("Wi-Fi", "Wi-Fi", ja: "Wi-Fi", pt: "Wi-Fi", zh: "Wi-Fi")), rc(r.left + l(16), r.top + l(7), r.right - l(66), r.top + l(33)), WHITE, fonts.mid, DT_LEFT);
                    draw::text(dc, &sub, rc(r.left + l(16), r.top + l(36), r.right - l(66), r.bottom - l(5)), MUTED_TEXT, fonts.small, DT_LEFT | DT_END_ELLIPSIS);
                    let sr = tile_switch_rect(scale, r.right - l(10), r.top, 23);
                    paint_switch_anim(g, 2u32, sr, m.wifi_on, p.accent, scale);
                }
                Hit::ViewConnSettings => {
                    if hot == hit {
                        gicons::fill_alpha(g, r, WHITE, 22);
                    }
                    draw::text(dc, lbl("Wi-Fi settings", t!("Параметры Wi-Fi", "Wi-Fi settings", ja: "Wi-Fi の設定", pt: "Definições de Wi-Fi", zh: "Wi-Fi 设置")), rc(r.left + l(16), r.top, r.right - l(24), r.bottom), WHITE, fonts.body, DT_LEFT);
                    draw::text(dc, "\u{203A}", rc(r.right - l(26), r.top, r.right - l(8), r.bottom), MUTED_TEXT, fonts.mid, DT_CENTER);
                }
                Hit::NetRow(i) => {
                    if let Some(n) = nets.get(i) {
                        let selected = detail.as_ref().is_some_and(|d| d.ssid == n.ssid);
                        if n.connected || selected || hot == hit {
                            gicons::fill_alpha(g, r, WHITE, if n.connected || selected { 42 } else { 22 });
                        }
                        if selected {
                            gicons::fill_alpha(g, rc(r.left, r.top + l(4), r.left + l(3), r.bottom - l(4)), p.accent, 255);
                        }
                        let lit = gicons::wifi_lit_bars(n.q);
                        let cy = (r.top + r.bottom) / 2;
                        let ib = rc(r.left + l(14), cy - l(12), r.left + l(38), cy + l(12));
                        gicons::draw(g, gicons::Kind::Wifi, ib, WHITE, lit, scale);
                        let tx = r.left + l(48);
                        let note = if selected { detail.as_ref().map(|d| d.note.clone()).filter(|s| !s.is_empty()) } else { None };
                        if let Some(note) = note {
                            draw::text(dc, &n.ssid, rc(tx, r.top + l(7), r.right - l(8), r.top + l(31)), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                            draw::text(dc, &note, rc(tx, r.top + l(30), r.right - l(8), r.bottom - l(4)), SOFT_TEXT, fonts.small, DT_LEFT | DT_END_ELLIPSIS);
                        } else if n.connected {
                            draw::text(dc, &n.ssid, rc(tx, r.top + l(7), r.right - l(8), r.top + l(31)), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                            draw::text(dc, lbl("Connected", t!("Подключено", "Connected", ja: "接続済み", pt: "Ligado", zh: "已连接")), rc(tx, r.top + l(30), r.right - l(8), r.bottom - l(4)), MUTED_TEXT, fonts.small, DT_LEFT | DT_END_ELLIPSIS);
                        } else if !n.secure {
                            draw::text(dc, &n.ssid, rc(tx, r.top + l(2), r.right - l(8), cy + l(1)), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                            draw::text(dc, lbl("Open network", t!("Открытая сеть", "Open network", ja: "オープン", pt: "Rede aberta", zh: "开放网络")), rc(tx, cy - l(1), r.right - l(8), r.bottom - l(3)), MUTED_TEXT, fonts.tiny, DT_LEFT | DT_END_ELLIPSIS);
                        } else {
                            draw::text(dc, &n.ssid, rc(tx, r.top, r.right - l(8), r.bottom), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                        }
                    }
                }
                Hit::NetAuto => {
                    let cy = (r.top + r.bottom) / 2;
                    let side = l(20);
                    let bx = rc(r.left + l(6), cy - side / 2, r.left + l(6) + side, cy + side / 2);
                    if let Some(d) = &detail {
                        if d.auto_connect {
                            gicons::fill_alpha(g, bx, p.accent, 255);
                            checkmark(g, pen_check, pen_ring, bx, scale * 0.55);
                        } else {
                            gicons::stroke_alpha(g, bx, WHITE, 180, scale.max(1.0));
                        }
                    }
                    draw::text(dc, lbl("Connect automatically", t!("Подключаться автоматически", "Connect automatically", ja: "自動的に接続", pt: "Ligar automaticamente", zh: "自动连接")), rc(bx.right + l(10), r.top, r.right - l(2), r.bottom), WHITE, fonts.body, DT_LEFT);
                }
                Hit::NetPass => {
                    let focused = NET_PASS_FOCUS.get();
                    let full_r = find_item(items, Hit::NetPassEye).map(|er| rc(r.left, r.top, er.right, r.bottom)).unwrap_or(r);
                    gicons::fill_alpha(g, full_r, WHITE, 30);
                    gicons::stroke_alpha(g, full_r, p.accent, if focused { 255 } else { 120 }, scale.max(1.0));
                    let shown = detail.as_ref().map(|d| if d.show_pass { d.pass.clone() } else { "\u{2022}".repeat(d.pass.chars().count()) }).unwrap_or_default();
                    if shown.is_empty() {
                        draw::text(dc, lbl("Password", t!("Пароль", "Password", ja: "パスワード", pt: "Palavra-passe", zh: "密码")), rc(r.left + l(12), r.top, r.right - l(6), r.bottom), MUTED_TEXT, fonts.body, DT_LEFT);
                    } else {
                        draw::text(dc, &shown, rc(r.left + l(12), r.top, r.right - l(6), r.bottom), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    }
                }
                Hit::NetPassEye => {
                    let revealed = detail.as_ref().is_some_and(|d| d.show_pass);
                    if hot == Hit::NetPassEye || revealed {
                        gicons::fill_alpha(g, rc(r.left + l(2), r.top + l(2), r.right - l(2), r.bottom - l(2)), if revealed { p.accent } else { WHITE }, if revealed { 90 } else { 36 });
                    }
                    // Segoe MDL2 RevealPasswordMedium (\u{E7B3}) / Hide (\u{ED1A})
                    let glyph = if revealed { "\u{ED1A}" } else { "\u{E7B3}" };
                    let color = if revealed || hot == Hit::NetPassEye { WHITE } else { MUTED_TEXT };
                    draw::text(dc, glyph, r, color, small_glyph_font(dc, scale), DT_CENTER);
                }
                Hit::NetConn | Hit::NetDisc | Hit::NetForget => {
                    let (cap, fill_a) = match hit {
                        Hit::NetConn => (lbl("Connect", t!("Подключиться", "Connect", ja: "接続", pt: "Ligar", zh: "连接")), 255),
                        Hit::NetDisc => (lbl("Disconnect", t!("Отключиться", "Disconnect", ja: "切断", pt: "Desligar", zh: "断开连接")), 48),
                        _ => (lbl("Forget network", t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络")), 24),
                    };
                    if hit == Hit::NetConn {
                        gicons::fill_alpha(g, r, p.accent, fill_a);
                        gicons::stroke_alpha(g, r, p.accent, 255, scale.max(1.0));
                    } else {
                        gicons::fill_alpha(g, r, WHITE, if hot == hit { fill_a + 18 } else { fill_a });
                        gicons::stroke_alpha(g, r, WHITE, 95, scale.max(1.0));
                    }
                    draw::text(dc, cap, r, WHITE, fonts.body, DT_CENTER);
                }
                _ => {}
            }
        }
        {
            let label_y = NET_ROWS.with_borrow(|rows| {
                let conn_flags: Vec<bool> = (0..nets.len()).map(|i| rows.get(i).map(|r| r.connected).unwrap_or(nets[i].connected)).collect();
                net_list_plan(&conn_flags, net_expand_args(rows, &detail, nets.len())).label_y
            });
            if let Some(ly) = label_y {
                if m.wifi_on {
                    let lr = rc(mx + l(6), by(ly), right, by(ly + 22));
                    if in_view(&lr) {
                        draw::text(dc, lbl("Other networks", t!("Другие сети", "Other networks", ja: "その他のネットワーク", pt: "Outras redes", zh: "其他网络")), lr, MUTED_TEXT, fonts.small, DT_LEFT);
                    }
                }
            }
            if nets.is_empty() || !m.wifi_on {
                let msg = if m.wifi_on {
                    lbl("No networks nearby", t!("Рядом нет сетей", "No networks nearby", ja: "近くにネットワークがありません", pt: "Sem redes próximas", zh: "附近没有网络"))
                } else {
                    lbl("Turn Wi-Fi on to see networks", t!("Включите Wi-Fi, чтобы увидеть сети", "Turn Wi-Fi on to see networks", ja: "Wi-Fi をオンにしてネットワークを表示", pt: "Ative o Wi-Fi para ver as redes", zh: "打开 Wi-Fi 以查看网络"))
                };
                let mr = rc(mx + l(4), by(88), right, by(126));
                if in_view(&mr) {
                    draw::text(dc, msg, mr, MUTED_TEXT, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                }
            }
        }
        RestoreDC(dc, saved);
        if let Some(br) = find_item(items, Hit::Back) {
            ring_arrow(g, pen_ring, pen_line, br, scale);
        }
        draw::text(dc, lbl("Networks", t!("Сети", "Networks", ja: "ネットワーク", pt: "Redes", zh: "网络")), rc(mx + l(48), 0, right, meta.header_h), WHITE, fonts.light, DT_LEFT);
    } else if m.view == View::QuickActions {
        let slots = quick_slots();
        let plan = quick_editor_plan(&slots);
        let by = |y: i32| -> i32 { l(HEADER_L + y) - meta.scroll };
        let cap_a = by(plan.sec_a_cap_top);
        if cap_a + l(24) > meta.body_top && cap_a < meta.body_bottom {
        draw::text(dc, lbl("Arrows reorder, or tap Remove", t!("Стрелки — порядок, или Убрать", "Arrows reorder, or tap Remove", ja: "矢印で並び替え", pt: "Setas reordenam, ou Remover", zh: "用箭头调整顺序或移除")), rc(mx, by(4), right, by(30)), MUTED_TEXT, fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        let cap_b = by(plan.sec_b_cap_top);
        if cap_b + l(24) > meta.body_top && cap_b < meta.body_bottom {
            let cap_b_text = if plan.full_hint {
                lbl("Grid is full (9 max) — remove a button above to swap", t!("Сетка заполнена (макс. 9) — уберите кнопку выше", "Grid is full (9 max) — remove a button above to swap", ja: "グリッド満杯 (最大9) — 上の項目を削除", pt: "Grelha cheia (máx. 9) — remova acima", zh: "网格已满 (最多 9 个) — 请先移除上方按钮"))
            } else {
                lbl("Add a button (same actions as topbar Quick)", t!("Добавить кнопку (как в быстрых настройках панели)", "Add a button (same actions as topbar Quick)", ja: "ボタンを追加 (上部バーのクイックと同じ)", pt: "Adicionar botão (igual ao Quick da barra)", zh: "添加按钮 (与顶栏快捷操作相同)"))
            };
            draw::text(dc, cap_b_text, rc(mx, cap_b, right, cap_b + l(24)), MUTED_TEXT, fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        for (i, &qt) in plan.remove_tops.iter().enumerate() {
            if i >= slots.len() { break; }
            let y = by(qt);
            let row_r = rc(mx, y, right, y + l(50));
            if !in_view(&row_r) { continue; }
            draw::text(dc, quick_full_label(slots[i]), rc(mx + l(2), y, right - l(132), y + l(50)), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
        }
        for &(r, hit) in items.iter() {
            // GDI+ buttons ignore the GDI clip region, so never draw one that is partially scrolled under the header.
            if r.top < meta.body_top || r.bottom > meta.body_bottom {
                continue;
            }
            match hit {
                Hit::QuickMoveUp(i) | Hit::QuickMoveDown(i) => {
                    let up = matches!(hit, Hit::QuickMoveUp(_));
                    let enabled = if up { i > 0 } else { i + 1 < slots.len() };
                    gicons::fill_alpha(g, r, WHITE, if hot == hit { 52 } else { 20 });
                    gicons::stroke_alpha(g, r, WHITE, 75, scale.max(1.0));
                    draw::text(dc, if up { "\u{2191}" } else { "\u{2193}" }, r, if enabled { WHITE } else { MUTED_TEXT }, fonts.body, DT_CENTER);
                }
                Hit::QuickSlotRemove(_) => {
                    gicons::fill_alpha(g, r, WHITE, if hot == hit { 68 } else { 32 });
                    gicons::stroke_alpha(g, r, WHITE, 95, scale.max(1.0));
                    draw::text(dc, lbl("Remove", t!("Убрать", "Remove", ja: "削除", pt: "Remover", zh: "移除")), r, WHITE, fonts.tiny, DT_CENTER);
                }
                Hit::QuickPoolAdd(pi) => {
                    let Some(&q) = QUICK_POOL.get(pi) else { continue };
                    if hot == hit {
                        gicons::fill_alpha(g, r, WHITE, 22);
                    } else {
                        gicons::fill_alpha(g, r, WHITE, 10);
                    }
                    let isz = l(24);
                    let ix0 = r.left + l(8);
                    let iy0 = r.top + (r.bottom - r.top - isz) / 2;
                    let icon_ink = WHITE;
                    gicons::draw(g, quick_kind(q), rc(ix0, iy0, ix0 + isz, iy0 + isz), icon_ink, 0, scale);
                    draw::text(dc, quick_full_label(q), rc(r.left + l(40), r.top, r.right - l(76), r.bottom), WHITE, fonts.body, DT_LEFT | DT_END_ELLIPSIS);
                    let add_r = rc(r.right - l(66), r.top + l(10), r.right - l(4), r.bottom - l(10));
                    gicons::fill_alpha(g, add_r, style::pal().accent, 200);
                    draw::text(dc, lbl("Add", t!("Добавить", "Add", ja: "追加", pt: "Adicionar", zh: "添加")), add_r, WHITE, fonts.tiny, DT_CENTER);
                }
                Hit::QuickReset => {
                    gicons::fill_alpha(g, r, WHITE, if hot == hit { 52 } else { 30 });
                    gicons::stroke_alpha(g, r, WHITE, 110, scale.max(1.0));
                    draw::text(dc, lbl("Reset to default 6", t!("Сбросить по умолчанию", "Reset to default 6", ja: "既定の 6 個に戻す", pt: "Repor predefinição 6", zh: "恢复默认 6 个")), r, WHITE, fonts.body, DT_CENTER | DT_END_ELLIPSIS);
                }
                _ => {}
            }
        }
        RestoreDC(dc, saved);
        if let Some(br) = find_item(items, Hit::Back) {
            ring_arrow(g, pen_ring, pen_line, br, scale);
        }
        draw::text(dc, lbl("Quick actions", t!("Быстрые действия", "Quick actions", ja: "クイック操作", pt: "Ações rápidas", zh: "快速操作")), rc(mx + l(48), 0, right, meta.header_h), WHITE, fonts.light, DT_LEFT | DT_END_ELLIPSIS);
    } else {
        let mut strip = 0isize;
        for &(r, hit) in items.iter() {
            if !in_view(&r) {
                continue;
            }
            match hit {
                Hit::Slot(i) => {
                    if strip == 0 {
                        strip = thumb_strip(dc, l(52), pg, &page_tiles, p.background, p.accent);
                    }
                    if strip != 0 {
                        let src = CreateCompatibleDC(dc);
                        let old = SelectObject(src, strip as _);
                        SetStretchBltMode(dc, HALFTONE);
                        StretchBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, src, i as i32 * l(52), 0, l(52), l(52), SRCCOPY);
                        SelectObject(src, old);
                        DeleteDC(src);
                    } else {
                        draw::fill(dc, r, style::mix(body_tint, p.accent, 0.2));
                    }
                    if matches!(page_tiles.get(i), Some(SlotTile::BlurOnly)) {
                        draw::text(dc, lbl("Blur only", t!("Только размытие", "Blur only", ja: "ぼかしのみ", pt: "Só desfoque", zh: "仅模糊")), rc(r.left + l(2), r.top, r.right - l(2), r.bottom), 0x0018_2028, fonts.small, DT_CENTER);
                    }
                    let selected = page_tiles.get(i).is_some_and(|t| slot_selected(*t, p));
                    if selected {
                        GdipDrawRectangleI(g, pen_sel_halo, r.left - 2, r.top - 2, (r.right - r.left) + 4, (r.bottom - r.top) + 4);
                        GdipDrawRectangleI(g, pen_sel, r.left, r.top, r.right - r.left, r.bottom - r.top);
                    } else if hot == hit {
                        GdipDrawRectangleI(g, pen_ring, r.left, r.top, r.right - r.left, r.bottom - r.top);
                    }
                }
                Hit::BlurOnlyBtn => {
                    let active = p.blur_only;
                    let fillc = if active { style::mix(p.accent, WHITE, 0.15) } else if hot == hit { style::mix(p.accent, 0, 0.32) } else { style::mix(p.accent, 0, 0.52) };
                    draw::round(dc, r, fillc, l(4));
                    let label = lbl("Blur only", t!("Только размытие", "Blur only", ja: "ぼかしのみ", pt: "Só desfoque", zh: "仅模糊"));
                    draw::text(dc, label, rc(r.left + l(4), r.top, r.right - l(4), r.bottom), WHITE, fonts.small, DT_CENTER | DT_END_ELLIPSIS);
                }
                Hit::BlurOnlySwitch => {
                    let track = rc(right - l(44), r.top + l(5), right, r.top + l(27));
                    paint_switch_anim(g, 4u32, track, p.blur_only, p.accent, scale);
                    draw::text(dc, lbl("Blur-only background (system blur)", t!("Только размытие (системное)", "Blur-only background (system blur)", ja: "ぼかしのみ（システムぼかし）", pt: "Fundo só desfoque (sistema)", zh: "仅模糊背景（跟随系统模糊）")), rc(r.left + l(2), r.top, track.left - l(8), r.bottom), WHITE, fonts.label, DT_LEFT | DT_END_ELLIPSIS);
                }
                Hit::CustomImage | Hit::ImportDll => {
                    let fillc = if hot == hit { style::mix(p.accent, 0, 0.32) } else { style::mix(p.accent, 0, 0.52) };
                    draw::round(dc, r, fillc, l(4));
                    let label = if hit == Hit::CustomImage {
                        lbl("Custom image…", t!("Свое изображение", "Custom image…", ja: "カスタム画像", pt: "Imagem personalizada", zh: "自定义图像…"))
                    } else if pg.tab == 1 {
                        lbl("Import 8.1 DLL…", t!("Импорт DLL 8.1…", "Import 8.1 DLL…", ja: "8.1 DLL をインポート", pt: "Importar DLL 8.1…", zh: "导入 8.1 DLL…"))
                    } else if pg.tab == 2 {
                        lbl("Import Win 8 DLL…", t!("Импорт DLL Win 8…", "Import Win 8 DLL…", ja: "Win 8 DLL をインポート", pt: "Importar DLL Win 8…", zh: "导入 Win 8 DLL…"))
                    } else {
                        lbl("Import DLL…", t!("Импорт DLL…", "Import DLL…", ja: "DLL をインポート", pt: "Importar DLL…", zh: "导入 DLL…"))
                    };
                    draw::text(dc, label, rc(r.left + l(4), r.top, r.right - l(4), r.bottom), WHITE, fonts.small, DT_CENTER | DT_END_ELLIPSIS);
                }
                Hit::PatPrev | Hit::PatNext => {
                    let fillc = if hot == hit { style::mix(p.accent, 0, 0.28) } else { style::mix(p.accent, 0, 0.55) };
                    draw::round(dc, r, fillc, l(3));
                    let glyph = if hit == Hit::PatPrev { "\u{E76B}" } else { "\u{E76C}" }; // ChevronLeft / ChevronRight
                    draw::text(dc, glyph, r, WHITE, fonts.small, DT_CENTER);
                }
                Hit::GlobalAccent => {
                    let track = rc(right - l(44), r.top + l(5), right, r.top + l(27));
                    paint_switch_anim(g, 3u32, track, m.global_accent, p.accent, scale);
                    draw::text(dc, lbl("Global accent", t!("Глобальный акцент", "Global accent", ja: "グローバルアクセント", pt: "Acento global", zh: "全局强调色")), rc(r.left + l(2), r.top, track.left - l(8), r.bottom), WHITE, fonts.label, DT_LEFT | DT_END_ELLIPSIS);
                }
                Hit::BgCustom | Hit::AccCustom => {
                    let active = (hit == Hit::AccCustom) == m.custom_accent;
                    let fillc = if active { style::mix(p.accent, WHITE, 0.15) } else if hot == hit { style::mix(p.accent, 0, 0.25) } else { style::mix(p.accent, 0, 0.55) };
                    draw::round(dc, r, fillc, l(3));
                    draw::text(dc, "Custom", r, WHITE, fonts.small, DT_CENTER);
                }
                Hit::BgCell(i) => {
                    draw::fill(dc, r, sw::bg_shade_colorref(m.bg_hue, i));
                    if !p.desktop && sw::bg_shade_colorref(m.bg_hue, i) == p.background {
                        checkmark(g, pen_check, pen_halo, r, scale);
                    }
                }
                Hit::AccCell(i) => {
                    draw::fill(dc, r, sw::acc_shade_colorref(m.acc_hue, i));
                    if sw::acc_shade_colorref(m.acc_hue, i) == p.accent {
                        checkmark(g, pen_check, pen_halo, r, scale);
                    }
                }
                Hit::BgHue(hu) => {
                    draw::fill(dc, r, sw::colorref_of_hex(sw::HUES[hu]));
                    if hu == m.bg_hue {
                        GdipDrawRectangleI(g, pen_ring, r.left, r.top, r.right - r.left, r.bottom - r.top);
                    }
                }
                Hit::AccHue(hu) => {
                    draw::fill(dc, r, sw::colorref_of_hex(sw::HUES[hu]));
                    if hu == m.acc_hue {
                        GdipDrawRectangleI(g, pen_ring, r.left, r.top, r.right - r.left, r.bottom - r.top);
                    }
                }
                Hit::Track(ch) => {
                    let tr = track_visual(r, ch);
                    let base = m.target_color();
                    let seg_w = (tr.right - tr.left).max(1) as f32 / 32.0;
                    for s in 0..32 {
                        let x0 = tr.left + (s as f32 * seg_w).round() as i32;
                        let x1 = tr.left + ((s as f32 + 1.0) * seg_w).round() as i32;
                        draw::fill(dc, rc(x0, tr.top, x1.max(x0 + 1), tr.bottom), color_with_channel(base, ch, (s * 255 / 31) as u8));
                    }
                    GdipDrawRectangleI(g, pen_ring, tr.left, tr.top, tr.right - tr.left, tr.bottom - tr.top);
                    let val = match ch {
                        0 => base & 255,
                        1 => (base >> 8) & 255,
                        _ => (base >> 16) & 255,
                    } as i32;
                    let tw = l(4).max(3);
                    let tx = tr.left + (val * (tr.right - tr.left - tw) / 255);
                    draw::round(dc, rc(tx - 1, tr.top - l(2), tx + tw + 1, tr.bottom + l(2)), WHITE, l(2));
                }
                _ => {}
            }
        }
        // Section labels, pager text, DLL source note (all inside the body clip so they never draw over fixed tabs).
        let by = |y: i32| -> i32 { l(HEADER_L + y) - meta.scroll };
        if pg.pages > 1 {
            let ptxt = format!("{} / {}", pg.page + 1, pg.pages);
            draw::text(dc, &ptxt, rc(mx + l(48), by(278), right - l(48), by(306)), SOFT_TEXT, fonts.label, DT_CENTER);
        }
        if pg.count == 0 {
            draw::text(
                dc,
                lbl("No styles in this group yet — import its imageres.dll below.", t!("В этой группе пока нет стилей — импортируйте DLL ниже.", "No styles in this group yet — import its DLL below.", ja: "このグループにスタイルがありません。下から DLL を読み込んでください。", pt: "Ainda não há estilos neste grupo — importe a DLL abaixo.", zh: "此分组还没有样式，请在下方导入其 DLL。")),
                rc(mx, by(96), right, by(170)),
                MUTED_TEXT,
                fonts.label,
                DT_CENTER | DT_WORDBREAK,
            );
        }
        draw::text(dc, lbl("Background color", t!("Цвет фона", "Background color", ja: "背景色", pt: "Cor do fundo", zh: "背景颜色")), rc(mx, by(386), right - l(64), by(408)), SOFT_TEXT, fonts.label, DT_LEFT);
        draw::text(dc, lbl("Accent color", t!("Цвет акцента", "Accent color", ja: "アクセント色", pt: "Cor de realce", zh: "强调色")), rc(mx, by(546), right - l(64), by(568)), SOFT_TEXT, fonts.label, DT_LEFT);
        if start81::dll_import_error() {
            draw::text(dc, lbl("No Start patterns found in that DLL", t!("В этой DLL не найдены узоры.", "No Start patterns found in that DLL.", ja: "この DLL にパターンが見つかりません。", pt: "Nenhum padrão encontrado nessa DLL.", zh: "该 DLL 中未找到“开始”图案。")), rc(mx, by(346), right, by(373)), 0x007A_9CFF, fonts.tiny, DT_LEFT | DT_END_ELLIPSIS);
        } else {
            draw::text(
                dc,
                lbl("8.1 / Win 8 imageres.dll (local data only) or", t!("imageres.dll из 8.1/8 или в", "8.1 / Win 8 imageres.dll (local data only) or", ja: "8.1 / Win 8 imageres.dll または", pt: "imageres.dll 8.1/8 ou", zh: "8.1/8 imageres.dll（仅本地数据）或放至")),
                rc(mx, by(346), right, by(360)),
                MUTED_TEXT,
                fonts.tiny,
                DT_LEFT | DT_END_ELLIPSIS,
            );
            draw::text(
                dc,
                r"%ProgramData%\WinRust\imageres.dll",
                rc(mx, by(359), right, by(373)),
                MUTED_TEXT,
                fonts.tiny,
                DT_LEFT | DT_END_ELLIPSIS,
            );
        }
        draw::text(
            dc,
            if m.custom_accent { "Custom accent color (live preview)" } else { "Custom background color" },
            rc(mx, by(714), right, by(738)),
            SOFT_TEXT,
            fonts.label,
            DT_LEFT,
        );
        let cprev = rc(mx, by(742), mx + l(58), by(772));
        draw::fill(dc, cprev, m.target_color());
        GdipDrawRectangleI(g, pen_ring, cprev.left, cprev.top, cprev.right - cprev.left, cprev.bottom - cprev.top);
        let tc = m.target_color();
        let hexs = format!("#{0:02X}{1:02X}{2:02X}", tc & 255, (tc >> 8) & 255, (tc >> 16) & 255);
        draw::text(dc, &hexs, rc(cprev.right + l(12), by(742), right, by(772)), WHITE, fonts.body, DT_LEFT);
        for ch in 0..3u8 {
            let tag = ["R", "G", "B"][ch as usize];
            let tr = find_item(items, Hit::Track(ch)).map(|r| track_visual(r, ch));
            if let Some(tr) = tr {
                let lr = rc(tr.left + l(4), tr.top - l(1), tr.left + l(22), tr.bottom + l(1));
                draw::text(dc, tag, rc(lr.left + 1, lr.top + 1, lr.right + 1, lr.bottom + 1), 0x0010_1010, fonts.tiny, DT_LEFT);
                draw::text(dc, tag, lr, WHITE, fonts.tiny, DT_LEFT);
            }
        }
        RestoreDC(dc, saved);

        // Fixed header + fixed style tab strip over the clipped body.
        if let Some(br) = find_item(items, Hit::Back) {
            ring_arrow(g, pen_ring, pen_line, br, scale);
        }
        draw::text(dc, lbl("Personalize", t!("Персонализация", "Personalize", ja: "パーソナライズ", pt: "Personalizar", zh: "个性化")), rc(mx + l(48), 0, right, meta.header_h), WHITE, fonts.light, DT_LEFT);
        for t in 0..3u8 {
            let Some(tr) = find_item(items, Hit::PatTab(t)) else { continue };
            let on = pg.tab == t;
            let fillc = if on { style::mix(p.accent, 0, 0.22) } else if hot == Hit::PatTab(t) { style::mix(p.accent, 0, 0.42) } else { style::mix(p.accent, 0, 0.62) };
            draw::round(dc, tr, fillc, l(4));
            let title = match t {
                0 => lbl("Default", t!("Основные", "Default", ja: "既定", pt: "Padrão", zh: "默认")),
                1 => "8.1",
                _ => "8",
            };
            draw::text(dc, title, tr, WHITE, fonts.label, DT_CENTER | DT_END_ELLIPSIS);
            if on {
                gicons::fill_alpha(g, rc(tr.left + l(14), tr.bottom - l(4), tr.right - l(14), tr.bottom - l(2)), p.accent, 255);
            }
        }
    }

    // fonts stay in FONT_CACHE for the next paint frame (freed on scale change or thread exit)
    for pen in [pen_ring, pen_line, pen_check, pen_halo, pen_sel, pen_sel_halo] {
        if !pen.is_null() {
            GdipDeletePen(pen);
        }
    }
    GdipDeleteGraphics(g);
    meta
}

// ---------- Runtime pane window (never called from unit tests) ----------

struct Down {
    x: i32,
    y: i32,
    last_y: i32,
    touch: bool,
    dragging: bool,
    hit: Hit,
    vy: f32, // offset velocity in px/ms (positive = content scroll offset increasing)
    t_last: Instant,
}

struct State {
    wnd: isize,
    reg: bool,
    open: bool,
    t0: Option<Instant>,
    opening: bool,
    own: bool,
    rest: RECT,
    fade: u8,
    hot: Hit,
    items: Vec<(RECT, Hit)>,
    scroll: i32,
    model: Model,
    down: Option<Down>,
    slider: Option<u8>,
    modal: bool,
    scroll_target: i32,
    scroll_from: i32,
    scroll_t0: Option<Instant>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State {
        wnd: 0, reg: false, open: false, t0: None, opening: false, own: false,
        rest: rc(0, 0, 0, 0), fade: 0, hot: Hit::None, items: Vec::new(),
        scroll: 0, model: Model::from_person(Start81Personalization::DEFAULT, View::Settings),
        down: None, slider: None, modal: false, scroll_target: 0, scroll_from: 0, scroll_t0: None,
    });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with_borrow_mut(f)
}

/// WinRust Settings executable path (`%ProgramFiles%\rust-settings\rust-settings.exe`, the installer location).
pub(crate) fn winrust_settings_path() -> String {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    format!(r"{pf}\rust-settings\rust-settings.exe")
}

/// Page argument understood by WinRust Settings (`page_for` matches `personal` in `PAGE_KEYS`).
pub(crate) fn winrust_settings_args() -> [&'static str; 1] {
    ["personalization"]
}

fn touch_input() -> bool {
    unsafe { GetMessageExtraInfo() as u32 & 0xFFFF_FF00 == 0xFF51_5700 }
}

thread_local! {
}

fn now_scale() -> f32 {
    (draw::sc(100) as f32 / 100.0).max(1.0)
}

unsafe fn ensure_registered() -> bool {
    with(|s| {
        if !s.reg {
            let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
            draw::register(hi, CLS, Some(proc_));
            s.reg = true;
        }
        true
    })
}

pub unsafe fn register(hi: HINSTANCE) {
    draw::register(hi, CLS, Some(proc_));
    with(|s| s.reg = true);
}

pub fn is_open() -> bool {
    let (open, wnd) = with(|s| (s.open, s.wnd as HWND));
    open && !wnd.is_null() && unsafe { IsWindow(wnd) } != 0
}

/// Visible open pane window handle for `wheelrouter` (0 when closed/closing/destroyed).
pub(crate) fn router_wnd() -> isize {
    if !is_open() { return 0; }
    let w = with(|s| s.wnd as HWND);
    if !w.is_null() && unsafe { IsWindow(w) } != 0 && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(w) } != 0 { w as isize } else { 0 }
}

/// Re-asserts an already-open Settings pane above other topmost windows (e.g. when Start re-activates after a dialog)
/// without activating, moving or resizing it. Cheap no-op when the pane window is not alive/open.
pub(crate) unsafe fn lift_above_start() {
    let wnd = with(|s| if s.open { s.wnd as HWND } else { null_mut() });
    if !wnd.is_null() && IsWindow(wnd) != 0 {
        SetWindowPos(wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Clears stale window bookkeeping when the pane's window handle is no longer a live window. Pure bookkeeping except
/// `IsWindow` reads; never touches visibility or focus.
fn sanitize_pane_state() {
    let wnd = with(|s| s.wnd as HWND);
    if !wnd.is_null() && unsafe { IsWindow(wnd) } == 0 {
        with(|s| {
            if s.wnd as HWND == wnd {
                s.wnd = 0;
                s.open = false;
                s.t0 = None;
                s.opening = false;
                (s.down, s.slider, s.hot) = (None, None, Hit::None);
                s.scroll_t0 = None;
                s.modal = false;
            }
        });
    }
}

pub fn modal() -> bool {
    with(|s| s.modal)
}

/// True for our pane window and any window owned by it (file pickers) so outside-click dismissal ignores them.
pub unsafe fn owns(w: HWND) -> bool {
    if w.is_null() {
        return false;
    }
    let root = GetAncestor(w, GA_ROOT);
    let own = with(|s| s.wnd as HWND);
    (!own.is_null() && IsWindow(own) != 0 && (w == own || root == own || GetWindow(root, GW_OWNER) == own)) || qcards::owns(w)
}

unsafe fn net_pass_focus_set(h: HWND, on: bool) {
    if h.is_null() || IsWindow(h) == 0 {
        return;
    }
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
    if on {
        let prev = GetForegroundWindow();
        if prev != h { NET_PREV_FG.with(|c| c.set(prev as isize)); }
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE as isize));
        SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        SetForegroundWindow(h);
        let _ = SetFocus(h);
        // Only invoke the touch keyboard on actual touch taps (or if the user explicitly enabled all-fields mode);
        // never pop up the touch keyboard when clicking with a mouse on a PC with a hardware keyboard.
        if touch_input() || winrust_common::touch::all_fields() {
            winrust_common::touch::field_focus();
        }
    } else {
        let was_focus = GetFocus() == h;
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE as isize);
        SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        if was_focus {
            // give keyboard focus back to the window the user was typing in before the Wi-Fi password box, not null
            let prev = NET_PREV_FG.with(|c| { let v = c.get(); c.set(0); v }) as HWND;
            if !prev.is_null() && prev != h && IsWindow(prev) != 0 {
                SetForegroundWindow(prev);
                let _ = SetFocus(prev);
            } else {
                let _ = SetFocus(null_mut());
            }
        }
    }
}

fn net_scroll_reset(h: HWND) {
    with(|s| {
        s.scroll = 0;
        s.scroll_target = 0;
        s.scroll_from = 0;
        s.scroll_t0 = None;
    });
    unsafe {
        KillTimer(h, T_SCROLL);
    }
}

fn net_leave_detail(h: HWND) {
    NET_DETAIL.with_borrow_mut(|d| *d = None);
    NET_PASS_FOCUS.set(false);
    unsafe { net_pass_focus_set(h, false); }
}

unsafe fn net_detail_connect(h: HWND) {
    let data = NET_DETAIL.with_borrow(|d| d.as_ref().map(|d| (d.ssid.clone(), d.pass.clone(), d.auto_connect, d.secure, d.has_profile)));
    let Some((ssid, pass, auto, secure, has_profile)) = data else { return };
    if secure && !has_profile && pass.trim().is_empty() {
        NET_PASS_FOCUS.set(true);
        net_pass_focus_set(h, true);
        NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() {
            d.note = t!("Введите пароль", "Enter the network security key", ja: "セキュリティ キーを入力", pt: "Introduza a chave", zh: "请输入密码").to_string();
        });
        InvalidateRect(h, null(), 0);
        return;
    }
    NET_PASS_FOCUS.set(false);
    net_pass_focus_set(h, false);
    NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() {
        d.note = t!("Подключение…", "Connecting…", ja: "接続中…", pt: "A ligar…", zh: "正在连接…").to_string();
    });
    crate::fly::charm_net_connect(&ssid, &pass, auto, h);
    InvalidateRect(h, null(), 0);
}

fn refresh_model_from_person(view: View) {
    start81::reload_person_from_store();
    let p = start81::person_snapshot();
    let ctx = current_context();
    let tf = tiles_flags();
    with(|s| {
        let custom_accent = s.model.custom_accent;
        s.model = Model::from_person(p, view);
        s.model.custom_accent = custom_accent;
        s.model.ctx = ctx;
        s.model.tiles = tf;
        s.model.wifi_on = crate::fly::charm_wifi_on();
        s.model.global_accent = winaccent::global_accent_enabled();
        s.scroll = 0;
        s.scroll_target = 0;
        s.scroll_from = 0;
        s.scroll_t0 = None;
    });
}

/// Pure sync of NET_ROWS and connected quick-grid SSID from a network tuple list (in-memory only).
fn set_net_rows(list: Vec<crate::fly::CharmNet>) {
    let rows: Vec<NetRow> = list.into_iter().map(|(ssid, q, connected, secure)| NetRow { ssid, q, connected, secure }).collect();
    let connected_ssid = rows.iter().find(|r| r.connected).map(|r| r.ssid.clone()).unwrap_or_default();
    let conn_q = rows.iter().find(|r| r.connected).map(|r| r.q).unwrap_or(-1);
    QUICK_STATUS.with_borrow_mut(|q| { q.0 = connected_ssid; q.1 = conn_q; });
    NET_ROWS.with_borrow_mut(|n| *n = rows);
}

pub unsafe fn open_root() {
    qcards::close();
    load_tiles_flags_from_disk();
    load_quick_slots_from_disk();
    refresh_model_from_person(View::Settings);
    crate::quick::refresh();
    crate::status::read_volume();
    let vp = crate::status::cached_volume();
    QUICK_STATUS.with_borrow_mut(|q| q.2 = vp);
    NET_DETAIL.with_borrow_mut(|d| *d = None);
    NET_PASS_FOCUS.set(false);
    let snap = crate::fly::charm_nets_snapshot();
    if !snap.is_empty() && crate::fly::charm_wifi_on() {
        set_net_rows(snap);
    } else if !crate::fly::charm_wifi_on() {
        set_net_rows(Vec::new());
    }
    if open_impl(View::Settings, true) {
        let wnd = with(|s| s.wnd as HWND);
        crate::fly::charm_nets_refresh(wnd);
        SetTimer(wnd, T_QUICK, 2000, None);
    }
}

pub unsafe fn open_personalize() -> bool {
    qcards::close();
    refresh_model_from_person(View::Personalize);
    open_impl(View::Personalize, true)
}

unsafe fn open_impl(view: View, reset_scroll: bool) -> bool {
    ensure_registered();
    let (mon, _) = draw::monitor();
    let (w, h) = (draw::sc(PANE_W_L), (mon.bottom - mon.top).max(1));
    let rest = rc(mon.right - w, mon.top, mon.right, mon.bottom);
    sanitize_pane_state();
    let existing = with(|s| (s.wnd as HWND, s.open));
    if existing.1 && !existing.0.is_null() && unsafe { IsWindow(existing.0) } != 0 {
        // Already open: switch view in place with no re-slide and no focus change.
        with(|s| {
            s.model.view = view;
            s.model.p = start81::person_snapshot();
            s.model.global_accent = winaccent::global_accent_enabled();
            s.model.pat_tab = initial_pat_tab(&s.model.p);
            if reset_scroll {
                s.scroll = 0;
                s.scroll_target = 0;
                s.scroll_from = 0;
                s.scroll_t0 = None;
            }
            s.hot = Hit::None;
        });
        KillTimer(existing.0, T_SCROLL);
        ShowWindow(existing.0, SW_SHOWNOACTIVATE);
        SetWindowPos(existing.0, HWND_TOPMOST, rest.left, rest.top, w, h, SWP_NOACTIVATE);
        draw::keep_above_start(existing.0);
        InvalidateRect(existing.0, null(), 0);
        crate::wheelrouter::refresh();
        return true;
    }
    let wnd = if existing.0.is_null() || unsafe { IsWindow(existing.0) } == 0 { draw::new_window(CLS, false) } else { existing.0 };
    if wnd.is_null() {
        return false;
    }
    SetWindowPos(wnd, HWND_TOPMOST, rest.left + w, rest.top, w, h, SWP_NOACTIVATE);
    draw::keep_above_start(wnd);
    let own = draw::glass_on(wnd, rest);
    if GetCapture() == wnd {
        ReleaseCapture();
    }
    with(|s| {
        s.wnd = wnd as isize;
        (s.open, s.t0, s.opening, s.own, s.rest, s.fade) = (true, Some(Instant::now()), true, own, rest, 0);
        (s.hot, s.down, s.slider) = (Hit::None, None, None);
        s.model.global_accent = winaccent::global_accent_enabled();
        s.model.pat_tab = initial_pat_tab(&s.model.p);
        s.scroll_target = 0;
        s.scroll_from = 0;
        s.scroll_t0 = None;
        if reset_scroll {
            s.scroll = 0;
        }
    });
    if style::reduce_motion() {
        with(|s| { s.t0 = None; s.fade = 255; s.opening = false; });
        draw::set_fade(wnd, 255);
        ShowWindow(wnd, SW_SHOWNOACTIVATE);
        SetWindowPos(wnd, null_mut(), rest.left, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        InvalidateRect(wnd, null(), 0);
    } else {
        draw::set_fade(wnd, 0);
        ShowWindow(wnd, SW_SHOWNOACTIVATE);
        SetTimer(wnd, T_ANIM, 15, None);
    }
    crate::wheelrouter::refresh();
    true
}

pub unsafe fn close() {
    NETS_LAST_GEN.with(|g| g.set(0));
    let (open, wnd) = with(|s| (s.open, s.wnd));
    if !open {
        with(|s| s.modal = false);
        return;
    }
    if wnd == 0 || unsafe { IsWindow(wnd as HWND) } == 0 {
        qcards::close();
        with(|s| {
            s.open = false;
            s.wnd = 0;
            s.t0 = None;
            s.opening = false;
            s.modal = false;
            (s.down, s.slider, s.hot) = (None, None, Hit::None);
            s.scroll_t0 = None;
        });
        return;
    }
    commit_slider_if_any(wnd as HWND);
    qcards::close();
    KillTimer(wnd as HWND, T_NOTE);
    KillTimer(wnd as HWND, T_QUICK);
    KillTimer(wnd as HWND, T_SCROLL);
    KillTimer(wnd as HWND, T_WHEEL);
    KillTimer(wnd as HWND, T_WIFI_SETTLE);
    WHEEL_CHASE.with_borrow_mut(|c| *c = None);
    if GetCapture() == wnd as HWND {
        ReleaseCapture();
    }
    // Detach owner immediately so a subsequent owner DestroyWindow during our close slide never destroys us mid-close.
    SetWindowLongPtrW(wnd as HWND, GWLP_HWNDPARENT, 0);
    with(|s| {
        s.open = false;
        s.t0 = Some(Instant::now());
        s.opening = false;
        s.modal = false;
        (s.down, s.slider, s.hot) = (None, None, Hit::None);
        s.scroll_t0 = None;
    });
    SetTimer(wnd as HWND, T_ANIM, 15, None);
    crate::wheelrouter::refresh();
}

unsafe fn step() {
    let (wnd, rest, t0, opening) = with(|s| (s.wnd as HWND, s.rest, s.t0, s.opening));
    if wnd.is_null() || unsafe { IsWindow(wnd) } == 0 {
        if !wnd.is_null() {
            KillTimer(wnd, T_ANIM);
        }
        with(|s| {
            if s.wnd as HWND == wnd {
                s.open = false;
                s.wnd = 0;
                s.t0 = None;
                s.opening = false;
            }
        });
        return;
    }
    let Some(t0) = t0 else { return };
    let w = rest.right - rest.left;
    let (off, fade, moving) = draw::slide(t0, if opening { w } else { 0 }, if opening { 0 } else { w }, opening);
    SetWindowPos(wnd, null_mut(), rest.left + off, rest.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    draw::set_fade(wnd, fade);
    with(|s| s.fade = fade);
    InvalidateRect(wnd, null(), 0);
    if !moving {
        KillTimer(wnd, T_ANIM);
        with(|s| s.t0 = None);
        if !opening {
            ShowWindow(wnd, SW_HIDE);
        }
    }
}

unsafe fn paint(h: HWND, wdc: HDC) {
    let _part = glass::scope(glass::Part::Panels);
    let (own, rest, fade, m, hot, scroll) = with(|s| (s.own, s.rest, s.fade, s.model, s.hot, s.scroll));
    let body_tint = style::pal().bg;
    let header_tint = body_tint;
    let body_a = glass::panel_glass_alpha();

    let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(h, &mut cr);
    let (w, ht) = (cr.right.max(1), cr.bottom.max(1));
    let scale = now_scale();
    let header_px = if m.view == View::Settings { 0 } else if m.view == View::Personalize { ((HEADER_L + 38) as f32 * scale).round() as i32 } else { (HEADER_L as f32 * scale).round() as i32 };

    let mut canvas = if glass::is_per_pixel(h) { glass::Canvas::new(wdc, w, ht) } else { None };
    let (dc, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, w, ht)),
    };
    if dc.is_null() || (canvas.is_none() && bmp.is_null()) {
        if !bmp.is_null() {
            DeleteObject(bmp as _);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        return;
    }
    let old = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp as _) };
    let blurred = canvas.is_none() && own && winrust_common::backdrop::paint_at(h as isize, rest, dc, rc(0, 0, w, ht), 0, 0, body_tint, style::style().light());
    if !blurred {
        draw::fill(dc, rc(0, 0, w, ht), body_tint);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot();
    } else if header_px > 0 {
        draw::fill(dc, rc(0, 0, w, header_px), header_tint);
    }

    let mut items = Vec::with_capacity(96);
    SWITCH_MOVING.set(false);
    let meta = paint_content(dc, w, ht, scale, &m, hot, scroll, &mut items);
    if SWITCH_MOVING.get() {
        SetTimer(h, T_SWITCH, 16, None);
    } else {
        KillTimer(h, T_SWITCH);
    }
    if meta.scroll != scroll {
        with(|s| {
            s.scroll = meta.scroll;
            s.scroll_target = meta.scroll; // geometry clamped our offset: follow it
            s.scroll_from = s.scroll;
        });
    }

    match canvas.as_mut() {
        Some(c) => {
            c.matte(body_a);
            glass::present(wdc, c, fade);
        }
        None => {
            BitBlt(wdc, 0, 0, w, ht, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
        }
    }
    // Keep hit rects for mouse messages (unclipped items + viewport bounds checked in hit_at).
    with(|s| s.items = items);
}

unsafe fn current_track_rect(h: HWND, ch: u8) -> Option<RECT> {
    let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(h, &mut cr);
    let mut items = Vec::with_capacity(96);
    let (m, sc_now) = with(|s| (s.model, s.scroll));
    let (pg, _) = runtime_slot_page(&m);
    geometry(now_scale(), cr.right.max(1), cr.bottom.max(1), m.view, m.ctx, NET_ROWS.with_borrow(|n| n.len()), sc_now, m.bg_hue, m.acc_hue, pg, &mut items);
    find_item(&items, Hit::Track(ch)).map(|r| track_visual(r, ch))
}

unsafe fn live_track_to(h: HWND, ch: u8, x: i32) {
    let Some(tr) = current_track_rect(h, ch) else { return };
    let (next, custom_accent) = with(|s| {
        let mut m = s.model;
        let cur = m.target_color();
        let next = color_at(tr, x, cur, ch);
        let val = match ch {
            0 => next & 255,
            1 => (next >> 8) & 255,
            _ => (next >> 16) & 255,
        } as u8;
        apply_choice(&mut m, Hit::Track(ch), Some((ch, val)));
        s.model = m;
        (next, m.custom_accent)
    });
    start81::preview_person_color_live(custom_accent, next);
    if custom_accent {
        winaccent::preview_accent_partners(next);
    } else {
        let acc = with(|s| s.model.p.accent);
        winaccent::preview_background_partners(next, acc);
    }
    InvalidateRect(h, null(), 0);
}

/// Commits an in-progress custom slider drag once (persists colors, and for accent target syncs Windows + topbar).
unsafe fn commit_slider_if_any(h: HWND) {
    let was = with(|s| s.slider.take());
    if was.is_some() {
        let m = with(|s| s.model);
        start81::commit_person_from_pane(m.p);
        if m.custom_accent {
            winaccent::apply_accent_partners(m.p.accent, true);
        } else {
            winaccent::sync_topbar_theme_colors(m.p.accent, m.p.background);
        }
    }
    if GetCapture() == h {
        ReleaseCapture();
    }
}

unsafe fn hit_now(x: i32, y: i32) -> Hit {
    with(|s| {
        let (w, h) = {
            let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(s.wnd as HWND, &mut cr);
            (cr.right.max(1), cr.bottom.max(1))
        };
        let mut items = Vec::with_capacity(96);
        let (pg, _) = runtime_slot_page(&s.model);
        let meta = geometry(now_scale(), w, h, s.model.view, s.model.ctx, NET_ROWS.with_borrow(|n| n.len()), s.scroll, s.model.bg_hue, s.model.acc_hue, pg, &mut items);
        s.items = items;
        hit_at(&s.items, &meta, x, y)
    })
}

unsafe fn body_max_scroll(h: HWND, m: &Model) -> i32 {
    let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(h, &mut cr);
    let (pg, _) = runtime_slot_page(m);
    geometry(now_scale(), cr.right.max(1), cr.bottom.max(1), m.view, m.ctx, NET_ROWS.with_borrow(|n| n.len()), 999_999, m.bg_hue, m.acc_hue, pg, &mut Vec::new()).scroll
}

/// Pure next scroll target from current target + wheel delta, clamped to reach.
fn clamped_scroll_target(target_now: i32, delta: i32, max_s: i32) -> i32 {
    target_now.saturating_add(delta).clamp(0, max_s.max(0))
}

unsafe fn scroll_to_target(h: HWND, target: i32, animate: bool) {
    let max_s = with(|s| body_max_scroll(h, &s.model));
    let to = clamped_scroll_target(target, 0, max_s);
    stop_wheel_chase(h);
    if !animate || style::reduce_motion() {
        with(|s| {
            s.scroll = to;
            s.scroll_target = to;
            s.scroll_from = to;
            s.scroll_t0 = None;
        });
        KillTimer(h, T_SCROLL);
    } else {
        with(|s| {
            s.scroll_from = s.scroll;
            s.scroll_target = to;
            s.scroll_t0 = Some(Instant::now());
        });
        SetTimer(h, T_SCROLL, 16, None);
    }
    InvalidateRect(h, null(), 0);
}

unsafe fn scroll_by(h: HWND, delta: i32) {
    let target = with(|s| s.scroll_target);
    let max_s = with(|s| body_max_scroll(h, &s.model));
    let to = clamped_scroll_target(target, delta, max_s);
    scroll_to_target(h, to, true);
}

/// 1:1 finger drag scroll (cancels any running glide so content tracks the finger immediately).
unsafe fn scroll_drag_by(h: HWND, delta: i32) {
    let max_s = with(|s| body_max_scroll(h, &s.model));
    let changed = with(|s| {
        let old = s.scroll;
        let had_t = s.scroll_t0.is_some();
        let v = (s.scroll + delta).clamp(0, max_s);
        s.scroll = v;
        s.scroll_target = v;
        s.scroll_from = v;
        s.scroll_t0 = None;
        v != old || had_t
    });
    KillTimer(h, T_SCROLL);
    stop_wheel_chase(h);
    if changed {
        InvalidateRect(h, null(), 0);
    }
}

/// Converts an item's client rect on pane `h` to screen coordinates (for anchoring floating glass cards).
unsafe fn item_screen_rect(h: HWND, target: Hit) -> Option<RECT> {
    let mut cr = rc(0, 0, 0, 0);
    GetClientRect(h, &mut cr);
    let (m, sc_now) = with(|s| (s.model, s.scroll));
    let (pg, _) = runtime_slot_page(&m);
    let mut items = Vec::new();
    geometry(now_scale(), cr.right.max(1), cr.bottom.max(1), m.view, m.ctx, NET_ROWS.with_borrow(|n| n.len()), sc_now, m.bg_hue, m.acc_hue, pg, &mut items);
    let r = find_item(&items, target)?;
    let mut pt = windows_sys::Win32::Foundation::POINT { x: r.left, y: r.top };
    ClientToScreen(h, &mut pt);
    Some(rc(pt.x, pt.y, pt.x + (r.right - r.left), pt.y + (r.bottom - r.top)))
}

unsafe fn switch_view_in_pane(h: HWND, view: View) {
    start81::reload_person_from_store();
    with(|s| {
        s.model.view = view;
        s.model.global_accent = winaccent::global_accent_enabled();
        s.model.tiles_cleared = false;
        s.model.tiles = tiles_flags();
        s.model.p = start81::person_snapshot();
        s.model.bg_hue = sw::nearest_hue(s.model.p.background);
        s.model.acc_hue = sw::nearest_hue(s.model.p.accent);
        s.scroll = 0;
        s.scroll_target = 0;
        s.scroll_from = 0;
        s.scroll_t0 = None;
        s.model.pat_tab = initial_pat_tab(&s.model.p);
        s.model.pat_page = 0;
        s.hot = Hit::None;
        s.down = None;
        s.slider = None;
    });
    NET_DETAIL.with_borrow_mut(|d| *d = None);
    NET_PASS_FOCUS.set(false);
    net_pass_focus_set(h, false);
    KillTimer(h, T_SCROLL);
    if view == View::Settings {
        SetTimer(h, T_QUICK, 2000, None);
        KillTimer(h, T_NOTE);
        crate::quick::refresh();
        crate::status::read_volume();
        QUICK_STATUS.with_borrow_mut(|q| q.2 = crate::status::cached_volume());
    } else if view == View::Networks {
        let wifi_on = crate::fly::charm_wifi_on();
        with(|s| s.model.wifi_on = wifi_on);
        if wifi_on { crate::fly::charm_nets_refresh(h); } else { set_net_rows(Vec::new()); }
        SetTimer(h, T_QUICK, 2500, None);
        KillTimer(h, T_NOTE);
    } else {
        KillTimer(h, T_QUICK);
    }
}

unsafe fn activate(h: HWND, hit: Hit) {
    match hit {
        Hit::None => {}
        Hit::Back => {
            qcards::close();
            switch_view_in_pane(h, View::Settings);
            InvalidateRect(h, null(), 0);
        }
        Hit::PcSettings => {
            // Runtime-only: open WinRust Settings on its Personalization page, then close the charm cleanly.
            qcards::close();
            crate::exec_program(&winrust_settings_path(), &winrust_settings_args());
            close();
        }
        Hit::Root(it) => match root_action(it) {
            RootAction::View(View::Personalize) => {
                // Open our in-pane 8.1 glass Personalize directly (never re-enter fly::personalize_start / Start page,
                // which closed or bypassed the pane). Works identically from Start and Desktop contexts.
                qcards::close();
                switch_view_in_pane(h, View::Personalize);
                InvalidateRect(h, null(), 0);
            }
            RootAction::View(v) => {
                qcards::close();
                switch_view_in_pane(h, v);
                InvalidateRect(h, null(), 0);
            }
            RootAction::Program(exe, args) => {
                // Runtime only: never executed by unit tests. Launch the Control Panel applet then close the flyout.
                qcards::close();
                crate::exec_program(exe, args);
                close();
            }
            RootAction::OpenUri(uri) => {
                qcards::close();
                super::try_open_uri(uri);
                close();
            }
        },
        Hit::Quick(q) => match quick_action_kind(q) {
            QuickActionKind::NetworksSubpage => {
                qcards::close();
                let wifi_on = crate::fly::charm_wifi_on();
                with(|s| {
                    s.model.view = View::Networks;
                    s.model.wifi_on = wifi_on;
                    s.model.tiles_cleared = false;
                    s.scroll = 0;
                    s.scroll_target = 0;
                    s.scroll_t0 = None;
                    s.hot = Hit::None;
                });
                NET_DETAIL.with_borrow_mut(|d| *d = None);
                NET_PASS_FOCUS.set(false);
                net_pass_focus_set(h, false);
                KillTimer(h, T_SCROLL);
                SetTimer(h, T_QUICK, 2500, None);
                KillTimer(h, T_NOTE);
                crate::quick::refresh(); // warm quick::wifi() radio cache in the background
                if wifi_on {
                    let snap = crate::fly::charm_nets_snapshot();
                    if !snap.is_empty() { set_net_rows(snap); }
                    crate::fly::charm_nets_refresh(h);
                } else {
                    set_net_rows(Vec::new());
                }
                InvalidateRect(h, null(), 0);
            }
            QuickActionKind::VolumePopup | QuickActionKind::BrightnessPopup | QuickActionKind::PowerPopup => {
                let mode = match q {
                    QuickItem::Volume => CardMode::Volume,
                    QuickItem::Screen => CardMode::Brightness,
                    _ => CardMode::Power,
                };
                if let Some(sr) = item_screen_rect(h, Hit::Quick(q)) {
                    let accent = with(|s| s.model.p.accent);
                    // Card pops above its quick icon inside the pane (anchored to the real button screen rect).
                    qcards::toggle_for(mode, sr, h, accent);
                }
            }
            QuickActionKind::NotificationsPane => {
                // Opens the notification pane (Action flyout) and closes the Settings charm (no overlapping panes).
                qcards::close();
                super::open(super::Pane::Action);
            }
            QuickActionKind::TouchKeyboard => {
                crate::fly::touch_keyboard();
            }
            QuickActionKind::ToggleBluetooth
            | QuickActionKind::ToggleAirplane
            | QuickActionKind::ToggleEnergySaver
            | QuickActionKind::ToggleNightLight
            | QuickActionKind::ToggleHotspot
            | QuickActionKind::AccessibilityMenu
            | QuickActionKind::ProjectDisplay
            | QuickActionKind::LiveCaptions => {
                // Exact same action executor as the topbar Quick flyout tiles.
                if let Some(tile) = topbar_tile_for(quick_action_kind(q)) {
                    let close_host = unsafe { crate::fly::run_quick_tile(tile) };
                    if close_host {
                        qcards::close();
                        close();
                    } else {
                        InvalidateRect(h, null(), 0);
                    }
                }
            }
        },
        Hit::QuickEdit => {
            qcards::close();
            switch_view_in_pane(h, View::QuickActions);
            InvalidateRect(h, null(), 0);
        }
        Hit::QuickMoveUp(i) | Hit::QuickMoveDown(i) => {
            let delta: isize = if matches!(hit, Hit::QuickMoveUp(_)) { -1 } else { 1 };
            let mut slots = quick_slots();
            if quick_slots_move(&mut slots, i, delta) {
                save_quick_slots_runtime(slots);
            }
            with(|s| { s.hot = Hit::None; s.down = None; });
            InvalidateRect(h, null(), 0);
        }
        Hit::QuickSlotRemove(i) => {
            let mut slots = quick_slots();
            let changed = slots.get(i).copied().map(|q| quick_slots_remove(&mut slots, q)).unwrap_or(false);
            if changed {
                save_quick_slots_runtime(slots);
            }
            with(|s| { s.hot = Hit::None; s.down = None; });
            InvalidateRect(h, null(), 0);
        }
        Hit::QuickPoolAdd(pi) => {
            if let Some(&q) = QUICK_POOL.get(pi) {
                let mut slots = quick_slots();
                if quick_slots_add(&mut slots, q) {
                    save_quick_slots_runtime(slots);
                }
            }
            with(|s| { s.hot = Hit::None; s.down = None; });
            InvalidateRect(h, null(), 0);
        }
        Hit::QuickReset => {
            save_quick_slots_runtime(QUICK_ITEMS.to_vec());
            with(|s| { s.hot = Hit::None; s.down = None; });
            InvalidateRect(h, null(), 0);
        }

        Hit::TileToggle(i) => {
            // Runtime-only file persistence of toggled flags; pure reducer toggles in-memory flags only.
            let tf = with(|s| {
                let mut tf = s.model.tiles;
                toggle_tile_flag(&mut tf, i);
                s.model.tiles = tf;
                tf
            });
            save_tiles_flags_runtime(tf);
            crate::fly::invalidate_starts();
            InvalidateRect(h, null(), 0);
        }
        Hit::TileNamesToggle => {
            let cur = crate::opt(crate::Opt::TileNames);
            crate::set_opt(crate::Opt::TileNames, if cur == 0 { 1 } else { 0 });
            crate::xstart::gpu::scene::clear_caches();
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, winrust_common::style::msg(), 0, 0) };
            crate::fly::invalidate_starts();
            InvalidateRect(h, null(), 0);
        }
        Hit::TileRoundToggle => {
            style::set_start_tile_round(!style::start_tile_round());
            crate::xstart::gpu::scene::clear_caches();
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, winrust_common::style::msg(), 0, 0) };
            crate::fly::invalidate_starts();
            InvalidateRect(h, null(), 0);
        }
        Hit::TileGlassToggle => {
            style::set_start_tile_glass(!style::start_tile_glass());
            crate::xstart::gpu::scene::clear_caches();
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, winrust_common::style::msg(), 0, 0) };
            crate::fly::invalidate_starts();
            InvalidateRect(h, null(), 0);
        }
        Hit::TileIconColorToggle => {
            let next = if crate::opt(crate::Opt::StartTileIconColor) != 0 { 0u32 } else { 1u32 };
            crate::set_opt(crate::Opt::StartTileIconColor, next);
            crate::xstart::gpu::scene::clear_caches();
            crate::fly::invalidate_starts();
            InvalidateRect(h, null(), 0);
        }
        Hit::ClearTiles => {
            // Runtime-only live-tile cache clear + brief non-modal confirmation inside the pane.
            crate::fly::clear_tile_personal_info();
            with(|s| s.model.tiles_cleared = true);
            SetTimer(h, T_NOTE, 5000, None);
            InvalidateRect(h, null(), 0);
        }
        Hit::ViewConnSettings => {
            qcards::close();
            super::try_open_uri(NETWORK_SETTINGS_URI);
            close();
        }
        Hit::WifiToggle => {
            let next = !with(|s| s.model.wifi_on);
            crate::fly::charm_wifi_set_radio(next);
            with(|s| s.model.wifi_on = next);
            net_leave_detail(h);
            net_scroll_reset(h);
            // Turning Wi-Fi off clears the list immediately (no stale networks while off); turning on drops stale rows until scan lands.
            set_net_rows(Vec::new());
            if next {
                crate::fly::charm_nets_refresh(h);
            }
            crate::quick::refresh();
            // Radio driver transitions take a moment to settle: re-read real radio state at ~0.8s/1.6s/2.4s.
            WIFI_SETTLE_COUNT.set(1);
            SetTimer(h, T_WIFI_SETTLE, 800, None);
            InvalidateRect(h, null(), 0);
        }
        Hit::NetRow(i) => {
            if !with(|s| s.model.wifi_on) {
                return;
            }
            let row = NET_ROWS.with_borrow(|n| n.get(i).map(|r| (r.ssid.clone(), r.secure, r.connected)));
            if let Some((ssid, secure, connected)) = row {
                let already = NET_DETAIL.with_borrow(|d| d.as_ref().is_some_and(|d| d.ssid == ssid));
                NET_PASS_FOCUS.set(false);
                net_pass_focus_set(h, false);
                if already {
                    NET_DETAIL.with_borrow_mut(|d| *d = None);
                } else {
                    NET_DETAIL.with_borrow_mut(|d| {
                        *d = Some(NetDetail {
                            ssid: ssid.clone(), connected, secure, has_profile: false, auto_connect: true, pass: String::new(), show_pass: false,
                            note: t!("Проверка…", "Checking…", ja: "確認中…", pt: "A verificar…", zh: "正在检查…").to_string(),
                        });
                    });
                    crate::fly::charm_net_query(&ssid, h);
                }
            }
            InvalidateRect(h, null(), 0);
        }
        Hit::NetAuto => {
            let upd = NET_DETAIL.with_borrow_mut(|d| {
                let d = d.as_mut()?;
                d.auto_connect = !d.auto_connect;
                Some((d.ssid.clone(), d.auto_connect, d.has_profile))
            });
            if let Some((ssid, auto, has_profile)) = upd {
                if has_profile {
                    crate::fly::charm_net_set_auto(&ssid, auto, h);
                }
            }
            InvalidateRect(h, null(), 0);
        }
        Hit::NetPass => {
            NET_PASS_FOCUS.set(true);
            net_pass_focus_set(h, true);
            InvalidateRect(h, null(), 0);
        }
        Hit::NetPassEye => {
            NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() { d.show_pass = !d.show_pass; });
            InvalidateRect(h, null(), 0);
        }
        Hit::NetConn => {
            net_detail_connect(h);
        }
        Hit::NetDisc => {
            let ssid = NET_DETAIL.with_borrow(|d| d.as_ref().map(|d| d.ssid.clone()));
            if let Some(ssid) = ssid {
                NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() {
                    d.note = t!("Отключение…", "Disconnecting…", ja: "切断中…", pt: "A desligar…", zh: "正在断开…").to_string();
                });
                crate::fly::charm_net_disconnect(&ssid, h);
            }
            InvalidateRect(h, null(), 0);
        }
        Hit::NetForget => {
            let ssid = NET_DETAIL.with_borrow(|d| d.as_ref().map(|d| d.ssid.clone()));
            if let Some(ssid) = ssid {
                net_leave_detail(h);
                net_scroll_reset(h);
                crate::fly::charm_net_forget(&ssid, h);
                WIFI_SETTLE_COUNT.set(1);
                SetTimer(h, T_WIFI_SETTLE, 800, None);
            }
            InvalidateRect(h, null(), 0);
        }
        Hit::PatTab(t) => {
            qcards::close();
            with(|s| {
                s.model.pat_tab = t.min(2);
                s.model.pat_page = 0;
            });
            InvalidateRect(h, null(), 0);
        }
        Hit::PatPrev | Hit::PatNext => {
            let (pg, _) = with(|s| runtime_slot_page(&s.model));
            let next = if hit == Hit::PatPrev { pg.page.saturating_sub(1) } else { (pg.page + 1).min(pg.pages.saturating_sub(1)) };
            with(|s| s.model.pat_page = next);
            InvalidateRect(h, null(), 0);
        }
        Hit::Slot(i) => {
            let (_, tiles) = with(|s| runtime_slot_page(&s.model));
            if let Some(&tile) = tiles.get(i) {
                qcards::close();
                let m = with(|s| {
                    apply_slot_tile(&mut s.model, tile);
                    s.model
                });
                let prev = start81::person_snapshot();
                start81::commit_person_from_pane(m.p);
                if m.p.accent != prev.accent {
                    winaccent::apply_accent_partners(m.p.accent, true);
                } else if m.p.background != prev.background {
                    winaccent::sync_topbar_theme_colors(m.p.accent, m.p.background);
                }
                InvalidateRect(h, null(), 0);
            }
        }
        Hit::GlobalAccent => {
            qcards::close();
            let (on, acc) = with(|s| {
                s.model.global_accent = !s.model.global_accent;
                (s.model.global_accent, s.model.p.accent)
            });
            winaccent::apply_global_accent_setting(on, acc);
            InvalidateRect(h, null(), 0);
        }
        Hit::BlurOnlyBtn | Hit::BlurOnlySwitch => {
            qcards::close();
            let next_p = with(|s| {
                s.model.p.blur_only = !s.model.p.blur_only;
                s.model.p
            });
            start81::commit_person_from_pane(next_p);
            InvalidateRect(h, null(), 0);
        }
        Hit::CustomImage | Hit::ImportDll => {
            qcards::close();
            with(|s| s.modal = true);
            let mut imported_tab = None;
            if hit == Hit::CustomImage {
                start81::pick_custom_image_for_pane();
            } else {
                imported_tab = start81::pick_dll_for_pane_tab();
            }
            with(|s| {
                s.modal = false;
                let p = start81::person_snapshot();
                s.model.p = p;
                s.model.bg_hue = sw::nearest_hue(p.background);
                s.model.acc_hue = sw::nearest_hue(p.accent);
                if let Some(tab) = imported_tab {
                    s.model.pat_tab = tab;
                    s.model.pat_page = 0;
                } else if hit == Hit::CustomImage && s.model.p.pattern == 8 {
                    s.model.pat_tab = 0;
                    s.model.pat_page = 0;
                }
            });
            InvalidateRect(h, null(), 0);
        }
        Hit::BgCustom | Hit::AccCustom => {
            with(|s| {
                apply_choice(&mut s.model, hit, None);
            });
            InvalidateRect(h, null(), 0);
        }
        _ => {
            let m = with(|s| {
                apply_choice(&mut s.model, hit, None);
                s.model
            });
            let prev = start81::person_snapshot();
            start81::commit_person_from_pane(m.p);
            if m.p.accent != prev.accent {
                winaccent::apply_accent_partners(m.p.accent, true);
            } else if m.p.background != prev.background {
                winaccent::sync_topbar_theme_colors(m.p.accent, m.p.background);
            }
            InvalidateRect(h, null(), 0);
        }
    }
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    if m == style::msg() || m == WM_SETTINGCHANGE {
        if IsWindowVisible(h) != 0 {
            let (rest, fade) = with(|s| (s.rest, s.fade));
            let own = draw::glass_on(h, rest);
            with(|s| s.own = own);
            draw::set_fade(h, fade);
        }
        // Internal WinRust style broadcast (topbar accent or external Windows accent adopted by winaccent): refresh view.
        start81::reload_person_from_store();
        let p = start81::person_snapshot();
        with(|s| {
            s.model.p = p;
            s.model.bg_hue = sw::nearest_hue(p.background);
            s.model.acc_hue = sw::nearest_hue(p.accent);
            s.model.global_accent = winaccent::global_accent_enabled();
        });
        InvalidateRect(h, null(), 0);
        return 0;
    }
    if m == crate::fly::WM_CHARM_NETS {
        let list = if lp != 0 { Some(*Box::from_raw(lp as *mut Vec<crate::fly::CharmNet>)) } else { None }; // always free `lp`
        let sgen = wp;
        let last = NETS_LAST_GEN.with(|g| g.get());
        if sgen != 0 && sgen < last {
            return 0; // a slower older scan arrived after a newer one: keep the newest list
        }
        NETS_LAST_GEN.with(|g| g.set(sgen));
        if let Some(list) = list {
            let wifi_on = crate::fly::charm_wifi_on();
            let detail_conn: Option<(String, bool)> = if wifi_on {
                NET_DETAIL.with_borrow(|d| d.as_ref().map(|d| {
                    let c = list.iter().any(|(s, _, c, _)| *s == d.ssid && *c);
                    (d.ssid.clone(), c)
                }))
            } else { None };
            if wifi_on {
                set_net_rows(list);
            } else {
                set_net_rows(Vec::new());
            }
            if let Some((ssid, c)) = detail_conn {
                NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut().filter(|d| d.ssid == ssid) {
                    d.connected = c;
                    if c {
                        d.has_profile = true;
                        d.pass.clear();
                        d.show_pass = false;
                        d.note.clear();
                    }
                });
            } else if !wifi_on {
                NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() { d.connected = false; });
            }
            with(|s| s.model.wifi_on = wifi_on);
            InvalidateRect(h, null(), 0);
        }
        return 0;
    }
    if m == crate::fly::WM_CHARM_NET_DETAIL {
        if lp != 0 {
            let info = *Box::from_raw(lp as *mut crate::fly::CharmNetDetail);
            let applied = NET_DETAIL.with_borrow_mut(|d| {
                let Some(d) = d.as_mut().filter(|d| d.ssid == info.ssid) else { return false };
                d.connected = info.connected;
                d.secure = info.secure;
                d.has_profile = info.has_profile;
                d.auto_connect = info.auto_connect;
                if info.connected {
                    d.pass.clear();
                    d.show_pass = false;
                    d.note.clear();
                } else {
                    d.note = info.note;
                }
                true
            });
            if applied {
                with(|s| s.model.wifi_on = crate::fly::charm_wifi_on());
                InvalidateRect(h, null(), 0);
            }
        }
        return 0;
    }
    match m {
        WM_TIMER if wp == T_ANIM => {
            step();
            0
        }
        WM_TIMER if wp == T_SCROLL => {
            let done = with(|s| {
                let Some(t0) = s.scroll_t0 else {
                    s.scroll_target = s.scroll;
                    return true;
                };
                let (v, moving) = draw::smooth_scroll_value(s.scroll_from, s.scroll_target, t0.elapsed().as_millis() as u32, SCROLL_DUR_MS);
                s.scroll = v;
                !moving
            });
            if done {
                KillTimer(h, T_SCROLL);
                with(|s| s.scroll_t0 = None);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_TIMER if wp == T_WHEEL => {
            let step_res = WHEEL_CHASE.with_borrow_mut(|c| {
                let Some((pos, target, last)) = c.as_mut() else { return (0.0f32, true); };
                let now = Instant::now();
                let dt = now.saturating_duration_since(*last).as_secs_f32() * 1000.0;
                *last = now;
                let next = winrust_common::scroll::chase_step(*pos, *target, dt.clamp(1.0, 64.0), winrust_common::scroll::WHEEL_CHASE_TAU_MS);
                let settled = (*target - next).abs() < 0.5;
                *pos = if settled { *target } else { next };
                (*pos, settled)
            });
            let (pos, done) = step_res;
            with(|s| {
                s.scroll = pos.round() as i32;
                s.scroll_target = s.scroll;
            });
            if done {
                stop_wheel_chase(h);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_TIMER if wp == T_SWITCH => {
            if !SWITCH_MOVING.get() {
                KillTimer(h, T_SWITCH);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_TIMER if wp == T_WIFI_SETTLE => {
            crate::quick::refresh();
            let real = crate::fly::charm_wifi_on();
            with(|s| s.model.wifi_on = real);
            if !real {
                set_net_rows(Vec::new());
            } else if NET_DETAIL.with_borrow(|d| d.is_none()) {
                crate::fly::charm_nets_refresh(h);
            }
            let n = WIFI_SETTLE_COUNT.get();
            if n >= 3 {
                KillTimer(h, T_WIFI_SETTLE);
                WIFI_SETTLE_COUNT.set(0);
                crate::quick::refresh();
                if real {
                    crate::fly::charm_nets_refresh(h);
                }
            } else {
                WIFI_SETTLE_COUNT.set(n + 1);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_TIMER if wp == T_NOTE => {
            KillTimer(h, T_NOTE);
            with(|s| s.model.tiles_cleared = false);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_TIMER if wp == T_QUICK => {
            let view = with(|s| if s.open { Some(s.model.view) } else { None });
            if view == Some(View::Settings) {
                crate::quick::refresh();
                crate::status::read_volume();
                let vp = crate::status::cached_volume();
                QUICK_STATUS.with_borrow_mut(|q| q.2 = vp);
                InvalidateRect(h, null(), 0);
            } else if view == Some(View::Networks) {
                // Keep the switch and list honest if Wi-Fi / Airplane changes outside the pane.
                crate::quick::refresh();
                let real = crate::fly::charm_wifi_on();
                let changed = with(|s| {
                    let c = s.model.wifi_on != real;
                    s.model.wifi_on = real;
                    c
                });
                if !real {
                    set_net_rows(Vec::new());
                    NET_DETAIL.with_borrow_mut(|d| *d = None);
                    NET_PASS_FOCUS.set(false);
                    net_pass_focus_set(h, false);
                    InvalidateRect(h, null(), 0);
                } else if changed {
                    if NET_DETAIL.with_borrow(|d| d.is_none()) {
                        crate::fly::charm_nets_refresh(h);
                    }
                    InvalidateRect(h, null(), 0);
                }
            } else {
                KillTimer(h, T_QUICK);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_POINTERACTIVATE => PA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint(h, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint(h, wp as HDC);
            0
        }
        WM_MOUSEMOVE => {
            if with(|s| s.slider).is_some() {
                let ch = with(|s| s.slider).unwrap_or(0);
                live_track_to(h, ch, x);
                return 0;
            }
            let drag = with(|s| {
                let d = s.down.as_mut()?;
                if !d.touch {
                    return None;
                }
                if !d.dragging && (x - d.x).abs().max((y - d.y).abs()) > draw::sc(8) {
                    d.dragging = true;
                }
                let delta = d.last_y - y;
                d.last_y = y;
                if d.dragging {
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(d.t_last).as_secs_f32() * 1000.0;
                    d.t_last = now;
                    if delta != 0 && (4.0..=80.0).contains(&dt) {
                        let inst = delta as f32 / dt;
                        d.vy = d.vy * 0.25 + inst * 0.75;
                    } else if dt > 80.0 {
                        d.vy = 0.0;
                    }
                }
                Some((d.dragging, delta))
            });
            if let Some((true, delta)) = drag {
                scroll_drag_by(h, delta);
                return 0;
            }
            let hot = hit_now(x, y);
            if with(|s| std::mem::replace(&mut s.hot, hot)) != hot {
                InvalidateRect(h, null(), 0);
            }
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 => { // WM_MOUSELEAVE
            if with(|s| std::mem::replace(&mut s.hot, Hit::None)) != Hit::None {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let hit = hit_now(x, y);
            if qcards::is_open() && !matches!(hit, Hit::Quick(QuickItem::Volume | QuickItem::Screen | QuickItem::Power)) {
                qcards::close();
            }
            if let Hit::Track(ch) = hit {
                with(|s| s.slider = Some(ch));
                SetCapture(h);
                live_track_to(h, ch, x);
            } else if hit != Hit::None {
                if GetCapture() != h {
                    SetCapture(h);
                }
                with(|s| s.down = Some(Down { x, y, last_y: y, touch: touch_input(), dragging: false, hit, vy: 0.0, t_last: Instant::now() }));
            }
            0
        }
        WM_LBUTTONUP => {
            if with(|s| s.slider.is_some()) {
                commit_slider_if_any(h);
                InvalidateRect(h, null(), 0);
                return 0;
            }
            let down = with(|s| s.down.take());
            if GetCapture() == h {
                ReleaseCapture();
            }
            if let Some(d) = down {
                if d.dragging {
                    if d.touch && !style::reduce_motion() && d.t_last.elapsed().as_millis() < 90 {
                        scroll_by(h, (d.vy * 260.0) as i32);
                    }
                } else if hit_now(x, y) == d.hit {
                    activate(h, d.hit);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            if let Hit::Quick(q) = hit_now(x, y) {
                if let Some(uri) = quick_settings_uri(q) {
                    qcards::close();
                    super::try_open_uri(uri);
                    close();
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = winrust_common::scroll::wheel_delta(wp);
            if delta != 0 {
                let step = -winrust_common::scroll::wheel_px(delta, draw::sc(144));
                let max_s = with(|s| body_max_scroll(h, &s.model)) as f32;
                let cur_scroll = with(|s| s.scroll) as f32;
                WHEEL_CHASE.with_borrow_mut(|c| {
                    let (pos, target) = match *c {
                        Some((p, t, _)) => (p, t),
                        None => (cur_scroll, cur_scroll),
                    };
                    *c = Some((pos, wheel_target_next(target, step, max_s), Instant::now()));
                });
                KillTimer(h, T_SCROLL); // wheel glide and old cubic tween never fight
                with(|s| { s.scroll_t0 = None; });
                SetTimer(h, T_WHEEL, 16, None);
                InvalidateRect(h, null(), 0);
            }
            0
        }
        winrust_common::touch::WM_GESTURENOTIFY => {
            winrust_common::touch::allow_vertical_pan(h);
            DefWindowProcW(h, m, wp, lp)
        }
        winrust_common::touch::WM_GESTURE => {
            if let Some(dy) = winrust_common::touch::vertical_pan(h, lp) {
                if dy != 0 {
                    WHEEL_CHASE.set(None);
                    KillTimer(h, T_WHEEL);
                    KillTimer(h, T_SCROLL);
                    let max_s = with(|s| body_max_scroll(h, &s.model));
                    with(|s| {
                        s.scroll_t0 = None;
                        s.scroll = (s.scroll + dy).clamp(0, max_s);
                    });
                    InvalidateRect(h, null(), 0);
                }
                0
            } else {
                DefWindowProcW(h, m, wp, lp)
            }
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if with(|s| s.slider.is_some()) {
                commit_slider_if_any(h);
            }
            with(|s| { s.down = None; s.scroll_t0 = None; });
            KillTimer(h, T_SCROLL);
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            if NET_PASS_FOCUS.get() {
                NET_PASS_FOCUS.set(false);
                net_pass_focus_set(h, false);
                InvalidateRect(h, null(), 0);
            } else {
                close();
            }
            0
        }
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            if NET_PASS_FOCUS.get() {
                net_detail_connect(h);
                0
            } else {
                DefWindowProcW(h, m, wp, lp)
            }
        }
        WM_CHAR => {
            let c = wp as u32;
            if NET_PASS_FOCUS.get() && with(|s| s.model.view == View::Networks) {
                if c == 8 {
                    NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() { d.pass.pop(); });
                    InvalidateRect(h, null(), 0);
                } else if c >= 32 {
                    if let Some(ch) = char::from_u32(c) {
                        NET_DETAIL.with_borrow_mut(|d| if let Some(d) = d.as_mut() {
                            if d.pass.chars().count() < 63 {
                                d.pass.push(ch);
                            }
                        });
                        InvalidateRect(h, null(), 0);
                    }
                }
                return 0;
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_DESTROY => {
            qcards::close();
            NET_DETAIL.with_borrow_mut(|d| *d = None);
            NET_PASS_FOCUS.set(false);
            KillTimer(h, T_ANIM);
            KillTimer(h, T_NOTE);
            KillTimer(h, T_QUICK);
            KillTimer(h, T_SCROLL);
            KillTimer(h, T_WHEEL);
            KillTimer(h, T_WIFI_SETTLE);
            WHEEL_CHASE.with_borrow_mut(|c| *c = None);
            let (strip, _, _) = THUMB_STRIP.replace((0, 0, 0));
            if strip != 0 {
                DeleteObject(strip as _);
            }
            // Always forget a destroyed handle so later open_root() / open_personalize() create a fresh window instead
            // of calling SetWindowPos/ShowWindow on a dead HWND (which silently failed until topbar restarted).
            if with(|s| s.wnd as HWND) == h {
                with(|s| {
                    s.open = false;
                    s.wnd = 0;
                    s.own = false;
                    s.t0 = None;
                    s.opening = false;
                    s.modal = false;
                    (s.down, s.slider, s.hot) = (None, None, Hit::None);
                    s.scroll_t0 = None;
                });
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::c_void, fs, path::PathBuf};

    #[test]
    fn destroyed_or_dead_pane_window_resets_state_and_reopens_cleanly() {
        unsafe {
            assert!(ensure_registered());
            let prev = with(|s| (s.wnd, s.open));
            let wnd = draw::new_window(CLS, false); // WS_POPUP without WS_VISIBLE: created hidden, never shown here
            assert!(!wnd.is_null());
            with(|s| { s.wnd = wnd as isize; s.open = true; s.t0 = Some(Instant::now()); s.modal = true; });
            assert!(is_open());
            DestroyWindow(wnd);
            assert_eq!(with(|s| s.wnd), 0, "WM_DESTROY clears s.wnd");
            assert!(!with(|s| s.open), "WM_DESTROY clears s.open");
            assert!(!with(|s| s.modal), "WM_DESTROY clears modal flag");
            assert!(!is_open());

            // Simulate a stale dead handle left in s.wnd (as Kit 81 left after owner destruction): sanitize_pane_state clears it.
            with(|s| { s.wnd = wnd as isize; s.open = true; });
            assert!(!is_open(), "is_open() never reports a destroyed handle as open");
            sanitize_pane_state();
            assert_eq!(with(|s| s.wnd), 0);

            // keep_above_start on a live hidden window detaches any owner (never couples to Start's lifetime).
            let owner = draw::new_window(CLS, false);
            assert!(!owner.is_null());
            let w2 = draw::new_window(CLS, false);
            assert!(!w2.is_null());
            SetWindowLongPtrW(w2, GWLP_HWNDPARENT, owner as isize);
            DestroyWindow(owner); // would cascade-destroy an owned popup if owner link remained during close
            // Re-test owner detach on an owner kept alive until after keep_above_start:
            let owner2 = draw::new_window(CLS, false);
            let w3 = draw::new_window(CLS, false);
            SetWindowLongPtrW(w3, GWLP_HWNDPARENT, owner2 as isize);
            keep_test_assert_unowned_after_detach(w3);
            DestroyWindow(owner2);
            assert_ne!(IsWindow(w3), 0, "after keep_above_start detach, owner2 destruction does NOT destroy pane w3");
            DestroyWindow(w3);
            with(|s| { s.wnd = prev.0; s.open = prev.1; s.t0 = None; s.modal = false; });
        }
    }

    unsafe fn keep_test_assert_unowned_after_detach(w3: HWND) {
        draw::keep_above_start(w3);
        assert!(GetWindow(w3, GW_OWNER).is_null(), "keep_above_start leaves pane with no owner window");
    }

    fn pure_model() -> Model {
        Model::from_person(Start81Personalization::DEFAULT, View::Personalize)
    }

    fn overlaps(a: &RECT, b: &RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    #[test]
    fn compact_pane_geometry_is_nonoverlapping_and_matches_exact_grids() {
        assert_eq!(PANE_W_L, 324);
        for (scale, w, h) in [(1.0f32, 324i32, 720i32), (1.5f32, 486i32, 1080i32)] {
            let mut items = Vec::new();
            let meta = geometry(scale, w, h, View::Personalize, Ctx::Start, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut items);
            assert_eq!(meta.header_h, (76.0 * scale).round() as i32);
            let l = |v: i32| (v as f32 * scale).round() as i32;
            let slots: Vec<RECT> = items.iter().filter_map(|(r, hit)| matches!(hit, Hit::Slot(_)).then_some(*r)).collect();
            assert_eq!(slots.len(), 20, "5x4 = 20 thumbnail slots");
            for i in 0..20 {
                assert!(slots[i].left >= 0 && slots[i].right <= w, "slot {i} outside pane width {w}");
                for j in (i + 1)..20 {
                    assert!(!overlaps(&slots[i], &slots[j]), "slots {i} and {j} overlap at scale {scale}");
                }
            }
            assert_eq!(slots[0].right - slots[0].left, l(52));
            assert_eq!(slots[19].bottom - slots[0].top, l(229), "grid height 4*52+3*7 = 229");
            // Hue strips: 18 contiguous chips spanning exactly 288 logical inner width.
            for (acc, base_y, sel_idx) in [(false, 512, 14), (true, 640, 14)] {
                let chips: Vec<RECT> = items.iter().filter_map(|(r, hit)| match (acc, hit) {
                    (false, Hit::BgHue(_)) | (true, Hit::AccHue(_)) => Some(*r),
                    _ => None,
                }).collect();
                assert_eq!(chips.len(), 18);
                assert_eq!(chips[0].top, l(HEADER_L + base_y));
                for c in 0..17 {
                    assert_eq!(chips[c + 1].left, chips[c].right, "adjacent hue chips must touch exactly");
                }
                assert_eq!(chips[17].right - chips[0].left, l(288));
                assert_eq!(chips[sel_idx].bottom - chips[sel_idx].top, l(22), "selected hue chip (14) protrudes to 22 px");
            }
            let bg_cells: Vec<_> = items.iter().filter(|(_, hit)| matches!(hit, Hit::BgCell(_))).collect();
            let acc_cells: Vec<_> = items.iter().filter(|(_, hit)| matches!(hit, Hit::AccCell(_))).collect();
            assert_eq!(bg_cells.len(), 18, "3x6 = 18 background shades");
            assert_eq!(acc_cells.len(), 12, "2x6 = 12 accent shades");
            let tracks: Vec<RECT> = items.iter().filter_map(|(r, hit)| matches!(hit, Hit::Track(_)).then_some(*r)).collect();
            assert_eq!(tracks.len(), 3);
            let ga = find_item(&items, Hit::GlobalAccent).unwrap();
            assert!(!overlaps(&ga, &find_item(&items, Hit::AccHue(0)).unwrap()), "Global accent row never overlaps accent hue strip");
            for t in &tracks {
                assert!(!overlaps(&ga, t), "Global accent row never overlaps custom color tracks");
            }
            for t in 0..3 {
                for u in (t + 1)..3 {
                    assert!(!overlaps(&tracks[t], &tracks[u]), "RGB track hit rects overlap");
                }
            }
            // At scroll 0 nothing body-item intersects the fixed header zone.
            assert!(slots[0].top >= meta.body_top);
            assert_eq!(geometry(scale, w, h, View::Personalize, Ctx::Start, 0, 99999, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut Vec::new()).scroll, (l(HEADER_L + CONTENT_BOTTOM_L) - h).max(0));
            // Header back button never overlaps body items at any scroll.
            let back = find_item(&items, Hit::Back).unwrap();
            for (r, hit) in &items {
                if !hit.is_header() {
                    assert!(!overlaps(&back, r));
                }
            }
            // Root view items are disjoint and inside width for both Start and Desktop contexts.
            for ctx in [Ctx::Start, Ctx::Desktop] {
                let mut root = Vec::new();
                geometry(scale, w, h, View::Settings, ctx, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut root);
                let r_items: Vec<RECT> = root.iter().map(|(r, _)| *r).collect();
                for i in 0..r_items.len() {
                    assert!(r_items[i].left >= 0 && r_items[i].right <= w);
                    for j in (i + 1)..r_items.len() {
                        assert!(!overlaps(&r_items[i], &r_items[j]), "root items {i}/{j} overlap");
                    }
                }
            }
        }
    }

    #[test]
    fn hit_testing_never_picks_scrolled_off_body_items_and_finds_visible_controls() {
        let mut items = Vec::new();
        let dpg = PatGeom { count: 17, page: 0, pages: 1, tab: 0 };
        let meta = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, 0, 14, 14, dpg, &mut items);
        assert_eq!(hit_at(&items, &meta, 25, 25), Hit::Back);
        let slot5 = find_item(&items, Hit::Slot(5)).unwrap();
        assert_eq!(hit_at(&items, &meta, (slot5.left + slot5.right) / 2, (slot5.top + slot5.bottom) / 2), Hit::Slot(5));
        let mut tmp_max = Vec::new();
        let max = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, 99999, 14, 14, dpg, &mut tmp_max).scroll;
        assert!(max > 0);
        let scrolled = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, max, 14, 14, dpg, &mut items);
        assert_eq!(scrolled.scroll, max);
        let custom = find_item(&items, Hit::CustomImage).unwrap();
        // With max scroll, CustomImage (logical 248..278) has scrolled above body_top -> must not hit over header.
        if custom.bottom <= meta.body_top {
            assert_ne!(hit_at(&items, &scrolled, (custom.left + custom.right) / 2, (custom.top + custom.bottom) / 2), Hit::CustomImage);
        }
        let acc_custom = find_item(&items, Hit::AccCustom).unwrap();
        assert!(acc_custom.top >= scrolled.body_top);
    }

    #[test]
    fn pure_choices_apply_default_pairs_wallpaper_and_inline_colors() {
        let mut m = pure_model();
        m.p.background = 0x0010_1010;
        m.p.accent = 0x0088_8888; // non-default starting point so adopting purple ribbons changes both bg and accent
        let e0 = apply_slot_tile(&mut m, SlotTile::Preview(22_001));
        assert!(e0.changed && e0.accent_changed);
        assert!(!m.p.desktop);
        assert_eq!(start81::pattern_for_preview(22_001), Some(m.p.pattern));
        let (def_bg, def_acc) = start81::default_colors_for_preview(22_001).unwrap();
        assert_eq!((m.p.background, m.p.accent), (def_bg, def_acc));
        assert_eq!(m.bg_hue, 14, "purple ribbons default bg maps to purple hue 14");
        // Background hue 8 (lime) -> shade grid uses lime shades and never touches accent.
        let acc_before = m.p.accent;
        apply_choice(&mut m, Hit::BgHue(8), None);
        assert_eq!(m.bg_hue, 8);
        assert_eq!(m.p.background, sw::bg_shade_colorref(8, sw::DEFAULT_BG_SHADE));
        assert_eq!(m.p.accent, acc_before);
        apply_choice(&mut m, Hit::BgCell(0), None);
        assert_eq!(m.p.background, sw::bg_shade_colorref(8, 0));
        assert_eq!(m.p.accent, acc_before);
        // Accent hue 12 (blue) updates accent for Windows/topbar sync, keeps background untouched.
        let bg_before = m.p.background;
        let ea = apply_choice(&mut m, Hit::AccHue(12), None);
        assert!(ea.accent_changed);
        assert_eq!(m.acc_hue, 12);
        assert_eq!(m.p.accent, sw::acc_shade_colorref(12, sw::DEFAULT_ACC_SHADE));
        assert_eq!(m.p.background, bg_before);
        // Wallpaper slot selects desktop background without changing the accent.
        apply_slot_tile(&mut m, SlotTile::Wallpaper);
        assert!(m.p.desktop);
        assert_eq!(m.p.accent, sw::acc_shade_colorref(12, sw::DEFAULT_ACC_SHADE));
        // Inline custom accent slider changes only the requested channel (COLORREF channel order).
        apply_choice(&mut m, Hit::AccCustom, None);
        assert!(m.custom_accent);
        let before = m.p.accent;
        apply_choice(&mut m, Hit::Track(2), Some((2, 0xAB)));
        assert_eq!(m.p.accent, color_with_channel(before, 2, 0xAB));
        assert_eq!(m.p.background, bg_before);
        // Custom background target leaves accent untouched.
        apply_choice(&mut m, Hit::BgCustom, None);
        assert!(!m.custom_accent);
        let tr = rc(10, 10, 110, 24);
        assert_eq!(color_at(tr, -50, 0, 0) & 255, 0);
        assert_eq!(color_at(tr, 500, 0, 1) >> 8 & 255, 255);
    }

    #[test]
    fn style_tabs_paging_defaults_and_dual_dll_previews_never_hijack_each_other() {
        // Default tab lists plain + 8 bundled art styles + wallpaper (old line styles removed), all on one page.
        let p81 = [20_001, 20_201, 20_501, 22_001];
        let pw8 = [10_000, 10_100, 10_200];
        let default_tiles = tab_tiles(0, &p81, &pw8);
        assert_eq!(default_tiles.len(), 10, "plain + 8 art styles + desktop wallpaper");
        let (page0, cur0, pages0) = page_window(&default_tiles, 0);
        assert_eq!((page0.len(), cur0, pages0), (10, 0, 1), "Default tab fits on one page");
        assert!(page0.contains(&SlotTile::Wallpaper), "desktop background option kept");
        let built_ins: Vec<u16> = page0.iter().filter_map(|t| match t { SlotTile::Pattern(p) => Some(*p), _ => None }).collect();
        assert_eq!(built_ins[1..], start81::ART_PATTERNS);
        for old_line in [1u16, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 16] {
            assert!(!built_ins.contains(&old_line), "old line style {old_line} removed from default tab");
        }

        // 8.1 tab lists only 8.1 previews; Win 8 tab only Win 8 previews; multi-page tabs paginate cleanly without scroll.
        assert_eq!(tab_tiles(1, &p81, &pw8).len(), 4);
        assert_eq!(tab_tiles(2, &p81, &pw8).len(), 3);
        let many81: Vec<u16> = (0..53u16).map(|i| 20_001 + i * 100).collect();
        let big = tab_tiles(1, &many81, &pw8);
        let (t0, c0, np) = page_window(&big, 0);
        assert_eq!((t0.len(), c0, np), (20, 0, 3));
        let (t2, c2, _) = page_window(&big, 2);
        assert_eq!((t2.len(), c2), (13, 2));
        let (t9, c9, _) = page_window(&big, 99);
        assert_eq!((t9.len(), c9), (13, 2), "out-of-range page clamps to last page");
        // Every page's slot rects in geometry match its exact tile count and never overlap pager or tabs.
        let mut m = pure_model();
        m.pat_tab = 1;
        m.pat_page = 0;
        let (pg, tiles_pg) = slot_page_for(&m, &many81, &pw8);
        assert_eq!(tiles_pg.len(), 20);
        assert_eq!(pg.pages, 3);
        let mut items = Vec::new();
        let meta = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, 0, 14, 14, pg, &mut items);
        let slots: Vec<RECT> = items.iter().filter_map(|(r, h)| matches!(h, Hit::Slot(_)).then_some(*r)).collect();
        assert_eq!(slots.len(), 20);
        assert!(slots.iter().all(|r| r.top >= meta.body_top && !overlaps(r, &find_item(&items, Hit::PatTab(0)).unwrap())));
        assert!(!overlaps(&slots[15], &find_item(&items, Hit::PatNext).unwrap()), "slot 16 clears pager row");
        // Tabs themselves never move with scroll.
        let max_s = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, 99999, 14, 14, pg, &mut Vec::new()).scroll;
        let scrolled = geometry(1.0, 324, 720, View::Personalize, Ctx::Start, 0, max_s, 14, 14, pg, &mut items);
        let tab_rect = find_item(&items, Hit::PatTab(0)).unwrap();
        assert_eq!((tab_rect.left, tab_rect.top, tab_rect.right, tab_rect.bottom), (18, 78, 110, 110));
        assert_eq!(scrolled.scroll, max_s);
        assert_eq!(hit_at(&items, &scrolled, 25, l_tab_y(1.0, HEADER_L + 10)), Hit::PatTab(0));

        // Selecting a Default built-in while DLLs are present keeps current theme colors and overrides imported pattern.
        m.pat_tab = 0;
        m.p.background = 0x0011_2233;
        m.p.accent = 0x0044_5566;
        apply_slot_tile(&mut m, SlotTile::Pattern(4));
        assert_eq!((m.p.pattern, m.p.background, m.p.accent, m.p.desktop), (4, 0x0011_2233, 0x0044_5566, false));
        // Picking an 8.1 preview adopts its measured default pair; switching back to Default keeps selecting.
        apply_slot_tile(&mut m, SlotTile::Preview(20_501));
        let (tbg, tacc) = start81::default_colors_for_preview(20_501).unwrap();
        assert_eq!((m.p.background, m.p.accent), (tbg, tacc));
        apply_slot_tile(&mut m, SlotTile::Pattern(1));
        assert_eq!(m.p.pattern, 1);
        assert!(slot_selected(SlotTile::Pattern(1), &m.p));
        assert_eq!(initial_pat_tab(&m.p), 0);
        m.p.pattern = start81::pattern_for_preview(20_501).unwrap();
        assert_eq!(initial_pat_tab(&m.p), 1);
        m.p.pattern = start81::pattern_for_preview(10_000).unwrap();
        assert_eq!(initial_pat_tab(&m.p), 2);
        assert_eq!(clamped_scroll_target(20, 110, 200), 130);
        assert_eq!(clamped_scroll_target(150, 110, 200), 200);
        assert_eq!(clamped_scroll_target(10, -110, 200), 0);
    }

    fn l_tab_y(scale: f32, y: i32) -> i32 { (y as f32 * scale).round() as i32 }

    struct TestDib {
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u32,
    }

    unsafe fn make_dib(w: i32, h: i32) -> TestDib {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        assert!(!bmp.is_null() && !bits.is_null(), "CreateDIBSection failed");
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let old = SelectObject(dc, bmp as _);
        TestDib { dc, bmp, old, bits: bits as *mut u32 }
    }

    unsafe fn free_dib(d: &mut TestDib) {
        SelectObject(d.dc, d.old);
        DeleteDC(d.dc);
        DeleteObject(d.bmp as _);
        d.dc = null_mut();
        d.bmp = null_mut();
    }

    fn write_bmp(dir: &PathBuf, name: &str, w: i32, h: i32, bgra: &[u32]) {
        fs::create_dir_all(dir).ok();
        let row_bytes = w as usize * 4;
        let image_size = row_bytes * h as usize;
        let mut buf = Vec::with_capacity(54 + image_size);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(54u32 + image_size as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]);
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&(-h).to_le_bytes()); // top-down rows
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(image_size as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 16]);
        for &p in bgra {
            buf.extend_from_slice(&p.to_le_bytes());
        }
        fs::write(dir.join(name), buf).ok();
    }

    #[test]
    fn offscreen_personalize_and_settings_render_on_real_glass_matte_and_nonblur_fallback() {
        unsafe {
            // GDI+ must be started in the test process (kept alive process-wide, never shut down mid-run).
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);
            EN_PREVIEW_LABELS.set(true);
            let shot_dir = std::env::var_os("WINRUST_PANE_SHOT_DIR").map(PathBuf::from);
            if let Ok(dll_path) = std::env::var("WINRUST_TEST_PATTERN_DLL") {
                start81::open_dll_for_preview_test(&dll_path);
            }
            let scale = 1.5f32;
            let (w, h) = (486i32, 1080i32);

            // 1) Per-pixel glass path through the real Canvas + matte_tinted (in-memory DIB sections, no windows).
            let screen_dc = GetDC(null_mut());
            let body_tint = style::pal().bg;
            let header_tint = body_tint;
            let body_a = glass::panel_glass_alpha();
            let header_a = body_a;
            let base_header_px = (HEADER_L as f32 * scale).round() as i32;

            for (view, sc_in, custom_acc, label) in [
                (View::Personalize, 0i32, false, "personalize_glass"),
                (View::Personalize, 9999i32, true, "personalize_custom_scrolled_glass"),
                (View::Settings, 0i32, false, "settings_root_glass"),
            ] {
                if let Some(mut c) = glass::Canvas::new(screen_dc, w, h) {
                    draw::fill(c.dc, rc(0, 0, w, h), 0x0020_4060); // simulated blurred backdrop pre-matte
                    c.snapshot();
                    let mut m = Model::from_person(Start81Personalization { pattern: start81::pattern_for_preview(22_001).unwrap(), background: 0x0063_162F, accent: 0x00B4_1746, desktop: false, blur_only: false }, view);
                    m.custom_accent = custom_acc;
                    m.ctx = Ctx::Start;
                    if label == "personalize_glass" {
                        // Default tab on the violet default theme: built-in procedural swatches selectable with any DLL state.
                        m.p = Start81Personalization::DEFAULT;
                        m.pat_tab = 0;
                    }
                    let header_px = if view == View::Settings { 0 } else { base_header_px };
                    if view == View::Settings {
                        QUICK_STATUS.with_borrow_mut(|q| *q = ("Pang O-Guy 2.4".to_string(), 85, 78));
                    }
                    let mut items = Vec::new();
                    let meta = paint_content(c.dc, w, h, scale, &m, Hit::Slot(2), sc_in, &mut items);
                    assert_eq!(meta.header_h, header_px);
                    c.matte(body_a);

                    // Read exact premultiplied 0xAARRGGBB pixels from the canvas (BitBlt to a GDI DIB drops alpha).
                    let cpx = c.raw_pixels();
                    assert_eq!(cpx.len(), (w * h) as usize);
                    let mut glass_px = 0usize;
                    let mut opaque_px = 0usize;
                    let mut body_glass = 0usize;
                    let mut header_glass = 0usize;
                    let mut composed = Vec::with_capacity((w * h) as usize);
                    for y in 0..h {
                        for x in 0..w {
                            let p = cpx[(y * w + x) as usize];
                            let a = (p >> 24) & 255;
                            if a == 255 { opaque_px += 1; } else { glass_px += 1; }
                            if y >= header_px && a == body_a as u32 { body_glass += 1; }
                            if y < header_px && a == header_a as u32 { header_glass += 1; }
                            // simulated desktop behind glass: teal/indigo swirls
                            let br = 60 + (y * 50 / h) as u32;
                            let bg = 110 + ((x * 40 / w) as u32);
                            let bb = 150 - ((y * 40 / h) as u32);
                            let r = ((p >> 16 & 255) + (br * (255 - a) / 255)).min(255);
                            let gch = ((p >> 8 & 255) + (bg * (255 - a) / 255)).min(255);
                            let b = ((p & 255) + (bb * (255 - a) / 255)).min(255);
                            composed.push(0xFF00_0000 | (r << 16) | (gch << 8) | b);
                        }
                    }
                    assert!(glass_px > (w * h / 8) as usize, "{label}: glass pane must keep translucent background pixels ({glass_px})");
                    assert!(body_glass > (w * h / 12) as usize, "{label}: body glass {body_glass}");
                    if header_px > 0 {
                        assert!(header_glass > 400, "{label}: header glass {header_glass}");
                    }
                    let min_opaque = if view == View::Settings { 6000 } else { 20000 }; // root rows are plain light text (no pill fills)
                    assert!(opaque_px > min_opaque, "{label}: controls/icons/text must paint solid pixels ({opaque_px})");
                    // Never white: sample body background point between thumbnails (right margin band x = w - 8, y = h - 30).
                    let probe = composed[((h - 30) * w + (w - 8)) as usize] & 0x00FF_FFFF;
                    assert_ne!(probe, 0x00FF_FFFF);
                    // Header band center-right away from title text is also tinted glass, not white.
                    let hp = composed[(20 * w + (w - 12)) as usize] & 0x00FF_FFFF;
                    assert_ne!(hp, 0x00FF_FFFF);
                    if let Some(dir) = &shot_dir {
                        write_bmp(dir, &format!("{label}.bmp"), w, h, &composed);
                    }
                    drop(c); // Canvas Drop restores/selects/keeps DIB
                }
            }

            // 2) Non-per-pixel solid/darkened-accent fallback path (never white, header strip drawn).
            let mut f = make_dib(w, h);
            draw::fill(f.dc, rc(0, 0, w, h), body_tint);
            draw::fill(f.dc, rc(0, 0, w, base_header_px), header_tint);
            let m = Model::from_person(Start81Personalization { pattern: start81::pattern_for_preview(20_501).unwrap(), background: 0x0000_85BD, accent: 0x0000_C8F5, desktop: false, blur_only: false }, View::Personalize);
            let mut items = Vec::new();
            paint_content(f.dc, w, h, scale, &m, Hit::None, 0, &mut items);
            GdiFlush();
            let px = std::slice::from_raw_parts(f.bits, (w * h) as usize);
            let swap_rb = |v: u32| ((v & 255) << 16) | (v & 0xFF00) | ((v >> 16) & 255);
            assert_eq!(px[20 * w as usize + 12] & 0x00FF_FFFF, swap_rb(header_tint) & 0x00FF_FFFF, "nonblur header band present");
            let mut distinct = std::collections::HashSet::new();
            for y in (0..h).step_by(7) {
                for x in (0..w).step_by(5) {
                    distinct.insert(px[y as usize * w as usize + x as usize] & 0x00FF_FFFF);
                }
            }
            assert!(distinct.len() > 120, "fallback render too sparse: {} colors", distinct.len());
            assert_ne!(px[10 * w as usize + (w as usize / 2)], 0x00FF_FFFF);
            if let Some(dir) = &shot_dir {
                write_bmp(dir, "personalize_nonblur_fallback.bmp", w, h, px);
            }
            free_dib(&mut f);
            EN_PREVIEW_LABELS.set(false);
            ReleaseDC(null_mut(), screen_dc);
        }
    }
}

#[cfg(test)]
mod phase4_tests {
    use super::*;
    use std::{ffi::c_void, path::PathBuf};

    fn overlaps(a: &RECT, b: &RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    #[test]
    fn context_items_quick_grid_and_command_mappings_are_exact_and_side_effect_free() {
        assert_eq!(settings_context(false, false), Ctx::Desktop);
        assert_eq!(settings_context(true, false), Ctx::Start);
        assert_eq!(settings_context(false, true), Ctx::Start);
        assert_eq!(settings_context(true, true), Ctx::Start);

        set_en_preview_labels(true);
        assert_eq!(root_items(Ctx::Start), &[RootItem::Personalize, RootItem::Tiles, RootItem::Help]);
        assert_eq!(
            root_items(Ctx::Start).iter().map(|&i| root_item_label(i)).collect::<Vec<_>>(),
            ["Personalize", "Tiles", "Help"]
        );
        assert_eq!(
            root_items(Ctx::Desktop),
            &[RootItem::ControlPanel, RootItem::Personalization, RootItem::PcInfo, RootItem::Help]
        );
        assert_eq!(
            root_items(Ctx::Desktop).iter().map(|&i| root_item_label(i)).collect::<Vec<_>>(),
            ["Control Panel", "Personalization", "PC info", "Help"]
        );
        assert_eq!(ctx_label(Ctx::Start), "Start");
        assert_eq!(ctx_label(Ctx::Desktop), "Desktop");

        assert_eq!(root_action(RootItem::ControlPanel), RootAction::Program("control.exe", &[]));
        assert_eq!(root_action(RootItem::Personalization), RootAction::View(View::Personalize));
        assert_eq!(root_action(RootItem::PcInfo), RootAction::Program("control.exe", &["/name", "Microsoft.System"]));
        assert_eq!(root_action(RootItem::Personalize), RootAction::View(View::Personalize));
        assert_eq!(root_action(RootItem::Tiles), RootAction::View(View::Tiles));
        assert_eq!(root_action(RootItem::Help), RootAction::OpenUri(r"C:\Windows\Help"));

        assert_eq!(
            QUICK_ITEMS,
            [QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen, QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard]
        );
        assert_eq!(quick_action_kind(QuickItem::Wifi), QuickActionKind::NetworksSubpage);
        assert_eq!(quick_action_kind(QuickItem::Volume), QuickActionKind::VolumePopup);
        assert_eq!(quick_action_kind(QuickItem::Screen), QuickActionKind::BrightnessPopup);
        assert_eq!(quick_action_kind(QuickItem::Notifications), QuickActionKind::NotificationsPane);
        assert_eq!(quick_action_kind(QuickItem::Power), QuickActionKind::PowerPopup);
        assert_eq!(quick_action_kind(QuickItem::Keyboard), QuickActionKind::TouchKeyboard);

        let q = quick_labels("Pang O-Guy 2.4", 78);
        assert_eq!(q, ["Pang O-Guy 2.4", "78", "Screen", "Notifications", "Power", "Keyboard"]);
        let q_off = quick_labels("   ", 0);
        assert_eq!(q_off[0], "Networks");
        assert_eq!(q_off[1], "0");
        assert_eq!(quick_labels("X", -1)[1], "--");

        assert!(winrust_settings_path().ends_with(r"\rust-settings\rust-settings.exe"));
        assert_eq!(winrust_settings_args(), ["personalization"]);
        assert!(winrust_settings_args()[0].contains("personal"), "matches rust-settings PAGE_KEYS personal page");
        assert_eq!(NETWORK_SETTINGS_URI, "ms-settings:network-wifi");
        set_en_preview_labels(false);
    }

    #[test]
    fn tiles_flags_defaults_text_roundtrip_and_start_hooks_are_pure() {
        assert_eq!(
            TilesFlags::DEFAULT,
            TilesFlags {
                more_tiles: false,
                more_apps: true,
                admin_tools: true,
                desktop_wallpaper_only: false,
                launch_anim: true,
                press_tilt: true,
                staggered_flips: true,
                livetile_3d: true,
            }
        );
        assert_eq!(parse_tiles_flags(""), TilesFlags::DEFAULT);
        assert_eq!(
            parse_tiles_flags("more_tiles=1\nmore_apps=0\nadmin_tools=0\ndesktop_wallpaper_only=1\nlaunch_anim=0\npress_tilt=0\nstaggered_flips=0\nlivetile_3d=0\n"),
            TilesFlags {
                more_tiles: true,
                more_apps: false,
                admin_tools: false,
                desktop_wallpaper_only: true,
                launch_anim: false,
                press_tilt: false,
                staggered_flips: false,
                livetile_3d: false,
            }
        );
        assert_eq!(parse_tiles_flags(" more_tiles = 1 \n"), TilesFlags { more_tiles: true, ..TilesFlags::DEFAULT });
        for bits in 0..=255u8 {
            let f = TilesFlags {
                more_tiles: bits & 1 != 0,
                more_apps: bits & 2 != 0,
                admin_tools: bits & 4 != 0,
                desktop_wallpaper_only: bits & 8 != 0,
                launch_anim: bits & 16 != 0,
                press_tilt: bits & 32 != 0,
                staggered_flips: bits & 64 != 0,
                livetile_3d: bits & 128 != 0,
            };
            assert_eq!(parse_tiles_flags(&format_tiles_flags(f)), f);
        }
        let mut f = TilesFlags::DEFAULT;
        assert!(toggle_tile_flag(&mut f, 0));
        assert!(!toggle_tile_flag(&mut f, 1));
        assert!(!toggle_tile_flag(&mut f, 2));
        assert!(toggle_tile_flag(&mut f, 3));
        assert!(!toggle_tile_flag(&mut f, 4));
        assert!(!toggle_tile_flag(&mut f, 5));
        assert!(!toggle_tile_flag(&mut f, 6));
        assert!(!toggle_tile_flag(&mut f, 7));
        assert!(!toggle_tile_flag(&mut f, 9));
        assert_eq!(
            f,
            TilesFlags {
                more_tiles: true,
                more_apps: false,
                admin_tools: false,
                desktop_wallpaper_only: true,
                launch_anim: false,
                press_tilt: false,
                staggered_flips: false,
                livetile_3d: false,
            }
        );
        assert_eq!(
            (tile_flag(f, 0), tile_flag(f, 1), tile_flag(f, 2), tile_flag(f, 3), tile_flag(f, 4), tile_flag(f, 5), tile_flag(f, 6), tile_flag(f, 7)),
            (true, false, false, true, false, false, false, false)
        );

        assert_eq!(apps_row_pitch(true), 38);
        assert_eq!(apps_row_pitch(false), 46);
        assert!(apps_row_pitch(false) > apps_row_pitch(true));
        assert_eq!(tile_grid(false), (80, 10));
        assert_eq!(tile_grid(true), (58, 4));
        assert!(tile_grid(true).0 * 16 < tile_grid(false).0 * 16, "more_tiles fits more tile rows");
        assert_eq!(group_cell_cols(false), 6); // 3 medium tiles per row by default
        assert_eq!(group_cell_cols(true), 8); // 4 medium tiles per row with Show more tiles

        assert!(is_admin_tool_path(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Administrative Tools\compmgmt.msc"));
        assert!(is_admin_tool_path(r"Administrative Tools\services.msc"));
        assert!(!is_admin_tool_path(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\System Tools\notepad.lnk"));
        assert!(!is_admin_tool_path(r"C:\Windows\System32\notepad.exe"));

        for scale in [1.0f32, 1.5f32] {
            let l = |v: i32| (v as f32 * scale).round() as i32;
            let tr = rc(l(100), l(200), l(148), l(222));
            let off = switch_thumb_rect(tr, false);
            let on = switch_thumb_rect(tr, true);
            assert!(off.left >= tr.left && off.right < on.left && on.right <= tr.right);
            assert!(off.top >= tr.top && off.bottom <= tr.bottom);
            assert!(off.bottom - off.top >= 8, "thumb has comfortable height");
        }
    }

    #[test]
    fn rounded_switch_thumb_progress_and_wheel_target_are_monotonic_and_clamped() {
        let tr = rc(100, 50, 148, 72);
        let (a0, b0) = (switch_thumb_rect_t(tr, 0.0), switch_thumb_rect(tr, false));
        assert!((a0.left, a0.top, a0.right, a0.bottom) == (b0.left, b0.top, b0.right, b0.bottom));
        let (a1, b1) = (switch_thumb_rect_t(tr, 1.0), switch_thumb_rect(tr, true));
        assert!((a1.left, a1.top, a1.right, a1.bottom) == (b1.left, b1.top, b1.right, b1.bottom));
        let mut prev = switch_thumb_rect_t(tr, 0.0).left;
        for k in 1..=20 {
            let l = switch_thumb_rect_t(tr, k as f32 / 20.0).left;
            assert!(l >= prev && l > switch_thumb_rect_t(tr, 0.0).left - 1);
            assert!(switch_thumb_rect_t(tr, k as f32 / 20.0).right <= tr.right);
            prev = l;
        }
        // Thumb progresses and settles in ~160ms at 16ms frames, and reverses without overshoot.
        let mut t = 0.0f32;
        let mut frames = 0;
        loop {
            let (nt, moving) = switch_progress_step(t, 1.0, 16.0);
            t = nt;
            frames += 1;
            assert!(t <= 1.0 && t >= 0.0);
            if !moving { break; }
            assert!(frames < 120);
        }
        assert_eq!(t, 1.0);
        assert_eq!(wheel_target_next(10.0, 50.0, 200.0), 60.0);
        assert_eq!(wheel_target_next(10.0, -50.0, 200.0), 0.0);
        assert_eq!(wheel_target_next(180.0, 50.0, 200.0), 200.0);
    }

    #[test]
    fn root_tiles_networks_geometries_nonoverlap_and_hit_where_painted() {
        for (scale, w, h) in [(1.0f32, 324i32, 720i32), (1.5f32, 486i32, 1080i32)] {
            for ctx in [Ctx::Start, Ctx::Desktop] {
                let mut items = Vec::new();
                let meta = geometry(scale, w, h, View::Settings, ctx, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut items);
                assert_eq!(meta.header_h, 0, "root Settings has no separate header band");
                assert_eq!(items.len(), root_items(ctx).len() + quick_slots().len() + 2);
                for (i, &(ri, rh)) in items.iter().enumerate() {
                    assert!(ri.left >= 0 && ri.right <= w && ri.top >= 0 && ri.bottom <= h);
                    let cx = (ri.left + ri.right) / 2;
                    let cy = (ri.top + ri.bottom) / 2;
                    assert_eq!(hit_at(&items, &meta, cx, cy), rh, "root item {rh:?} center hit mismatch");
                    for &(rj, _) in items.iter().skip(i + 1) {
                        assert!(!overlaps(&ri, &rj), "root {ctx:?} item {i} overlaps another");
                    }
                }
                // Column placement of quick icons: Volume is middle column of row 0, Screen rightmost, Power middle of row 1.
                let vol = find_item(&items, Hit::Quick(QuickItem::Volume)).unwrap();
                let scr = find_item(&items, Hit::Quick(QuickItem::Screen)).unwrap();
                let pwr = find_item(&items, Hit::Quick(QuickItem::Power)).unwrap();
                assert!(scr.left > vol.left && (vol.left + vol.right) / 2 < (scr.left + scr.right) / 2);
                assert_eq!((vol.left + vol.right) / 2, (pwr.left + pwr.right) / 2, "Power sits in Volume's column");
            }

            let mut ti = Vec::new();
            let tm = geometry(scale, w, h, View::Tiles, Ctx::Start, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut ti);
            assert_eq!(tm.header_h, (76.0 * scale).round() as i32);
            let back = find_item(&ti, Hit::Back).unwrap();
            assert_eq!(hit_at(&ti, &tm, (back.left + back.right) / 2, (back.top + back.bottom) / 2), Hit::Back);
            for i in 0..3 {
                let r = find_item(&ti, Hit::TileToggle(i)).unwrap();
                assert!(r.top >= tm.body_top);
                assert_eq!(hit_at(&ti, &tm, r.left + 8, (r.top + r.bottom) / 2), Hit::TileToggle(i));
                let sr = tile_switch_rect(scale, w - (18.0 * scale).round() as i32, r.top, 26);
                assert!(sr.left > r.left && sr.right < r.right, "switch sits inside its row width");
            }
            let tnames = find_item(&ti, Hit::TileNamesToggle).unwrap();
            assert_eq!(hit_at(&ti, &tm, tnames.left + 8, (tnames.top + tnames.bottom) / 2), Hit::TileNamesToggle);
            let tround = find_item(&ti, Hit::TileRoundToggle).unwrap();
            if tround.bottom <= tm.body_bottom {
                assert_eq!(hit_at(&ti, &tm, tround.left + 8, (tround.top + tround.bottom) / 2), Hit::TileRoundToggle);
            }
            let clr = find_item(&ti, Hit::ClearTiles).unwrap();
            if clr.bottom <= tm.body_bottom {
                assert_eq!(hit_at(&ti, &tm, (clr.left + clr.right) / 2, (clr.top + clr.bottom) / 2), Hit::ClearTiles);
            } else {
                let mut ti_s = Vec::new();
                let tm_s = geometry(scale, w, h, View::Tiles, Ctx::Start, 0, clr.bottom - tm.body_bottom + 20, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut ti_s);
                let clr_s = find_item(&ti_s, Hit::ClearTiles).unwrap();
                assert_eq!(hit_at(&ti_s, &tm_s, (clr_s.left + clr_s.right) / 2, (clr_s.top + clr_s.bottom) / 2), Hit::ClearTiles);
            }
            for (i, &(a, ah)) in ti.iter().enumerate() {
                if ah != Hit::Back {
                    assert!(!overlaps(&back, &a));
                }
                for &(b, _) in ti.iter().skip(i + 1) {
                    assert!(!overlaps(&a, &b), "Tiles items {i} overlap");
                }
            }

            NET_ROWS.with_borrow_mut(|n| {
                n.clear();
                for i in 0..5 {
                    n.push(NetRow { ssid: format!("Net {i}"), q: 80, connected: i == 0, secure: i != 4 });
                }
            });
            let mut ni = Vec::new();
            let nm = geometry(scale, w, h, View::Networks, Ctx::Start, 5, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut ni);
            assert_eq!(hit_at(&ni, &nm, w / 2, nm.body_top + (34.0 * scale).round() as i32), Hit::WifiToggle);
            NET_DETAIL.with_borrow_mut(|d| *d = Some(NetDetail {
                ssid: "Net 1".to_string(), connected: false, secure: true, has_profile: false, auto_connect: true, pass: String::new(), show_pass: false, note: String::new(),
            }));
            let mut di = Vec::new();
            let _ = geometry(scale, w, h, View::Networks, Ctx::Start, 5, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut di);
            for (i, &(a, _)) in di.iter().enumerate() {
                for &(b, _) in di.iter().skip(i + 1) {
                    assert!(!overlaps(&a, &b), "Inline Networks items {i} overlap");
                }
            }
            let r1 = find_item(&di, Hit::NetRow(1)).unwrap();
            let r2 = find_item(&di, Hit::NetRow(2)).unwrap();
            let au = find_item(&di, Hit::NetAuto).unwrap();
            let pw = find_item(&di, Hit::NetPass).unwrap();
            let cr = find_item(&di, Hit::NetConn).unwrap();
            let dr = find_item(&di, Hit::NetDisc).unwrap();
            assert!(r1.bottom < au.top, "checkbox must sit directly below the selected row");
            assert!(au.bottom <= pw.top && pw.bottom <= cr.top, "checkbox above password above buttons");
            assert_eq!(cr.top, dr.top, "Connect and Disconnect must be in the same row");
            assert_eq!(cr.bottom, dr.bottom);
            assert!(cr.right < dr.left, "Connect left of Disconnect");
            assert!(cr.bottom < r2.top, "inline controls must sit above the next network row");
            NET_DETAIL.with_borrow_mut(|d| *d = None);
            for (i, &(a, _)) in ni.iter().enumerate() {
                for &(b, _) in ni.iter().skip(i + 1) {
                    assert!(!overlaps(&a, &b), "Networks items {i} overlap");
                }
            }
            let r0 = find_item(&ni, Hit::NetRow(0)).unwrap();
            assert_eq!(hit_at(&ni, &nm, (r0.left + r0.right) / 2, (r0.top + r0.bottom) / 2), Hit::NetRow(0));
            NET_ROWS.with_borrow_mut(|n| n.clear());
        }
    }

    // ---- Offscreen compositor (pure pixel math over a simulated desktop; never reads the screen) ----

    unsafe fn solid_dib_canvas(dc: HDC, w: i32, h: i32) -> Option<glass::Canvas> {
        glass::Canvas::new(dc, w, h)
    }

    fn write_bmp_w32(path: &PathBuf, name: &str, w: i32, h: i32, premul_or_rgb: &[u32]) {
        std::fs::create_dir_all(path).ok();
        let (wu, hu) = (w as usize, h as usize);
        let mut buf = Vec::with_capacity(54 + wu * hu * 4);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(54u32 + (wu * hu * 4) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]);
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&(-h).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&((wu * hu * 4) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 16]);
        for &p in premul_or_rgb {
            let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
            buf.extend_from_slice(&((r << 16) | (g << 8) | b).to_le_bytes());
        }
        std::fs::write(path.join(format!("{name}.bmp")), buf).ok();
    }

    /// Builds an opaque BGRA backdrop of simulated purple 8.1 wallpaper (diagonal ribbons, no external artwork).
    fn synthetic_purple_wallpaper(w: i32, h: i32, accent_rgb: (u32, u32, u32)) -> Vec<u32> {
        let (ar, ag, ab) = accent_rgb;
        let mut out = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let band = (((x as f32 * 0.0016 + (y as f32 * 0.0031) * (1.0 + (y as f32 / h as f32))).sin() + 1.0) * 0.5) as f32;
                let shade = 0.32 + 0.55 * band * band;
                let r = (ar as f32 * shade).min(255.0) as u32;
                let g = (ag as f32 * shade).min(255.0) as u32;
                let b = (ab as f32 * shade).min(255.0) as u32;
                out[(y * w + x) as usize] = (r << 16) | (g << 8) | b;
            }
        }
        out
    }

    fn composite_premul(dst: &mut [u32], sw: i32, sh: i32, overlay_premul: &[u32], ow: i32, oh: i32, dx: i32, dy: i32) {
        for oy in 0..oh {
            let ty = dy + oy;
            if ty < 0 || ty >= sh {
                continue;
            }
            for ox in 0..ow {
                let tx = dx + ox;
                if tx < 0 || tx >= sw {
                    continue;
                }
                let p = overlay_premul[(oy * ow + ox) as usize];
                let a = (p >> 24) & 255;
                let inv = 255 - a;
                let di = (ty * sw + tx) as usize;
                let d = dst[di];
                let r = (((p >> 16) & 255) + ((d >> 16 & 255) * inv / 255)).min(255);
                let g = (((p >> 8) & 255) + ((d >> 8 & 255) * inv / 255)).min(255);
                let b = ((p & 255) + ((d & 255) * inv / 255)).min(255);
                dst[di] = (r << 16) | (g << 8) | b;
            }
        }
    }

    #[test]
    fn offscreen_phase4_settings_tiles_networks_and_composed_popup_scenes_render_on_glass() {
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, std::ptr::null_mut()), 0);
            set_en_preview_labels(true);
            let shot_dir = std::env::var_os("WINRUST_CHARMS_SHOT_DIR").map(PathBuf::from);
            let scale = 1.5f32;
            let (pw, ph) = (486i32, 1080i32); // sc(324) x sc(720) at 150%
            let (sw, sh) = (1920i32, 1080i32);
            let accent = 0x00B4_1746; // #4617B4 purple (COLORREF)
            let accent_hex = start81::person_snapshot().accent;
            let _ = accent_hex;
            let body_tint = style::pal().bg;
            let header_tint = body_tint;
            let body_a = glass::panel_glass_alpha();
            let header_a = body_a;
            let header_px = (HEADER_L as f32 * scale).round() as i32;

            QUICK_STATUS.with_borrow_mut(|q| *q = ("Pang O-Guy 2.4".to_string(), 85, 78));
            NET_ROWS.with_borrow_mut(|n| {
                *n = vec![
                    NetRow { ssid: "Pang O-Guy 2.4".to_string(), q: 92, connected: true, secure: true },
                    NetRow { ssid: "Bordbar".to_string(), q: 70, connected: false, secure: true },
                    NetRow { ssid: "[LG_Refrigerator]5380".to_string(), q: 52, connected: false, secure: false },
                    NetRow { ssid: "alireza1".to_string(), q: 44, connected: false, secure: true },
                    NetRow { ssid: "TP-LINK_A2E890".to_string(), q: 78, connected: false, secure: true },
                ];
            });

            let person = Start81Personalization {
                pattern: start81::pattern_for_preview(22_001).unwrap_or(Start81Personalization::DEFAULT.pattern),
                background: 0x0063_162F,
                accent,
                desktop: false,
                blur_only: false,
            };

            // Render pane premultiplied pixels for a given view/context (pure Canvas, no window).
            let render_pane = |view: View, ctx: Ctx, tiles: TilesFlags, hot: Hit| -> Vec<u32> {
                let screen_dc = GetDC(null_mut());
                let mut c = solid_dib_canvas(screen_dc, pw, ph).expect("canvas for pane preview");
                ReleaseDC(null_mut(), screen_dc);
                draw::fill(c.dc, rc(0, 0, pw, ph), body_tint);
                if view != View::Settings {
                    draw::fill(c.dc, rc(0, 0, pw, header_px), header_tint);
                }
                c.snapshot();
                let mut m = Model::from_person(person, view);
                m.ctx = ctx;
                m.tiles = tiles;
                m.wifi_on = true;
                let mut items = Vec::new();
                paint_content(c.dc, pw, ph, scale, &m, hot, 0, &mut items);
                let header_y = if view == View::Settings { 0 } else { header_px };
                let header_alpha = if view == View::Settings { body_a } else { header_a };
                c.matte_tinted(body_a, body_tint, header_y, header_alpha);
                let px = c.raw_pixels();
                drop(c);
                px
            };

            // Render a floating card's premultiplied pixels (pure Canvas, no window).
            let render_card = |mode: CardMode, pct: i32, hot: i32| -> (Vec<u32>, i32, i32) {
                let (wl, hl) = super::qcards::card_logical_size(mode);
                let cw = (wl as f32 * scale).round() as i32;
                let ch = (hl as f32 * scale).round() as i32;
                let ctint = winaccent::dark_accent_surface(accent, 0.42);
                let screen_dc = GetDC(null_mut());
                let mut c = glass::Canvas::new(screen_dc, cw, ch).expect("canvas for card preview");
                ReleaseDC(null_mut(), screen_dc);
                draw::fill(c.dc, rc(0, 0, cw, ch), ctint);
                c.snapshot();
                super::qcards::paint_card_content(c.dc, cw, ch, scale, mode, pct, accent, hot);
                c.matte_tinted(body_a.max(228), ctint, 0, body_a.max(228));
                let px = c.raw_pixels();
                drop(c);
                (px, cw, ch)
            };

            let bg_wall = synthetic_purple_wallpaper(sw, sh, (0x46, 0x17, 0xB4));
            let compose_scene = |pane_px: &[u32], card: Option<(Vec<u32>, i32, i32, RECT)>, name: &str| {
                let mut full = bg_wall.clone();
                composite_premul(&mut full, sw, sh, pane_px, pw, ph, sw - pw, 0);
                if let Some((cpx, cw, ch, r)) = card {
                    composite_premul(&mut full, sw, sh, &cpx, cw, ch, r.left, r.top);
                }
                // Assert never a white pane body at right margin point.
                let probe = full[((sh - 60) * sw + (sw - 20)) as usize] & 0x00FF_FFFF;
                assert_ne!(probe, 0x00FF_FFFF, "{name}: scene pane background must not be white");
                if let Some(dir) = &shot_dir {
                    write_bmp_w32(dir, name, sw, sh, &full);
                }
            };

            let pane_root_start = render_pane(View::Settings, Ctx::Start, TilesFlags::DEFAULT, Hit::None);
            let pane_root_desktop = render_pane(View::Settings, Ctx::Desktop, TilesFlags::DEFAULT, Hit::None);
            let pane_tiles = render_pane(View::Tiles, Ctx::Start, TilesFlags::DEFAULT, Hit::TileToggle(1));
            let pane_networks = render_pane(View::Networks, Ctx::Start, TilesFlags::DEFAULT, Hit::None);
            NET_DETAIL.with_borrow_mut(|d| *d = Some(NetDetail {
                ssid: "Pang O-Guy 2.4".to_string(), connected: true, secure: true, has_profile: true, auto_connect: true, pass: String::new(), show_pass: false, note: String::new(),
            }));
            let pane_net_detail = render_pane(View::Networks, Ctx::Start, TilesFlags::DEFAULT, Hit::None);
            NET_DETAIL.with_borrow_mut(|d| *d = Some(NetDetail {
                ssid: "Bordbar".to_string(), connected: false, secure: true, has_profile: false, auto_connect: false, pass: "hunter2".to_string(), show_pass: false, note: String::new(),
            }));
            let pane_net_connect = render_pane(View::Networks, Ctx::Start, TilesFlags::DEFAULT, Hit::None);
            NET_DETAIL.with_borrow_mut(|d| *d = None);

            assert!(pane_root_start.iter().filter(|&&p| p >> 24 == 255).count() > 6000, "text/icons on root painted opaque");
            assert!(pane_root_start.iter().filter(|&&p| p >> 24 < 255).count() > (pw * ph) as usize / 3, "majority of root stays glass");
            assert_ne!(pane_root_start[(ph - 60) as usize * pw as usize + (pw - 12) as usize] >> 24, 255, "glass behind content stays translucent");

            if let Some(dir) = &shot_dir {
                write_bmp_w32(dir, "pane_settings_root_start_glass", pw, ph, &pane_root_start);
                write_bmp_w32(dir, "pane_settings_root_desktop_glass", pw, ph, &pane_root_desktop);
                write_bmp_w32(dir, "pane_tiles_subpage_glass", pw, ph, &pane_tiles);
                write_bmp_w32(dir, "pane_networks_subpage_glass", pw, ph, &pane_networks);
                write_bmp_w32(dir, "pane_networks_inline_connected_glass", pw, ph, &pane_net_detail);
                write_bmp_w32(dir, "pane_networks_inline_new_glass", pw, ph, &pane_net_connect);
            }

            // Compose popup cards using the exact production card_window_rect helper on a 1920x1080 pane.
            let pane_screen = rc(sw - pw, 0, sw, sh);
            let mut geom_items = Vec::new();
            geometry(scale, pw, ph, View::Settings, Ctx::Start, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut geom_items);

            let to_screen = |r: RECT| rc(pane_screen.left + r.left, pane_screen.top + r.top, pane_screen.left + r.right, pane_screen.top + r.bottom);
            let vol_cell = find_item(&geom_items, Hit::Quick(QuickItem::Volume)).unwrap();
            let vol_rect = super::qcards::card_window_rect(CardMode::Volume, scale, to_screen(vol_cell), pane_screen);
            let vol_cell_s = to_screen(vol_cell);
            assert!(vol_rect.left >= pane_screen.left && vol_rect.right <= pane_screen.right, "volume card horizontally inside pane");
            assert!(vol_rect.bottom < vol_cell_s.top, "volume card above its icon inside pane");
            let (vc_px, vc_w, vc_h) = render_card(CardMode::Volume, 78, 0);
            compose_scene(&pane_root_start, Some((vc_px, vc_w, vc_h, vol_rect)), "scene_volume_card_beside_pane");

            let scr_cell = find_item(&geom_items, Hit::Quick(QuickItem::Screen)).unwrap();
            let scr_rect = super::qcards::card_window_rect(CardMode::Brightness, scale, to_screen(scr_cell), pane_screen);
            assert!(scr_rect.right <= pane_screen.right && scr_rect.bottom < to_screen(scr_cell).top, "brightness card inside pane above its icon");
            let (sc_px, sc_w, sc_h) = render_card(CardMode::Brightness, 62, 0);
            compose_scene(&pane_root_start, Some((sc_px, sc_w, sc_h, scr_rect)), "scene_screen_card_beside_pane");

            let pwr_cell = find_item(&geom_items, Hit::Quick(QuickItem::Power)).unwrap();
            let pwr_rect = super::qcards::card_window_rect(CardMode::Power, scale, to_screen(pwr_cell), pane_screen);
            assert!(pwr_rect.left >= pane_screen.left && pwr_rect.right <= pane_screen.right && pwr_rect.bottom < to_screen(pwr_cell).top, "power card inside pane above its icon");
            let (pc_px, pc_w, pc_h) = render_card(CardMode::Power, 0, 1);
            compose_scene(&pane_root_start, Some((pc_px, pc_w, pc_h, pwr_rect)), "scene_power_card_beside_pane");

            compose_scene(&pane_root_start, None, "scene_settings_root_start_glass");
            compose_scene(&pane_root_desktop, None, "scene_settings_root_desktop_glass");
            compose_scene(&pane_tiles, None, "scene_tiles_subpage_glass");
            compose_scene(&pane_networks, None, "scene_networks_subpage_glass");

            // Non-blur fallback for root Settings (darkened accent fill, never white).
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = pw;
            bmi.bmiHeader.biHeight = -ph;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut c_void = null_mut();
            let hbmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!hbmp.is_null() && !bits.is_null());
            let dc = CreateCompatibleDC(null_mut());
            let old = SelectObject(dc, hbmp as _);
            draw::fill(dc, rc(0, 0, pw, ph), body_tint);
            let mut m = Model::from_person(person, View::Settings);
            m.ctx = Ctx::Desktop;
            let mut items = Vec::new();
            paint_content(dc, pw, ph, scale, &m, Hit::Root(RootItem::PcInfo), 0, &mut items);
            GdiFlush();
            let raw = std::slice::from_raw_parts(bits as *const u32, (pw * ph) as usize);
            let swap_rb = |v: u32| ((v & 255) << 16) | (v & 0xFF00) | ((v >> 16) & 255);
            assert_eq!(raw[20 * pw as usize + (pw - 12) as usize] & 0x00FF_FFFF, swap_rb(body_tint) & 0x00FF_FFFF);
            assert_ne!(raw[20 * pw as usize + (pw - 12) as usize] & 0x00FF_FFFF, 0x00FF_FFFF);
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(hbmp as _);

            NET_ROWS.with_borrow_mut(|n| n.clear());
            set_en_preview_labels(false);
        }
    }
}

#[cfg(test)]
mod net_pane_layout_tests {
    use super::*;

    #[test]
    fn list_and_detail_rows_are_ordered_and_never_overlap() {
        let flags = [true, false, false, false];
        let plain = net_list_plan(&flags, None);
        assert_eq!(plain.tops[0], 78);
        assert!(plain.label_y.is_some());
        let expanded = net_list_plan(&flags, Some((1, true, false)));
        assert_eq!(expanded.tops[0], plain.tops[0]);
        assert!(expanded.tops[1] == plain.tops[1], "row before selected stays put");
        let au = expanded.inline_auto.unwrap();
        let pw = expanded.inline_pass.unwrap();
        let cr = expanded.inline_conn.unwrap();
        assert!(au.0 >= expanded.tops[1] + expanded.heights[1], "inline controls start below row");
        assert!(au.1 <= pw.0 && pw.1 <= cr.0);
        assert!(cr.1 <= expanded.tops[2], "next row pushed below inline controls");
        assert!(expanded.link_y > expanded.tops[3]);
    }
}

#[cfg(test)]
mod pre_pgo_feature_tests {
    use super::*;

    fn overlaps(a: &RECT, b: &RECT) -> bool {
        a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
    }

    #[test]
    fn custom_quick_slots_reducers_and_persistence_text_are_pure_and_exact() {
        assert_eq!(QUICK_ITEMS, [QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen, QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard]);
        assert_eq!(QUICK_POOL.len(), 14);
        for &q in &QUICK_POOL {
            assert_eq!(quick_from_token(quick_token(q)), Some(q));
        }
        let def_txt = format_quick_slots(&QUICK_ITEMS);
        assert_eq!(def_txt, "wifi,volume,screen,notifications,power,keyboard");
        assert_eq!(parse_quick_slots(&def_txt), Some(QUICK_ITEMS.to_vec()));

        let custom = [QuickItem::Bluetooth, QuickItem::Airplane, QuickItem::NightLight, QuickItem::EnergySaver, QuickItem::Hotspot, QuickItem::Wifi];
        let txt = format_quick_slots(&custom);
        assert_eq!(parse_quick_slots(&txt), Some(custom.to_vec()));
        assert_eq!(parse_quick_slots("BLUETOOTH, bluetooth wifi, ??? power\n"), Some(vec![QuickItem::Bluetooth, QuickItem::Wifi, QuickItem::Power]));
        assert_eq!(parse_quick_slots("??? ---"), None);
        assert_eq!(parse_quick_slots(""), None);
        let many = "wifi,volume,screen,notifications,power,keyboard,bluetooth,airplane,energy,night,hotspot,project";
        assert_eq!(parse_quick_slots(many).unwrap().len(), MAX_QUICK_SLOTS);

        let mut s = QUICK_ITEMS.to_vec();
        assert!(quick_slots_add(&mut s, QuickItem::Bluetooth), "7th button (e.g. Bluetooth) can be added directly to default 6");
        assert_eq!(s.len(), 7);
        assert!(!quick_slots_add(&mut s, QuickItem::Bluetooth), "no duplicate buttons on the grid");
        for q in [QuickItem::Airplane, QuickItem::NightLight] {
            assert!(quick_slots_add(&mut s, q));
        }
        assert_eq!(s.len(), MAX_QUICK_SLOTS);
        assert!(!quick_slots_add(&mut s, QuickItem::Project), "cannot exceed 9 slots");
        assert!(quick_slots_remove(&mut s, QuickItem::Volume));
        assert_eq!(s.len(), 8);
        let mut ord = vec![QuickItem::Wifi, QuickItem::Volume, QuickItem::Bluetooth];
        assert!(quick_slots_move(&mut ord, 2, -1), "move Bluetooth up one position");
        assert_eq!(ord, vec![QuickItem::Wifi, QuickItem::Bluetooth, QuickItem::Volume]);
        assert!(!quick_slots_move(&mut ord, 0, -1), "first item cannot move above top");
        assert!(!quick_slots_move(&mut ord, 2, 1), "last item cannot move below bottom");
        assert!(quick_slots_move(&mut ord, 0, 1), "move first item down one step");
        assert_eq!(ord, vec![QuickItem::Bluetooth, QuickItem::Wifi, QuickItem::Volume]);
        assert!(!quick_slots_move(&mut ord, 9, 1), "out-of-bounds move is a no-op");
        while s.len() > 1 {
            let first = s[0];
            assert!(quick_slots_remove(&mut s, first));
        }
        let last_item = s[0];
        assert!(!quick_slots_remove(&mut s, last_item), "last remaining button is never removed");

        // Shared-action mapping matches the exact topbar Quick 9-tile indices.
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::Bluetooth)), Some(1));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::Airplane)), Some(2));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::Accessibility)), Some(3));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::EnergySaver)), Some(4));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::LiveCaptions)), Some(5));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::Hotspot)), Some(6));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::NightLight)), Some(7));
        assert_eq!(topbar_tile_for(quick_action_kind(QuickItem::Project)), Some(8));
        for &q in &QUICK_POOL {
            let k = quick_kind(q);
            assert!(!format!("{k:?}").is_empty());
        }
        assert_ne!(quick_kind(QuickItem::Bluetooth), quick_kind(QuickItem::Wifi));
        assert_ne!(quick_kind(QuickItem::Airplane), quick_kind(QuickItem::NightLight));
        for &q in &[QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen, QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard] {
            assert_eq!(topbar_tile_for(quick_action_kind(q)), None);
        }
        assert_eq!(quick_label(QuickItem::Volume, "x", 64), "64");
        assert_eq!(quick_label(QuickItem::Wifi, "", 50), lbl("Networks", t!("Сети", "Networks", ja: "ネットワーク", pt: "Redes", zh: "网络")));
    }

    #[test]
    fn editor_and_features_geometry_nonoverlap_and_labels_present() {
        set_en_preview_labels(true);
        assert_eq!(root_grid_rows(6), 2);
        assert_eq!(root_grid_rows(7), 3);
        assert_eq!(root_grid_rows(9), 3);
        assert_eq!(root_grid_rows(3), 1);

        for (scale, w, h) in [(1.0f32, 324i32, 720i32), (1.5f32, 486i32, 1080i32)] {
            for slots in [QUICK_ITEMS.to_vec(), vec![QuickItem::Wifi, QuickItem::Bluetooth, QuickItem::Airplane, QuickItem::NightLight, QuickItem::EnergySaver, QuickItem::Volume, QuickItem::Power, QuickItem::Hotspot, QuickItem::Project]] {
                let expected_rows = root_grid_rows(slots.len());
                *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = slots.clone();
                let mut root_items_out = Vec::new();
                let meta = geometry(scale, w, h, View::Settings, Ctx::Desktop, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut root_items_out);
                assert_eq!(root_items_out.len(), root_items(Ctx::Desktop).len() + slots.len() + 2);
                for (i, &(ri, rh)) in root_items_out.iter().enumerate() {
                    assert!(ri.left >= 0 && ri.right <= w && ri.top >= 0 && ri.bottom <= h);
                    for &(rj, _) in root_items_out.iter().skip(i + 1) {
                        assert!(!overlaps(&ri, &rj), "root 9-slot layout overlap between item rects");
                    }
                    assert_eq!(hit_at(&root_items_out, &meta, (ri.left + ri.right) / 2, (ri.top + ri.bottom) / 2), rh);
                }
                let _ = expected_rows;

                for view in [View::QuickActions] {
                    for scr in [0i32, 999_999i32] {
                        let mut items = Vec::new();
                        let m = geometry(scale, w, h, view, Ctx::Desktop, 0, scr, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut items);
                        assert_eq!(m.header_h, (HEADER_L as f32 * scale).round() as i32);
                        for (i, &(ri, rh)) in items.iter().enumerate() {
                            assert!(ri.left >= 0 && ri.right <= w, "item horizontally within pane");
                            for &(rj, rh2) in items.iter().skip(i + 1) {
                                if rh.is_header() || rh2.is_header() { continue; }
                                assert!(!overlaps(&ri, &rj), "{view:?} body items overlap ({}, {}, {}, {}) vs ({}, {}, {}, {})", ri.left, ri.top, ri.right, ri.bottom, rj.left, rj.top, rj.right, rj.bottom);
                            }
                            let (cx, cy) = ((ri.left + ri.right) / 2, (ri.top + ri.bottom) / 2);
                            if rh.is_header() || (cy >= m.body_top && cy < m.body_bottom) {
                                assert_eq!(hit_at(&items, &m, cx, cy), rh, "{view:?} center hit mismatch for {rh:?}");
                            }
                        }
                    }
                }

                let plan = quick_editor_plan(&slots);
                assert_eq!(plan.remove_tops.len(), slots.len());
                assert_eq!(plan.full_hint, slots.len() == MAX_QUICK_SLOTS);
                if plan.full_hint {
                    assert!(plan.add_rows.is_empty());
                } else {
                    assert_eq!(plan.add_rows.len(), QUICK_POOL.len() - slots.len());
                }
                assert!(plan.reset_top < plan.reset_bottom && plan.reset_bottom < plan.content_bottom);
            }
        }
        *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        set_en_preview_labels(false);
    }
}

#[cfg(test)]
mod k89c_preview_tests {
    use super::*;
    use std::ffi::c_void;
    use std::path::PathBuf;

    fn over_premul(dst: &mut [u32], sw: i32, sh: i32, src_premul: &[u32], ow: i32, oh: i32, dx: i32, dy: i32) {
        for oy in 0..oh {
            let ty = dy + oy;
            if ty < 0 || ty >= sh { continue; }
            for ox in 0..ow {
                let tx = dx + ox;
                if tx < 0 || tx >= sw { continue; }
                let p = src_premul[(oy * ow + ox) as usize];
                let a = (p >> 24) & 255;
                if a == 0 { continue; }
                let inv = 255 - a;
                let di = (ty * sw + tx) as usize;
                let d = dst[di];
                let r = (((p >> 16) & 255) + ((d >> 16 & 255) * inv / 255)).min(255);
                let g = (((p >> 8) & 255) + ((d >> 8 & 255) * inv / 255)).min(255);
                let b = ((p & 255) + ((d & 255) * inv / 255)).min(255);
                dst[di] = (r << 16) | (g << 8) | b;
            }
        }
    }

    fn wallpaper(w: i32, h: i32) -> Vec<u32> {
        let mut out = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let t = x as f32 / w as f32;
                let u = y as f32 / h as f32;
                let r = (28.0 + 34.0 * u + 16.0 * t) as u32;
                let g = (64.0 + 44.0 * (1.0 - u) + 12.0 * t) as u32;
                let b = (118.0 + 52.0 * (1.0 - u) + 18.0 * t) as u32;
                out[(y * w + x) as usize] = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
            }
        }
        out
    }

    unsafe fn label_strip(text: &str, w: i32, h: i32, bg_colorref: u32, fg_colorref: u32, size_px: i32, weight: i32) -> Vec<u32> {
        let screen = GetDC(null_mut());
        let bmi = {
            let mut b: windows_sys::Win32::Graphics::Gdi::BITMAPINFO = std::mem::zeroed();
            b.bmiHeader.biSize = std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            b.bmiHeader.biWidth = w;
            b.bmiHeader.biHeight = -h;
            b.bmiHeader.biPlanes = 1;
            b.bmiHeader.biBitCount = 32;
            b.bmiHeader.biCompression = BI_RGB as u32;
            b
        };
        let mut bits: *mut c_void = null_mut();
        let hbmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let dc = CreateCompatibleDC(screen);
        let old = SelectObject(dc, hbmp as _);
        ReleaseDC(null_mut(), screen);
        draw::fill(dc, rc(0, 0, w, h), bg_colorref);
        let font = CreateFontW(-size_px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, draw::wide(style::ui_face()).as_ptr());
        let of = SelectObject(dc, font);
        draw::text(dc, text, rc(6, 0, w - 6, h), fg_colorref, font, DT_LEFT);
        SelectObject(dc, of);
        DeleteObject(font as _);
        GdiFlush();
        let raw: Vec<u32> = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize).iter().map(|p| 0xFF00_0000 | (p & 0x00FF_FFFF)).collect();
        SelectObject(dc, old);
        DeleteObject(hbmp as _);
        DeleteDC(dc);
        raw
    }

    fn write_bmp_opaque(path: &PathBuf, name: &str, w: i32, h: i32, rgb_u32: &[u32]) {
        std::fs::create_dir_all(path).ok();
        let mut buf = Vec::with_capacity(54 + rgb_u32.len() * 4);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(54u32 + (rgb_u32.len() * 4) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]);
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&(-h).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes());
        buf.extend_from_slice(&[0; 24]);
        for &p in rgb_u32 {
            buf.extend_from_slice(&((p & 0x00FF_FFFF) | 0xFF00_0000).to_le_bytes());
        }
        std::fs::write(path.join(format!("{name}.bmp")), buf).ok();
    }

    unsafe fn render_settings_pane(view: View, scroll: i32, hot: Hit) -> (Vec<u32>, Vec<(RECT, Hit)>, Meta) {
        let scale = 1.5f32;
        let (w, h) = (486i32, 1080i32);
        let person = Start81Personalization { pattern: start81::pattern_for_preview(22_001).unwrap_or(Start81Personalization::DEFAULT.pattern), background: 0x0063_162F, accent: 0x00B4_1746, desktop: false, blur_only: false };
        let mut m = Model::from_person(person, view);
        m.ctx = Ctx::Desktop;
        m.wifi_on = true;
        let screen = GetDC(null_mut());
        let mut c = glass::Canvas::new(screen, w, h).expect("settings preview canvas");
        ReleaseDC(null_mut(), screen);
        draw::fill(c.dc, rc(0, 0, w, h), style::rgb(52, 86, 132)); // cool simulated blur under glass (COLORREF via style::rgb)
        c.snapshot();
        let mut items = Vec::new();
        let meta = paint_content(c.dc, w, h, scale, &m, hot, scroll, &mut items);
        c.matte(glass::panel_glass_alpha());
        let px = c.raw_pixels();
        drop(c);
        (px, items, meta)
    }

    unsafe fn render_search_pane() -> Vec<u32> {
        let s = (draw::sc(100) as f32 / 100.0).max(1.0);
        let (w, h) = ((draw::PANE_W as f32 * s).round() as i32, (720.0 * s).round() as i32);
        let sample: Vec<(Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON>, String, String)> = vec![
            (None, "Notepad".into(), "App".into()),
            (None, "notes.txt".into(), r"C:\docs".into()),
            (None, "Notebook".into(), r"C:\docs\notebook".into()),
            (None, "Photos".into(), "App".into()),
        ];
        let screen = GetDC(null_mut());
        let mut c = glass::Canvas::new(screen, w, h).expect("search preview canvas");
        ReleaseDC(null_mut(), screen);
        draw::fill(c.dc, rc(0, 0, w, h), style::rgb(52, 86, 132)); // identical simulated blur color as Settings pane
        c.snapshot();
        super::super::search::paint_search_body_into(c.dc, w, h, style::pal().accent, super::super::search::SearchScope::Everywhere, false, -1, &sample, 0, -1, 0);
        c.matte(glass::panel_glass_alpha());
        let px = c.raw_pixels();
        drop(c);
        px
    }

    unsafe fn render_qcard(mode: CardMode, pct: i32) -> (Vec<u32>, i32, i32) {
        let scale = 1.5f32;
        let (wl, hl) = super::qcards::card_logical_size(mode);
        let (w, h) = ((wl as f32 * scale).round() as i32, (hl as f32 * scale).round() as i32);
        let screen = GetDC(null_mut());
        let mut c = glass::Canvas::new(screen, w, h).expect("qcard preview canvas");
        ReleaseDC(null_mut(), screen);
        draw::fill(c.dc, rc(0, 0, w, h), style::rgb(52, 86, 132));
        c.snapshot();
        super::qcards::paint_card_content(c.dc, w, h, scale, mode, pct, style::pal().accent, 0);
        c.matte(glass::panel_glass_alpha());
        let px = c.raw_pixels();
        drop(c);
        (px, w, h)
    }

    #[test]
    fn capture_pre_pgo_design_previews() {
        let Some(dir) = std::env::var_os("WINRUST_K89C_SHOT_DIR").map(PathBuf::from) else { return };
        unsafe {
            let mut gtok: usize = 0;
            let mut gin: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
            gin.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gtok, &gin, null_mut()), 0);
            set_en_preview_labels(true);
            QUICK_STATUS.with_borrow_mut(|q| *q = ("Pang O-Guy 2.4".to_string(), 85, 78));

            let (pw, ph) = (486i32, 1080i32);
            let (w1, h1) = (30 + pw + 40 + pw + 30, 30 + 44 + 16 + ph + 28);

            // Shot 1: small edit icon on divider top-right (normal on left, hover on right) + custom 9 grid
            *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = QUICK_ITEMS.to_vec();
            let (left_px, litems, _lmeta) = render_settings_pane(View::Settings, 0, Hit::None);
            let edit_r = find_item(&litems, Hit::QuickEdit).expect("QuickEdit rect present");
            for &(ri, rh) in &litems {
                if !matches!(rh, Hit::QuickEdit) {
                    assert!(edit_r.right <= ri.left || edit_r.left >= ri.right || edit_r.bottom <= ri.top || edit_r.top >= ri.bottom, "edit icon overlaps another root item");
                }
            }
            let custom9 = vec![
                QuickItem::Wifi, QuickItem::Volume, QuickItem::Screen,
                QuickItem::Notifications, QuickItem::Power, QuickItem::Keyboard,
                QuickItem::Bluetooth, QuickItem::Airplane, QuickItem::NightLight,
            ];
            *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = custom9;
            let (right_px, ..) = render_settings_pane(View::Settings, 0, Hit::QuickEdit);
            *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();

            let mut s1 = wallpaper(w1, h1);
            over_premul(&mut s1, w1, h1, &left_px, pw, ph, 30, 90);
            over_premul(&mut s1, w1, h1, &right_px, pw, ph, 30 + pw + 40, 90);
            let l1 = label_strip("A) Default 6 + small edit icon (top-right)", pw + 40, 44, 0x0028_1810, 0x00FF_FFFF, 20, 600);
            let r1 = label_strip("B) Custom 9 + edit icon hovered", pw + 40, 44, 0x0028_1810, 0x00FF_FFFF, 21, 600);
            over_premul(&mut s1, w1, h1, &l1, pw + 40, 44, 30, 32);
            over_premul(&mut s1, w1, h1, &r1, pw + 40, 44, 30 + pw + 40, 32);
            write_bmp_opaque(&dir, "01-quick-grid-edit-icon", w1, h1, &s1);

            // Shot 2: Reorderable editor (Up/Down + Remove on grid rows; Add pool on right)
            *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = QUICK_ITEMS.to_vec();
            let (qa_left, ..) = render_settings_pane(View::QuickActions, 0, Hit::QuickMoveDown(1));
            let plan = quick_editor_plan(&QUICK_ITEMS);
            let target_scroll = ((HEADER_L + plan.sec_b_cap_top + 8) as f32 * 1.5).round() as i32;
            let (qa_right, items_r, meta_r) = render_settings_pane(View::QuickActions, target_scroll, Hit::QuickPoolAdd(6));
            for &(r, h_hit) in &items_r {
                if matches!(h_hit, Hit::QuickPoolAdd(_) | Hit::QuickReset) {
                    assert!(r.top >= meta_r.body_top && r.bottom <= meta_r.body_bottom, "pool row + Reset visible in preview: {h_hit:?}");
                }
            }
            let mut s2 = wallpaper(w1, h1);
            over_premul(&mut s2, w1, h1, &qa_left, pw, ph, 30, 90);
            over_premul(&mut s2, w1, h1, &qa_right, pw, ph, 30 + pw + 40, 90);
            let l2 = label_strip("Reorder with Up/Down, or Remove", pw + 40, 44, 0x0028_1810, 0x00FF_FFFF, 21, 600);
            let r2 = label_strip("Add buttons from topbar Quick pool", pw + 40, 44, 0x0028_1810, 0x00FF_FFFF, 21, 600);
            over_premul(&mut s2, w1, h1, &l2, pw + 40, 44, 30, 32);
            over_premul(&mut s2, w1, h1, &r2, pw + 40, 44, 30 + pw + 40, 32);
            write_bmp_opaque(&dir, "02-quick-actions-reorder", w1, h1, &s2);

            // Shot 3: Volume / Brightness / Power cards popping ABOVE their icon INSIDE the pane
            let set_px = left_px.clone();
            let mut geom_items = Vec::new();
            geometry(1.5, pw, ph, View::Settings, Ctx::Desktop, 0, 0, 14, 14, PatGeom { count: 20, page: 0, pages: 2, tab: 1 }, &mut geom_items);
            let (w3, h3) = (30 + (pw + 24) * 3 + 24 * 2 + 30, 30 + 44 + 16 + ph + 28);
            let mut s3 = wallpaper(w3, h3);
            for (col, (mode, qi, pct, cap)) in [
                (CardMode::Volume, QuickItem::Volume, 78i32, "Volume above its icon (in pane)"),
                (CardMode::Brightness, QuickItem::Screen, 62i32, "Brightness above Screen icon"),
                (CardMode::Power, QuickItem::Power, 0i32, "Power menu above Power icon"),
            ].into_iter().enumerate() {
                let x0 = 30 + col as i32 * (pw + 24);
                over_premul(&mut s3, w3, h3, &set_px, pw, ph, x0, 90);
                let cell = find_item(&geom_items, Hit::Quick(qi)).unwrap();
                let pane_scr = rc(x0, 90, x0 + pw, 90 + ph);
                let cell_scr = rc(x0 + cell.left, 90 + cell.top, x0 + cell.right, 90 + cell.bottom);
                let card_r = super::qcards::card_window_rect(mode, 1.5, cell_scr, pane_scr);
                assert!(card_r.left >= pane_scr.left && card_r.right <= pane_scr.right, "card inside pane");
                assert!(card_r.bottom < cell_scr.top, "card above its icon cell");
                let (cpx, cw, ch) = render_qcard(mode, pct);
                over_premul(&mut s3, w3, h3, &cpx, cw, ch, card_r.left, card_r.top);
                let ls = label_strip(cap, pw, 44, 0x0028_1810, 0x00FF_FFFF, 19, 600);
                over_premul(&mut s3, w3, h3, &ls, pw, 44, x0, 32);
            }
            write_bmp_opaque(&dir, "03-cards-above-icon-in-pane", w3, h3, &s3);

            // Shot 4: Unified pane tints on cool graphite blur + Charm Bar glass strip reference (pixel equality check)
            let sea_px = render_search_pane();
            assert_eq!(
                left_px[(20 * pw + 20) as usize],
                sea_px[(20 * pw + 20) as usize],
                "Settings and Search body glass pixels must be identical (same pal().bg, alpha, backdrop)"
            );
            let sw = (draw::PANE_W as f32 * (draw::sc(100) as f32 / 100.0).max(1.0)).round() as i32;
            let sh = (720.0f32 * (draw::sc(100) as f32 / 100.0).max(1.0)).round() as i32;
            let (v_px, vw, vh) = render_qcard(CardMode::Volume, 78);
            let ref_w = 560i32;
            let ref_h = 96i32;
            let screen = GetDC(null_mut());
            let mut rc_ref = glass::Canvas::new(screen, ref_w, ref_h).expect("ref glass canvas");
            ReleaseDC(null_mut(), screen);
            draw::fill(rc_ref.dc, rc(0, 0, ref_w, ref_h), style::rgb(52, 86, 132));
            rc_ref.snapshot();
            rc_ref.matte(glass::panel_glass_alpha());
            let ref_px = rc_ref.raw_pixels();
            drop(rc_ref);

            let right_col_w = vw.max(360);
            let (w4, h4) = (30 + 486 + 40 + sw.max(486) + 40 + right_col_w + 30, 30 + 48 + 14 + 44 + 1080 + 30);
            let mut s4 = wallpaper(w4, h4);
            over_premul(&mut s4, w4, h4, &left_px, pw, ph, 30, 140);
            let sx = 30 + 486 + 40;
            over_premul(&mut s4, w4, h4, &sea_px, sw, sh, sx, 140);
            let rx = sx + sw.max(486) + 40;
            over_premul(&mut s4, w4, h4, &v_px, vw, vh, rx + 10, 260);
            over_premul(&mut s4, w4, h4, &ref_px, ref_w, ref_h, 30, 30);
            let refl = label_strip("Charm Bar glass reference", ref_w, 40, style::pal().bg, 0x00FF_FFFF, 20, 600);
            over_premul(&mut s4, w4, h4, &refl, ref_w, 40, 30, 30);
            for (txt, lx, lw) in [
                ("Settings (Charm Bar tint)", 30, 486),
                ("Search (no more Start violet)", sx, sw.max(486)),
                ("Volume card (same tint)", rx, vw.max(360)),
            ] {
                let ls = label_strip(txt, lw, 40, 0x0028_1810, 0x00F5_F5_F5, 19, 600);
                over_premul(&mut s4, w4, h4, &ls, lw, 40, lx, 92);
            }
            write_bmp_opaque(&dir, "04-unified-pane-tints", w4, h4, &s4);

            *QUICK_SLOTS_SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
            set_en_preview_labels(false);
        }
    }
}

#[cfg(test)]
mod k90_back_preview_tests {
    use super::*;
    use std::ffi::c_void;

    fn save_dib_bmp(path: &std::path::Path, hbmp: windows_sys::Win32::Graphics::Gdi::HBITMAP, w: i32, h: i32) {
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;
        let mut raw = vec![0u8; (w * h * 4) as usize];
        let screen = unsafe { GetDC(null_mut()) };
        unsafe { GetDIBits(screen, hbmp as _, 0, h as u32, raw.as_mut_ptr() as *mut c_void, &mut bmi, DIB_RGB_COLORS) };
        unsafe { ReleaseDC(null_mut(), screen) };
        for px in raw.chunks_exact_mut(4) { px[3] = 255; }
        let mut hdr = Vec::with_capacity(54 + raw.len());
        hdr.extend_from_slice(b"BM");
        hdr.extend_from_slice(&((54 + raw.len()) as u32).to_le_bytes());
        hdr.extend_from_slice(&[0, 0, 0, 0]);
        hdr.extend_from_slice(&54u32.to_le_bytes());
        hdr.extend_from_slice(&40u32.to_le_bytes());
        hdr.extend_from_slice(&w.to_le_bytes());
        hdr.extend_from_slice(&(-h).to_le_bytes());
        hdr.extend_from_slice(&1u16.to_le_bytes());
        hdr.extend_from_slice(&32u16.to_le_bytes());
        hdr.extend_from_slice(&0u32.to_le_bytes());
        hdr.extend_from_slice(&raw.len().to_le_bytes());
        hdr.extend_from_slice(&[0u8; 16]);
        hdr.extend_from_slice(&raw);
        std::fs::write(path, hdr).unwrap();
    }

    #[test]
    fn capture_back_button_preview() {
        let Ok(dir) = std::env::var("WINRUST_K89C_SHOT_DIR") else { return };
        unsafe {
            let (mut tok, mut inp): (usize, windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput) = (0, std::mem::zeroed());
            inp.GdiplusVersion = 1;
            windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut tok, &inp, std::ptr::null_mut());
            let (w, h) = (1100i32, 470i32);
            let screen = GetDC(null_mut());
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut c_void = null_mut();
            let hbmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(null_mut(), screen);
            let old = SelectObject(dc, hbmp as _);
            // Two pane-tinted panels (Settings charm blue and violet personalizations) drawn opaque.
            draw::fill(dc, rc(0, 0, w, h), 0x005A_3E2B);
            let labels: [&str; 4] = ["100% (36 px box)", "125% (45 px box)", "150% (54 px box) - tablet default", "200% (72 px box)"];
            let scales: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
            let mut x = 36i32;
            let f_cap = draw::font(16, 400, "Segoe UI");
            let f_hdr = draw::font(26, 300, "Segoe UI");
            for i in 0..4 {
                let sc_ = scales[i];
                let side = (36.0 * sc_).round() as i32;
                // Card behind each icon so circle contrast matches real pane tint.
                draw::fill(dc, rc(x - 20, 50, x + side + 150, 50 + side + 90), 0x0091_4F36);
                let r = rc(x, 80, x + side, 80 + side);
                let mut g: *mut GpGraphics = null_mut();
                GdipCreateFromHDC(dc, &mut g);
                GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                let mkpen = |width: f32| -> *mut GpPen {
                    let mut p: *mut GpPen = null_mut();
                    GdipCreatePen1(0xFFFF_FFFF, width.max(1.0), UnitPixel, &mut p);
                    p
                };
                let pr = mkpen(1.5 * sc_);
                let pl = mkpen(2.0 * sc_);
                ring_arrow(g, pr, pl, r, sc_);
                GdipDeletePen(pr);
                GdipDeletePen(pl);
                GdipDeleteGraphics(g);
                SelectObject(dc, f_cap);
                text_out(dc, labels[i], rc(x - 10, 250, x + 260, 282));
                x += 255;
            }
            // In-context Quick actions header row at 150% scale (54 px back box + header text).
            draw::fill(dc, rc(0, 330, w, 470), 0x0063_4027);
            let br = rc(36, 370, 90, 424);
            let mut g: *mut GpGraphics = null_mut();
            GdipCreateFromHDC(dc, &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let mut pr: *mut GpPen = null_mut();
            let mut pl: *mut GpPen = null_mut();
            GdipCreatePen1(0xFFFF_FFFF, 2.25, UnitPixel, &mut pr);
            GdipCreatePen1(0xFFFF_FFFF, 3.0, UnitPixel, &mut pl);
            ring_arrow(g, pr, pl, br, 1.5);
            GdipDeletePen(pr);
            GdipDeletePen(pl);
            GdipDeleteGraphics(g);
            draw::text(dc, "Quick actions", rc(110, 366, 600, 430), WHITE, f_hdr, DT_LEFT);
            SelectObject(dc, old);
            let out = std::path::Path::new(&dir).join("08-back-buttons.bmp");
            save_dib_bmp(&out, hbmp as _, w, h);
            DeleteObject(f_cap as _);
            DeleteObject(f_hdr as _);
            DeleteObject(hbmp as _);
            DeleteDC(dc);
            let _ = bits;
        }
    }

    unsafe fn text_out(dc: HDC, s: &str, r: RECT) {
        let f = draw::font(15, 400, "Segoe UI");
        draw::text(dc, s, r, WHITE, f, DT_LEFT);
        DeleteObject(f as _);
    }
}
