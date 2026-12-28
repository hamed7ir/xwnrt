//! Shared catalog and persisted visibility store for Win11-style Explorer context menu items (`%APPDATA%\topbar-ctxitems.txt`).
//! Used by `rust-settings` (Right-click menu page) and `rust-explorer` (`win11_ctx`) so toggles take effect live.

use crate::t;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Items,
    Background,
    Bin,
    ItemsAndBin,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Item {
    Cut = 0,
    Copy = 1,
    Rename = 2,
    Delete = 3,
    Open = 4,
    OpenTab = 5,
    OpenWin = 6,
    OpenWith = 7,
    OpenLocation = 8,
    Wallpaper = 9,
    Extract = 10,
    Zip = 11,
    CmdPrompt = 12,
    Terminal = 13,
    CmdAdmin = 14,
    PsAdmin = 15,
    VsCode = 16,
    Share = 17,
    Label = 18,
    PasteInto = 19,
    CopyPath = 20,
    Shortcut = 21,
    ShortcutDesktop = 22,
    PinQuickAccess = 23,
    PinStart = 24,
    PinBar = 25,
    CalcSize = 26,
    Checksum = 27,
    Properties = 28,
    View = 29,
    Sort = 30,
    Refresh = 31,
    EmptyBin = 32,
}

use Item::*;

pub const CATALOG: [Item; 33] = [
    Cut, Copy, Rename, Delete, Open, OpenTab, OpenWin, OpenWith, OpenLocation,
    Wallpaper, Extract, Zip, CmdPrompt, Terminal, CmdAdmin, PsAdmin, VsCode,
    Share, Label, PasteInto, CopyPath, Shortcut, ShortcutDesktop,
    PinQuickAccess, PinStart, PinBar, CalcSize, Checksum, Properties,
    View, Sort, Refresh, EmptyBin,
];

pub fn key(i: Item) -> &'static str {
    match i {
        Cut => "cut",
        Copy => "copy",
        Rename => "rename",
        Delete => "delete",
        Open => "open",
        OpenTab => "open_tab",
        OpenWin => "open_win",
        OpenWith => "open_with",
        OpenLocation => "open_location",
        Wallpaper => "wallpaper",
        Extract => "extract",
        Zip => "zip",
        CmdPrompt => "cmd",
        Terminal => "term",
        CmdAdmin => "cmd_admin",
        PsAdmin => "ps_admin",
        VsCode => "code",
        Share => "share",
        Label => "label",
        PasteInto => "paste_into",
        CopyPath => "copy_path",
        Shortcut => "shortcut",
        ShortcutDesktop => "shortcut_desktop",
        PinQuickAccess => "pin_qa",
        PinStart => "pin_start",
        PinBar => "pin_bar",
        CalcSize => "calc_size",
        Checksum => "checksum",
        Properties => "properties",
        View => "view",
        Sort => "sort",
        Refresh => "refresh",
        EmptyBin => "empty_bin",
    }
}

pub fn from_key(s: &str) -> Option<Item> {
    let k = s.trim();
    CATALOG.iter().copied().find(|&i| key(i) == k)
}

pub fn scope(i: Item) -> Scope {
    match i {
        Open | Properties => Scope::ItemsAndBin,
        View | Sort | Refresh => Scope::Background,
        EmptyBin => Scope::Bin,
        _ => Scope::Items,
    }
}

pub fn scope_label(i: Item) -> &'static str {
    match scope(i) {
        Scope::Items => t!("Файлы и папки", "Files & folders", zh: "文件和文件夹", ja: "ファイルとフォルダー"),
        Scope::Background => t!("Фон папки и рабочего стола", "Folder & desktop background", zh: "文件夹和桌面背景", ja: "フォルダーとデスクトップの背景"),
        Scope::Bin => t!("Корзина", "Recycle Bin", zh: "回收站", ja: "ごみ箱"),
        Scope::ItemsAndBin => t!("Файлы, папки и Корзина", "Files, folders & Recycle Bin", zh: "文件、文件夹和回收站", ja: "ファイル、フォルダー、ごみ箱"),
    }
}

pub fn label(i: Item) -> &'static str {
    match i {
        Cut => t!("Вырезать", "Cut", zh: "剪切", ja: "切り取り"),
        Copy => t!("Копировать", "Copy", zh: "复制", ja: "コピー"),
        Rename => t!("Переименовать", "Rename", zh: "重命名", ja: "名前の変更"),
        Delete => t!("Удалить", "Delete", zh: "删除", ja: "削除"),
        Open => t!("Открыть", "Open", zh: "打开", ja: "開く"),
        OpenTab => t!("Открыть в новой вкладке", "Open in new tab", zh: "在新标签页中打开", ja: "新しいタブで開く"),
        OpenWin => t!("Открыть в новом окне", "Open in new window", zh: "在新窗口中打开", ja: "新しいウィンドウで開く"),
        OpenWith => t!("Открыть с помощью…", "Open with…", zh: "打开方式…", ja: "プログラムから開く…"),
        OpenLocation => t!("Открыть расположение файла", "Open file location", zh: "打开文件所在的位置", ja: "ファイルの場所を開く"),
        Wallpaper => t!("Сделать фоном рабочего стола", "Set as desktop background", zh: "设为桌面背景", ja: "デスクトップの背景に設定"),
        Extract => t!("Извлечь…", "Extract…", zh: "提取…", ja: "展開…"),
        Zip => t!("Сжать в ZIP", "Compress to ZIP", zh: "压缩为 ZIP", ja: "ZIP に圧縮"),
        CmdPrompt => t!("Открыть в командной строке", "Open in Command Prompt", zh: "在命令提示符中打开", ja: "コマンド プロンプトで開く"),
        Terminal => t!("Открыть в Терминале", "Open in Terminal", zh: "在终端中打开", ja: "ターミナルで開く"),
        CmdAdmin => t!("Командная строка (администратор)", "Command Prompt (Admin)", zh: "命令提示符（管理员）", ja: "コマンド プロンプト (管理者)"),
        PsAdmin => t!("PowerShell (администратор)", "PowerShell (Admin)", zh: "PowerShell（管理员）", ja: "PowerShell (管理者)"),
        VsCode => t!("Открыть в VS Code", "Open in VS Code", zh: "在 VS Code 中打开", ja: "VS Code で開く"),
        Share => t!("Отправить / Поделиться", "Share", zh: "共享", ja: "共有"),
        Label => t!("Цветная метка", "Color label", zh: "颜色标签", ja: "カラー ラベル"),
        PasteInto => t!("Вставить в папку", "Paste into folder", zh: "粘贴到文件夹", ja: "フォルダーに貼り付け"),
        CopyPath => t!("Копировать как путь", "Copy as path", zh: "复制文件地址", ja: "パスのコピー"),
        Shortcut => t!("Создать ярлык", "Create shortcut", zh: "创建快捷方式", ja: "ショートカットの作成"),
        ShortcutDesktop => t!("Отправить на рабочий стол (ярлык)", "Send to Desktop (shortcut)", zh: "发送到桌面快捷方式", ja: "デスクトップに送る (ショートカット)"),
        PinQuickAccess => t!("Закрепить на панели быстрого доступа", "Pin to Quick access", zh: "固定到快速访问", ja: "クイック アクセスにピン留め"),
        PinStart => t!("Закрепить на начальном экране", "Pin to Start", zh: "固定到“开始”屏幕", ja: "スタートにピン留め"),
        PinBar => t!("Закрепить на панели задач", "Pin to taskbar", zh: "固定到任务栏", ja: "タスク バーにピン留め"),
        CalcSize => t!("Подсчитать размер", "Calculate size", zh: "计算大小", ja: "サイズを計算"),
        Checksum => t!("Контрольная сумма", "Checksum", zh: "校验和", ja: "チェックサム"),
        Properties => t!("Свойства", "Properties", zh: "属性", ja: "プロパティ"),
        View => t!("Вид", "View", zh: "查看", ja: "表示"),
        Sort => t!("Сортировка", "Sort by", zh: "排序方式", ja: "並べ替え"),
        Refresh => t!("Обновить", "Refresh", zh: "刷新", ja: "最新の情報に更新"),
        EmptyBin => t!("Очистить корзину", "Empty Recycle Bin", zh: "清空回收站", ja: "ごみ箱を空にする"),
    }
}

pub fn default_shown(_i: Item) -> bool {
    true
}

pub fn is_enabled_in(disabled_mask: u64, i: Item) -> bool {
    disabled_mask & (1u64 << (i as u8)) == 0
}

pub fn set_enabled_in(disabled_mask: u64, i: Item, on: bool) -> u64 {
    let bit = 1u64 << (i as u8);
    if on { disabled_mask & !bit } else { disabled_mask | bit }
}

pub fn toggle_in(disabled_mask: u64, i: Item) -> u64 {
    disabled_mask ^ (1u64 << (i as u8))
}

pub fn parse_disabled(text: &str) -> u64 {
    let mut mask = 0u64;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let key_str = line.strip_prefix('-').unwrap_or(line).trim();
        let (k, off) = match key_str.split_once('=') {
            Some((k, v)) => (k.trim(), matches!(v.trim(), "0" | "false" | "off")),
            None => (key_str, true),
        };
        if off {
            if let Some(it) = from_key(k) {
                mask |= 1u64 << (it as u8);
            }
        }
    }
    mask
}

pub fn format_disabled(disabled_mask: u64) -> String {
    let mut out = String::from("# WinRust custom context menu disabled items (one key per line)\n");
    for i in CATALOG {
        if !is_enabled_in(disabled_mask, i) {
            out.push_str(key(i));
            out.push('\n');
        }
    }
    out
}

pub fn store_path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("topbar-ctxitems.txt")
}

pub fn load_disabled() -> u64 {
    // The Settings writer lives in another process. Read this small file on every popup.
    std::fs::read_to_string(store_path()).map(|s| parse_disabled(&s)).unwrap_or(0)
}

pub fn is_enabled(i: Item) -> bool {
    is_enabled_in(load_disabled(), i)
}

pub fn save_disabled(mask: u64) {
    let path = store_path();
    let result = if mask == 0 {
        std::fs::remove_file(&path).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }
        })
    } else {
        path.parent().filter(|p| !p.as_os_str().is_empty()).map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| crate::style::write_atomic_bytes(&path, format_disabled(mask).as_bytes()))
    };
    crate::trace::log("settings", &format!("ctxitems save mask={mask:#011x} result={result:?}"));
}

pub fn toggle(i: Item) {
    save_disabled(toggle_in(load_disabled(), i));
}

pub fn reset_defaults() {
    save_disabled(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_round_trip() {
        let mut seen = HashSet::new();
        for i in CATALOG {
            assert!(seen.insert(key(i)), "duplicate key {}", key(i));
            assert_eq!(from_key(key(i)), Some(i));
            assert!(default_shown(i));
        }
        let mut mask = 0u64;
        for i in [Cut, Rename, PinStart, Refresh, EmptyBin] {
            mask = toggle_in(mask, i);
            assert!(!is_enabled_in(mask, i));
        }
        assert!(is_enabled_in(mask, Copy));
        let txt = format_disabled(mask);
        assert_eq!(parse_disabled(&txt), mask);
        assert_eq!(parse_disabled(""), 0);
        assert_eq!(parse_disabled("cut=0\ncopy=1\n-properties\n"), (1u64 << (Cut as u8)) | (1u64 << (Properties as u8)));
    }
}
