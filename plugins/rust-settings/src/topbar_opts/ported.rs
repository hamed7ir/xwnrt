//! Switches and settings for the optional ported shell features (opt-in `Opt` flags read by topbar).
use crate::*;
use super::{read_opt, reload_topbar, write_opt};
use winrust_common::glass as g;
use winrust_common::style as st;

/// `BarFlag` ids 97..=101 (0..=96 are taken by upstream bar flags and start power switches).
/// 102..=104 are glass flags stored in `%ProgramData%\WinRust\glass.txt` rather than `%APPDATA%`.
const BLUR_OPT_FILE: &str = "topbar-window-blur.txt";
const EXPLORER_MENUS_FILE: &str = "topbar-explorer-menus.txt";
const START_GPU_FILE: &str = "topbar-start-gpu.txt";
const START_GPU_ADAPTER_FILE: &str = "topbar-start-gpu-adapter.txt";

fn gpu_adapter_options() -> Vec<(String, String)> {
    let mut out = vec![(
        "auto".to_string(),
        t!("Авто (энергосберегающая / GPU 0)", "Auto (Power saving / GPU 0)").to_string(),
    )];
    let mut found = false;
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = std::path::PathBuf::from(local).join("WinRust").join("gpu-adapters.txt");
        if let Ok(text) = std::fs::read_to_string(p) {
            for line in text.lines() {
                if let Some((idx, name)) = line.split_once('=') {
                    let idx = idx.trim();
                    let name = name.trim();
                    if !idx.is_empty() && !name.is_empty() {
                        out.push((idx.to_string(), format!("GPU {idx}: {name}")));
                        found = true;
                    }
                }
            }
        }
    }
    if !found {
        out.push(("0".to_string(), t!("GPU 0 (интегрированная / основная)", "GPU 0 (Integrated / primary)").to_string()));
        out.push(("1".to_string(), t!("GPU 1 (дискретная / дополнительная)", "GPU 1 (Discrete / secondary)").to_string()));
        out.push(("2".to_string(), "GPU 2".to_string()));
    }
    out
}

fn read_gpu_adapter_pref() -> String {
    super::appdata_dir()
        .and_then(|d| std::fs::read_to_string(d.join(START_GPU_ADAPTER_FILE)).ok())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "auto".to_string())
}
fn start_gpu_enabled() -> bool {
    super::appdata_dir().and_then(|d| super::read_opt_in(&d, START_GPU_FILE))
        .map_or_else(|| cfg!(target_arch = "arm") || g::build() >= 22000, |value| value != 0)
}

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
        114 => g::part_on(g::Part::Explorer),
        115 => g::part_on(g::Part::Settings),
        116 => g::part_on(g::Part::TaskManager),
        117 => g::part_on(g::Part::Photos),
        118 => g::part_on(g::Part::DiskUsage),
        119 => g::part_on(g::Part::Search),
        120 => g::part_on(g::Part::Picker),
        121 => g::on_windows(),
        122 => super::windows_touch::enabled(),
        123 => super::file_picker::enabled(),
        124 => read_opt(EXPLORER_MENUS_FILE) == 1,
        125 => start_gpu_enabled(),
        126 => st::start81_personalization().blur_only,
        128 => super::appdata_dir().and_then(|d| super::read_opt_in(&d, "topbar-start-live.txt")).map_or(true, |v| v != 0),
        129 => super::appdata_dir().and_then(|d| super::read_opt_in(&d, "topbar-back-btn.txt")).map_or(true, |v| v != 0),
        130 => read_opt("topbar-bell-btn.txt") != 0,
        131 => st::start_tile_glass(),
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
        114..=120 => {
            let p = g::PARTS[(id - 111) as usize]; // 114 = Explorer (PARTS index 3) ... 120 = Picker (index 9)
            g::set_part_on(p, !g::part_on(p));
        }
        121 => g::set_on_windows(!g::on_windows()),
        122 => super::windows_touch::toggle(),
        123 => super::file_picker::toggle(),
        124 => write_opt(EXPLORER_MENUS_FILE, (read_opt(EXPLORER_MENUS_FILE) == 0) as u32, 0),
        125 => {
            if let Some(dir) = super::appdata_dir() {
                let value = if start_gpu_enabled() { "0" } else { "1" };
                let _ = std::fs::write(dir.join(START_GPU_FILE), value);
            }
            reload_topbar(0);
        }
        126 => {
            let mut p = st::start81_personalization();
            p.blur_only = !p.blur_only;
            st::set_start81_personalization(p);
            reload_topbar(0);
        }
        128 => {
            let cur = super::appdata_dir().and_then(|d| super::read_opt_in(&d, "topbar-start-live.txt")).map_or(true, |v| v != 0);
            write_opt("topbar-start-live.txt", (!cur) as u32, 0);
        }
        129 => {
            let cur = super::appdata_dir().and_then(|d| super::read_opt_in(&d, "topbar-back-btn.txt")).map_or(true, |v| v != 0);
            write_opt("topbar-back-btn.txt", (!cur) as u32, 0);
        }
        130 => write_opt("topbar-bell-btn.txt", (read_opt("topbar-bell-btn.txt") == 0) as u32, 0),
        131 => {
            st::set_start_tile_glass(!st::start_tile_glass());
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST, st::msg(), 0, 0) };
            reload_topbar(0);
        }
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
        127 => {
            let opts = gpu_adapter_options();
            let cur_val = read_gpu_adapter_pref();
            let cur = opts.iter().position(|(k, _)| k == &cur_val).or(Some(0));
            (opts.into_iter().map(|(_, label)| label).collect(), cur)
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
        127 => {
            let opts = gpu_adapter_options();
            if let Some((val, _)) = opts.get(i) {
                if let Some(dir) = super::appdata_dir() {
                    let _ = std::fs::write(dir.join(START_GPU_ADAPTER_FILE), val);
                }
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
        super::sections::sw_h::<128>(
            t!("Живые плитки в меню «Пуск»", "Live tiles on Start"),
            t!("Вкл: отображать живые плитки и анимацию для UWP/WinRT приложений. Выкл: только статичные значки приложений.", "On: show live tiles and animations for UWP/WinRT apps. Off: static app logos only.")),
        super::sections::sw_h::<131>(
            t!("Прозрачные плитки «Пуск»", "Transparent Start tiles"),
            t!("Вкл: полупрозрачный стеклянный фон плиток в меню «Пуск» 8.1 и 10. Выкл: сплошная заливка цветом акцента.", "On: translucent glass tile faces in Start 8.1 and 10. Off: solid accent tile fill.")),
        super::sections::sw_h::<129>(
            t!("Кнопка «Назад» на панели задач", "Back button on taskbar"),
            t!("Вкл: показывать кнопку «Назад» слева от кнопки «Пуск» (удобно на планшетах). Выкл: скрыть.", "On: show a Back button to the left of the Start button (handy on tablets). Off: hidden.")),
        super::sections::sw_h::<130>(
            t!("Колокольчик уведомлений на панели задач", "Notification bell on taskbar"),
            t!("Вкл: показывать значок колокольчика рядом с часами для открытия уведомлений. Выкл: скрыть (по умолчанию).", "On: show a bell icon next to the clock to open Notifications. Off: hidden (default).")),
        super::sections::sw_h::<126>(
            t!("Фон «Пуска» Windows 8.1: только размытие", "Windows 8.1 Start: blur-only background"),
            t!("Вкл: вместо узора полноэкранный «Пуск» Windows 8.1 использует выбранный вид системного стекла / размытия (DWM-размытие, акрил, Mica или размытие WinRust). Выкл: выбранный узор или обои.", "On: instead of a pattern, fullscreen Windows 8.1 Start uses your active Glass & blur setting (Windows blur, acrylic, Mica, or WinRust blur). Off: the selected pattern or wallpaper.")),
        super::sections::sw_h::<125>(
            t!("GPU-вывод меню «Пуск»", "GPU rendering for Start"),
            t!("Только непрозрачный полноэкранный «Пуск» Windows 8.1 без попиксельного стекла: прежние GDI-рисовалки, вывод через D3D11/D2D. Выкл: обычный GDI-вывод. При любой ошибке GPU кадр сразу выводится через GDI; вид размытия не меняется. Применяется при следующем открытии.", "Opaque fullscreen Windows 8.1 Start only, without per-pixel glass: existing GDI painters presented through D3D11/D2D. Off: normal GDI presentation. Any GPU error falls back to GDI for that frame; blur kinds never change. Applies on next open.")),
        super::sections::ch_h::<127>(
            t!("Видеокарта для GPU-вывода «Пуска»", "GPU adapter for Start"),
            t!("По умолчанию выбирается энергосберегающая встроенная видеокарта (GPU 0), чтобы не будить дискретную видеокарту и вентиляторы. Применяется при следующем открытии «Пуска».", "Defaults to the low-power integrated GPU (GPU 0) so hybrid laptops do not wake the discrete GPU or spin fans. Applies on the next Start open.")),
        super::sections::sw_h::<98>(
            t!("Панель чудо-кнопок и чармы", "Charms bar and system charms"),
            t!("Win+C, поиск и значки трея открывают чармы в стиле 8.1. Жесты — ниже.", "Win+C, Search and tray icons open 8.1-style charms. Gestures are below.")),
        super::sections::sw_h::<105>(
            t!("Горячие углы экрана (чармы и переключатель)", "Hot corners (charms and switcher)"),
            t!("Открывать чармы или переключатель при наведении курсора в угол монитора. По умолчанию удобно выключить на нескольких мониторах.", "Open charms or switcher when the pointer enters a monitor corner. Turning this off avoids surprise popups on multi-monitor setups.")),
        super::sections::sw_h::<106>(
            t!("Свайпы от краёв экрана WinRust (касание)", "WinRust edge swipe gestures (touch)"),
            t!("Свайп от правого края открывает наши чармы, от левого — наш список приложений.", "Swiping from the right screen edge opens our charms; from the left opens our app list.")),
        super::sections::sw_h::<122>(
            t!("Системные свайпы Windows 11 (Виджеты и уведомления)", "Windows 11 edge swipes (Widgets and notifications)"),
            t!("Вкл: свайп слева открывает Виджеты, справа — уведомления. Выкл: системная политика запрещает эти жесты. Нужен перезапуск Explorer или повторный вход.", "On: swiping from the left opens Widgets and from the right opens notifications. Off: Windows' Edge UI policy blocks these gestures. Restart Explorer or sign out and back in.")),
        super::sections::sw_h::<99>(
            t!("Переключатель приложений (Alt+Tab и «Просмотр задач»)", "App switcher (Alt+Tab and Task View)"),
            t!("Вкл: наш переключатель приложений. Выкл: штатные Alt+Tab и «Просмотр задач».", "On: our app switcher pane. Off: upstream Alt+Tab and Task View.")),
        super::sections::sw_h::<100>(
            t!("Контекстные меню xwnrt", "Shell context menus"),
            t!("Вкл: наши рисованные меню в «Пуске» и переключателе. Выкл: стандартные меню Windows.", "On: our custom menus in Start and the switcher. Off: standard Windows menus.")),
        super::sections::sw_h::<124>(
            t!("Меню Проводника и рабочего стола в стиле Windows 11 (xwnrt)", "Windows 11-style File Explorer and desktop context menus (xwnrt)"),
            t!("Вкл: наши прежние меню в стиле Windows 11 с верхней панелью быстрых значков (Вырезать, Копировать, Переименовать, Удалить / Вид, Сортировка, Обновить), встроенными пунктами Windows и активным размытием. Выкл: стандартные меню WinRust.", "On: our pre-0.9.0 Windows 11-style context menus with top quick-action icon tiles (Cut, Copy, Rename, Delete / View, Sort by, Refresh), inline Windows Shell items, and your active blur. Off: default WinRust menus.")),
        super::sections::sw_h::<123>(
            t!("Выбор файлов xwnrt (открытие / сохранение / папка)", "xwnrt file picker (Open / Save / folder)"),
            t!("Вкл: наш диалог выбора файлов; upstream-компаньон останавливается, но не удаляется. Выкл: диалоги Windows; upstream-компаньон доступен через picker-on.cmd. Может потребоваться разрешение администратора.", "On: our file picker; the upstream companion stops but is not deleted. Off: Windows dialogs; the upstream companion remains available with picker-on.cmd. Administrator approval may be requested.")),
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
        super::sections::sw_h::<121>(
            t!("Окна приложений WinRust", "WinRust app windows"),
            t!("Общий переключатель стекла во всех приложениях WinRust. Отдельные приложения можно настроить ниже.", "Master glass switch for every WinRust app window. Individual apps can be changed below.")),
        super::sections::sw_h::<114>(t!("Проводник", "File Explorer"), t!("Стекло в окнах Проводника WinRust.", "Glass in WinRust File Explorer windows.")),
        super::sections::sw_h::<115>(t!("Параметры", "Settings"), t!("Стекло в этом окне параметров.", "Glass in this Settings window.")),
        super::sections::sw_h::<116>(t!("Диспетчер задач", "Task Manager"), t!("Стекло в окне диспетчера задач.", "Glass in the Task Manager window.")),
        super::sections::sw_h::<117>(t!("Просмотр фото", "Photo viewer"), t!("Стекло вокруг изображения; само изображение и подписи остаются чёткими.", "Glass around the picture; the picture and captions stay sharp.")),
        super::sections::sw_h::<118>(t!("Занятое место", "Disk usage"), t!("Стекло в окне анализа занятого места.", "Glass in the disk usage window.")),
        super::sections::sw_h::<119>(t!("Поиск и магазин", "Search and store"), t!("Стекло в окнах поиска и магазина WinRust.", "Glass in WinRust Search and store windows.")),
        super::sections::sw_h::<120>(t!("Выбор файлов", "File picker"), t!("Стекло в диалогах открытия и сохранения файлов.", "Glass in file open and save dialogs.")),
    ]
}
