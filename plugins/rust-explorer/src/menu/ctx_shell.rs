//! Shell equivalents of configurable actions in the Win11-style menu.
use winrust_common::{ctxitems::{self, Item}, menu::Menu};
use Item::*;

fn verbs(item: Item) -> &'static [&'static str] {
    match item {
        Cut => &["cut"],
        Copy => &["copy"],
        Rename => &["rename"],
        Delete => &["delete"],
        Open => &["open", "explore"],
        OpenTab => &["opennewtab"],
        OpenWin => &["opennewwindow", "opennewprocess"],
        OpenWith => &["openwith"],
        OpenLocation => &["opencontaining", "openfilelocation"],
        Wallpaper => &["setdesktopwallpaper", "setasdesktopbackground"],
        Extract => &["extract", "extractall"],
        Zip => &["compress", "compresstozip"],
        CmdPrompt => &["cmd", "commandprompt"],
        Terminal => &["terminal", "openinterminal", "openinwindowsterminal", "windows.terminal", "windows.terminal.*"],
        CmdAdmin => &["cmdadmin", "cmdasadmin"],
        PsAdmin => &["powershelladmin", "powershellasadmin"],
        VsCode => &["vscode", "openwithcode"],
        Share => &["share", "modernshare"],
        PasteInto => &["paste"],
        CopyPath => &["copyaspath", "copypath"],
        Shortcut => &["link", "createshortcut"],
        PinQuickAccess => &["pintohome", "unpinfromhome"],
        PinStart => &["pintostart", "pintostartscreen", "unpinfromstart", "startpin", "startunpin"],
        PinBar => &["taskbarpin", "taskbarunpin", "pintotaskbar", "unpinfromtaskbar"],
        Properties => &["properties"],
        View => &["view"],
        Sort => &["arrange", "sortby"],
        Refresh => &["refresh"],
        EmptyBin => &["empty", "emptyrecyclebin"],
        // Send to Desktop is one destination of Send to. Keep its other destinations.
        ShortcutDesktop => &["desktop (create shortcut)"],
        Label | CalcSize | Checksum => &[],
    }
}

use std::path::PathBuf;

pub(super) fn filter_items(
    m: &mut Menu,
    mask: u64,
    paths: &[PathBuf],
    folder: Option<&PathBuf>,
    one: Option<&PathBuf>,
    extra: &[(u32, &str)],
    shortcut: bool,
) {
    use crate::*;
    use Item as C;
    use super::pinnable_start;
    let has = |id| extra.iter().any(|e| e.0 == id);
    for ci in winrust_common::ctxitems::CATALOG {
        let replacement = match ci {
            C::Cut | C::Copy | C::Delete | C::CopyPath | C::Properties | C::Share => true,
            C::Rename => !paths.is_empty(),
            C::Open | C::OpenWin => folder.is_some(),
            C::OpenTab => folder.is_some() && !desk(),
            C::PasteInto => folder.is_some() && sh::can_paste(),
            C::OpenLocation => one.is_some_and(|p| link_target(p).is_some()),
            C::PinStart | C::PinBar => one.is_some_and(|p| pinnable_start(p)),
            C::Shortcut | C::ShortcutDesktop => shortcut,
            C::Wallpaper => has(MENU_WALLPAPER),
            C::Zip => has(MENU_ZIP),
            C::Extract => has(MENU_EXTRACT),
            C::CmdPrompt => has(MENU_CMD),
            C::Terminal => has(MENU_TERM),
            C::CmdAdmin => has(MENU_CMD_ADMIN),
            C::PsAdmin => has(MENU_PS_ADMIN),
            C::VsCode => has(MENU_CODE),
            C::PinQuickAccess => has(MENU_PIN),
            C::View | C::Sort | C::Refresh | C::EmptyBin => continue,
            _ => false,
        };
        filter(m, mask, ci, replacement);
    }
    if (!ctxitems::is_enabled_in(mask, C::Zip) || has(MENU_ZIP)) && let Some(name) = sh::system_zip_name() { m.hide_label(&name); }
}

pub(super) fn filter(menu: &mut Menu, mask: u64, item: Item, replacement: bool) {
    if !replacement && ctxitems::is_enabled_in(mask, item) { return; }
    menu.hide_verbs(verbs(item));
    if item == Terminal {
        for label in ["Open in Terminal", "Open in Windows Terminal", "Открыть в Терминале",
            "在终端中打开", "在終端機中開啟", "ターミナルで開く", "Im Terminal öffnen",
            "Ouvrir dans le Terminal", "Abrir en Terminal", "Abrir no Terminal"] {
            menu.hide_label(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_no_overlapping_canonical_verbs() {
        let mut seen = std::collections::HashSet::new();
        for item in ctxitems::CATALOG {
            for verb in verbs(item) {
                assert!(seen.insert(*verb), "{item:?}: {verb}");
            }
        }
        assert!(verbs(Terminal).contains(&"windows.terminal.*"));
        assert!(!verbs(PsAdmin).contains(&"powershell"));
        assert!(verbs(Label).is_empty());
    }
}
