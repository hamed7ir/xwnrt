//! Switches and settings for the optional ported shell features (opt-in `Opt` flags read by topbar).
use crate::*;
use super::{read_opt, reload_topbar, write_opt};
use winrust_common::glass as g;
use winrust_common::style as st;

/// `BarFlag` ids 97..=101 (0..=96 are taken by upstream bar flags and start power switches).
/// 102..=104 are glass flags stored in `%ProgramData%\WinRust\glass.txt` rather than `%APPDATA%`.
const BLUR_OPT_FILE: &str = "topbar-window-blur.txt";
const OPACITY_LEVELS: [u8; 5] = [100, 85, 70, 55, 40];

pub(super) fn state(id: u8) -> bool {
    match id {
        97 => read_opt("topbar-tile-start.txt") != 0,
        98 => read_opt("topbar-charms-bar.txt") != 0,
        99 => read_opt("topbar-charm-switcher.txt") != 0,
        100 => read_opt("topbar-shell-menus.txt") != 0,
        101 => read_opt(BLUR_OPT_FILE) != 0,
        102 => g::accent_tint(),
        103 => g::part_on(g::Part::Panels),
        104 => g::part_on(g::Part::Menus),
        105 => st::charms().2,
        106 => st::charms().1,
        107 => g::part_on(g::Part::Taskbar),
        _ => false,
    }
}

pub(super) fn toggle(id: u8) {
    match id {
        97 => write_opt("topbar-tile-start.txt", (read_opt("topbar-tile-start.txt") == 0) as u32, 0),
        98 => write_opt("topbar-charms-bar.txt", (read_opt("topbar-charms-bar.txt") == 0) as u32, 0),
        99 => write_opt("topbar-charm-switcher.txt", (read_opt("topbar-charm-switcher.txt") == 0) as u32, 0),
        100 => write_opt("topbar-shell-menus.txt", (read_opt("topbar-shell-menus.txt") == 0) as u32, 0),
        101 => {
            let on = read_opt(BLUR_OPT_FILE) == 0;
            write_opt(BLUR_OPT_FILE, on as u32, 0);
            for p in [g::Part::Panels, g::Part::Menus] {
                if g::part_on(p) != on { g::set_part_on(p, on); }
            }
        }
        102 => g::set_accent_tint(!g::accent_tint()),
        103 => {
            g::set_part_on(g::Part::Panels, !g::part_on(g::Part::Panels));
            reload_topbar(0);
        }
        104 => {
            g::set_part_on(g::Part::Menus, !g::part_on(g::Part::Menus));
            reload_topbar(0);
        }
        105 => { let (on, e, c) = st::charms(); st::set_charms(on, e, !c); }
        106 => { let (on, e, c) = st::charms(); st::set_charms(on, !e, c); }
        107 => { g::set_part_on(g::Part::Taskbar, !g::part_on(g::Part::Taskbar)); reload_topbar(0); }
        _ => {}
    }
}

/// `BarOpt` dropdowns/cycles 110..=113 (Start model, glass kind, blur strength, glass level).
pub(super) fn choices(id: u8) -> (Vec<String>, Option<usize>) {
    match id {
        110 => (
            st::START_MENUS.iter().map(|m| m.label().to_string()).collect(),
            st::START_MENUS.iter().position(|&m| m == st::start_menu()),
        ),
        111 => {
            let opts = g::options();
            let cur = opts.iter().position(|&k| k == g::glass()).or(Some(0));
            (opts.iter().map(|k| k.label().to_string()).collect(), cur)
        }
        112 => (
            g::STRENGTHS.iter().map(|&s| g::strength_label(s).to_string()).collect(),
            g::STRENGTHS.iter().position(|&s| s == g::strength()).or(Some(1)),
        ),
        113 => {
            let now = st::bar_opacity();
            let cur = OPACITY_LEVELS.iter().position(|&v| v == now).or_else(|| OPACITY_LEVELS.iter().rposition(|&v| v >= now));
            (OPACITY_LEVELS.iter().map(|v| format!("{v}%")).collect(), cur)
        }
        _ => (Vec::new(), None),
    }
}

pub(super) fn choose(id: u8, i: usize) {
    match id {
        110 => {
            if let Some(&m) = st::START_MENUS.get(i) {
                st::set_start_menu(m);
                reload_topbar(0);
            }
        }
        111 => {
            if let Some(&k) = g::options().get(i) {
                g::set_glass(k);
                if k != g::Glass::Solid {
                    // Picking a glass kind implies Start/panel glass on, so the choice is visible right away.
                    if !g::part_on(g::Part::Panels) { g::set_part_on(g::Part::Panels, true); }
                    if !g::part_on(g::Part::Taskbar) { g::set_part_on(g::Part::Taskbar, true); }
                    if read_opt(BLUR_OPT_FILE) == 0 { write_opt(BLUR_OPT_FILE, 1, 0); }
                }
            }
        }
        112 => {
            if let Some(&s) = g::STRENGTHS.get(i) {
                g::set_strength(s);
            }
        }
        113 => {
            if let Some(&v) = OPACITY_LEVELS.get(i) {
                st::set_bar_opacity(v);
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, st::msg(), 0, 0) };
                reload_topbar(0);
            }
        }
        _ => {}
    }
}

pub(crate) fn rows() -> Vec<Row> {
    vec![
        Row::Header(t!("Дополнения xwnrt", "Shell extras (xwnrt)").into()),
        super::sections::sw_h::<97>(
            t!("Плиточное меню «Пуск» (8.1 / 10 / 11 / 7)", "Tile Start menu (8.1 / 10 / 11 / 7)"),
            t!("Вкл: перенесённые меню «Пуск» с живыми плитками. Выкл: штатное меню «Пуск» WinRust.", "On: ported tile Start family with live tiles. Off: upstream WinRust Start flyout.")),
        super::sections::ch_h::<110>(
            t!("Вид меню «Пуск»", "Start menu style"),
            t!("Windows 8.1 (весь экран плиток), Windows 10, Windows 11 или Windows 7. Применяется к нашему меню «Пуск» при следующем открытии.", "Windows 8.1 (full-screen tiles), Windows 10, Windows 11 or Windows 7. Applies to our Start menu on next open.")),
        super::sections::sw_h::<98>(
            t!("Панель чудо-кнопок и чармы", "Charms bar and system charms"),
            t!("Win+C, поиск и значки трея открывают чармы в стиле 8.1. Жесты — ниже.", "Win+C, Search and tray icons open 8.1-style charms. Gestures are below.")),
        super::sections::sw_h::<105>(
            t!("Горячие углы экрана (чармы и переключатель)", "Hot corners (charms and switcher)"),
            t!("Открывать чармы или переключатель при наведении курсора в угол монитора. По умолчанию удобно выключить на нескольких мониторах.", "Open charms or switcher when the pointer enters a monitor corner. Turning this off avoids surprise popups on multi-monitor setups.")),
        super::sections::sw_h::<106>(
            t!("Свайпы от краёв экрана (касание)", "Edge swipe gestures (touch)"),
            t!("Свайп от правого края открывает чармы, от левого — список приложений.", "Swiping from the right screen edge opens charms; from the left opens the app list.")),
        super::sections::sw_h::<99>(
            t!("Переключатель приложений (Alt+Tab и «Просмотр задач»)", "App switcher (Alt+Tab and Task View)"),
            t!("Вкл: наш переключатель приложений. Выкл: штатные Alt+Tab и «Просмотр задач».", "On: our app switcher pane. Off: upstream Alt+Tab and Task View.")),
        super::sections::sw_h::<100>(
            t!("Контекстные меню xwnrt", "Shell context menus"),
            t!("Вкл: наши рисованные меню в «Пуске» и переключателе. Выкл: стандартные меню Windows.", "On: our custom menus in Start and the switcher. Off: standard Windows menus.")),
        super::sections::sw_h::<101>(
            t!("Размытие Windows на панелях и меню", "Windows blur on panels and menus"),
            t!("Включает или выключает размытие на наших панелях «Пуска» и меню (применяется сразу).", "Turns blur on or off live on our Start panels and menus (all Glass & blur settings are on the Glass and blur card).")),
    ]
}

pub(crate) fn blur_rows() -> Vec<Row> {
    vec![
        Row::Header(t!("Стекло и размытие", "Glass and blur").into()),
        super::sections::sw_h::<101>(
            t!("Размытие на панелях «Пуска» и меню", "Blur on Start panels and menus"),
            t!("Главный переключатель размытия перенесённых панелей и меню. Включает «Пуск и панели» и «Меню» ниже.", "Master switch for ported panels and menus. Sets Start and panels + Menus below.")),
        super::sections::ch_h::<111>(
            t!("Вид стекла / размытия", "Glass kind"),
            t!("Акрил, размытие Windows, Aero, размытие WinRust по обоям и другие виды (как на 15035). При смене открытое меню закрывается, чтобы открыться заново с новым эффектом.", "Acrylic, Windows blur, Aero, WinRust wallpaper blur and more (like on 15035). An open Start closes so its next open uses the new effect.")),
        super::sections::ch_h::<112>(
            t!("Сила размытия WinRust", "WinRust blur strength"),
            t!("Сила размытия для видов размытия WinRust (по обоям, матовое, живое).", "Blur radius strength for WinRust's own blur kinds (wallpaper, frosted, live).")),
        super::sections::ch_h::<113>(
            t!("Уровень тонировки (прозрачность)", "Tint level (opacity)"),
            t!("Насколько плотной делать тонировку стекла (100% = плотнее, 40% = прозрачнее). Влияет и на непрозрачность панели задач.", "How strong the glass tint is (100% = denser tint, 40% = more see-through). Also sets taskbar background opacity.")),
        super::sections::sw_h::<102>(
            t!("Подкрашивать стекло цветом акцента", "Accent color tint"),
            t!("Подмешивает цвет акцента Windows в тонировку стекла.", "Mixes the Windows accent color into the glass tint.")),
        Row::Header(t!("Где включено стекло", "Where glass is on").into()),
        super::sections::sw_h::<107>(
            t!("Панель задач", "Taskbar"),
            t!("Стекло и размытие на главной панели задач (иконки и текст остаются чёткими). Плотность фона задаётся уровнем тонировки выше.", "Glass and blur on the main taskbar (icons and text stay solid). Background density follows the tint level above.")),
        super::sections::sw_h::<103>(
            t!("Пуск и панели", "Start and panels"),
            t!("Стекло и размытие на меню «Пуск», панели чудо-кнопок, чармах поиска, параметров и переключателя.", "Glass and blur on Start, charms bar, Search and Settings charms, and the app switcher pane.")),
        super::sections::sw_h::<104>(
            t!("Меню", "Menus"),
            t!("Стекло и размытие на наших контекстных меню.", "Glass and blur on our custom context menus.")),
    ]
}
