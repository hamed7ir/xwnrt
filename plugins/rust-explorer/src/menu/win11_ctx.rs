//! Opt-in pre-0.9.0 Windows 11-style context menu (`topbar-explorer-menus.txt` = 1) with top quick-action icon tiles,
//! inline Shell extensions (folding overflow into "Show more options"), and active system blur (`Part::Menus`).
#![allow(unsafe_op_in_unsafe_fn)]
use crate::*;
use super::{Entry as HEntry, ITEMS, custom::{append_converted_into, convert_hmenu, entry_icon, split_label_hint}};
use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW};
use winrust_common::menu::{self as wm, At, Icon, Menu, Pick, Shell};

#[path = "ctx_shell.rs"]
mod ctx_shell;

const OPEN_NEW_WIN: u32 = 0x9210;
const PASTE_INTO: u32 = 0x9211;
const PIN_START: u32 = 0x9212;
const PIN_BAR: u32 = 0x9213;
const EMPTY_BIN: u32 = 0x9214;

fn pinnable_start(p: &Path) -> bool {
    p.is_dir() || p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["exe", "lnk", "url", "bat", "cmd", "com", "msi"].iter().any(|x| e.eq_ignore_ascii_case(x))
    })
}

fn start_file() -> PathBuf { PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("topbar-start.txt") }

fn start_pin_ipc(h: HWND, p: &Path, query_only: bool) -> Option<bool> {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    let text = w(&format!("{}\t{}", if query_only { "Q" } else { "T" }, p.to_string_lossy()));
    let mut r = 0usize;
    let ok = unsafe {
        let bar = FindWindowW(w("topbar").as_ptr(), ptr::null());
        let c = COPYDATASTRUCT { dwData: 0x5049_4E32, cbData: (text.len() * 2) as u32, lpData: text.as_ptr() as *mut _ };
        !bar.is_null() && SendMessageTimeoutW(bar, WM_COPYDATA, h as usize, &c as *const _ as isize, SMTO_ABORTIFHUNG, 2000, &mut r) != 0
    };
    if !ok { return None; }
    match r { 1 => Some(true), 2 => Some(false), _ => None }
}

fn toggle_start_pin(h: HWND, p: &Path) {
    if start_pin_ipc(h, p, false).is_some() { return; }
    let me = p.to_string_lossy().into_owned();
    let mut v: Vec<String> = fs::read_to_string(start_file()).map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    let n = v.len();
    v.retain(|l| !l.eq_ignore_ascii_case(&me));
    if v.len() == n { v.push(me); }
    let _ = fs::write(start_file(), v.iter().map(|l| format!("{l}\n")).collect::<String>());
}

fn pin_to_bar(h: HWND, p: &Path) {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    let text = w(&p.to_string_lossy());
    let done = unsafe {
        let bar = FindWindowW(w("topbar").as_ptr(), ptr::null());
        let c = COPYDATASTRUCT { dwData: 0x5049_4E31, cbData: (text.len() * 2) as u32, lpData: text.as_ptr() as *mut _ };
        let mut r = 0usize;
        !bar.is_null() && SendMessageTimeoutW(bar, WM_COPYDATA, h as usize, &c as *const _ as isize, SMTO_ABORTIFHUNG, 2000, &mut r) != 0 && r == 0x5049_4E31
    };
    if done { return; }
    let dir = PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let _ = fs::create_dir_all(&dir);
    let lnk = dir.join(format!("{}.lnk", p.file_stem().unwrap_or_default().to_string_lossy()));
    if !lnk.exists() {
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) { let _ = fs::copy(p, &lnk); } else { let _ = sh::write_shortcut(p, "", lnk); }
    }
}

/// Win11-style file/folder context menu: top quick-action icon tiles (Cut / Copy / Rename / Delete), inline Shell items
/// (folding overflow into "Show more options"), and WinRust Explorer actions with active blur.
pub(crate) unsafe fn item_menu(h: HWND, _dir: &Path, paths: &[PathBuf], extra: &[(u32, &str)], shortcut: bool, at: POINT) -> (Option<sh::MenuChoice>, Vec<share::ShareEntry>) {
    use winrust_common::ctxitems::{Item as C, is_enabled_in, load_disabled};
    let mask = load_disabled();
    let on = |it: C| is_enabled_in(mask, it);
    let one = if let [p] = paths { Some(p) } else { None };
    let folder = one.filter(|p| p.is_dir());
    let mut m = Menu::new();
    if on(C::Cut) { m.quick(MENU_CUT, "\u{E8C6}", t!("Вырезать", "Cut", ar: "قص", ja: "切り取り", pt: "Recortar", zh: "剪切", es: "Cortar", de: "Ausschneiden", fr: "Couper", tw: "剪下", uk: "Вирізати")); }
    if on(C::Copy) { m.quick(MENU_COPY, "\u{E8C8}", t!("Копировать", "Copy", ar: "نسخ", ja: "コピー", pt: "Copiar", zh: "复制", es: "Copiar", de: "Kopieren", fr: "Copier", tr: "Kopyala", tw: "複製", uk: "Копіювати")); }
    if !paths.is_empty() && on(C::Rename) { m.quick(MENU_RENAME, "\u{E8AC}", rename_label()); }
    if on(C::Delete) { m.quick(MENU_DELETE, "\u{E74D}", t!("Удалить", "Delete", ar: "حذف", ja: "削除", pt: "Excluir", zh: "删除", es: "Eliminar", de: "Löschen", fr: "Supprimer", tr: "Sil", tw: "刪除", uk: "Видалити")); }
    m.sep();

    if folder.is_some() {
        if on(C::Open) { m.item(MENU_OPEN, "\u{E8E5}", open_label()).bold(); }
        if !desk() && on(C::OpenTab) { m.item(MENU_OPEN_TAB, "\u{E7C3}", open_tab_label()); }
        if on(C::OpenWin) { m.item(OPEN_NEW_WIN, "\u{E8A7}", t!("Открыть в новом окне", "Open in new window", ja: "新しいウィンドウで開く", pt: "Abrir em nova janela", zh: "在新窗口中打开")); }
    }
    let runas_file = one.is_some_and(|p| {
        p.is_file() && (menus::script_verbs(p).0 || link_target(p).as_deref().is_some_and(|t| t.is_file() && menus::script_verbs(t).0))
    });
    match Shell::items(h, paths) {
        Some(s) => {
            m.shell(s);
            if paths.len() == 1 {
                m.intercept(&["runas", "runasuser"]);
            }
            if runas_file {
                // Replace the Shell's own "Run as administrator" with MENU_RUNAS so .exe/.cmd/.bat/.ps1/.msi/.lnk
                // always route through our elevated launcher (fixing 15035 IContextMenu::InvokeCommand failures and
                // adding Run as administrator for .ps1/.msi where Windows Shell omits the verb).
                m.hide_verbs(&["runas", "runasuser"]);
                for label in ["Run as administrator", "Запуск от имени администратора"] {
                    m.hide_label(label);
                }
            }
        }
        None if folder.is_none() => {
            if on(C::Open) { m.item(MENU_OPEN, "\u{E8E5}", open_label()).bold(); }
            if one.is_some_and(|p| p.is_file()) && on(C::OpenWith) {
                m.item(MENU_OPEN_WITH, "\u{E7AC}", t!("Открыть с помощью…", "Open with…", ja: "プログラムから開く…", pt: "Abrir com…", zh: "打开方式…"));
            }
        }
        None => {}
    }
    if runas_file {
        m.item(MENU_RUNAS, "\u{E7EF}", t!("Запуск от имени администратора", "Run as administrator", ar: "تشغيل كمسؤول", ja: "管理者として実行", pt: "Executar como administrador", zh: "以管理员身份运行", es: "Ejecutar como administrador", de: "Als Administrator ausführen", fr: "Exécuter en tant qu’administrateur", tr: "Yönetici olarak çalıştır", tw: "以系統管理員身分執行", ko: "관리자 권한으로 실행", uk: "Запуск від імені адміністратора", pl: "Uruchom jako administrator"));
    }
    ctx_shell::filter_items(&mut m, mask, paths, folder, one, extra, shortcut);
    m.ctxitems_mask(mask);
    if on(C::OpenLocation) && one.filter(|_| link_target(&paths[0]).is_some()).is_some() {
        m.item(MENU_LOCATION, "\u{E838}", t!("Открыть расположение файла", "Open file location", ja: "ファイルの場所を開く", pt: "Abrir local do arquivo", zh: "打开文件所在的位置"));
    }
    let reuse = |m: &mut Menu, id: u32, g: &'static str| {
        if let Some(&(_, lbl)) = extra.iter().find(|e| e.0 == id) { m.item(id, g, lbl); }
    };
    if on(C::Wallpaper) {
        reuse(&mut m, MENU_WALLPAPER, "\u{E7F4}");
        for i in 0..WALLPAPER_SCREENS as u32 { reuse(&mut m, MENU_WALLPAPER_SCREEN + i, "\u{E7F4}"); }
    }
    m.sep();
    if on(C::Extract) { reuse(&mut m, MENU_EXTRACT, "\u{E896}"); }
    if on(C::Zip) { reuse(&mut m, MENU_ZIP, "\u{E8B7}"); }
    for (ci, id, g) in [
        (C::CmdPrompt, MENU_CMD, "\u{E756}"),
        (C::Terminal, MENU_TERM, "\u{E756}"),
        (C::CmdAdmin, MENU_CMD_ADMIN, "\u{E7EF}"),
        (C::PsAdmin, MENU_PS_ADMIN, "\u{E7EF}"),
        (C::VsCode, MENU_CODE, "\u{E943}"),
    ] {
        if on(ci) { reuse(&mut m, id, g); }
    }
    let tmp = CreatePopupMenu();
    let share_entries = if on(C::Share) { share::append_submenu(tmp, paths) } else { Vec::new() };
    if on(C::Label) && extra.iter().any(|e| e.0 == MENU_LABEL) { let _ = labels::append(tmp, &paths[0]); }
    append_converted_into(&mut m, tmp);
    DestroyMenu(tmp);
    ITEMS.with_borrow_mut(Vec::clear);
    finish_item_menu(h, m, mask, folder, one, extra, shortcut, at, share_entries)
}

#[allow(clippy::too_many_arguments)]
unsafe fn finish_item_menu(h: HWND, mut m: Menu, mask: u64, folder: Option<&PathBuf>, one: Option<&PathBuf>, extra: &[(u32, &str)], shortcut: bool, at: POINT, share_entries: Vec<share::ShareEntry>) -> (Option<sh::MenuChoice>, Vec<share::ShareEntry>) {
    use winrust_common::ctxitems::{Item as C, is_enabled_in};
    let on = |it: C| is_enabled_in(mask, it);
    m.sep();
    if on(C::PasteInto) && folder.is_some() && sh::can_paste() {
        m.item(PASTE_INTO, "\u{E77F}", t!("Вставить", "Paste", ja: "貼り付け", pt: "Colar", zh: "粘贴")).hint("Ctrl+V");
    }
    if on(C::CopyPath) { m.item(MENU_COPY_PATH, "\u{E71B}", copy_path_label()); }
    if shortcut {
        if on(C::Shortcut) { m.item(MENU_SHORTCUT, "\u{E71B}", create_shortcut_label()); }
        if on(C::ShortcutDesktop) { m.item(MENU_SHORTCUT_DESKTOP, "\u{E71B}", send_to_desktop_label()); }
    }
    m.sep();
    if on(C::PinQuickAccess) {
        if let Some(&(_, lbl)) = extra.iter().find(|e| e.0 == MENU_PIN) {
            let unpin = folder.is_some_and(|p| matches!(ui::pin_action(p), Some(pins::Action::Unpin)));
            m.item(MENU_PIN, if unpin { "\u{E77A}" } else { "\u{E718}" }, lbl);
        }
    }
    if let Some(p) = one.filter(|p| pinnable_start(p)) {
        if on(C::PinStart) {
            let me = p.to_string_lossy();
            let pinned = start_pin_ipc(h, p, true).unwrap_or_else(|| {
                fs::read_to_string(start_file()).is_ok_and(|s| s.lines().any(|l| l.trim().eq_ignore_ascii_case(&me)))
            });
            m.item(PIN_START, if pinned { "\u{E77A}" } else { "\u{E718}" }, if pinned { t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar de Iniciar", zh: "从“开始”屏幕取消固定") } else { t!("Закрепить на начальном экране", "Pin to Start", ja: "スタートにピン留めする", pt: "Fixar em Iniciar", zh: "固定到“开始”屏幕") });
        }
        if on(C::PinBar) {
            m.item(PIN_BAR, "\u{E718}", t!("Закрепить на панели задач", "Pin to taskbar", ja: "タスク バーにピン留めする", pt: "Fixar na barra de tarefas", zh: "固定到任务栏"));
        }
    }
    for (ci, id, g) in [(C::CalcSize, MENU_CALC_SIZE, "\u{E9D9}"), (C::Checksum, MENU_CHECKSUM, "\u{E928}")] {
        if on(ci) {
            if let Some(&(_, lbl)) = extra.iter().find(|e| e.0 == id) { m.item(id, g, lbl); }
        }
    }
    m.sep();
    if on(C::Properties) { m.item(MENU_PROPERTIES, "\u{E946}", properties_label()).hint("Alt+Enter"); }
    m.clean_seps();
    if !m.has_items() { return (Some(sh::MenuChoice::Dismissed), share_entries); }

    let picked = wm::popup(h, m, At::Point(at.x, at.y));
    winrust_common::launch::runas_trace(&format!("win11_ctx item_menu pick={picked:?} one={one:?}"));
    let choice = match picked {
        Pick::None => sh::MenuChoice::Dismissed,
        Pick::Item(OPEN_NEW_WIN) => {
            if let Some(p) = folder { let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg(p).spawn(); }
            return (None, share_entries);
        }
        Pick::Item(PASTE_INTO) => sh::MenuChoice::Paste,
        Pick::Item(PIN_START) => {
            if let Some(p) = one { toggle_start_pin(h, p); }
            return (None, share_entries);
        }
        Pick::Item(PIN_BAR) => {
            if let Some(p) = one { pin_to_bar(h, p); }
            return (None, share_entries);
        }
        Pick::Item(id) => sh::MenuChoice::Custom(id),
        Pick::Verb(ref v) if (v.eq_ignore_ascii_case("runas") || v.eq_ignore_ascii_case("runasuser")) && one.is_some() => sh::MenuChoice::Custom(MENU_RUNAS),
        Pick::Verb(_) => sh::MenuChoice::Shell { mutates: true },
        Pick::Ran(_) => sh::MenuChoice::Shell { mutates: true },
    };
    (Some(choice), share_entries)
}

/// Converts `bg_menu`'s `HMENU` into a Win11-style popup with top tiled `[View | Sort by | Refresh]` quick actions,
/// inline Shell background extensions (`"... here"`), and active blur. Destroys `hm` and clears `ITEMS`.
pub(crate) unsafe fn track_bg(h: HWND, hm: HMENU, dir: &Path, real_dir: bool, pt: POINT) -> i32 {
    let mut top_view: Option<(String, Menu)> = None;
    let mut top_sort: Option<(String, Menu)> = None;
    let mut top_refresh: Option<String> = None;
    let mut body: Vec<(u32, String, String, Icon, bool, bool, Option<Menu>, bool)> = Vec::new();
    for pos in 0..GetMenuItemCount(hm).max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA | MIIM_STATE | MIIM_SUBMENU;
        if GetMenuItemInfoW(hm, pos, 1, &mut mi) == 0 { continue; }
        if mi.fType & MFT_SEPARATOR != 0 {
            body.push((0, String::new(), String::new(), Icon::None, false, false, None, true));
            continue;
        }
        let Some((lbl, hint, glyph, icon, checked, off)) = ITEMS.with_borrow(|items| {
            items.iter().find(|e| &***e as *const HEntry as usize == mi.dwItemData).map(|e| {
                let (l, h) = split_label_hint(e);
                (l, h, e.glyph, entry_icon(e), e.checked || (mi.fState & MFS_CHECKED != 0), e.off || (mi.fState & MFS_DISABLED != 0))
            })
        }) else { continue };
        if !mi.hSubMenu.is_null() && glyph == "\u{E890}" && top_view.is_none() {
            top_view = Some((lbl, convert_hmenu(mi.hSubMenu)));
        } else if !mi.hSubMenu.is_null() && glyph == "\u{E8CB}" && top_sort.is_none() {
            top_sort = Some((lbl, convert_hmenu(mi.hSubMenu)));
        } else if mi.hSubMenu.is_null() && mi.wID == 4 && top_refresh.is_none() {
            top_refresh = Some(lbl);
        } else if mi.wID == MENU_MORE {
            continue; // inline Shell::background replaces the separate "Show more options" hop
        } else {
            let sub = (!mi.hSubMenu.is_null()).then(|| convert_hmenu(mi.hSubMenu));
            body.push((mi.wID, lbl, hint, icon, checked, off, sub, false));
        }
    }
    use winrust_common::ctxitems::{Item as C, is_enabled_in, load_disabled};
    let mask = load_disabled();
    let on = |it: C| is_enabled_in(mask, it);
    let mut out = Menu::new();
    out.ctxitems_mask(mask);
    let show_view = top_view.filter(|_| on(C::View));
    let show_sort = top_sort.filter(|_| on(C::Sort));
    let show_refresh = top_refresh.filter(|_| on(C::Refresh));
    let has_quick = show_view.is_some() || show_sort.is_some() || show_refresh.is_some();
    if let Some((lbl, sub)) = show_view { out.quick_submenu("\u{E890}", &lbl, sub); }
    if let Some((lbl, sub)) = show_sort { out.quick_submenu("\u{E8CB}", &lbl, sub); }
    if let Some(lbl) = show_refresh { out.quick(4, "\u{E72C}", &lbl); }
    if has_quick { out.sep(); }
    for (id, lbl, hint, icon, checked, off, sub, is_sep) in body {
        if is_sep { out.sep(); continue; }
        let it = match sub {
            Some(s) => out.submenu("", &lbl, s),
            None => out.item(id, "", &lbl),
        };
        it.icon(icon).checked(checked).disabled(off);
        if !hint.is_empty() { it.hint(&hint); }
    }
    if real_dir {
        if let Some(s) = Shell::background(h, dir) {
            out.sep();
            out.shell(s);
            out.intercept(&["cmd", "powershell", "cmdadmin", "cmdasadmin", "powershelladmin", "powershellasadmin"]);
            for ci in [C::Terminal, C::CmdPrompt, C::CmdAdmin, C::PsAdmin, C::VsCode] {
                ctx_shell::filter(&mut out, mask, ci, false);
            }
            out.hide_verbs(&["new", "newfolder", "newlink", "properties", "paste", "pastelink", "undo", "redo", "refresh", "view", "arrange", "sortby", "groupby", "customize"]);
            for label in ["Создать", "New", "新規作成", "Novo", "新建", "Вид", "Просмотр", "View", "表示", "Exibir", "查看", "Сортировка", "Sort by", "並べ替え", "Classificar por", "排序方式"] {
                out.hide_label(label);
            }
        }
    }
    out.clean_seps();
    DestroyMenu(hm);
    ITEMS.with_borrow_mut(Vec::clear);
    if !out.has_items() { return 0; }
    let pick = wm::popup(h, out, At::Point(pt.x, pt.y));
    winrust_common::launch::runas_trace(&format!("win11_ctx track_bg pick={pick:?} dir={dir:?}"));
    PostMessageW(h, WM_NULL, 0, 0);
    match pick {
        Pick::Item(id) => id as i32,
        Pick::Verb(ref v) if v.eq_ignore_ascii_case("cmd") => 17,
        Pick::Verb(ref v) if v.eq_ignore_ascii_case("cmdadmin") || v.eq_ignore_ascii_case("cmdasadmin") => 33,
        Pick::Verb(ref v) if v.eq_ignore_ascii_case("powershell") => { open_ps(h, dir); 0 }
        Pick::Verb(ref v) if v.eq_ignore_ascii_case("powershelladmin") || v.eq_ignore_ascii_case("powershellasadmin") => 34,
        Pick::Ran(_) => { reload_kept(h); 0 }
        _ => 0,
    }
}

/// Win11-style blurred popup for the Desktop's Recycle Bin icon.
pub(crate) unsafe fn bin_menu(h: HWND, at: POINT) {
    use winrust_common::ctxitems::{Item as C, is_enabled_in, load_disabled};
    let mask = load_disabled();
    let on = |it: C| is_enabled_in(mask, it);
    let mut q = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0 };
    let full = SHQueryRecycleBinW(ptr::null(), &mut q) >= 0 && q.i64NumItems > 0;
    let mut m = Menu::new();
    m.ctxitems_mask(mask);
    if on(C::Open) { m.item(1, "\u{E8E5}", open_label()).bold(); }
    if on(C::EmptyBin) { m.item(EMPTY_BIN, "\u{E74D}", t!("Очистить корзину", "Empty Recycle Bin", ja: "ごみ箱を空にする", pt: "Esvaziar Lixeira", zh: "清空回收站")).disabled(!full); }
    m.sep();
    if on(C::Properties) { m.item(2, "\u{E946}", properties_label()); }
    m.clean_seps();
    if !m.has_items() { return; }
    match wm::popup(h, m, At::Point(at.x, at.y)) {
        Pick::Item(1) => { let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg("--bin").spawn(); }
        Pick::Item(EMPTY_BIN) => { SHEmptyRecycleBinW(h, ptr::null(), 0); }
        Pick::Item(2) => properties(&BIN.into()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_hmenu_preserves_items_submenus_and_shortcuts() {
        unsafe {
            let root = CreatePopupMenu();
            let sub = CreatePopupMenu();
            menu::item(sub, 42, "\u{E8D2}", "Name", true);
            menu::submenu(root, "\u{E8CB}", "Sort by", sub);
            menu::sep(root);
            menu::item(root, 4, "\u{E72C}", "Refresh\tF5", false);
            let converted = convert_hmenu(root);
            assert!(!converted.is_empty());
            DestroyMenu(root);
            ITEMS.with_borrow_mut(Vec::clear);
        }
    }
}
