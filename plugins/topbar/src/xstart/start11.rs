//! topbar: the Start menu model like Windows 11 (start.rs has the shared core). Centred over the bar: a search field on top;
//! "Pinned" (a grid of six columns, scrolls when there are more than three rows) with "All apps" beside it; "Recommended"
//! (the most launched apps, two columns); a footer with the user on the left and the power
//! button on the right (its choices open inside the panel). "All apps" is the A-Z list with letter headings; typing shows
//! the search results. Layout in logical px (sc()), drawn from the theme's colours.
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;

const W: i32 = 640;
const H: i32 = 720;
const M: i32 = 24; // outer margin
const COLS: usize = 6; // pinned grid
const CELL_W: i32 = (W - 2 * M) / COLS as i32; // 98
const CELL_H: i32 = 88;
const GRID_ROWS: i32 = 3; // rows shown before it scrolls
const FOOT: i32 = 64; // footer height
const ROW: i32 = 40; // list rows (all apps, results)
const HEAD: i32 = 34; // letter heading in all apps

pub(super) fn size() -> (i32, i32) {
    (W, H)
}

fn t_pinned() -> &'static str {
    t!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定")
}
fn t_all() -> &'static str {
    t!("Все приложения", "All apps", ja: "すべてのアプリ", pt: "Todos os aplicativos", zh: "所有应用")
}
fn t_back() -> &'static str {
    t!("Назад", "Back", ja: "戻る", pt: "Voltar", zh: "返回")
}
fn t_recommended() -> &'static str {
    t!("Рекомендуем", "Recommended", ja: "おすすめ", pt: "Recomendado", zh: "推荐的项目")
}
fn t_most_used() -> &'static str {
    t!("Часто используемые", "Most used", ja: "よく使うアプリ", pt: "Mais usados", zh: "最常用")
}
fn t_best() -> &'static str {
    t!("Лучшее соответствие", "Best match", ja: "最も一致する検索結果", pt: "Melhor correspondência", zh: "最佳匹配")
}
fn t_search() -> &'static str {
    t!("Введите здесь текст для поиска", "Type here to search", ja: "ここに入力して検索", pt: "Digite aqui para pesquisar", zh: "在这里输入你要搜索的内容")
}

/// Pushes `a` at `rc` only where it shows inside `area` (a row scrolled half out is clickable only in its visible half).
fn push_clipped(v: &mut Vec<(RECT, Act)>, rc: RECT, area: RECT, a: Act) {
    let c = RECT { left: rc.left.max(area.left), top: rc.top.max(area.top), right: rc.right.min(area.right), bottom: rc.bottom.min(area.bottom) };
    if c.right > c.left && c.bottom > c.top {
        v.push((c, a));
    }
}

/// Clips drawing to `area` (intersecting with any active dirty-rect clip) until `unclip`.
unsafe fn clip(dc: HDC, area: RECT) -> i32 {
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    saved
}

unsafe fn unclip(dc: HDC, saved: i32) {
    if saved != 0 {
        RestoreDC(dc, saved);
    }
}

/// A small text button with a chevron ("All apps ›", "‹ Back").
unsafe fn chip(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, a: Act, label: &str, back: bool) {
    surface(dc, rc, card(), sc(4));
    hover(dc, cx, a, RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 }, card(), sc(4));
    SelectObject(dc, f.small);
    let s = if back { format!("‹  {label}") } else { format!("{label}  ›") };
    text(dc, &s, rc, pal().text, DT_CENTER);
}

/// Width of a chip for `label` (text plus padding).
unsafe fn chip_w(dc: HDC, f: &Fonts, label: &str) -> i32 {
    text_size(dc, f.small, label).0 + sc(40)
}

// ---------------------------------------------------------------- Windows 11 folders in the Pinned grid
//
// A folder groups a few pinned apps into ONE cell of the 6-column Pinned grid (a mini icon grid plus its name). Underlying
// pins stay in PINNED / topbar-start.txt untouched; folders only overlay which pins share a cell and are persisted in
// %APPDATA%\topbar-start11-folders.txt (line 1 = "1", then "title<TAB>lower-case path[<TAB>path...]" per folder).

pub(super) const M11_FOLDER_OPEN: u16 = 60200; // 60200..60399: open folder fi (context menu on caption opens it)
pub(super) const M11_FOLDER_CLOSE: u16 = 60400;
pub(super) const M11_FOLDER_RENAME: u16 = 60401;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
    pub title: String,
    pub paths: Vec<String>, // lower-case pin paths
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    App(usize),   // original pin index k (LIST_PINNED index)
    Folder(usize), // folder index in FOLDERS
}

thread_local! {
    static FOLDERS: RefCell<Vec<Folder>> = const { RefCell::new(Vec::new()) };
    static OPEN_FOLDER: Cell<Option<usize>> = const { Cell::new(None) };
    static FOLDER_RENAME: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(super) fn is_folder_open_code(n: u16) -> bool {
    (M11_FOLDER_OPEN..M11_FOLDER_OPEN + 200).contains(&n)
}

pub(super) fn folder_index_of_code(n: u16) -> usize {
    (n - M11_FOLDER_OPEN) as usize
}

fn t_folder() -> &'static str {
    t!("Папка", "Folder", ja: "フォルダー", pt: "Pasta", zh: "文件夹")
}

fn folders_file() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("topbar-start11-folders.txt")
}

fn folders_parse(text: &str) -> Vec<Folder> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let rest: Box<dyn Iterator<Item = &str>> = if first.trim() == "1" { Box::new(lines) } else { Box::new(std::iter::once(first).chain(lines)) };
    let mut out: Vec<Folder> = Vec::new();
    for line in rest {
        let mut f = line.split('\t').map(str::trim);
        let title = f.next().unwrap_or("").replace('\t', "");
        let paths: Vec<String> = f.filter(|p| !p.is_empty()).map(|p| p.to_lowercase()).collect();
        if !paths.is_empty() {
            out.push(Folder { title, paths });
        }
    }
    out
}

fn folders_format(folders: &[Folder]) -> String {
    let mut s = String::from("1\n");
    for f in folders {
        if f.paths.is_empty() {
            continue;
        }
        s.push_str(&f.title.replace('\t', " "));
        for p in &f.paths {
            s.push('\t');
            s.push_str(p);
        }
        s.push('\n');
    }
    s
}

fn folders_load() {
    let text = std::fs::read_to_string(folders_file()).unwrap_or_default();
    FOLDERS.with_borrow_mut(|f| *f = folders_parse(&text));
    OPEN_FOLDER.set(None);
    FOLDER_RENAME.with_borrow_mut(|r| *r = None);
}

fn folders_save() {
    let _ = std::fs::write(folders_file(), FOLDERS.with_borrow(|f| folders_format(&f)));
}

/// Pure Pinned grid layout: one slot per loose pin, one Folder slot anchored at the earliest pinned member's position
/// (members inside an already-emitted folder are skipped in the top-level grid).
fn grid_slots(pins: &[usize], paths_lower: &[String], folders: &[Folder]) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::new();
    let mut emitted = vec![false; folders.len()];
    for (i, &pin) in pins.iter().enumerate() {
        let p = &paths_lower[i];
        let owner = folders.iter().position(|f| f.paths.iter().any(|x| x == p));
        match owner {
            Some(fi) => {
                if !emitted[fi] {
                    emitted[fi] = true;
                    out.push(Slot::Folder(fi));
                }
            }
            None => out.push(Slot::App(pin)),
        }
    }
    out
}

/// Pure: removes `a` and `b` from every folder (dissolving folders left with fewer than 2 members back to loose pins),
/// then appends a fresh folder `[a, b]` and returns its new index.
fn folder_pair_mut(folders: &mut Vec<Folder>, a: &str, b: &str) -> usize {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    for f in folders.iter_mut() {
        f.paths.retain(|p| p != &a && p != &b);
    }
    folders.retain(|f| f.paths.len() >= 2);
    folders.push(Folder { title: String::new(), paths: vec![a, b] });
    folders.len() - 1
}

/// Pure: puts `path` into folder `fi` (removing it from other folders without shifting `fi`'s position among survivors).
fn folder_insert_mut(folders: &mut Vec<Folder>, fi: usize, path: &str) -> bool {
    if fi >= folders.len() {
        return false;
    }
    let mut target = folders[fi].clone();
    if !target.paths.iter().any(|p| p == path) {
        target.paths.push(path.to_string());
    }
    let mut out = Vec::with_capacity(folders.len());
    for (j, f) in folders.iter().enumerate() {
        if j == fi {
            out.push(target.clone());
        } else {
            let mut f2 = f.clone();
            f2.paths.retain(|p| p != path);
            if f2.paths.len() >= 2 {
                out.push(f2); // sources left with a single app dissolve back to loose pinned icons
            }
        }
    }
    *folders = out;
    true
}

/// Pure: removes `path` from its folder; folders left with fewer than 2 apps dissolve back into the Pinned grid.
fn folder_remove_mut(folders: &mut Vec<Folder>, path: &str) -> bool {
    let mut changed = false;
    for f in folders.iter_mut() {
        if f.paths.iter().any(|p| p == path) {
            f.paths.retain(|p| p != path);
            changed = true;
        }
    }
    folders.retain(|f| f.paths.len() >= 2);
    changed
}

pub(super) fn create_folder_with(a_path: &str, b_path: &str) -> bool {
    let (a, b) = (a_path.to_lowercase(), b_path.to_lowercase());
    if a == b || a.is_empty() || b.is_empty() {
        return false;
    }
    FOLDERS.with_borrow_mut(|f| {
        folder_pair_mut(f, &a, &b);
    });
    folders_save();
    true
}

pub(super) fn add_pin_to_folder(fi: usize, path: &str) -> bool {
    let p = path.to_lowercase();
    if p.is_empty() {
        return false;
    }
    let ok = FOLDERS.with_borrow_mut(|f| folder_insert_mut(f, fi, &p));
    if ok {
        folders_save();
    }
    ok
}

pub(super) fn remove_path_from_folder(path: &str) {
    let p = path.to_lowercase();
    if FOLDERS.with_borrow_mut(|f| folder_remove_mut(f, &p)) {
        folders_save();
    }
}

pub(super) fn in_folder(path: &str) -> bool {
    let p = path.to_lowercase();
    FOLDERS.with_borrow(|f| f.iter().any(|fd| fd.paths.iter().any(|x| *x == p)))
}

pub(super) fn folder_names() -> Vec<String> {
    FOLDERS.with_borrow(|f| f.iter().map(|fd| if fd.title.is_empty() { t_folder().to_string() } else { fd.title.clone() }).collect())
}

fn open_folder(fi: usize) {
    if fi >= FOLDERS.with_borrow(|f| f.len()) {
        return;
    }
    FOLDER_RENAME.with_borrow_mut(|r| *r = None);
    OPEN_FOLDER.set(Some(fi));
    scroll_to(0, 0);
}

fn commit_folder_rename() {
    let Some(text) = FOLDER_RENAME.with_borrow_mut(|r| r.take()) else { return };
    if let Some(fi) = OPEN_FOLDER.get() {
        FOLDERS.with_borrow_mut(|f| {
            if let Some(fd) = f.get_mut(fi) {
                fd.title = text.trim().replace('\t', " ");
            }
        });
        folders_save();
    }
}

fn folder_rename_active() -> bool {
    FOLDER_RENAME.with_borrow(|r| r.is_some())
}

pub(super) fn folder_rename_char(c: u32) -> bool {
    if !folder_rename_active() {
        return false;
    }
    match c {
        27 => FOLDER_RENAME.with_borrow_mut(|r| *r = None),
        13 => commit_folder_rename(),
        8 => FOLDER_RENAME.with_borrow_mut(|r| _ = r.as_mut().map(|r| r.pop())),
        _ => {
            if let Some(ch) = char::from_u32(c).filter(|ch| c >= 32 && *ch != '\t') {
                FOLDER_RENAME.with_borrow_mut(|r| {
                    if let Some(s) = r.as_mut().filter(|s| s.chars().count() < 40) {
                        s.push(ch);
                    }
                });
            }
        }
    }
    true
}

/// Esc inside Start 11: closes folder rename (discarding) first, else closes the open folder.
thread_local! {
    static SEL11: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn sel_toggle(path: &str) {
    let key = path.to_ascii_lowercase();
    SEL11.with_borrow_mut(|v| {
        if let Some(i) = v.iter().position(|x| x.eq_ignore_ascii_case(&key)) {
            v.remove(i);
        } else {
            v.push(path.to_string());
        }
    });
}

pub(super) fn sel_has(path: &str) -> bool {
    SEL11.with_borrow(|v| v.iter().any(|x| x.eq_ignore_ascii_case(path)))
}

pub(super) fn sel_list() -> Vec<String> {
    SEL11.with_borrow(|v| v.clone())
}

pub(super) fn sel_clear() {
    SEL11.with_borrow_mut(|v| v.clear());
}

pub(super) fn sel_count() -> usize {
    SEL11.with_borrow(|v| v.len())
}

pub(super) fn escape() -> bool {
    if folder_rename_active() {
        FOLDER_RENAME.with_borrow_mut(|r| *r = None);
        return true;
    }
    if OPEN_FOLDER.get().is_some() {
        commit_folder_rename();
        OPEN_FOLDER.set(None);
        scroll_to(0, 0);
        return true;
    }
    false
}

/// Context menu on a folder cell in the Pinned grid (Start 11 uses context menus for group/folder removal, never dialogs).
pub(super) unsafe fn folder_menu(hw: HWND, fi: usize, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, At, Pick}; use crate::xstart::ctx_popup as popup;
    if fi >= FOLDERS.with_borrow(|f| f.len()) {
        return false;
    }
    let mut m = Menu::new();
    m.item(1, "", t!("Переименовать папку", "Rename folder", ja: "フォルダー名を変更", pt: "Renomear pasta", zh: "重命名文件夹"));
    m.item(2, "", t!("Удалить только папку (приложения остаются закреплёнными)", "Remove group only (apps stay pinned)", ja: "フォルダーのみ削除 (ピン留めのまま)", pt: "Remover só o grupo (apps fixados)", zh: "仅删除组（应用保持固定）"));
    m.item(3, "", t!("Удалить папку и открепить приложения", "Remove group with tiles (unpin apps)", ja: "フォルダーとタイルを削除", pt: "Remover grupo com mosaicos", zh: "删除组和磁贴"));
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, super::host::anim_interval_ms(hw), None);
    match picked {
        Pick::Item(1) => {
            open_folder(fi);
            FOLDER_RENAME.with_borrow_mut(|r| *r = Some(FOLDERS.with_borrow(|f| f.get(fi).map(|fd| fd.title.clone()).unwrap_or_default())));
            winrust_common::touch::field_focus();
        }
        Pick::Item(2) => {
            FOLDERS.with_borrow_mut(|f| {
                if fi < f.len() {
                    f.remove(fi);
                }
            });
            folders_save();
            if OPEN_FOLDER.get() == Some(fi) {
                OPEN_FOLDER.set(None);
            }
        }
        Pick::Item(3) => {
            let removed = FOLDERS.with_borrow_mut(|f| if fi < f.len() { f.remove(fi) } else { Folder { title: String::new(), paths: Vec::new() } });
            folders_save();
            for p in removed.paths {
                super::start::group_forget(&p);
                super::start_toggle(&p); // already pinned -> unpins from Start (never uninstalls)
            }
            if OPEN_FOLDER.get() == Some(fi) {
                OPEN_FOLDER.set(None);
            }
        }
        _ => {}
    }
    false
}

pub(super) unsafe fn act_folder(n: u16) -> bool {
    if is_folder_open_code(n) {
        open_folder(folder_index_of_code(n));
        return false;
    }
    match n {
        M11_FOLDER_CLOSE => {
            commit_folder_rename();
            OPEN_FOLDER.set(None);
            FOLDER_RENAME.with_borrow_mut(|r| *r = None);
            scroll_to(0, 0);
        }
        M11_FOLDER_RENAME => {
            if let Some(fi) = OPEN_FOLDER.get() {
                let cur = FOLDERS.with_borrow(|f| f.get(fi).map(|fd| fd.title.clone()).unwrap_or_default());
                FOLDER_RENAME.with_borrow_mut(|r| *r = Some(cur));
                winrust_common::touch::field_focus();
            }
        }
        _ => {}
    }
    false
}

pub(super) unsafe fn folder_caption(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, fi: usize) {
    let a = Act::Model(M11_FOLDER_RENAME);
    SelectObject(dc, f.txt);
    if let Some(t) = FOLDER_RENAME.with_borrow(|r| r.clone()) {
        fill_a(dc, rc, pal().accent, 45, sc(4));
        stroke_a(dc, rc, pal().accent, 255, sc(4), 1.5);
        let tr = RECT { left: rc.left + sc(6), right: rc.right - sc(6), ..rc };
        text(dc, &t, tr, pal().text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let x = (tr.left + text_size(dc, f.txt, &t).0).min(tr.right) + sc(1);
        fill(dc, RECT { left: x, top: rc.top + sc(4), right: x + 2, bottom: rc.bottom - sc(4) }, pal().accent, 0);
    } else {
        hover(dc, cx, a, rc, pal().bg, sc(4));
        let title = FOLDERS.with_borrow(|f| f.get(fi).map(|fd| fd.title.clone()).unwrap_or_default());
        text(dc, if title.is_empty() { t_folder() } else { title.as_str() }, RECT { left: rc.left + sc(4), ..rc }, pal().text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }
}


fn gpu_hash_act(a: Option<Act>) -> u64 {
    match a {
        None => 0,
        Some(Act::AllApps) => 1,
        Some(Act::Back) => 2,
        Some(Act::SearchField) => 3,
        Some(Act::Keyboard) => 4,
        Some(Act::User) => 5,
        Some(Act::PowerMenu) => 6,
        Some(Act::Recent(i)) => 100 + i as u64,
        Some(Act::Item(l, i)) => 1000 + (l as u64) * 100_000 + i as u64,
        Some(Act::Model(m)) => 2000 + m as u64,
        _ => 9999,
    }
}

unsafe fn try_gpu_paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> Option<(Vec<(RECT, Act)>, Vec<Act>, usize)> {
    use super::gpu::panel::{render_panel, PanelScene, PanelSprite, PanelViewport};
    use super::gpu::tiles::{hash_bytes, hash_words};

    let alpha_glass = super::host::alpha_gpu_steady();
    let opaque_gpu = super::host::has_opaque_gpu();
    if (!opaque_gpu && !alpha_glass)
        || cx.power
        || cx.user
        || lifted().is_some()
        || OPEN_FOLDER.get().is_some()
    {
        return None;
    }

    let (w, h) = (cx.w, cx.h);
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let mut cols = 1;

    let sb = RECT { left: sc(M), top: sc(M), right: w - sc(M), bottom: sc(M + 40) };
    let kb_r = RECT { left: sb.right - sc(40), top: sb.top + sc(4), right: sb.right - sc(4), bottom: sb.bottom - sc(4) };
    v.push((sb, Act::SearchField));
    v.push((kb_r, Act::Keyboard));

    let foot_top = h - sc(FOOT);
    let top = sc(M + 40 + 20);
    let body = RECT { left: sc(M - 8), top: top + sc(32), right: w - sc(M - 8), bottom: foot_top - sc(8) };

    enum Item11 {
        ResultRow(usize, bool), // (app_idx, is_focused)
        Letter(char),
        AllRow(usize),
        PinApp(usize),
        PinFolder(usize),
    }

    let mut items: Vec<Item11> = Vec::new();
    let mut sprites: Vec<PanelSprite> = Vec::new();
    let vp_clip: RECT;
    let mut folders_keep: Vec<Folder> = Vec::new();
    let mut pin_path_lower: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    let mut recommended: Vec<(Act, String, Vec<u16>, bool)> = Vec::new();
    let mut back_chip: Option<RECT> = None;
    let mut all_chip: Option<RECT> = None;
    let hover_col = pal().text;
    let hover_rad = if style().square() { 0.0 } else { sc(6) as f32 * 0.5 };

    if !d.query.is_empty() {
        vp_clip = body;
        let scroll = scroll_area(0, body, false);
        for (i, &k) in d.results.iter().enumerate() {
            let y = body.top + sc(ROW + 4) * i as i32 - scroll;
            let rc = RECT { left: body.left, top: y, right: body.right, bottom: y + sc(ROW) };
            let a = Act::Item(LIST_RESULTS, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if let Some(app) = d.apps.get(k).filter(|_| rc.bottom > body.top && rc.top < body.bottom) {
                let is_foc = i == cx.focus;
                let idx = items.len();
                items.push(Item11::ResultRow(k, is_foc));
                let has_ic = !icon(&app.1, sc(24)).is_null();
                let key = hash_words(&[
                    111, k as u64, is_foc as u64, has_ic as u64,
                    hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()),
                    (rc.right - rc.left) as u64, (rc.bottom - rc.top) as u64,
                    pal().text as u64, pal().dim as u64,
                ]);
                sprites.push(PanelSprite {
                    key, idx, x: rc.left, y: rc.top, w: rc.right - rc.left, h: rc.bottom - rc.top,
                    hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                    hover_color: hover_col, hover_rad,
                    focus_ring: focus_shown() && cx.focus == focus.len(),
                    opaque: false,
                });
                push_clipped(&mut v, rc, body, a);
            }
            focus.push(a);
        }
        scroll_content(0, d.results.len() as i32 * sc(ROW + 4));
    } else if cx.view == View::AllApps {
        vp_clip = body;
        let bw = chip_w(dc, f, t_back());
        let back = RECT { left: w - sc(M) - bw, top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
        back_chip = Some(back);
        v.push((back, Act::Back));
        let scroll = scroll_area(0, body, false);
        let mut y = body.top - scroll;
        let mut last = '\0';
        for (i, app) in d.apps.iter().enumerate() {
            let l = letter_of(&app.0);
            if l != last {
                last = l;
                if y + sc(HEAD) > body.top && y < body.bottom {
                    let idx = items.len();
                    items.push(Item11::Letter(l));
                    let key = hash_words(&[112, l as u64, (body.right - body.left) as u64, sc(HEAD) as u64, pal().accent as u64]);
                    sprites.push(PanelSprite {
                        key, idx, x: body.left, y, w: body.right - body.left, h: sc(HEAD),
                        hover_alpha: 0.0, hover_color: hover_col, hover_rad: 0.0, focus_ring: false, opaque: false,
                    });
                }
                y += sc(HEAD);
            }
            let rc = RECT { left: body.left, top: y, right: body.right, bottom: y + sc(ROW) };
            let a = Act::Item(LIST_ALL, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > body.top && rc.top < body.bottom {
                let idx = items.len();
                items.push(Item11::AllRow(i));
                let has_ic = !icon(&app.1, sc(24)).is_null();
                let key = hash_words(&[
                    113, i as u64, has_ic as u64,
                    hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()),
                    (rc.right - rc.left) as u64, (rc.bottom - rc.top) as u64,
                    pal().text as u64,
                ]);
                sprites.push(PanelSprite {
                    key, idx, x: rc.left, y: rc.top, w: rc.right - rc.left, h: rc.bottom - rc.top,
                    hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                    hover_color: hover_col, hover_rad,
                    focus_ring: focus_shown() && cx.focus == focus.len(),
                    opaque: false,
                });
                push_clipped(&mut v, rc, body, a);
            }
            focus.push(a);
            y += sc(ROW);
        }
        scroll_content(0, y + scroll - body.top);
    } else {
        folders_keep = FOLDERS.with_borrow(|f| f.clone());
        let grid = RECT { left: sc(M), top: top + sc(34), right: w - sc(M), bottom: top + sc(34 + CELL_H * GRID_ROWS) };
        vp_clip = grid;
        cols = COLS;
        let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
        for &k in &pin_idx {
            if let Some(app) = d.item(LIST_PINNED, k) {
                pin_path_lower.insert(k, Data::path_of(app).to_lowercase());
            }
        }
        let aw = chip_w(dc, f, t_all());
        let all = RECT { left: w - sc(M) - aw, top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
        all_chip = Some(all);
        v.push((all, Act::AllApps));
        let slots = grid_slots(&pin_idx, &pin_idx.iter().map(|k| pin_path_lower.get(k).cloned().unwrap_or_default()).collect::<Vec<_>>(), &folders_keep);
        let scroll = scroll_area(0, grid, false);
        for (i, slot) in slots.iter().enumerate() {
            let (c, r) = ((i % COLS) as i32, (i / COLS) as i32);
            let x = grid.left + sc(CELL_W) * c;
            let y = grid.top + sc(CELL_H) * r - scroll;
            let rc = RECT { left: x + sc(2), top: y + sc(2), right: x + sc(CELL_W) - sc(2), bottom: y + sc(CELL_H) - sc(2) };
            match *slot {
                Slot::App(k) => {
                    let a = Act::Item(LIST_PINNED, k);
                    keep_in_view(cx, focus.len(), rc, 0);
                    if rc.bottom > grid.top && rc.top < grid.bottom {
                        if let Some(app) = d.item(LIST_PINNED, k) {
                            let idx = items.len();
                            items.push(Item11::PinApp(k));
                            let has_ic = !icon(&app.1, sc(32)).is_null();
                            let is_sel = sel_has(&Data::path_of(app));
                            let key = hash_words(&[
                                114, k as u64, has_ic as u64,
                                hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()),
                                (rc.right - rc.left) as u64, (rc.bottom - rc.top) as u64,
                                pal().text as u64, pal().accent as u64, is_sel as u64, super::custom::rev(),
                            ]);
                            sprites.push(PanelSprite {
                                key, idx, x: rc.left, y: rc.top, w: rc.right - rc.left, h: rc.bottom - rc.top,
                                hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                                hover_color: hover_col, hover_rad,
                                focus_ring: focus_shown() && cx.focus == focus.len(),
                                opaque: false,
                            });
                            push_clipped(&mut v, rc, grid, a);
                        }
                    }
                    focus.push(a);
                }
                Slot::Folder(fi) => {
                    let a = Act::Model(M11_FOLDER_OPEN + fi as u16);
                    keep_in_view(cx, focus.len(), rc, 0);
                    if rc.bottom > grid.top && rc.top < grid.bottom {
                        let fd = &folders_keep[fi];
                        let idx = items.len();
                        items.push(Item11::PinFolder(fi));
                        let mut fhash = hash_bytes(0, fd.title.as_bytes());
                        for p in fd.paths.iter().take(9) {
                            fhash = hash_bytes(fhash, p.as_bytes());
                            if let Some((&mk, _)) = pin_path_lower.iter().find(|(_, lp)| *lp == p)
                                && let Some(app) = d.item(LIST_PINNED, mk)
                            {
                                fhash = hash_words(&[fhash, (!icon(&app.1, sc(13)).is_null()) as u64]);
                            }
                        }
                        let key = hash_words(&[
                            115, fi as u64, fd.paths.len() as u64, fhash,
                            (rc.right - rc.left) as u64, (rc.bottom - rc.top) as u64,
                            pal().text as u64, pal().line as u64,
                        ]);
                        sprites.push(PanelSprite {
                            key, idx, x: rc.left, y: rc.top, w: rc.right - rc.left, h: rc.bottom - rc.top,
                            hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                            hover_color: hover_col, hover_rad,
                            focus_ring: focus_shown() && cx.focus == focus.len(),
                            opaque: false,
                        });
                        push_clipped(&mut v, rc, grid, a);
                    }
                    focus.push(a);
                }
            }
        }
        let rows = slots.len().div_ceil(COLS) as i32;
        scroll_content(0, rows * sc(CELL_H));

        // Recommended hit rects (painted in static chrome)
        let rt = grid.bottom + sc(16);
        let area = RECT { left: sc(M - 8), top: rt + sc(32), right: w - sc(M - 8), bottom: foot_top - sc(8) };
        if start_opt("most-used") {
            for i in 0..d.used.len().min(3) {
                if let Some(app) = d.item(LIST_USED, i) {
                    recommended.push((Act::Item(LIST_USED, i), app.0.clone(), app.1.clone(), false));
                }
            }
        }
        if start_opt("recent-files") {
            for (i, (name, path)) in d.recent.iter().take(3).enumerate() {
                recommended.push((Act::Recent(i as u8), name.clone(), path.clone(), true));
            }
        }
        let rec_focus_base = focus.len();
        let colw = (area.right - area.left) / 2;
        for (i, (a, _, _, _)) in recommended.iter().enumerate() {
            let (c, r) = ((i % 2) as i32, (i / 2) as i32);
            let rc = RECT { left: area.left + colw * c, top: area.top + sc(52) * r, right: area.left + colw * (c + 1) - sc(4), bottom: area.top + sc(52) * r + sc(48) };
            if rc.bottom > area.bottom { break; }
            v.push((rc, *a));
            focus.push(*a);
        }
        let _ = rec_focus_base;
    }

    let user = RECT { left: sc(M + 16), top: foot_top + sc(12), right: sc(M + 16 + 220), bottom: h - sc(12) };
    let pw = RECT { left: w - sc(M + 16 + 40), top: foot_top + sc(12), right: w - sc(M + 16), bottom: h - sc(12) };
    v.push((user, Act::User));
    v.push((pw, Act::PowerMenu));

    let chrome_over = match cx.over {
        Some(a @ (Act::SearchField | Act::Keyboard | Act::AllApps | Act::Back | Act::User | Act::PowerMenu | Act::Recent(_) | Act::Item(LIST_USED, _))) => Some(a),
        _ => None,
    };
    let mut rec_hash = recommended.len() as u64;
    for (_, name, path, is_rec) in &recommended {
        rec_hash = hash_words(&[rec_hash, hash_bytes(0, name.as_bytes()), (!icon(path, sc(32)).is_null()) as u64, *is_rec as u64]);
    }
    let rec_focus_start = focus.len().saturating_sub(recommended.len());
    let chrome_focus = if focus_shown() && cx.focus >= rec_focus_start { cx.focus as u64 } else { u64::MAX };
    let no_pins = d.pinned.iter().all(|&k| k == DESKTOP_PIN_IDX);
    let chrome_key = hash_words(&[
        110, w as u64, h as u64, cx.view as u64, alpha_glass as u64,
        hash_bytes(0, d.query.as_bytes()), hash_bytes(0, cx.note.as_bytes()), hash_bytes(0, user_name().as_bytes()),
        gpu_hash_act(chrome_over), chrome_focus, super::host::panel_bg_key(),
        d.results.is_empty() as u64, no_pins as u64, rec_hash,
        pal().bg as u64, pal().text as u64, pal().accent as u64, pal().line as u64,
    ]);

    let scene = PanelScene {
        screen_w: w,
        screen_h: h,
        chrome_key,
        focus_color: pal().accent,
        focus_stroke: sc(2) as f32,
        viewports: vec![PanelViewport {
            clip: (vp_clip.left, vp_clip.top, vp_clip.right, vp_clip.bottom),
            sprites,
            thumb: None,
        }],
    };

    let clean_cx = Ctx { w: cx.w, h: cx.h, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() };
    let res = super::host::with_gpu(|p| {
        render_panel(
            p,
            &scene,
            |sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                if !alpha_glass {
                    if !super::host::blit_panel_bg(sdc, sw, sh) {
                        fill(sdc, RECT { left: 0, top: 0, right: sw, bottom: sh }, pal().bg, 0);
                    }
                }
                SetBkMode(sdc, TRANSPARENT as i32);
                let _ = search_box(sdc, cx, f, sb, d, t_search(), sc(20));
                if !d.query.is_empty() {
                    caption(sdc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_best());
                    if d.results.is_empty() {
                        SelectObject(sdc, f.txt);
                        text(sdc, t!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果"), RECT { left: body.left + sc(10), top: body.top, right: body.right, bottom: body.top + sc(ROW) }, pal().dim, DT_LEFT);
                    }
                } else if cx.view == View::AllApps {
                    caption(sdc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_all());
                    if let Some(back) = back_chip {
                        chip(sdc, cx, f, back, Act::Back, t_back(), true);
                    }
                } else {
                    caption(sdc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_pinned());
                    if let Some(all) = all_chip {
                        chip(sdc, cx, f, all, Act::AllApps, t_all(), false);
                    }
                    let grid = vp_clip;
                    if d.pinned.iter().all(|&k| k == DESKTOP_PIN_IDX) {
                        SelectObject(sdc, f.txt);
                        text(sdc, t!("Закрепляйте приложения: правый щелчок по приложению → «Закрепить на начальном экране»", "Pin apps here: right-click an app → Pin to Start", ja: "アプリを右クリック → [スタートにピン留めする] でここに追加", pt: "Clique com o botão direito → Fixar no Iniciar", zh: "右键单击应用 → “固定到‘开始’屏幕”即可添加到这里"), RECT { left: grid.left + sc(8), top: grid.top, right: grid.right, bottom: grid.top + sc(40) }, pal().dim, DT_LEFT);
                    }
                    let rt = grid.bottom + sc(16);
                    caption(sdc, f, RECT { left: sc(M), top: rt, right: w - sc(M), bottom: rt + sc(24) }, t_recommended());
                    let area = RECT { left: sc(M - 8), top: rt + sc(32), right: w - sc(M - 8), bottom: foot_top - sc(8) };
                    if recommended.is_empty() {
                        SelectObject(sdc, f.txt);
                        text(sdc, t!("Здесь появятся приложения, которые вы часто открываете, и недавние файлы", "Apps you open often and recent files show up here", ja: "よく開くアプリと最近使ったファイルがここに表示されます", pt: "Os aplicativos que você mais abre e os arquivos recentes aparecem aqui", zh: "常用应用和最近使用的文件会显示在这里"), RECT { left: area.left + sc(8), top: area.top, right: area.right, bottom: area.top + sc(40) }, pal().dim, DT_LEFT);
                    }
                    let colw = (area.right - area.left) / 2;
                    for (i, (a, name, path, is_recent)) in recommended.iter().enumerate() {
                        let (c, r) = ((i % 2) as i32, (i / 2) as i32);
                        let rc = RECT { left: area.left + colw * c, top: area.top + sc(52) * r, right: area.left + colw * (c + 1) - sc(4), bottom: area.top + sc(52) * r + sc(48) };
                        if rc.bottom > area.bottom { break; }
                        hover(sdc, cx, *a, rc, pal().bg, sc(6));
                        focus_ring(sdc, cx, rec_focus_start + i, rc, sc(6));
                        let ipx = sc(32);
                        icon_at(sdc, path, rc.left + sc(8), (rc.top + rc.bottom - ipx) / 2, ipx);
                        SelectObject(sdc, f.txt);
                        text(sdc, name, RECT { left: rc.left + sc(52), top: rc.top + sc(4), right: rc.right - sc(6), bottom: rc.top + sc(26) }, pal().text, DT_LEFT);
                        SelectObject(sdc, f.small);
                        text(sdc, if *is_recent { t!("Недавний файл", "Recent file", ja: "最近使ったファイル", pt: "Arquivo recente", zh: "最近使用的文件") } else { t_most_used() }, RECT { left: rc.left + sc(52), top: rc.top + sc(24), right: rc.right - sc(6), bottom: rc.bottom - sc(4) }, pal().dim, DT_LEFT);
                    }
                }
                // Footer
                fill(sdc, RECT { left: 0, top: foot_top, right: w, bottom: h }, mix(pal().bg, pal().text, 0.035), 0);
                fill(sdc, RECT { left: 0, top: foot_top, right: w, bottom: foot_top + 1 }, pal().line, 0);
                hover(sdc, cx, Act::User, user, mix(pal().bg, pal().text, 0.035), sc(6));
                let ad = user.bottom - user.top - sc(8);
                avatar(sdc, f, RECT { left: user.left + sc(6), top: user.top + sc(4), right: user.left + sc(6) + ad, bottom: user.top + sc(4) + ad });
                SelectObject(sdc, f.txt);
                text(sdc, &user_name(), RECT { left: user.left + sc(14) + ad, top: user.top, right: user.right - sc(6), bottom: user.bottom }, pal().text, DT_LEFT);
                hover(sdc, cx, Act::PowerMenu, pw, mix(pal().bg, pal().text, 0.035), sc(6));
                SelectObject(sdc, f.glyph);
                text(sdc, "\u{E7E8}", pw, pal().text, DT_CENTER);
                if !cx.note.is_empty() {
                    SelectObject(sdc, f.small);
                    text(sdc, &cx.note, RECT { left: user.right + sc(8), top: foot_top, right: pw.left - sc(8), bottom: h }, pal().dim, DT_CENTER);
                }
            },
            |_vp, idx, sdc, sw, sh| {
                let Some(it) = items.get(idx) else { return };
                let _g = super::host::host_begin_paint_g(sdc);
                SetBkMode(sdc, TRANSPARENT as i32);
                let rc = RECT { left: 0, top: 0, right: sw, bottom: sh };
                match *it {
                    Item11::ResultRow(k, is_foc) => {
                        if let Some(app) = d.apps.get(k) {
                            let right = if is_foc { "Enter ↵" } else if Data::path_of(app).starts_with("shell:") { t!("Приложение", "App", ja: "アプリ", pt: "Aplicativo", zh: "应用") } else { "" };
                            item_row(sdc, &clean_cx, f, Act::Item(LIST_RESULTS, 0), None, rc, app, right, sc(24));
                        }
                    }
                    Item11::Letter(l) => {
                        SelectObject(sdc, f.semi);
                        text(sdc, &l.to_string(), RECT { left: sc(12), ..rc }, pal().accent, DT_LEFT);
                    }
                    Item11::AllRow(i) => {
                        if let Some(app) = d.apps.get(i) {
                            item_row(sdc, &clean_cx, f, Act::Item(LIST_ALL, 0), None, rc, app, "", sc(24));
                        }
                    }
                    Item11::PinApp(k) => {
                        if let Some(app) = d.item(LIST_PINNED, k) {
                            let ipx = sc(32);
                            icon_at(sdc, &app.1, (sw - ipx) / 2, sc(12), ipx);
                            SelectObject(sdc, f.small);
                            text(sdc, &app.0, RECT { left: sc(4), top: sc(50), right: sw - sc(4), bottom: sh - sc(6) }, pal().text, DT_CENTER);
                            if sel_has(&Data::path_of(app)) {
                                paint_sel_check(sdc, RECT { left: 0, top: 0, right: sw, bottom: sh });
                            }
                        }
                    }
                    Item11::PinFolder(fi) => {
                        if let Some(fd) = folders_keep.get(fi) {
                            stroke_a(sdc, rc, pal().line, 160, sc(8), 1.0);
                            let mut member_ks: Vec<usize> = Vec::new();
                            for p in &fd.paths {
                                if let Some((&k, _)) = pin_path_lower.iter().find(|(_, lp)| *lp == p) {
                                    member_ks.push(k);
                                }
                            }
                            let pitch = sc(15);
                            let ipx = sc(13);
                            let grid_w = 3 * pitch;
                            let gx0 = (sw - grid_w) / 2 + (pitch - ipx) / 2;
                            let gy0 = sc(8);
                            for (m, mk) in member_ks.iter().take(9).enumerate() {
                                if let Some(app) = d.item(LIST_PINNED, *mk) {
                                    icon_at(sdc, &app.1, gx0 + (m % 3) as i32 * pitch, gy0 + (m / 3) as i32 * pitch, ipx);
                                }
                            }
                            SelectObject(sdc, f.small);
                            let ft = if fd.title.is_empty() { t_folder() } else { fd.title.as_str() };
                            text(sdc, ft, RECT { left: sc(4), top: sc(54), right: sw - sc(4), bottom: sh - sc(4) }, pal().text, DT_CENTER | DT_END_ELLIPSIS);
                        }
                    }
                }
            },
        )
    });

    match res {
        Some(Ok(())) => {
            super::host::mark_gpu_frame_presented();
            Some((v, focus, cols))
        }
        Some(Err(e)) => {
            open_trace(&format!("gpu-start11-error {e} fallback=gdi"));
            super::host::drop_gpu_presenter();
            None
        }
        None => None,
    }
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    if let Some(r) = try_gpu_paint(dc, cx, d, f) {
        return r;
    }
    let (w, h) = (cx.w, cx.h);
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let mut cols = 1;

    // search field (the touch keyboard button inside it)
    let sb = RECT { left: sc(M), top: sc(M), right: w - sc(M), bottom: sc(M + 40) };
    let kb = search_box(dc, cx, f, sb, d, t_search(), sc(20));
    v.push((sb, Act::SearchField));
    v.push((kb, Act::Keyboard));

    let foot_top = h - sc(FOOT);
    let top = sc(M + 40 + 20); // first heading
    let body = RECT { left: sc(M - 8), top: top + sc(32), right: w - sc(M - 8), bottom: foot_top - sc(8) };

    if !d.query.is_empty() {
        // search results: the best match first
        caption(dc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_best());
        let scroll = scroll_area(0, body, false);
        let rg = clip(dc, body);
        if d.results.is_empty() {
            SelectObject(dc, f.txt);
            text(dc, t!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果"), RECT { left: body.left + sc(10), top: body.top, right: body.right, bottom: body.top + sc(ROW) }, pal().dim, DT_LEFT);
        }
        for (i, &k) in d.results.iter().enumerate() {
            let y = body.top + sc(ROW + 4) * i as i32 - scroll;
            let rc = RECT { left: body.left, top: y, right: body.right, bottom: y + sc(ROW) };
            let a = Act::Item(LIST_RESULTS, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if let Some(app) = d.apps.get(k).filter(|_| rc.bottom > body.top && rc.top < body.bottom) {
                let right = if i == cx.focus { "Enter ↵" } else if Data::path_of(app).starts_with("shell:") { t!("Приложение", "App", ja: "アプリ", pt: "Aplicativo", zh: "应用") } else { "" };
                item_row(dc, cx, f, a, Some(focus.len()), rc, app, right, sc(24));
                push_clipped(&mut v, rc, body, a);
            }
            focus.push(a);
        }
        unclip(dc, rg);
        scroll_content(0, d.results.len() as i32 * sc(ROW + 4));
    } else if cx.view == View::AllApps {
        // every app, A to Z, under letter headings
        caption(dc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_all());
        let bw = chip_w(dc, f, t_back());
        let back = RECT { left: w - sc(M) - bw, top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
        chip(dc, cx, f, back, Act::Back, t_back(), true);
        v.push((back, Act::Back));
        let scroll = scroll_area(0, body, false);
        let rg = clip(dc, body);
        let mut y = body.top - scroll;
        let mut last = '\0';
        for (i, app) in d.apps.iter().enumerate() {
            let l = letter_of(&app.0);
            if l != last {
                last = l;
                if y + sc(HEAD) > body.top && y < body.bottom {
                    SelectObject(dc, f.semi);
                    text(dc, &l.to_string(), RECT { left: body.left + sc(12), top: y, right: body.right, bottom: y + sc(HEAD) }, pal().accent, DT_LEFT);
                }
                y += sc(HEAD);
            }
            let rc = RECT { left: body.left, top: y, right: body.right, bottom: y + sc(ROW) };
            let a = Act::Item(LIST_ALL, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > body.top && rc.top < body.bottom {
                item_row(dc, cx, f, a, Some(focus.len()), rc, app, "", sc(24));
                push_clipped(&mut v, rc, body, a);
            }
            focus.push(a);
            y += sc(ROW);
        }
        unclip(dc, rg);
        scroll_content(0, y + scroll - body.top);
    } else {
        // home: Pinned grid (with Windows 11 folders) or the open folder's app grid, then Recommended below
        let folders = FOLDERS.with_borrow(|f| f.clone());
        let grid = RECT { left: sc(M), top: top + sc(34), right: w - sc(M), bottom: top + sc(34 + CELL_H * GRID_ROWS) };
        cols = COLS;
        let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
        let mut pin_path_lower = std::collections::HashMap::new();
        for &k in &pin_idx {
            if let Some(app) = d.item(LIST_PINNED, k) {
                pin_path_lower.insert(k, Data::path_of(app).to_lowercase());
            }
        }
        if let Some(fi) = OPEN_FOLDER.get().filter(|&fi| fi < folders.len()) {
            let back_r = RECT { left: w - sc(M) - sc(108), top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
            folder_caption(dc, cx, f, RECT { left: sc(M), top: top - sc(4), right: back_r.left - sc(10), bottom: top + sc(28) }, fi);
            chip(dc, cx, f, back_r, Act::Model(M11_FOLDER_CLOSE), t_back(), true);
            v.push((back_r, Act::Model(M11_FOLDER_CLOSE)));
            let member_set: std::collections::HashSet<&str> = folders[fi].paths.iter().map(|s| s.as_str()).collect();
            let members: Vec<usize> = pin_idx.iter().copied().filter(|k| pin_path_lower.get(k).is_some_and(|p| member_set.contains(p.as_str()))).collect();
            if members.is_empty() {
                SelectObject(dc, f.txt);
                text(dc, t!("Папка пуста — перетащите сюда значки из «Закреплённых»", "Folder is empty — drag icons from Pinned here", ja: "フォルダーは空です", pt: "Pasta vazia", zh: "文件夹为空"), grid, pal().dim, DT_CENTER);
            }
            let scroll = scroll_area(0, grid, false);
            let rg = clip(dc, grid);
            for (i, &k) in members.iter().enumerate() {
                let (c, r) = ((i % COLS) as i32, (i / COLS) as i32);
                let x = grid.left + sc(CELL_W) * c;
                let y = grid.top + sc(CELL_H) * r - scroll;
                let rc = RECT { left: x + sc(2), top: y + sc(2), right: x + sc(CELL_W) - sc(2), bottom: y + sc(CELL_H) - sc(2) };
                let a = Act::Item(LIST_PINNED, k);
                keep_in_view(cx, focus.len(), rc, 0);
                if rc.bottom > grid.top && rc.top < grid.bottom {
                    if let Some(app) = d.item(LIST_PINNED, k) {
                        if lifted() == Some(k) { lift_slot(dc, rc); } else {
                            hover(dc, cx, a, rc, pal().bg, sc(6));
                            focus_ring(dc, cx, focus.len(), rc, sc(6));
                            let ipx = sc(32);
                            icon_at(dc, &app.1, (rc.left + rc.right - ipx) / 2, rc.top + sc(12), ipx);
                            SelectObject(dc, f.small);
                            text(dc, &app.0, RECT { left: rc.left + sc(4), top: rc.top + sc(50), right: rc.right - sc(4), bottom: rc.bottom - sc(6) }, pal().text, DT_CENTER);
                        }
                        push_clipped(&mut v, rc, grid, a);
                    }
                }
                focus.push(a);
            }
            unclip(dc, rg);
            lift_draw(dc, cx, f, d, sc(CELL_W), sc(4));
            lift_scroll(0);
            let rows = members.len().div_ceil(COLS) as i32;
            scroll_content(0, rows * sc(CELL_H));
        } else {
            if OPEN_FOLDER.get().is_some() {
                OPEN_FOLDER.set(None);
                FOLDER_RENAME.with_borrow_mut(|r| *r = None);
            }
            caption(dc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_pinned());
            let aw = chip_w(dc, f, t_all());
            let all = RECT { left: w - sc(M) - aw, top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
            chip(dc, cx, f, all, Act::AllApps, t_all(), false);
            v.push((all, Act::AllApps));
            if pin_idx.is_empty() {
                SelectObject(dc, f.txt);
                text(dc, t!("Закрепляйте приложения: правый щелчок по приложению → «Закрепить на начальном экране»", "Pin apps here: right-click an app → Pin to Start", ja: "アプリを右クリック → [スタートにピン留めする] でここに追加", pt: "Clique com o botão direito → Fixar no Iniciar", zh: "右键单击应用 → “固定到‘开始’屏幕”即可添加到这里"), RECT { left: grid.left + sc(8), top: grid.top, right: grid.right, bottom: grid.top + sc(40) }, pal().dim, DT_LEFT);
            }
            let slots = grid_slots(&pin_idx, &pin_idx.iter().map(|k| pin_path_lower.get(k).cloned().unwrap_or_default()).collect::<Vec<_>>(), &folders);
            let scroll = scroll_area(0, grid, false);
            let rg = clip(dc, grid);
            for (i, slot) in slots.iter().enumerate() {
                let (c, r) = ((i % COLS) as i32, (i / COLS) as i32);
                let x = grid.left + sc(CELL_W) * c;
                let y = grid.top + sc(CELL_H) * r - scroll;
                let rc = RECT { left: x + sc(2), top: y + sc(2), right: x + sc(CELL_W) - sc(2), bottom: y + sc(CELL_H) - sc(2) };
                match *slot {
                    Slot::App(k) => {
                        let a = Act::Item(LIST_PINNED, k);
                        keep_in_view(cx, focus.len(), rc, 0);
                        if rc.bottom > grid.top && rc.top < grid.bottom {
                            if let Some(app) = d.item(LIST_PINNED, k) {
                                if lifted() == Some(k) {
                                    lift_slot(dc, rc);
                                } else {
                                    hover(dc, cx, a, rc, pal().bg, sc(6));
                                    focus_ring(dc, cx, focus.len(), rc, sc(6));
                                    let ipx = sc(32);
                                    icon_at(dc, &app.1, (rc.left + rc.right - ipx) / 2, rc.top + sc(12), ipx);
                                    SelectObject(dc, f.small);
                                    text(dc, &app.0, RECT { left: rc.left + sc(4), top: rc.top + sc(50), right: rc.right - sc(4), bottom: rc.bottom - sc(6) }, pal().text, DT_CENTER);
                                    if sel_has(&Data::path_of(app)) {
                                        paint_sel_check(dc, rc);
                                    }
                                }
                                push_clipped(&mut v, rc, grid, a);
                            }
                        }
                        focus.push(a);
                    }
                    Slot::Folder(fi) => {
                        let a = Act::Model(M11_FOLDER_OPEN + fi as u16);
                        keep_in_view(cx, focus.len(), rc, 0);
                        if rc.bottom > grid.top && rc.top < grid.bottom {
                            hover(dc, cx, a, rc, pal().bg, sc(6));
                            focus_ring(dc, cx, focus.len(), rc, sc(6));
                            stroke_a(dc, rc, pal().line, 160, sc(8), 1.0);
                            // 3x3 mini grid of member icons inside the folder tile, name underneath
                            let fd = &folders[fi];
                            let mut member_ks: Vec<usize> = Vec::new();
                            for p in &fd.paths {
                                if let Some((&k, _)) = pin_path_lower.iter().find(|(_, lp)| *lp == p) {
                                    member_ks.push(k);
                                }
                            }
                            let pitch = sc(15);
                            let ipx = sc(13);
                            let grid_w = 3 * pitch;
                            let gx0 = (rc.left + rc.right - grid_w) / 2 + (pitch - ipx) / 2;
                            let gy0 = rc.top + sc(8);
                            for (m, mk) in member_ks.iter().take(9).enumerate() {
                                if let Some(app) = d.item(LIST_PINNED, *mk) {
                                    let mx = gx0 + (m % 3) as i32 * pitch;
                                    let my = gy0 + (m / 3) as i32 * pitch;
                                    icon_at(dc, &app.1, mx, my, ipx);
                                }
                            }
                            SelectObject(dc, f.small);
                            let ft = if fd.title.is_empty() { t_folder() } else { fd.title.as_str() };
                            text(dc, ft, RECT { left: rc.left + sc(4), top: rc.top + sc(54), right: rc.right - sc(4), bottom: rc.bottom - sc(4) }, pal().text, DT_CENTER | DT_END_ELLIPSIS);
                            push_clipped(&mut v, rc, grid, a);
                        }
                        focus.push(a);
                    }
                }
            }
            unclip(dc, rg);
            lift_draw(dc, cx, f, d, sc(CELL_W), sc(4));
            lift_scroll(0);
            let rows = slots.len().div_ceil(COLS) as i32;
            scroll_content(0, rows * sc(CELL_H));
        }

        // Recommended: the most launched apps, two columns of three
        let rt = grid.bottom + sc(16);
        caption(dc, f, RECT { left: sc(M), top: rt, right: w - sc(M), bottom: rt + sc(24) }, t_recommended());
        let area = RECT { left: sc(M - 8), top: rt + sc(32), right: w - sc(M - 8), bottom: foot_top - sc(8) };
        let mut recommended: Vec<(Act, String, Vec<u16>, bool)> = Vec::new();
        if start_opt("most-used") {
            for i in 0..d.used.len().min(3) {
                if let Some(app) = d.item(LIST_USED, i) {
                    recommended.push((Act::Item(LIST_USED, i), app.0.clone(), app.1.clone(), false));
                }
            }
        }
        if start_opt("recent-files") {
            for (i, (name, path)) in d.recent.iter().take(3).enumerate() {
                recommended.push((Act::Recent(i as u8), name.clone(), path.clone(), true));
            }
        }
        if recommended.is_empty() {
            SelectObject(dc, f.txt);
            text(dc, t!("Здесь появятся приложения, которые вы часто открываете, и недавние файлы", "Apps you open often and recent files show up here", ja: "よく開くアプリと最近使ったファイルがここに表示されます", pt: "Os aplicativos que você mais abre e os arquivos recentes aparecem aqui", zh: "常用应用和最近使用的文件会显示在这里"), RECT { left: area.left + sc(8), top: area.top, right: area.right, bottom: area.top + sc(40) }, pal().dim, DT_LEFT);
        }
        let colw = (area.right - area.left) / 2;
        for (i, (a, name, path, is_recent)) in recommended.into_iter().enumerate() {
            let (c, r) = ((i % 2) as i32, (i / 2) as i32);
            let rc = RECT { left: area.left + colw * c, top: area.top + sc(52) * r, right: area.left + colw * (c + 1) - sc(4), bottom: area.top + sc(52) * r + sc(48) };
            if rc.bottom > area.bottom {
                break;
            }
            hover(dc, cx, a, rc, pal().bg, sc(6));
            focus_ring(dc, cx, focus.len(), rc, sc(6));
            let ipx = sc(32);
            icon_at(dc, &path, rc.left + sc(8), (rc.top + rc.bottom - ipx) / 2, ipx);
            SelectObject(dc, f.txt);
            text(dc, &name, RECT { left: rc.left + sc(52), top: rc.top + sc(4), right: rc.right - sc(6), bottom: rc.top + sc(26) }, pal().text, DT_LEFT);
            SelectObject(dc, f.small);
            text(dc, if is_recent { t!("Недавний файл", "Recent file", ja: "最近使ったファイル", pt: "Arquivo recente", zh: "最近使用的文件") } else { t_most_used() }, RECT { left: rc.left + sc(52), top: rc.top + sc(24), right: rc.right - sc(6), bottom: rc.bottom - sc(4) }, pal().dim, DT_LEFT);
            v.push((rc, a));
            focus.push(a);
        }
    }

    // footer: the user on the left, the power button on the right, a status line between them
    fill(dc, RECT { left: 0, top: foot_top, right: w, bottom: h }, mix(pal().bg, pal().text, 0.035), 0);
    fill(dc, RECT { left: 0, top: foot_top, right: w, bottom: foot_top + 1 }, pal().line, 0);
    let user = RECT { left: sc(M + 16), top: foot_top + sc(12), right: sc(M + 16 + 220), bottom: h - sc(12) };
    hover(dc, cx, Act::User, user, mix(pal().bg, pal().text, 0.035), sc(6));
    let ad = user.bottom - user.top - sc(8);
    avatar(dc, f, RECT { left: user.left + sc(6), top: user.top + sc(4), right: user.left + sc(6) + ad, bottom: user.top + sc(4) + ad });
    SelectObject(dc, f.txt);
    text(dc, &user_name(), RECT { left: user.left + sc(14) + ad, top: user.top, right: user.right - sc(6), bottom: user.bottom }, pal().text, DT_LEFT);
    v.push((user, Act::User));
    let pw = RECT { left: w - sc(M + 16 + 40), top: foot_top + sc(12), right: w - sc(M + 16), bottom: h - sc(12) };
    hover(dc, cx, Act::PowerMenu, pw, mix(pal().bg, pal().text, 0.035), sc(6));
    SelectObject(dc, f.glyph);
    text(dc, "\u{E7E8}", pw, pal().text, DT_CENTER);
    v.push((pw, Act::PowerMenu));
    if !cx.note.is_empty() {
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: user.right + sc(8), top: foot_top, right: pw.left - sc(8), bottom: h }, pal().dim, DT_CENTER);
    }
    if cx.power {
        v.extend(power_card(dc, cx, f, pw, false));
    }
    if cx.user {
        v.extend(user_card(dc, cx, f, user, false));
    }
    (v, focus, cols)
}


/// Start opened: this model's own state starts fresh.
pub(super) fn begin() {
    folders_load();
}

/// This model's own action (Act::Model(n)); true = the panel closes.
pub(super) unsafe fn act(n: u16) -> bool {
    act_folder(n)
}


#[cfg(test)]
mod folder_tests {
    use super::{folder_insert_mut, folder_pair_mut, folder_remove_mut, folders_format, folders_parse, grid_slots, Folder, Slot};

    #[test]
    fn folder_slots_and_mutations_behave_like_windows_11_folders() {
        let folders = vec![Folder { title: "Games".into(), paths: vec!["c".into(), "d".into()] }];
        let pins = vec![0, 1, 2, 3, 4];
        let paths: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        assert_eq!(grid_slots(&pins, &paths, &folders), vec![Slot::App(0), Slot::App(1), Slot::Folder(0), Slot::App(4)]);

        let mut f = folders.clone();
        let idx = folder_pair_mut(&mut f, "A", "B");
        assert_eq!(idx, 1, "non-empty Games folder stays first");
        assert_eq!(f.len(), 2);
        assert_eq!(f[idx].paths, vec!["a".to_string(), "b".to_string()]);

        // moving "c" from Games into folder idx=1 dissolves 1-app Games and keeps target at index 0
        assert!(folder_insert_mut(&mut f, 1, "c"));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].paths, vec!["a".to_string(), "b".to_string(), "c".to_string()]);

        // removing "b" and then "c" leaves <2 members -> folder dissolves into loose pins
        folder_remove_mut(&mut f, "b");
        assert_eq!(f.len(), 1);
        folder_remove_mut(&mut f, "c");
        assert!(f.is_empty());

        // roundtrip persistence format
        let f2 = vec![Folder { title: "Work".into(), paths: vec!["x.lnk".into(), "y.lnk".into()] }];
        assert_eq!(folders_parse(&folders_format(&f2)), f2);
    }
}
