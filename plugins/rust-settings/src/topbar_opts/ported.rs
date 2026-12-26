//! Switches for the optional ported shell features (opt-in `Opt` flags read by topbar).
use crate::*;
use super::{read_opt, write_opt};

/// `BarFlag` ids 97..=101 (0..=96 are taken by upstream bar flags and start power switches).
pub(super) const FLAGS: [(u8, &str); 5] = [
    (97, "topbar-tile-start.txt"),
    (98, "topbar-charms-bar.txt"),
    (99, "topbar-charm-switcher.txt"),
    (100, "topbar-shell-menus.txt"),
    (101, "topbar-window-blur.txt"),
];

pub(super) fn state(id: u8) -> bool {
    FLAGS.iter().find(|f| f.0 == id).is_some_and(|f| read_opt(f.1) != 0)
}

pub(super) fn toggle(id: u8) {
    if let Some(&(_, f)) = FLAGS.iter().find(|x| x.0 == id) {
        write_opt(f, (read_opt(f) == 0) as u32, 0);
    }
}

pub(crate) fn rows() -> Vec<Row> {
    vec![
        Row::Header(t!("Дополнения xwnrt", "Shell extras (xwnrt)").into()),
        super::sections::sw_h::<97>(
            t!("Плиточное меню «Пуск» (8.1 / 10 / 11 / 7)", "Tile Start menu (8.1 / 10 / 11 / 7)"),
            t!("Вкл: перенесённые меню «Пуск» с живыми плитками. Выкл: штатное меню «Пуск» WinRust.", "On: ported tile Start family with live tiles. Off: upstream WinRust Start flyout.")),
        super::sections::sw_h::<98>(
            t!("Панель чудо-кнопок и чармы", "Charms bar and system charms"),
            t!("Win+C, жесты у краёв и углов, поиск и значки трея открывают чармы в стиле 8.1.", "Win+C, edge/corner gestures, Search and tray icons open 8.1-style charms.")),
        super::sections::sw_h::<99>(
            t!("Переключатель приложений (Alt+Tab и «Просмотр задач»)", "App switcher (Alt+Tab and Task View)"),
            t!("Вкл: наш переключатель приложений. Выкл: штатные Alt+Tab и «Просмотр задач».", "On: our app switcher pane. Off: upstream Alt+Tab and Task View.")),
        super::sections::sw_h::<100>(
            t!("Контекстные меню xwnrt", "Shell context menus"),
            t!("Вкл: наши рисованные меню в «Пуске» и переключателе. Выкл: стандартные меню Windows.", "On: our custom menus in Start and the switcher. Off: standard Windows menus.")),
        super::sections::sw_h::<101>(
            t!("Размытие Windows на панелях и меню", "Windows blur on panels and menus"),
            t!("Включает или выключает размытие на наших панелях «Пуска» и чармов (применяется сразу).", "Turns blur on or off live on our Start and charm surfaces.")),
    ]
}
