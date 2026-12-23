//! winrust-rt: what the charms (charms/) use of the bar: Start, the snip, switching to a window, opening things, the
//! network state, the notifications and the quick actions. The charms know the bar only through this.
use super::*;

/// Sets the charms up on the bar's thread (after the bar's window exists).
pub(crate) unsafe fn start(hi: HINSTANCE) {
    charms::init(
        hi,
        charms::Host {
            start: || unsafe { _ = PostMessageW(BAR.load(Relaxed) as HWND, WIN_START, 0, 0) },
            snip: share_menu,
            devices: devices_menu,
            settings: settings_charm,
            bring: bring_window,
            open: |p| unsafe { open(&wide(p)) },
            net: || match status::net() {
                Link::Wifi(q) => charms::Net::Wifi(q),
                Link::NoInternet(q) => charms::Net::NoInternet(q),
                Link::Cable => charms::Net::Cable,
                Link::Offline => charms::Net::Offline,
            },
            notes: || notif::LIST.lock().ok().and_then(|l| l.clone()).map(|v| v.into_iter().map(|n| charms::Note { id: n.id, app: n.app, text: n.text }).collect()),
            notes_refresh: notif::refresh,
            notes_open: notif::open,
            notes_dismiss: notif::dismiss,
            notes_clear: notif::clear,
            quick: |t| match t {
                charms::Tile::Wifi => Some(matches!(status::net(), Link::Wifi(_) | Link::NoInternet(_))),
                charms::Tile::Bluetooth => quick::bluetooth(),
                charms::Tile::Airplane => quick::airplane(),
                charms::Tile::Saver => Some(quick::energy_saver()),
                charms::Tile::Night => quick::night_light(),
                charms::Tile::Hotspot => quick::hotspot(),
            },
            quick_set: |t, on| match t {
                charms::Tile::Wifi => quick::set_wifi(on, || {}),
                charms::Tile::Bluetooth => quick::set(false, on),
                charms::Tile::Airplane => quick::set(true, on),
                charms::Tile::Saver => quick::set_energy_saver(on),
                charms::Tile::Night => _ = quick::set_night_light(on),
                charms::Tile::Hotspot => quick::set_hotspot(on),
            },
            quick_refresh: quick::refresh,
        },
    );
}

unsafe fn bring_window(w: HWND) {
    bring(w);
}

/// Settings is contextual in Windows 8.1: with that Start open, personalize its own background and tiles. In every other
/// context open WinRust Settings, never substitute the notification Action Center for the Settings charm.
fn settings_charm() {
    unsafe {
        if fly::personalize_start() {
            return;
        }
        fly::close();
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        open(&wide(&format!(r"{pf}\rust-settings\rust-settings.exe")));
    }
}

/// Where the charm menus open: near the right edge, where the charms were.
fn charm_x() -> i32 {
    unsafe { GetSystemMetrics(SM_CXSCREEN) - sc(160) }
}

/// winrust-rt: the Share charm (Hamed 12-12: "share does nothing"). Windows' share pane needs the immersive shell, which is
/// not there without Explorer: a menu of what the bar can share itself, a snip or the whole screen (both saved and copied).
fn share_menu() {
    let items = vec![
        fly::MItem::new(t!("Фрагмент экрана", "Snip an area", ja: "領域を切り取る", pt: "Recortar uma área", zh: "截取区域")).hint("Win+Shift+S"),
        fly::MItem::new(t!("Снимок всего экрана", "Screenshot of the whole screen", ja: "画面全体のスクリーンショット", pt: "Captura da tela inteira", zh: "整个屏幕截图")).hint("PrtSc"),
    ];
    let head = Some((null_mut(), "\u{E72D}", t!("Поделиться", "Share", ja: "共有", pt: "Compartilhar", zh: "共享").to_string(), t!("Сохраняется и копируется в буфер обмена", "Saved and copied to the clipboard", ja: "保存してクリップボードにコピー", pt: "Salvo e copiado para a área de transferência", zh: "保存并复制到剪贴板").to_string()));
    fly::menu(charm_x(), head, items, |i| unsafe {
        _ = PostMessageW(BAR.load(Relaxed) as HWND, SNIP, if i == 0 { 0 } else { 1 }, 0);
    });
}

/// winrust-rt: the Devices charm (Hamed 12-12: "devices does nothing"). DisplaySwitch.exe without arguments asks the
/// immersive shell for its Project pane, so nothing showed under WinRust; with an argument it switches by itself.
fn devices_menu() {
    let items = vec![
        fly::MItem::new(t!("Только экран компьютера", "PC screen only", ja: "PC 画面のみ", pt: "Somente tela do PC", zh: "仅电脑屏幕")),
        fly::MItem::new(t!("Повторяющийся", "Duplicate", ja: "複製", pt: "Duplicar", zh: "复制")),
        fly::MItem::new(t!("Расширить", "Extend", ja: "拡張", pt: "Estender", zh: "扩展")),
        fly::MItem::new(t!("Только второй экран", "Second screen only", ja: "セカンド スクリーンのみ", pt: "Somente segunda tela", zh: "仅第二屏幕")).sep(),
        fly::MItem::new(t!("Bluetooth и устройства", "Bluetooth & devices", ja: "Bluetooth とデバイス", pt: "Bluetooth e dispositivos", zh: "蓝牙和设备")),
        fly::MItem::new(t!("Принтеры", "Printers", ja: "プリンター", pt: "Impressoras", zh: "打印机")),
    ];
    let head = Some((null_mut(), "\u{E772}", t!("Устройства", "Devices", ja: "デバイス", pt: "Dispositivos", zh: "设备").to_string(), t!("Проецировать на второй экран", "Project to a second screen", ja: "セカンド スクリーンに表示", pt: "Projetar em uma segunda tela", zh: "投影到第二屏幕").to_string()));
    fly::menu(charm_x(), head, items, |i| unsafe {
        match i {
            0..=3 => {
                let arg = ["/internal", "/clone", "/extend", "/external"][i];
                let _ = Command::new("DisplaySwitch.exe").arg(arg).creation_flags(NO_WINDOW).spawn();
            }
            4 => open(&wide("ms-settings:bluetooth")),
            _ => open(&wide("shell:::{A8A91A66-3A7D-4424-8D24-04E180695C7A}")), // Devices and Printers
        }
    });
}
