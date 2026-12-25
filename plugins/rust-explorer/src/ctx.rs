//! winrust-rt: the right-click menus of the file windows and the desktop (Hamed after kit 19: "context menu misses some
//! critical features like creating new files, and some times it is too tall").
//!
//! - Files and folders: the shell's rows (Open, Open with, Run as administrator, Send to, what 7-Zip and other apps
//!   add) on top, then ours in Explorer's order: archive rows, Cut / Copy / Paste / Copy as path, the pins (Quick
//!   access, Start, taskbar), Delete / Rename / Properties. The shell's twins of our rows are left out. The shared menu
//!   (winrust_common::menu) folds the end of the shell's rows into "Show more options" when the screen is too short.
//! - A folder's empty space and the desktop: View, Sort by, Group by, Refresh, Paste, Paste shortcut, the apps'
//!   "... here" rows, New (newmenu.rs), and on the desktop Display settings and Personalize.
//! - The Recycle Bin icon on the desktop: Open, Empty Recycle Bin, Properties.
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;
use winrust_common::menu::{self as wm, Icon, Menu, Pick, Shell};

const OPEN: u32 = 0x9010;
const NEW_TAB: u32 = 0x9011;
const NEW_WINDOW: u32 = 0x9012;
const CUT: u32 = 0x9013;
const COPY: u32 = 0x9014;
const PASTE: u32 = 0x9015;
const COPY_PATH: u32 = 0x9016;
const DELETE: u32 = 0x9017;
const PROPS: u32 = 0x9018;
const PIN_START: u32 = 0x9019;
const PIN_BAR: u32 = 0x901A;
const PASTE_LINK: u32 = 0x901B;
const EMPTY_BIN: u32 = 0x901C;
const DETAILS: u32 = 0x901D;
const THUMBNAILS: u32 = 0x901E;
const GROUP_NONE: u32 = 0x901F;
const GROUP_DATE: u32 = 0x9020;
const DISPLAY: u32 = 0x9021;
const PERSONALIZE: u32 = 0x9022;
const NEW_FOLDER: u32 = 0x9023;
const ITEM_BOXES: u32 = 0x9024;
const VIEW_LARGE: u32 = 0x9030;
const VIEW_MEDIUM: u32 = 0x9031;
const VIEW_SMALL: u32 = 0x9032;
const AUTO_ARRANGE: u32 = 0x9033;
const ALIGN_GRID: u32 = 0x9034;
const SHOW_ICONS: u32 = 0x9035;
const SORT_NAME: u32 = 0x9036;
const SORT_TYPE: u32 = 0x9037;
const SORT_SIZE: u32 = 0x9038;
const SORT_MODIFIED: u32 = 0x9039;
const NEW_KIND: u32 = 0xA000; // + the type's place in newmenu::kinds()

fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

fn l_open() -> &'static str { t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开") }
fn l_props() -> &'static str { t!("Свойства", "Properties", ja: "プロパティ", pt: "Propriedades", zh: "属性") }
fn l_paste() -> &'static str { t!("Вставить", "Paste", ja: "貼り付け", pt: "Colar", zh: "粘贴") }
fn l_cmd() -> &'static str { t!("Открыть командную строку здесь", "Open cmd here", ja: "ここでコマンド プロンプトを開く", pt: "Abrir cmd aqui", zh: "在此处打开命令提示符") }
fn l_new_folder() -> &'static str { t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹") }

/// Text onto the clipboard ("Copy as path").
fn clip_text(h: HWND, s: &str) {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*};
    let u = w(s);
    unsafe {
        if OpenClipboard(h) == 0 { return; }
        EmptyClipboard();
        let g = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2);
        if !g.is_null() {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                ptr::copy_nonoverlapping(u.as_ptr(), p, u.len());
                GlobalUnlock(g);
                if SetClipboardData(13 /* CF_UNICODETEXT */, g as _).is_null() { GlobalFree(g); } // the clipboard owns it otherwise
            }
        }
        CloseClipboard();
    }
}

// ---------------------------------------------------------------- pins (the bar and Start are another program: topbar)

fn start_file() -> PathBuf { PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("topbar-start.txt") }

/// What Start can show and launch: programs, shortcuts (`.lnk`/`.url`), scripts, and folders (desktop folders included).
fn pinnable(p: &Path) -> bool {
    if p.is_dir() {
        return true;
    }
    p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["exe", "lnk", "url", "bat", "cmd", "com", "msi"].iter().any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// Asks the running bar to query (`q=true`) or toggle (`q=false`) a Start pin via WM_COPYDATA "PIN2".
/// Returns `Some(true)` = now pinned, `Some(false)` = now not pinned, `None` = bar not reachable (caller falls back to file).
fn start_pin_ipc(h: HWND, p: &Path, query_only: bool) -> Option<bool> {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    let op = if query_only { "Q" } else { "T" };
    let text = w(&format!("{op}\t{}", p.to_string_lossy()));
    let mut r = 0usize;
    let ok = unsafe {
        let bar = FindWindowW(w("topbar").as_ptr(), ptr::null());
        if bar.is_null() {
            false
        } else {
            let c = COPYDATASTRUCT { dwData: 0x5049_4E32, cbData: (text.len() * 2) as u32, lpData: text.as_ptr() as *mut _ };
            SendMessageTimeoutW(bar, WM_COPYDATA, h as usize, &c as *const _ as isize, SMTO_ABORTIFHUNG, 2000, &mut r) != 0
        }
    };
    if !ok {
        return None;
    }
    match r {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn start_pins() -> Vec<String> {
    fs::read_to_string(start_file()).map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

/// Adds `p` to the Start panel's list or takes it out: one path per line in topbar-start.txt, which the panel reads
/// again every time it opens.
fn toggle_start(h: HWND, p: &Path) {
    if start_pin_ipc(h, p, false).is_some() {
        return;
    }
    // Fallback when topbar is not running: write the file directly, which the next Start open loads.
    let me = p.to_string_lossy().into_owned();
    let mut v = start_pins();
    let n = v.len();
    v.retain(|l| !l.eq_ignore_ascii_case(&me));
    if v.len() == n { v.push(me); }
    let _ = fs::write(start_file(), v.iter().map(|l| format!("{l}\n")).collect::<String>());
}

/// Asks the running bar to pin `p` (WM_COPYDATA "PIN1" + the path; it knows its own list and its unpinned notes).
/// A bar that does not answer yet: the shortcut is put where it keeps its pins and shows after its next start.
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
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let lnk = dir.join(format!("{stem}.lnk"));
    if lnk.exists() { return; }
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) { let _ = fs::copy(p, &lnk); } else { let _ = sh::make_link(&p.to_path_buf(), &lnk); }
}

// ---------------------------------------------------------------- deleting

/// Delete from the menu, the toolbar or the Del key: into the Recycle Bin; with Shift for good, after a question.
pub fn delete_asking(h: HWND, paths: &[PathBuf], dir: &PathBuf) {
    if paths.is_empty() { return; }
    if !shift() || !copywin::plain(paths) { return delete(h, paths, dir); }
    let what = match paths {
        [p] => tf!("Удалить «{}» навсегда?", "Are you sure you want to permanently delete \"{}\"?", ja: "\"{}\" を完全に削除しますか?", pt: "Tem certeza de que deseja excluir \"{}\" permanentemente?", zh: "确实要永久删除“{}”吗?", p.file_name().unwrap_or_default().to_string_lossy()),
        _ => tf!("Удалить эти элементы ({}) навсегда?", "Are you sure you want to permanently delete these {} items?", ja: "これら {} 個の項目を完全に削除しますか?", pt: "Tem certeza de que deseja excluir permanentemente estes {} itens?", zh: "确实要永久删除这 {} 项吗?", paths.len()),
    };
    let title = t!("Удаление", "Delete", ja: "削除", pt: "Excluir", zh: "删除");
    if winrust_common::confirm::ask(h, title, &what, false) {
        copywin::shell(h, copywin::What::Erase, paths.to_vec(), None);
    }
}

// ---------------------------------------------------------------- files and folders

/// The menu of the selected rows.
pub fn item_menu(h: HWND, dir: &Path, paths: &[PathBuf]) {
    if zipx::split_zip(dir).is_some() { return zip_menu(h, paths); }
    // a phone's items are no files: the shell's own menu alone, as before
    if paths.iter().any(sh::is_portable) {
        let _ = sh::show(h, paths, &[]);
        return reload(h);
    }
    let one = if let [p] = paths { Some(p) } else { None };
    let folder = one.filter(|p| p.is_dir());
    let busy = jobs::busy();
    let dir_buf = dir.to_path_buf();
    let mut m = Menu::new();
    if desk() { m.scroll_only(); }
    m.quick(CUT, "\u{E8C6}", t!("Вырезать", "Cut", ja: "切り取り", pt: "Recortar", zh: "剪切"));
    m.quick(COPY, "\u{E8C8}", t!("Копировать", "Copy", ja: "コピー", pt: "Copiar", zh: "复制"));
    if one.is_some() { m.quick(MENU_RENAME, "\u{E8AC}", t!("Переименовать", "Rename", ja: "名前の変更", pt: "Renomear", zh: "重命名")); }
    m.quick(DELETE, "\u{E74D}", t!("Удалить", "Delete", ja: "削除", pt: "Excluir", zh: "删除"));
    m.sep();
    // a folder opens here (the shell's Open would start whatever program is registered for folders)
    if folder.is_some() {
        m.item(OPEN, "\u{E8E5}", l_open()).bold();
        if !desk() { m.item(NEW_TAB, "\u{E7C3}", t!("Открыть в новой вкладке", "Open in new tab", ja: "新しいタブで開く", pt: "Abrir em nova guia", zh: "在新标签页中打开")); }
        m.item(NEW_WINDOW, "\u{E8A7}", t!("Открыть в новом окне", "Open in new window", ja: "新しいウィンドウで開く", pt: "Abrir em nova janela", zh: "在新窗口中打开"));
    }
    match Shell::items(h, paths) {
        Some(s) => { m.shell(s); }
        None if folder.is_none() => { m.item(OPEN, "\u{E8E5}", l_open()).bold(); } // the shell knows nothing of it: at least Open
        None => {}
    }
    // ours do these (in our colours, with our copy window, into our lists); the pins of Explorer's Start and taskbar
    // do nothing without Explorer as the shell
    m.hide_verbs(&["cut", "copy", "delete", "rename", "properties", "pintohome", "pintostartscreen", "taskbarpin", "taskbarunpin", "unpinfromstart", "startpin", "startunpin"]);
    if folder.is_some() { m.hide_verbs(&["open", "opennewwindow", "opennewprocess", "opennewtab", "explore", "paste"]); }
    if let Some(name) = sh::system_zip_name() { m.hide_label(&name); }
    m.sep();
    if paths.iter().all(|p| p.is_file() && jobs::is_archive(p)) {
        m.item(MENU_EXTRACT, "\u{E896}", t!("Извлечь сюда", "Extract here", ja: "ここに展開", pt: "Extrair aqui", zh: "解压到此处")).disabled(busy);
    }
    m.item(MENU_ZIP, "\u{E7B8}", t!("Сжать в ZIP", "Compress to ZIP", ja: "ZIP に圧縮", pt: "Compactar em ZIP", zh: "压缩为 ZIP")).disabled(busy);
    if folder.is_some() {
        m.item(MENU_CMD, "\u{E756}", l_cmd());
        m.item(MENU_PS, "\u{E756}", t!("Открыть PowerShell здесь", "Open PowerShell here", ja: "ここで PowerShell を開く", pt: "Abrir PowerShell aqui", zh: "在此处打开 PowerShell"));
        if wt().is_some() { m.item(MENU_TERM, "\u{E756}", term_label()); }
    }
    if one.is_some() && code().is_some() { m.item(MENU_CODE, "\u{E943}", code_label()); }
    m.sep();
    if folder.is_some() { m.item(PASTE, "\u{E77F}", l_paste()).disabled(!can_paste()); }
    m.item(COPY_PATH, "\u{E71B}", t!("Копировать как путь", "Copy as path", ja: "パスのコピー", pt: "Copiar como caminho", zh: "复制为路径"));
    m.sep();
    if let Some(p) = folder {
        let pinned = ui::pins().contains(p);
        m.item(MENU_PIN, if pinned { "\u{E77A}" } else { "\u{E718}" }, if pinned { t!("Открепить от быстрого доступа", "Unpin from Quick access", ja: "クイック アクセスからピン留めを解除", pt: "Desafixar do Acesso rápido", zh: "从快速访问取消固定") } else { t!("Закрепить в быстром доступе", "Pin to Quick access", ja: "クイック アクセスにピン留め", pt: "Fixar no Acesso rápido", zh: "固定到快速访问") });
    }
    if let Some(p) = one.filter(|p| pinnable(p)) {
        let me = p.to_string_lossy();
        let pinned = start_pin_ipc(h, p, true).unwrap_or_else(|| start_pins().iter().any(|l| l.eq_ignore_ascii_case(&me)));
        m.item(PIN_START, if pinned { "\u{E77A}" } else { "\u{E718}" }, if pinned { t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar de Iniciar", zh: "从“开始”屏幕取消固定") } else { t!("Закрепить на начальном экране", "Pin to Start", ja: "スタートにピン留めする", pt: "Fixar em Iniciar", zh: "固定到“开始”屏幕") });
        m.item(PIN_BAR, "\u{E718}", t!("Закрепить на панели задач", "Pin to taskbar", ja: "タスク バーにピン留めする", pt: "Fixar na barra de tarefas", zh: "固定到任务栏"));
    }
    m.sep();
    m.item(PROPS, "\u{E946}", l_props()).hint("Alt+Enter");

    let before = sh::top_windows();
    match wm::popup(h, m, menu_at()) {
        Pick::Item(id) => match id {
            OPEN => if let Some(p) = one { unsafe { activate(h, p.clone(), p.is_dir()) } },
            NEW_TAB => if let Some(p) = folder { tab_open(p.clone()) },
            NEW_WINDOW => if let Some(p) = folder { let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg(p).spawn(); },
            MENU_CMD => open_cmd(folder.map_or(dir, |p| p.as_path())),
            MENU_PS => open_powershell(folder.map_or(dir, |p| p.as_path())),
            MENU_TERM => open_term(folder.map_or(dir, |p| p.as_path())),
            MENU_CODE => open_code(&paths[0]),
            MENU_PIN => ui::toggle_pin(&paths[0]),
            PIN_START => toggle_start(h, &paths[0]),
            PIN_BAR => pin_to_bar(h, &paths[0]),
            CUT | COPY => { let _ = sh::clip_set(h, paths, id == CUT); }
            PASTE => if let Some(p) = folder { paste(h, p); },
            COPY_PATH => clip_text(h, &paths.iter().map(|p| format!("\"{}\"", p.display())).collect::<Vec<_>>().join("\r\n")),
            DELETE => { delete_asking(h, paths, &dir_buf); reload(h); }
            MENU_RENAME if native_menu::mode() => native_menu::rename_selected(),
            MENU_RENAME => unsafe {
                let (list, ..) = selected();
                let i = put(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
                if i >= 0 {
                    SetFocus(list);
                    put(list, LVM_EDITLABELW, i as usize, 0);
                }
            },
            PROPS => sh::properties(h, paths),
            MENU_ZIP => {
                let base = if paths.len() == 1 { paths[0].file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { dir.file_name().map_or("Archive".into(), |n| n.to_string_lossy().into_owned()) };
                let dest = jobs::free_name(dir, &format!("{base}.zip"), false);
                jobs::zip(h as isize, paths.to_vec(), dest);
            }
            MENU_EXTRACT => _ = jobs::extract(h as isize, paths.to_vec(), dir_buf),
            _ => {}
        },
        // a shell command ran: its dialogs stay on screen, and what it makes or removes shows when it is done (an
        // archiver may still be working)
        Pick::Ran(_) => {
            sh::keep_on_screen(before);
            reload(h);
            watch_paste(h as isize, dir_buf);
        }
        _ => {}
    }
}

/// Whether Paste would do something: files, shell items or a remote session's files on the clipboard.
fn can_paste() -> bool {
    sh::clip_get().is_some() || sh::clip_has("Shell IDList Array") || sh::clip_has("FileGroupDescriptorW")
}

/// "Paste shortcut": a shortcut in `dir` to each file on the clipboard.
fn paste_links(dir: &Path) {
    let Some((paths, _)) = sh::clip_get() else { return };
    for p in paths {
        let stem = p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        let name = tf!("{} — ярлык.lnk", "{} - Shortcut.lnk", ja: "{} - ショートカット.lnk", pt: "{} - Atalho.lnk", zh: "{} - 快捷方式.lnk", stem);
        let _ = sh::make_link(&p, &jobs::free_name(dir, &name, false));
    }
}

// ---------------------------------------------------------------- the Recycle Bin icon

pub unsafe fn bin_menu(h: HWND) {
    use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW};
    let mut q = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0 };
    let full = SHQueryRecycleBinW(ptr::null(), &mut q) >= 0 && q.i64NumItems > 0;
    let mut m = Menu::new();
    m.item(OPEN, "\u{E8E5}", l_open()).bold();
    m.item(EMPTY_BIN, "\u{E74D}", t!("Очистить корзину", "Empty Recycle Bin", ja: "ごみ箱を空にする", pt: "Esvaziar Lixeira", zh: "清空回收站")).disabled(!full);
    m.sep();
    m.item(PROPS, "\u{E946}", l_props());
    match wm::popup(h, m, menu_at()) {
        Pick::Item(OPEN) => { let _ = std::process::Command::new(env::current_exe().unwrap_or_default()).arg("--bin").spawn(); }
        Pick::Item(EMPTY_BIN) => { SHEmptyRecycleBinW(h, ptr::null(), 0); } // Windows asks first
        Pick::Item(PROPS) => properties(&PathBuf::from("shell:RecycleBinFolder")),
        _ => {}
    }
}

/// Right click on the desktop's This PC icon: Open (our This PC view) and Properties (System properties), in the same
/// themed WinRust menu as the Recycle Bin and folder menus.
pub unsafe fn pc_menu(h: HWND) {
    let mut m = Menu::new();
    m.item(OPEN, "\u{E8E5}", l_open()).bold();
    m.sep();
    m.item(PROPS, "\u{E946}", l_props());
    match wm::popup(h, m, menu_at()) {
        Pick::Item(OPEN) => open_this_pc(),
        Pick::Item(PROPS) => properties(&PathBuf::from(PC_ROW)),
        _ => {}
    }
}

// ---------------------------------------------------------------- a folder's empty space, the desktop

/// WinRust Settings on one of its pages when it is installed, else Windows' own page.
fn settings(page: &str, uri: &str) {
    match tool("rust-settings") {
        Some(exe) => { let _ = std::process::Command::new(exe).arg(page).spawn(); }
        None => winrust_common::settings::open(uri),
    }
}

/// Right click on empty space: the folder's own menu.
pub unsafe fn bg_menu(h: HWND) {
    let dir = cur_dir();
    let real = zipx::split_zip(&dir).is_none() && dir.is_dir(); // not inside an archive (read-only here)
    let mut m = Menu::new();
    if desk() { m.scroll_only(); }

    if native_menu::mode() {
        use native_menu::{DesktopIconSize as Size, DesktopSort};
        let state = native_menu::view_state().unwrap_or_default();
        let mut view = Menu::new();
        view.item(VIEW_LARGE, "\u{E8B9}", t!("Крупные значки", "Large icons", ja: "大アイコン", pt: "Ícones grandes", zh: "大图标")).radio(state.icon_size == Size::Large);
        view.item(VIEW_MEDIUM, "\u{E8A9}", t!("Средние значки", "Medium icons", ja: "中アイコン", pt: "Ícones médios", zh: "中等图标")).radio(state.icon_size == Size::Medium);
        view.item(VIEW_SMALL, "\u{E8FD}", t!("Мелкие значки", "Small icons", ja: "小アイコン", pt: "Ícones pequenos", zh: "小图标")).radio(state.icon_size == Size::Small);
        view.sep();
        view.item(AUTO_ARRANGE, "\u{E8B7}", t!("Упорядочить значки автоматически", "Auto arrange icons", ja: "アイコンを自動的に整列", pt: "Organizar ícones automaticamente", zh: "自动排列图标")).checked(state.auto_arrange);
        view.item(ALIGN_GRID, "\u{E80A}", t!("Выровнять значки по сетке", "Align icons to grid", ja: "アイコンを等間隔に整列", pt: "Alinhar ícones à grade", zh: "将图标与网格对齐")).checked(state.align_to_grid);
        view.sep();
        view.item(SHOW_ICONS, "\u{E7B3}", t!("Отображать значки рабочего стола", "Show desktop icons", ja: "デスクトップ アイコンの表示", pt: "Mostrar ícones da área de trabalho", zh: "显示桌面图标")).checked(state.show_icons);
        m.quick_submenu("\u{E8A9}", t!("Вид", "View", ja: "表示", pt: "Exibir", zh: "查看"), view);

        let mut sort = Menu::new();
        sort.item(SORT_NAME, "\u{E8D2}", t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称")).radio(state.sort == Some(DesktopSort::Name));
        sort.item(SORT_TYPE, "\u{E7C3}", t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型")).radio(state.sort == Some(DesktopSort::Type));
        sort.item(SORT_SIZE, "\u{E9D9}", t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小")).radio(state.sort == Some(DesktopSort::Size));
        sort.item(SORT_MODIFIED, "\u{E787}", t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期")).radio(state.sort == Some(DesktopSort::Modified));
        m.quick_submenu("\u{E8CB}", t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式"), sort);
        m.quick(4, "\u{E72C}", t!("Обновить", "Refresh", ja: "最新の情報に更新", pt: "Atualizar", zh: "刷新"));
        m.sep();
    } else {
    let mut view = Menu::new();
    if !desk() {
        let thumbs = THUMBS.load(Relaxed);
        view.item(DETAILS, "\u{E8FD}", t!("Таблица", "Details", ja: "詳細", pt: "Detalhes", zh: "详细信息")).radio(!thumbs);
        view.item(THUMBNAILS, "\u{E8B9}", t!("Крупные значки", "Large icons", ja: "大アイコン", pt: "Ícones grandes", zh: "大图标")).radio(thumbs).hint("Ctrl+M");
        view.item(ITEM_BOXES, "\u{E73E}", t!("Флажки элементов", "Item check boxes", ja: "項目のチェック ボックス", pt: "Caixas de seleção de itens", zh: "项目复选框")).checked(ui::checkboxes());
        view.sep();
        // the same switch as Ctrl+H, here because nobody finds the shortcut (#264)
        view.item(16, "\u{E7B3}", t!("Скрытые элементы", "Hidden items", ja: "隠しファイル", pt: "Itens ocultos", zh: "隐藏的项目")).checked(SHOW_HIDDEN.load(Relaxed)).hint("Ctrl+H");
        view.item(15, "\u{E91B}", t!("Предпросмотр при наведении", "Preview on hover", ja: "ポイントしてプレビュー", pt: "Pré-visualizar ao passar o mouse", zh: "悬停预览")).checked(!preview::off_marker().exists());
        view.item(32, "\u{E737}", t!("Все папки в одном окне", "All folders in one window", ja: "すべてのフォルダーを 1 つのウィンドウで", pt: "Todas as pastas em uma janela", zh: "所有文件夹使用同一窗口")).checked(single_marker().exists());
    } else {
        // the desktop's size: icons and their text together
        for (id, size) in [(40u32, 75), (41, 85), (42, 100), (43, 125)] {
            view.item(id, "\u{E8A9}", &tf!("Значки и текст {}%", "Icons and text {}%", ja: "アイコンと文字 {}%", pt: "Ícones e texto {}%", zh: "图标和文字 {}%", size)).radio(desktop_scale() == size);
        }
        view.sep();
        view.item(7, "\u{E7B3}", t!("Отображать значки рабочего стола", "Show desktop icons", ja: "デスクトップ アイコンの表示", pt: "Mostrar ícones da área de trabalho", zh: "显示桌面图标")).checked(!icons_hidden());
    }
    if desk() { m.quick_submenu("\u{E8A9}", t!("Вид", "View", ja: "表示", pt: "Exibir", zh: "查看"), view); } else { m.submenu("\u{E8A9}", t!("Вид", "View", ja: "表示", pt: "Exibir", zh: "查看"), view); }

    let mut sort = Menu::new();
    if !desk() {
        let (col, asc) = (SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed));
        // columns of sort_rows: 0 name, 1 modified, 2 type, 3 size
        let cols = [
            (0usize, "\u{E8D2}", t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称")),
            (1, "\u{E787}", t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期")),
            (2, "\u{E7C3}", t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型")),
            (3, "\u{E9D9}", t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小")),
        ];
        for (c, glyph, lbl) in cols { sort.item(20 + c as u32, glyph, lbl).radio(col == c); }
        sort.sep();
        sort.item(30, "\u{E74A}", t!("По возрастанию", "Ascending", ja: "昇順", pt: "Crescente", zh: "升序")).radio(asc);
        sort.item(31, "\u{E74B}", t!("По убыванию", "Descending", ja: "降順", pt: "Decrescente", zh: "降序")).radio(!asc);
        sort.sep();
        sort.item(14, "\u{E8B7}", t!("Папки сверху", "Folders first", ja: "フォルダーを先頭に表示", pt: "Pastas primeiro", zh: "文件夹优先")).checked(!mixed_marker().exists());
    } else {
        sort.item(8, "\u{E8D2}", t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称"));
        sort.item(9, "\u{E787}", t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期"));
        sort.item(10, "\u{E9D9}", t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小"));
        sort.sep();
        sort.item(11, "\u{E80A}", t!("Выровнять значки по сетке", "Align icons to grid", ja: "アイコンを等間隔に整列", pt: "Alinhar ícones à grade", zh: "将图标与网格对齐"));
    }
    if desk() { m.quick_submenu("\u{E8CB}", t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式"), sort); } else { m.submenu("\u{E8CB}", t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式"), sort); }
    if !desk() {
        let mut group = Menu::new();
        let on = group_on();
        group.item(GROUP_NONE, "", t!("(Нет)", "(None)", ja: "(なし)", pt: "(Nenhum)", zh: "(无)")).radio(!on);
        group.item(GROUP_DATE, "\u{E787}", t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期")).radio(on);
        m.submenu("\u{E81C}", t!("Группировка", "Group by", ja: "グループで表示", pt: "Agrupar por", zh: "分组依据"), group);
    }
    if desk() { m.quick(4, "\u{E72C}", t!("Обновить", "Refresh", ja: "最新の情報に更新", pt: "Atualizar", zh: "刷新")); } else { m.item(4, "\u{E72C}", t!("Обновить", "Refresh", ja: "最新の情報に更新", pt: "Atualizar", zh: "刷新")).hint("F5"); }
    m.sep();
    }
    if real {
        m.item(3, "\u{E77F}", l_paste()).disabled(!can_paste()).hint("Ctrl+V");
        m.item(PASTE_LINK, "\u{E71B}", t!("Вставить ярлык", "Paste shortcut", ja: "ショートカットの貼り付け", pt: "Colar atalho", zh: "粘贴快捷方式")).disabled(sh::clip_get().is_none());
        m.sep();
    }
    if console_dir(&dir) { m.item(17, "\u{E756}", l_cmd()); }
    if console_dir(&dir) { m.item(MENU_PS, "\u{E756}", t!("Открыть PowerShell здесь", "Open PowerShell here", ja: "ここで PowerShell を開く", pt: "Abrir PowerShell aqui", zh: "在此处打开 PowerShell")); }
    if console_dir(&dir) && wt().is_some() { m.item(18, "\u{E756}", term_label()); }
    if console_dir(&dir) && code().is_some() { m.item(19, "\u{E943}", code_label()); }
    // The shell's own rows for this folder: the apps' "... here" entries. Its New, Paste, View... are ours above.
    // Explorer's desktop must be asked through its active view: the physical Desktop folder has a different menu.
    if real {
        let shell = if native_menu::mode() { native_menu::shell_background(h, &dir) } else { Shell::background(h, &dir) };
        if let Some(s) = shell {
            m.shell(s);
            let mut hide = vec!["new", "newfolder", "newlink", "properties", "paste", "pastelink", "undo", "redo", "refresh", "view", "arrange", "sortby", "customize"];
            if !native_menu::mode() { hide.push("groupby"); }
            m.hide_verbs(&hide);
            // Built-in submenus have no verb on some Windows builds; their localized labels are the remaining stable keys.
            for label in ["Создать", "New", "新規作成", "Novo", "新建"] {
                m.hide_label(label);
            }
            if native_menu::mode() || desk() {
                m.hide_label(t!("Вид", "View", ja: "表示", pt: "Exibir", zh: "查看"));
                m.hide_label(t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式"));
            }
        }
    }
    m.sep();
    let kinds = if real { newmenu::kinds() } else { vec![] };
    let mut icons = vec![];
    if real {
        let mut new = Menu::new();
        new.item(NEW_FOLDER, "\u{E8F4}", t!("Папку", "Folder", ja: "フォルダー", pt: "Pasta", zh: "文件夹"));
        if let Some(i) = kinds.iter().position(|k| k.ext.eq_ignore_ascii_case(".lnk")) {
            new.item(NEW_KIND + i as u32, "\u{E71B}", &kinds[i].label);
        }
        new.sep();
        for (i, k) in kinds.iter().enumerate().filter(|(_, k)| !k.ext.eq_ignore_ascii_case(".lnk")) {
            let ic = if native_menu::mode() { std::ptr::null_mut() } else { newmenu::icon(&k.ext) };
            icons.push(ic);
            new.item(NEW_KIND + i as u32, if ic.is_null() { "\u{E8A5}" } else { "" }, &k.label).icon(if ic.is_null() { Icon::Glyph("\u{E8A5}") } else { Icon::Hicon(ic) });
        }
        m.submenu("\u{E710}", t!("Создать", "New", ja: "新規作成", pt: "Novo", zh: "新建"), new);
        m.sep();
    }
    if desk() {
        m.item(DISPLAY, "\u{E7F4}", t!("Параметры экрана", "Display settings", ja: "ディスプレイ設定", pt: "Configurações de exibição", zh: "显示设置"));
        m.item(PERSONALIZE, "\u{E771}", t!("Персонализация", "Personalize", ja: "個人用設定", pt: "Personalizar", zh: "个性化"));
    }
    let disk = tool("wiztree");
    if disk.is_some() && !desk() { m.item(6, "\u{EDA2}", t!("Занятое место (WinRust Disk)", "Disk usage (WinRust Disk)", ja: "ディスク使用量 (WinRust Disk)", pt: "Uso do disco (WinRust Disk)", zh: "磁盘占用（WinRust Disk）")); }
    m.item(5, "\u{E946}", l_props());

    let before = sh::top_windows();
    let pick = wm::popup(h, m, menu_at());
    newmenu::free_icons(&icons);
    let id = match pick {
        Pick::Item(id) => id,
        Pick::Ran(_) => {
            sh::keep_on_screen(before);
            reload(h);
            watch_paste(h as isize, dir);
            return;
        }
        _ => return,
    };
    match id {
        4 if native_menu::mode() => return native_menu::refresh(),
        VIEW_LARGE | VIEW_MEDIUM | VIEW_SMALL => {
            use native_menu::DesktopIconSize as Size;
            let size = match id { VIEW_LARGE => Size::Large, VIEW_MEDIUM => Size::Medium, _ => Size::Small };
            return native_menu::set_icon_size(size);
        }
        AUTO_ARRANGE => {
            let on = native_menu::view_state().unwrap_or_default().auto_arrange;
            return native_menu::set_auto_arrange(!on);
        }
        ALIGN_GRID => {
            let on = native_menu::view_state().unwrap_or_default().align_to_grid;
            return native_menu::set_align_to_grid(!on);
        }
        SHOW_ICONS => {
            let show = native_menu::view_state().unwrap_or_default().show_icons;
            return native_menu::set_show_icons(!show);
        }
        SORT_NAME | SORT_TYPE | SORT_SIZE | SORT_MODIFIED => {
            use native_menu::DesktopSort as Sort;
            let sort = match id { SORT_NAME => Sort::Name, SORT_TYPE => Sort::Type, SORT_SIZE => Sort::Size, _ => Sort::Modified };
            return native_menu::sort_desktop(sort);
        }
        7 => return set_icons_hidden(!icons_hidden()), // the list is still filled: no reload (#267)
        DETAILS | THUMBNAILS => { if (id == THUMBNAILS) != THUMBS.load(Relaxed) { toggle_view(h); } return; }
        ITEM_BOXES => {
            ui::toggle_checkboxes();
            let list = ST.with_borrow(|st| st.list);
            InvalidateRect(list, ptr::null(), 0);
            return;
        }
        16 => { SHOW_HIDDEN.fetch_xor(true, Relaxed); } // the reload below lists them
        17 => return open_cmd(&dir),
        MENU_PS => return open_powershell(&dir),
        18 => return open_term(&dir),
        19 => return open_code(&dir),
        20..=23 => SORT_COL.store(id as usize - 20, Relaxed), // the reload below sorts again
        30 | 31 => SORT_ASC.store(id == 30, Relaxed),
        GROUP_NONE | GROUP_DATE => { if (id == GROUP_DATE) != group_marker().exists() { flip_marker(&group_marker()); } }
        14 => flip_marker(&mixed_marker()),
        15 => flip_marker(&preview::off_marker()),
        32 => flip_marker(&single_marker()),
        40..=43 => { // keep saved icon positions, mapped to the new grid
            let size = [75, 85, 100, 125][id as usize - 40];
            let k = desktop_scale_file();
            if let Some(parent) = k.parent() { let _ = fs::create_dir_all(parent); }
            let _ = fs::write(k, size.to_string());
            apply_icon_size(ST.with_borrow(|st| st.list));
        }
        8..=11 => { // the saved cells are dropped: reload lays every icon out again, down the columns in sort order
            if id != 11 { SORT_COL.store([0, 1, 3][id as usize - 8], Relaxed); SORT_ASC.store(true, Relaxed); }
            let _ = fs::remove_file(desk::pos_file());
        }
        6 => { // wiztree takes the drive letter and asks for admin rights itself
            let drive: String = dir.to_string_lossy().chars().take(2).collect();
            if let Some(exe) = disk { let _ = std::process::Command::new(exe).arg(drive).spawn(); }
            return;
        }
        NEW_FOLDER => {
            let made = new_entry(&dir, l_new_folder(), true);
            reload(h);
            return rename_new(made);
        }
        id if id >= NEW_KIND => {
            let Some(k) = kinds.get((id - NEW_KIND) as usize) else { return };
            match newmenu::create(k, &dir) {
                Ok(newmenu::Made::File(name)) => { reload(h); rename_new(Some(name)); }
                // the wizard writes the shortcut when it is done (or removes the empty file): follow the folder
                Ok(newmenu::Made::Wizard) => { reload(h); watch_paste(h as isize, dir); }
                Err(e) => warn(h, &e),
            }
            return;
        }
        3 => paste(h, &dir),
        PASTE_LINK => paste_links(&dir),
        5 => return properties(&dir),
        DISPLAY => return settings("display", "ms-settings:display"),
        PERSONALIZE => return settings("personalization", "ms-settings:personalization"),
        _ => {}
    }
    reload(h);
}
