//! topbar: the Start menu model like Windows 10 (start.rs has the shared core), after the Creators Update: a square panel
//! at the Start button. A 48 px rail on the left (the hamburger expands it over the list to show labels; search opens the
//! touch keyboard; user, Documents, Pictures, Settings and Power at the bottom), the app list (most used, then A-Z under
//! letter headings: a tap on a heading opens a letter grid to jump), and the pinned apps as tiles in groups of six
//! cells (cell 48 px, gap 4 px, every tile at the first free spot like Windows packs them). The list and the tiles scroll
//! on their own (areas 0 and 1). Typing replaces both with the search results (best match first). Layout in logical px
//! (sc()), drawn from the theme's colours; the panel's glass shows through everywhere nothing is drawn.
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;

const H: i32 = 640;
const RAIL: i32 = 48;
const RAIL_OPEN: i32 = 256;
const LIST_W: i32 = 272;
const ROW: i32 = 40; // app rows
const HEAD: i32 = 40; // letter headings
const CAP: i32 = 32; // "Most used" caption
const PAD: i32 = 12;
const CELL: i32 = 48; // tile grid
const GAP: i32 = 4;
// Group width in small cells: 6 (three medium tiles across), or 8 (four medium tiles across) with Show more tiles on.
const GROUP_GAP: i32 = 24; // between group columns
const GROUP_SKIP: i32 = 20; // below a group
const GROUP_CAP: i32 = 30; // group caption height
const GROUP_CELLS: i32 = 36; // cells a group takes before the next one starts
const STRIP: i32 = 36; // the status line under the tiles
const USED_MAX: usize = 6;

// Act::Model codes
const A_RAIL: u16 = 0; // expand / collapse the rail
const A_RAIL_BG: u16 = 3; // the empty part of the expanded rail (folds it; not drawn)

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) }; // the rail is expanded
    static JUMP: Cell<Option<char>> = const { Cell::new(None) }; // the list scrolls to this letter at the next paint
    static CUSTOM: Cell<(i32, i32)> = const { Cell::new((2, H)) }; // tile columns, height
}

fn size_file() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("topbar-start10-size.txt")
}

/// Group width in logical px for the `Show more tiles` setting (6 small cells = 3 medium tiles, 8 = 4 medium tiles).
fn group_w(more: bool) -> i32 {
    let c = crate::charms::settings::group_cell_cols(more);
    c * CELL + (c - 1) * GAP
}

/// Cells a group takes before auto-splitting into a new group (keeps ~6 cell rows per group).
fn group_cell_cap(more: bool) -> i32 {
    if more { GROUP_CELLS * 4 / 3 } else { GROUP_CELLS }
}

pub(super) fn size() -> (i32, i32) {
    let (cols, height) = CUSTOM.get();
    let gw = group_w(crate::charms::settings::tiles_flags().more_tiles);
    (RAIL + LIST_W + 2 * PAD + cols * gw + (cols - 1) * GROUP_GAP, height)
}

/// The free right edge adds whole tile columns; the other free edge changes the height in 52 px steps.
pub(super) fn resize(edge: u8, old: (i32, i32), dx: i32, grow: i32) -> bool {
    let before = CUSTOM.get();
    let (mut cols, mut height) = before;
    if edge == 2 {
        let width = old.0 + dx;
        let gw = group_w(crate::charms::settings::tiles_flags().more_tiles);
        cols = ((width - (RAIL + LIST_W + 2 * PAD - GROUP_GAP) + (gw + GROUP_GAP) / 2) / (gw + GROUP_GAP)).clamp(1, 3);
    }
    if edge == 1 {
        height = ((old.1 + grow + 26) / 52 * 52).clamp(364, 1200);
    }
    CUSTOM.set((cols, height));
    before != (cols, height)
}

pub(super) fn resize_end() {
    let (cols, height) = CUSTOM.get();
    let _ = std::fs::write(size_file(), format!("{cols}x{height}\n"));
}

fn t_most_used() -> &'static str {
    t!("Часто используемые", "Most used", ja: "よく使うアプリ", pt: "Mais usados", zh: "最常用")
}
fn t_best() -> &'static str {
    t!("Лучшее соответствие", "Best match", ja: "最も一致する検索結果", pt: "Melhor correspondência", zh: "最佳匹配")
}
fn t_apps() -> &'static str {
    t!("Приложения", "Apps", ja: "アプリ", pt: "Aplicativos", zh: "应用")
}
fn t_app() -> &'static str {
    t!("Приложение", "App", ja: "アプリ", pt: "Aplicativo", zh: "应用")
}
fn t_search() -> &'static str {
    t!("Введите здесь текст для поиска", "Type here to search", ja: "ここに入力して検索", pt: "Digite aqui para pesquisar", zh: "在这里输入你要搜索的内容")
}
fn t_search_btn() -> &'static str {
    t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索")
}
fn t_start() -> &'static str {
    t!("Пуск", "Start", ja: "スタート", pt: "Iniciar", zh: "开始")
}
fn t_power() -> &'static str {
    t!("Выключение", "Power", ja: "電源", pt: "Ligar/Desligar", zh: "电源")
}
fn t_none() -> &'static str {
    t!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果")
}
fn t_pinned() -> &'static str {
    t!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定")
}
fn t_hint() -> &'static str {
    t!("Закрепляйте приложения: правый щелчок по приложению → «Закрепить на начальном экране»", "Pin apps here: right-click an app → Pin to Start", ja: "アプリを右クリック → [スタートにピン留めする] でここに追加", pt: "Fixe apps aqui: clique com o botão direito → Fixar no Iniciar", zh: "右键单击应用 → “固定到‘开始’屏幕”即可添加到这里")
}

fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

/// Pushes `a` at `r` only where it shows inside `area` (a row scrolled half out is clickable only in its visible half).
fn push_clipped(v: &mut Vec<(RECT, Act)>, r: RECT, area: RECT, a: Act) {
    let c = rc(r.left.max(area.left), r.top.max(area.top), r.right.min(area.right), r.bottom.min(area.bottom));
    if c.right > c.left && c.bottom > c.top {
        v.push((c, a));
    }
}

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

fn visible(r: RECT, area: RECT) -> bool {
    r.bottom > area.top && r.top < area.bottom
}

// ---------------------------------------------------------------- the letter grid

fn jump_position(
    letters: impl IntoIterator<Item = char>, target: char, start: i32, row: i32, heading: i32, bottom: i32, height: i32,
) -> Option<i32> {
    let mut offset = start;
    let mut last = '\0';
    let mut wanted = None;
    for letter in letters {
        if letter != last {
            if letter == target && wanted.is_none() { wanted = Some(offset); }
            last = letter;
            offset += heading;
        }
        offset += row;
    }
    wanted.map(|position| position.min((offset + bottom - height).max(0)))
}

// ---------------------------------------------------------------- the app list

unsafe fn list_col(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    let area = rc(sc(RAIL), 0, sc(RAIL + LIST_W), cx.h);
    if alphabet_open() { return; }
    let added_n = if start_opt("recently-added") { d.added.len() } else { 0 };
    let used_n = if start_opt("most-used") { d.used.len().min(USED_MAX) } else { 0 };
    if let Some(letter) = JUMP.take() {
        let start = sc(8) + [added_n, used_n].into_iter().filter(|&n| n > 0)
            .map(|n| sc(CAP) + n as i32 * sc(ROW)).sum::<i32>();
        if let Some(position) = jump_position(d.apps.iter().map(|app| letter_of(&app.0)),
            letter, start, sc(ROW), sc(HEAD), sc(8), cx.h)
        {
            scroll_to(0, position);
        }
    }
    let mut hi = 0u16;
    let scroll = scroll_area(0, area, false);
    let rg = clip(dc, area);
    let (l, r) = (area.left, area.right - sc(4));
    let mut y = area.top + sc(8) - scroll;
    if added_n > 0 {
        if y + sc(CAP) > area.top && y < area.bottom {
            SelectObject(dc, f.small);
            text(dc, t!("Недавно добавленные", "Recently added", ja: "最近追加された項目", pt: "Adicionados recentemente", zh: "最近添加"), rc(l + sc(14), y, r, y + sc(CAP)), pal().dim, DT_LEFT);
        }
        y += sc(CAP);
        for i in 0..added_n {
            let row = rc(l, y, r, y + sc(ROW));
            let a = Act::Item(LIST_ADDED, i);
            keep_in_view(cx, focus.len(), row, 0);
            if visible(row, area) {
                if let Some(app) = d.item(LIST_ADDED, i) {
                    item_row(dc, cx, f, a, Some(focus.len()), row, app, "", sc(32));
                    push_clipped(v, row, area, a);
                }
            }
            focus.push(a);
            y += sc(ROW);
        }
    }
    if used_n > 0 {
        if y + sc(CAP) > area.top && y < area.bottom {
            SelectObject(dc, f.small);
            text(dc, t_most_used(), rc(l + sc(14), y, r, y + sc(CAP)), pal().dim, DT_LEFT);
        }
        y += sc(CAP);
        for i in 0..used_n {
            let row = rc(l, y, r, y + sc(ROW));
            let a = Act::Item(LIST_USED, i);
            keep_in_view(cx, focus.len(), row, 0);
            if visible(row, area) {
                if let Some(app) = d.item(LIST_USED, i) {
                    item_row(dc, cx, f, a, Some(focus.len()), row, app, "", sc(32));
                    push_clipped(v, row, area, a);
                }
            }
            focus.push(a);
            y += sc(ROW);
        }
    }
    let mut last = '\0';
    for (i, app) in d.apps.iter().enumerate() {
        let ltr = letter_of(&app.0);
        if ltr != last {
            last = ltr;
            let head = rc(l, y, r, y + sc(HEAD));
            if visible(head, area) {
                let ha = Act::Model(A_HEAD + hi);
                hover(dc, cx, ha, head, pal().bg, sc(4));
                SelectObject(dc, f.semi);
                text(dc, &ltr.to_string(), rc(l + sc(14), y, r, y + sc(HEAD)), pal().text, DT_LEFT);
                push_clipped(v, head, area, ha);
            }
            hi += 1;
            y += sc(HEAD);
        }
        let row = rc(l, y, r, y + sc(ROW));
        let a = Act::Item(LIST_ALL, i);
        keep_in_view(cx, focus.len(), row, 0);
        if visible(row, area) {
            item_row(dc, cx, f, a, Some(focus.len()), row, app, "", sc(32));
            push_clipped(v, row, area, a);
        }
        focus.push(a);
        y += sc(ROW);
    }
    unclip(dc, rg);
    scroll_content(0, y + scroll + sc(8) - area.top);
}

// ---------------------------------------------------------------- the tiles

struct Placed {
    k: usize, // index in Data::pinned
    col: i32,
    row: i32,
    size: TileSize,
}

struct Group {
    items: Vec<Placed>,
    rows: i32,
}

fn groups_cols(sizes: &[TileSize], ranges: &[(usize, usize)], pin_idx: &[usize], cols: i32) -> Vec<Group> {
    debug_assert!(cols > 0 && cols <= 8);
    let mut out: Vec<Group> = Vec::new();
    for &(first, end) in ranges {
        let mut k = first;
        let mut occ: Vec<[bool; 8]> = Vec::new();
        let mut items = Vec::new();
        let mut rows = 0;
        while k < end {
            let (tw, th) = sizes[k].cells();
            let mut at = (0, 0);
            'find: for r in 0.. {
                while (occ.len() as i32) < r + th {
                    occ.push([false; 8]);
                }
                for c in 0..=(cols - tw) {
                    if (0..th).all(|dr| (0..tw).all(|dc| !occ[(r + dr) as usize][(c + dc) as usize])) {
                        for dr in 0..th {
                            for dc in 0..tw {
                                occ[(r + dr) as usize][(c + dc) as usize] = true;
                            }
                        }
                        at = (c, r);
                        break 'find;
                    }
                }
            }
            rows = rows.max(at.1 + th);
            items.push(Placed { k: pin_idx[k], col: at.0, row: at.1, size: sizes[k] });
            k += 1;
        }
        out.push(Group { items, rows });
    }
    out
}

// ---------------------------------------------------------------- the Win10 tile grid (snapshot drag + resize)

use super::tile_motion::{self as tm, Flow, Group as GridGroup, Tile as GridTile};

/// Saved cells in the shared POSITIONS store are capped so a corrupt or foreign entry cannot grow the panel forever.
const MAX_SAVED_ROW: i32 = 256;

fn cell_ok(col: i32, row: i32, w: i32, h: i32, cols: i32) -> bool {
    if col < 0 || row < 0 || col + w > cols || row + h > MAX_SAVED_ROW {
        return false;
    }
    (w == 1 && h == 1) || row % 2 == 0
}

fn occ_mark(occ: &mut Vec<[bool; 8]>, col: i32, row: i32, w: i32, h: i32) {
    while occ.len() < (row + h) as usize {
        occ.push([false; 8]);
    }
    for r in row..row + h {
        for c in col..col + w {
            if c >= 0 && c < 8 && r >= 0 {
                occ[r as usize][c as usize] = true;
            }
        }
    }
}

fn occ_free(occ: &[[bool; 8]], col: i32, row: i32, w: i32, h: i32) -> bool {
    if col < 0 || row < 0 || col + w > 8 {
        return false;
    }
    for r in row..row + h {
        let Some(line) = occ.get(r as usize) else { continue };
        for c in col..col + w {
            if line[c as usize] {
                return false;
            }
        }
    }
    true
}

/// First free cell slot below the fixed columns: row bands top to bottom, even columns for Medium/Wide/Large, any
/// column for Small.
fn first_free10(occ: &[[bool; 8]], cols: i32, w: i32, h: i32) -> (i32, i32) {
    let rstep = if w == 1 && h == 1 { 1 } else { 2 };
    for row in (0..).step_by(rstep) {
        for col in 0..=(cols - w).max(0) {
            if occ_free(occ, col, row, w, h) {
                return (col, row);
            }
        }
    }
    unreachable!()
}

fn size_of_cells(w: i32, h: i32) -> TileSize {
    match (w, h) {
        (1, 1) => TileSize::Small,
        (4, 2) => TileSize::Wide,
        (4, 4) => TileSize::Large,
        _ => TileSize::Medium,
    }
}

/// Pure Win10 layout: the base packer fills each group in the first free slot; a drag preview overrides the target
/// group (a cross-group preview also carries the dragged tile into that group's layout); saved POSITIONS for the same
/// group ordinal claim valid free cells; everything else keeps its base slot when still free or takes the first free one.
fn compute_layout10(
    sizes: &[TileSize],
    ranges: &[(usize, usize)],
    pin_idx: &[usize],
    cols: i32,
    preview: Option<&G10Preview>,
    saved: &dyn Fn(usize) -> Option<(usize, i32, i32)>,
) -> Vec<Group> {
    let auto = groups_cols(sizes, ranges, pin_idx, cols);
    let mut out = Vec::with_capacity(auto.len());
    for (gi, base) in auto.into_iter().enumerate() {
        let mut items = base.items;
        let mut occ: Vec<[bool; 8]> = Vec::new();
        let mut settled = vec![false; items.len()];
        if let Some(pv) = preview.filter(|p| p.group == gi) {
            for pt in &pv.tiles {
                let (w, h) = (pt.w, pt.h);
                if !cell_ok(pt.x, pt.y, w, h, cols) || !occ_free(&occ, pt.x, pt.y, w, h) {
                    continue;
                }
                match items.iter().position(|it| it.k == pt.id) {
                    Some(i) => {
                        items[i].col = pt.x;
                        items[i].row = pt.y;
                        items[i].size = size_of_cells(w, h);
                        settled[i] = true;
                    }
                    None => {
                        items.push(Placed { k: pt.id, col: pt.x, row: pt.y, size: size_of_cells(w, h) });
                        settled.push(true);
                    }
                }
                occ_mark(&mut occ, pt.x, pt.y, w, h);
            }
        }
        for i in 0..items.len() {
            if settled[i] {
                continue;
            }
            let (w, h) = items[i].size.cells();
            let Some((sg, col, row)) = saved(items[i].k) else { continue };
            if sg == gi && cell_ok(col, row, w, h, cols) && occ_free(&occ, col, row, w, h) {
                items[i].col = col;
                items[i].row = row;
                occ_mark(&mut occ, col, row, w, h);
                settled[i] = true;
            }
        }
        for i in 0..items.len() {
            if settled[i] {
                continue;
            }
            let (w, h) = items[i].size.cells();
            let (col, row) = if cell_ok(items[i].col, items[i].row, w, h, cols) && occ_free(&occ, items[i].col, items[i].row, w, h) {
                (items[i].col, items[i].row)
            } else {
                first_free10(&occ, cols, w, h)
            };
            items[i].col = col;
            items[i].row = row;
            occ_mark(&mut occ, col, row, w, h);
            settled[i] = true;
        }
        let rows = items.iter().map(|it| it.row + it.size.cells().1).max().unwrap_or(0);
        out.push(Group { items, rows });
    }
    out
}

#[derive(Clone, Debug)]
struct G10TileSnap {
    id: usize,
    path: String,
    w: i32,
    h: i32,
    col: i32,
    row: i32,
}

#[derive(Clone, Debug)]
struct G10GroupSnap {
    group: usize,
    tiles: Vec<G10TileSnap>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct G10PreviewTile {
    id: usize,
    path: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct G10Preview {
    group: usize,
    tiles: Vec<G10PreviewTile>,
}

/// Frozen layout captured at lift start; `preview` is recomputed from it on each drag frame, never persisted.
struct Drag10 {
    k: usize,
    path: String,
    source_group: usize,
    cols: i32,
    groups: Vec<G10GroupSnap>,
    preview: Option<G10Preview>,
}

#[derive(Clone, Copy, Debug)]
struct Geo10Group {
    group: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// Screen/content geometry from the last paint: group grid rects in unscrolled content px, the tiles pane and its
/// scroll offset at that paint.
#[derive(Clone)]
struct Geo10 {
    groups: Vec<Geo10Group>,
    step: i32,
    gap: i32,
    area: RECT,
}

/// The painted layout (with paths) for a resize cascading from the cells currently on screen.
#[derive(Clone)]
struct Lay10Snap {
    cols: i32,
    groups: Vec<G10GroupSnap>,
}

struct Ctx10 {
    pin_idx: Vec<usize>,
    sizes: Vec<TileSize>,
    ranges: Vec<(usize, usize)>,
    meta: Vec<(usize, usize, String)>,
    cols: i32,
}

thread_local! {
    static DRAG10: RefCell<Option<Drag10>> = const { RefCell::new(None) };
    static GEO10: RefCell<Option<Geo10>> = const { RefCell::new(None) };
    static LAY10: RefCell<Option<Lay10Snap>> = const { RefCell::new(None) };
}

fn auto_starts(sizes: &[TileSize], more: bool) -> Vec<usize> {
    let mut auto = vec![0];
    let mut cells = 0;
    for (k, size) in sizes.iter().enumerate() {
        if cells >= group_cell_cap(more) {
            auto.push(k);
            cells = 0;
        }
        let (w, h) = size.cells();
        cells += w * h;
    }
    auto
}

fn ctx10(d: &Data, more: bool) -> Ctx10 {
    let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
    let sizes: Vec<TileSize> = pin_idx.iter().map(|&k| d.item(LIST_PINNED, k).map_or(TileSize::Medium, |a| tile_size(&Data::path_of(a)))).collect();
    let auto = auto_starts(&sizes, more);
    let meta = tile_groups(d, &auto, &pin_idx);
    let ranges: Vec<(usize, usize)> = meta.iter().map(|g| (g.0, g.1)).collect();
    let cols = crate::charms::settings::group_cell_cols(more);
    Ctx10 { pin_idx, sizes, ranges, meta, cols }
}

fn saved10(d: &Data, k: usize) -> Option<(usize, i32, i32)> {
    d.item(LIST_PINNED, k).and_then(|a| tile_position(&Data::path_of(a)))
}

fn layout10(d: &Data, more: bool, preview: Option<&G10Preview>) -> (Ctx10, Vec<Group>) {
    let ctx = ctx10(d, more);
    let gs = compute_layout10(&ctx.sizes, &ctx.ranges, &ctx.pin_idx, ctx.cols, preview, &|k| saved10(d, k));
    (ctx, gs)
}

fn snapshots(d: &Data, gs: &[Group]) -> Vec<G10GroupSnap> {
    let mut out = Vec::new();
    let rad_px = |diam: i32| if style().square() { 0.0 } else { diam as f32 * 0.5 };
    let t_glass = tile_glass();
    let t_names = crate::opt(crate::Opt::TileNames);
    for (gi, g) in gs.iter().enumerate() {
        let mut tiles = Vec::new();
        for p in &g.items {
            let Some(app) = d.item(LIST_PINNED, p.k) else { continue };
            let (w, h) = p.size.cells();
            tiles.push(G10TileSnap { id: p.k, path: Data::path_of(app), w, h, col: p.col, row: p.row });
        }
        if !tiles.is_empty() {
            out.push(G10GroupSnap { group: gi, tiles });
        }
    }
    out
}

/// Captures the committed Win10 layout before a drag starts. Called from `lift_begin` on the UI thread.
pub(super) fn drag_begin(k: usize) {
    let d = unsafe { Data::now() };
    let more = crate::charms::settings::tiles_flags().more_tiles;
    let (ctx, gs) = layout10(d.as_ref(), more, None);
    if !ctx.pin_idx.contains(&k) {
        drag_cancel();
        return;
    }
    let groups = snapshots(d.as_ref(), &gs);
    let Some(source_group) = groups.iter().find(|g| g.tiles.iter().any(|t| t.id == k)).map(|g| g.group) else {
        drag_cancel();
        return;
    };
    let Some(path) = groups.iter().flat_map(|g| g.tiles.iter()).find(|t| t.id == k).map(|t| t.path.clone()) else {
        drag_cancel();
        return;
    };
    let st = Drag10 { k, path, source_group, cols: ctx.cols, groups, preview: None };
    DRAG10.with_borrow_mut(|slot| *slot = Some(st));
}

/// Clears an active preview without touching persisted positions (release without movement, cancel, view change).
pub(super) fn drag_cancel() {
    DRAG10.with_borrow_mut(|slot| {
        *slot = None;
    });
}

/// One drag frame: recompute the target group's preview from the frozen snapshot only. Returns true when the preview
/// changed; nothing is written to disk here.
pub(super) fn lift_place(k: usize, gx: i32, gy: i32, x: i32, y: i32) -> bool {
    let Some(geo) = GEO10.with_borrow(|g| g.clone()) else { return false };
    if geo.groups.is_empty() || geo.step <= 0 || x < geo.area.left {
        return false;
    }
    let scroll = scroll_of(1);
    let preview = DRAG10.with_borrow(|slot| {
        let st = slot.as_ref()?;
        let t = st.groups.iter().flat_map(|g| g.tiles.iter()).find(|t| t.id == k)?;
        let (cw, ch) = (t.w, t.h);
        let (w_px, h_px) = (cw * geo.step - geo.gap, ch * geo.step - geo.gap);
        let cx = (x - gx) as f32 + w_px as f32 * 0.5;
        let cy = (y - gy + scroll) as f32 + h_px as f32 * 0.5;
        let mut target: Option<Geo10Group> = None;
        let mut best = f32::INFINITY;
        for g in &geo.groups {
            let qx = cx.clamp(g.left as f32, g.right as f32);
            let qy = cy.clamp(g.top as f32, g.bottom as f32);
            let d = (cx - qx) * (cx - qx) + (cy - qy) * (cy - qy);
            if d < best {
                best = d;
                target = Some(*g);
            }
        }
        let target = target?;
        let target_col = ((cx - target.left as f32) / geo.step as f32 - cw as f32 * 0.5).round() as i32;
        let target_row = ((cy - target.top as f32) / geo.step as f32 - ch as f32 * 0.5).round() as i32;
        let (other, origin) = if target.group == st.source_group {
            let src = st.groups.iter().find(|g| g.group == st.source_group)?;
            let others: Vec<GridTile> = src.tiles.iter().filter(|t| t.id != k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
            let origin = src.tiles.iter().find(|t| t.id == k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h));
            (others, origin)
        } else {
            let dst = st.groups.iter().find(|g| g.group == target.group)?;
            (dst.tiles.iter().map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect(), None)
        };
        let grid = GridGroup::new(Flow::Vertical, 0, st.cols, other, origin);
        let solved = grid.solve(k, cw, ch, target_col, target_row)?;
        let mut tiles = Vec::with_capacity(solved.len());
        for t in solved {
            let path = if t.id == k {
                st.path.clone()
            } else {
                st.groups.iter().flat_map(|g| g.tiles.iter()).find(|s| s.id == t.id).map(|s| s.path.clone()).unwrap_or_default()
            };
            tiles.push(G10PreviewTile { id: t.id, path, x: t.x, y: t.y, w: t.w, h: t.h });
        }
        Some(G10Preview { group: target.group, tiles })
    });
    let Some(preview) = preview else { return false };
    DRAG10.with_borrow_mut(|slot| {
        let Some(st) = slot.as_mut() else { return false };
        if st.preview.as_ref() == Some(&preview) {
            return false;
        }
        st.preview = Some(preview);
        true
    })
}

thread_local! {
    static SEL10: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn sel_toggle(path: &str) {
    let key = path.to_ascii_lowercase();
    SEL10.with_borrow_mut(|v| {
        if let Some(i) = v.iter().position(|x| x.eq_ignore_ascii_case(&key)) {
            v.remove(i);
        } else {
            v.push(path.to_string());
        }
    });
}

pub(super) fn sel_has(path: &str) -> bool {
    SEL10.with_borrow(|v| v.iter().any(|x| x.eq_ignore_ascii_case(path)))
}

pub(super) fn sel_list() -> Vec<String> {
    SEL10.with_borrow(|v| v.clone())
}

pub(super) fn sel_clear() {
    SEL10.with_borrow_mut(|v| v.clear());
}

pub(super) fn sel_count() -> usize {
    SEL10.with_borrow(|v| v.len())
}

/// Commits the preview once on drop, compacts the target group vertically (and a source group the tile left), and
/// clears the drag state. Persistence (`pins_save` / `groups_save` / `positions_save`) stays with the caller.
pub(super) fn drag_commit() -> bool {
    let Some(mut st) = DRAG10.with_borrow_mut(|slot| slot.take()) else { return false };
    let Some(preview) = st.preview.take() else { return false };
    let multi_sel: Vec<String> = SEL10.with_borrow(|v| {
        if v.len() > 1 && v.iter().any(|x| x.eq_ignore_ascii_case(&st.path)) { v.clone() } else { Vec::new() }
    });
    let mut changed = false;
    let target_group;
    if preview.group != st.source_group {
        let Some(k_now) = super::pin_index(&st.path) else { return false };
        if !super::start::move_pin_to_group(k_now, preview.group) {
            return false;
        }
        changed = true;
        if !multi_sel.is_empty() {
            for sp in &multi_sel {
                if sp.eq_ignore_ascii_case(&st.path) {
                    continue;
                }
                if let Some(mk) = super::pin_index(sp) {
                    let _ = super::start::move_pin_to_group(mk, preview.group);
                }
            }
            sel_clear();
        }
        if let Some(src) = st.groups.iter().find(|g| g.group == st.source_group) {
            let rest: Vec<GridTile> = src.tiles.iter().filter(|t| t.id != st.k).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
            for t in tm::compact(Flow::Vertical, &rest) {
                let Some(path) = src.tiles.iter().find(|s| s.id == t.id).map(|s| s.path.clone()) else { continue };
                let Some(k) = super::pin_index(&path) else { continue };
                let Some(grp) = super::start::pin_group_ordinal(k) else { continue };
                if set_tile_position(&path, grp, t.x, t.y) {
                    changed = true;
                }
            }
        }
        target_group = preview.tiles.iter().find(|t| t.id != st.k).and_then(|t| super::pin_index(&t.path)).and_then(super::start::pin_group_ordinal)
            .or_else(|| super::pin_index(&st.path).and_then(super::start::pin_group_ordinal))
            .unwrap_or(preview.group);
    } else {
        target_group = super::pin_index(&st.path).and_then(super::start::pin_group_ordinal).unwrap_or(st.source_group);
    }
    let raw: Vec<GridTile> = preview.tiles.iter().map(|t| GridTile::new(t.id, t.x, t.y, t.w, t.h)).collect();
    for t in tm::compact(Flow::Vertical, &raw) {
        let Some(path) = preview.tiles.iter().find(|s| s.id == t.id).map(|s| s.path.clone()) else { continue };
        let Some(k) = super::pin_index(&path) else { continue };
        let grp = super::start::pin_group_ordinal(k).unwrap_or(target_group);
        if set_tile_position(&path, grp, t.x, t.y) {
            changed = true;
        }
    }
    changed
}

/// Resizes selected tiles in place on Win10: each tile keeps its cell (snapped and clamped inside the group's columns),
/// overlapping neighbours cascade down the vertical flow, the group compacts, and the settled cells are persisted under
/// Win10 group ordinals when group membership survives the size change. Returns false when the Win10 layout is
/// unavailable (the caller then changes the size plainly).
pub(super) fn resize_cascade(paths: &[String], size: TileSize) -> bool {
    let more = crate::charms::settings::tiles_flags().more_tiles;
    let d = unsafe { Data::now() };
    let (before_ctx, before_gs) = layout10(d.as_ref(), more, None);
    let ids: Vec<usize> = paths.iter().filter_map(|p| {
        let k = super::pin_index(p)?;
        before_ctx.pin_idx.contains(&k).then_some(k)
    }).collect();
    if ids.is_empty() {
        return false;
    }
    let mut groups = snapshots(d.as_ref(), &before_gs);
    let (nw, nh) = size.cells();
    let mut touched: Vec<usize> = Vec::new();
    let mut changed_any = false;
    for &id in &ids {
        let Some(gi) = groups.iter().position(|g| g.tiles.iter().any(|t| t.id == id)) else { continue };
        let Some(cur) = groups[gi].tiles.iter().find(|t| t.id == id).cloned() else { continue };
        if cur.w == nw && cur.h == nh {
            continue;
        }
        let others: Vec<GridTile> = groups[gi].tiles.iter().filter(|t| t.id != id).map(|t| GridTile::new(t.id, t.col, t.row, t.w, t.h)).collect();
        let grid = GridGroup::new(Flow::Vertical, 0, before_ctx.cols, others, None);
        let Some(solved) = grid.solve(id, nw, nh, cur.col, cur.row) else { continue };
        let compacted = tm::compact(Flow::Vertical, &solved);
        for t in &compacted {
            if let Some(s) = groups[gi].tiles.iter_mut().find(|s| s.id == t.id) {
                s.col = t.x;
                s.row = t.y;
                s.w = t.w;
                s.h = t.h;
            }
        }
        if !touched.contains(&gi) {
            touched.push(gi);
        }
        changed_any = true;
    }
    if !changed_any {
        return true;
    }
    for p in paths {
        if super::pin_index(p).is_some_and(|k| before_ctx.pin_idx.contains(&k)) {
            set_tile_size(p, size);
        }
    }
    let d2 = unsafe { Data::now() };
    let (_after_ctx, after_gs) = layout10(d2.as_ref(), more, None);
    let same_membership = before_gs.len() == after_gs.len() && before_gs.iter().zip(&after_gs).all(|(a, b)| {
        let mut ai: Vec<usize> = a.items.iter().map(|p| p.k).collect();
        let mut bi: Vec<usize> = b.items.iter().map(|p| p.k).collect();
        ai.sort_unstable();
        bi.sort_unstable();
        ai == bi
    });
    if same_membership {
        for gi in touched {
            let Some(grp) = groups.get(gi) else { continue };
            for t in &grp.tiles {
                set_tile_position(&t.path, grp.group, t.col, t.row);
            }
        }
    } else {
        for p in paths {
            super::start::forget_tile_position(p);
        }
    }
    true
}

fn group_title(i: usize, n: usize) -> String {
    if n > 1 && i > 0 { format!("{} {}", t_pinned(), i + 1) } else { t_pinned().to_string() }
}

unsafe fn tiles(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    let area = rc(sc(RAIL + LIST_W), 0, cx.w, cx.h - sc(STRIP));
    let scroll = scroll_area(1, area, false);
    let rg = clip(dc, area);
    let x0 = area.left + sc(PAD);
    let top = area.top + sc(16) - scroll;
    let more_tiles = crate::charms::settings::tiles_flags().more_tiles;
    let gw = group_w(more_tiles);
    let ncols = (((area.right - area.left) * 100 / sc(100).max(1) - 2 * PAD + GROUP_GAP) / (gw + GROUP_GAP)).clamp(1, 3);
    let base = focus.len();
    let mut len = sc(16);
    let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
    if pin_idx.is_empty() {
        GEO10.set(None);
        LAY10.set(None);
        SelectObject(dc, f.small);
        text(dc, t_pinned(), rc(x0, top, x0 + sc(gw), top + sc(GROUP_CAP)), pal().text, DT_LEFT);
        let ph = rc(x0, top + sc(GROUP_CAP), x0 + sc(100), top + sc(GROUP_CAP + 100));
        let b = CreateSolidBrush(mix(pal().bg, pal().text, 0.35));
        FrameRect(dc, &ph, b);
        DeleteObject(b as _);
        SelectObject(dc, f.glyph);
        text(dc, "\u{E710}", ph, mix(pal().bg, pal().text, 0.5), DT_CENTER);
        let mut hr = rc(x0, ph.bottom + sc(12), x0 + sc(gw), ph.bottom + sc(80));
        SelectObject(dc, f.txt);
        SetTextColor(dc, pal().dim);
        let w = wide(t_hint());
        DrawTextW(dc, w.as_ptr(), -1, &mut hr, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);
        len += sc(GROUP_CAP + 100 + 92);
    } else {
        let ctx = ctx10(d, more_tiles);
        let preview = DRAG10.with_borrow(|slot| slot.as_ref().and_then(|st| st.preview.clone()));
        let gs = compute_layout10(&ctx.sizes, &ctx.ranges, &ctx.pin_idx, ctx.cols, preview.as_ref(), &|k| saved10(d, k));
        let mut colh = [0i32; 3]; // logical px
        let mut geo_groups: Vec<Geo10Group> = Vec::with_capacity(gs.len());
        let mut lay_groups: Vec<G10GroupSnap> = Vec::with_capacity(gs.len());
        let rad_px = |diam: i32| if style().square() { 0.0 } else { diam as f32 * 0.5 };
    let t_glass = tile_glass();
    let t_names = crate::opt(crate::Opt::TileNames);
    for (gi, g) in gs.iter().enumerate() {
            let c = (0..ncols as usize).min_by_key(|&col| colh[col]).unwrap_or(0);
            let gx = x0 + sc(c as i32 * (gw + GROUP_GAP));
            let gy = top + sc(colh[c]);
            let gh = GROUP_CAP + g.rows * (CELL + GAP) - GAP;
            colh[c] += gh + GROUP_SKIP;
            let title = ctx.meta.get(gi).map(|m| m.2.as_str()).unwrap_or("");
            let cap = rc(gx, gy, gx + sc(gw), gy + sc(GROUP_CAP));
            if visible(cap, area) {
                group_caption(dc, cx, f.small, cap, gi, title, &group_title(gi, gs.len()), pal().text);
                push_clipped(v, cap, area, Act::Model(M_GROUP + gi as u16));
            }
            let tile_top = gy + sc(GROUP_CAP);
            let content_top = tile_top + scroll; // unscrolled content px, like the drag's pointer center
            geo_groups.push(Geo10Group {
                group: gi,
                left: gx,
                top: content_top,
                right: gx + sc(gw),
                bottom: content_top + sc(g.rows * (CELL + GAP) - GAP),
            });
            let mut snap_tiles: Vec<G10TileSnap> = Vec::new();
            for p in &g.items {
                let (tw, th) = p.size.cells();
                let (px, py) = (gx + sc(p.col * (CELL + GAP)), tile_top + sc(p.row * (CELL + GAP)));
                let r = rc(px, py, px + sc(tw * (CELL + GAP) - GAP), py + sc(th * (CELL + GAP) - GAP));
                let a = Act::Item(LIST_PINNED, p.k);
                keep_in_view(cx, base + p.k, r, 1);
                let Some(app) = d.item(LIST_PINNED, p.k) else { continue };
                snap_tiles.push(G10TileSnap { id: p.k, path: Data::path_of(app), w: tw, h: th, col: p.col, row: p.row });
                if visible(r, area) {
                    if lifted() == Some(p.k) {
                        lift_slot(dc, r);
                    } else {
                        tile(dc, cx, f, a, Some(base + p.k), r, app, p.size);
                        let p_str = Data::path_of(app);
                        if sel_has(&p_str) {
                            paint_sel_check(dc, r);
                        } else if group_pick_has(&p_str) {
                            fill_a(dc, r, pal().accent, 60, tile_rad());
                            stroke_a(dc, r, pal().accent, 255, tile_rad(), sc(3) as f32);
                        }
                    }
                    push_clipped(v, r, area, a);
                }
            }
            if !snap_tiles.is_empty() {
                lay_groups.push(G10GroupSnap { group: gi, tiles: snap_tiles });
            }
        }
        GEO10.set(Some(Geo10 { groups: geo_groups, step: sc(CELL + GAP), gap: sc(GAP), area }));
        LAY10.set(Some(Lay10Snap { cols: ctx.cols, groups: lay_groups }));
        len += sc(colh.iter().copied().max().unwrap_or(0));
    }
    for &k in &pin_idx {
        focus.push(Act::Item(LIST_PINNED, k));
    }
    unclip(dc, rg);
    lift_draw(dc, cx, f, d, sc(CELL + GAP), sc(GAP));
    scroll_content(1, len + sc(8));
    lift_scroll(1);
}

// ---------------------------------------------------------------- the search page

unsafe fn search_page(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) {
    let l = sc(RAIL + PAD);
    let r = (cx.w - sc(PAD)).min(l + sc(680));
    let sb = rc(l, sc(12), r, sc(12 + 44));
    let kb = search_box(dc, cx, f, sb, d, t_search(), 0);
    v.push((sb, Act::SearchField));
    v.push((kb, Act::Keyboard));
    let area = rc(sc(RAIL), sb.bottom + sc(8), cx.w, cx.h - sc(STRIP));
    let scroll = scroll_area(0, area, false);
    let rg = clip(dc, area);
    let mut y = area.top + sc(4) - scroll;
    if d.results.is_empty() {
        SelectObject(dc, f.txt);
        text(dc, t_none(), rc(l + sc(4), y, r, y + sc(ROW)), pal().dim, DT_LEFT);
        y += sc(ROW);
    } else {
        caption(dc, f, rc(l + sc(4), y, r, y + sc(28)), t_best());
        y += sc(30);
        let best = rc(l, y, r, y + sc(76));
        let a = Act::Item(LIST_RESULTS, 0);
        keep_in_view(cx, 0, best, 0);
        if visible(best, area) {
            if let Some(app) = d.item(LIST_RESULTS, 0) {
                let tint = mix(pal().bg, pal().accent, 0.16);
                fill(dc, best, tint, 0);
                hover(dc, cx, a, best, tint, 0);
                focus_ring(dc, cx, 0, best, 0);
                icon_at(dc, &app.1, best.left + sc(14), (best.top + best.bottom - sc(48)) / 2, sc(48));
                SelectObject(dc, f.title);
                text(dc, &app.0, rc(best.left + sc(78), best.top + sc(10), best.right - sc(10), best.top + sc(42)), pal().text, DT_LEFT);
                SelectObject(dc, f.small);
                text(dc, t_app(), rc(best.left + sc(78), best.top + sc(40), best.right - sc(10), best.bottom - sc(10)), pal().dim, DT_LEFT);
                push_clipped(v, best, area, a);
            }
        }
        focus.push(a);
        y += sc(76);
        if d.results.len() > 1 {
            y += sc(8);
            caption(dc, f, rc(l + sc(4), y, r, y + sc(28)), t_apps());
            y += sc(30);
            for i in 1..d.results.len() {
                let row = rc(l, y, r, y + sc(ROW));
                let a = Act::Item(LIST_RESULTS, i);
                keep_in_view(cx, i, row, 0);
                if visible(row, area) {
                    if let Some(app) = d.item(LIST_RESULTS, i) {
                        item_row(dc, cx, f, a, Some(i), row, app, "", sc(32));
                        push_clipped(v, row, area, a);
                    }
                }
                focus.push(a);
                y += sc(ROW);
            }
        }
    }
    unclip(dc, rg);
    scroll_content(0, y + scroll + sc(8) - area.top);
}

// ---------------------------------------------------------------- the strip, the rail

/// Under the tiles: the status line ("Added to Start: ...").
unsafe fn strip(dc: HDC, cx: &Ctx, f: &Fonts, left: i32) {
    if !cx.note.is_empty() {
        SelectObject(dc, f.small);
        text(dc, &cx.note, rc(left, cx.h - sc(STRIP), cx.w - sc(PAD), cx.h), pal().dim, DT_LEFT);
    }
}

/// One rail button: its glyph centred in the 48 px cell (the user's picture when `glyph` is empty) and, expanded, its label.
unsafe fn rail_btn(dc: HDC, cx: &Ctx, f: &Fonts, v: &mut Vec<(RECT, Act)>, fi: Option<usize>, r: RECT, a: Act, glyph: &str, label: &str, base: u32, open: bool) {
    hover(dc, cx, a, r, base, 0);
    if let Some(i) = fi {
        focus_ring(dc, cx, i, r, 0);
    }
    let cell = rc(r.left, r.top, r.left + sc(RAIL), r.bottom);
    if glyph.is_empty() {
        let ad = (r.bottom - r.top - sc(14)).min(sc(30));
        let x = cell.left + (sc(RAIL) - ad) / 2;
        let y = (r.top + r.bottom - ad) / 2;
        avatar(dc, f, rc(x, y, x + ad, y + ad));
    } else {
        SelectObject(dc, f.glyph);
        text(dc, glyph, cell, pal().text, DT_CENTER);
    }
    if open {
        SelectObject(dc, f.txt);
        text(dc, label, rc(r.left + sc(RAIL + 4), r.top, r.right - sc(8), r.bottom), pal().text, DT_LEFT);
    }
    v.push((r, a));
}

fn fk(focus: &mut Vec<Act>, a: Act) {
    focus.push(a);
}

/// The rail; returns the power button's rect.
unsafe fn rail(dc: HDC, cx: &Ctx, f: &Fonts, v: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>) -> RECT {
    let open = OPEN.get();
    let w = if open { sc(RAIL_OPEN).min(cx.w * 2 / 3) } else { sc(RAIL) };
    let mut base = pal().bg;
    if open {
        base = mix(pal().bg, pal().text, 0.05);
        fill(dc, rc(0, 0, w, cx.h), base, 0);
        v.push((rc(0, 0, w, cx.h), Act::Model(A_RAIL_BG))); // a tap on the empty part of the expanded rail folds it
    }
    let rh = sc(RAIL).min((cx.h - sc(8)) / 7);
    let row = |i: i32| rc(0, i * rh, w, (i + 1) * rh);
    rail_btn(dc, cx, f, v, None, row(0), Act::Model(A_RAIL), "\u{E700}", t_start(), base, open);
    rail_btn(dc, cx, f, v, None, row(1), Act::SearchField, "\u{E721}", t_search_btn(), base, open);
    let from = |n: i32| rc(0, cx.h - n * rh, w, cx.h - (n - 1) * rh); // n-th button from the bottom (1 = the last)
    let name = user_name();
    fk(focus, Act::User); rail_btn(dc, cx, f, v, Some(focus.len() - 1), from(5), Act::User, "", &name, base, open);
    fk(focus, Act::Place(PLACE_DOCS)); rail_btn(dc, cx, f, v, Some(focus.len() - 1), from(4), Act::Place(PLACE_DOCS), place_glyph(PLACE_DOCS), &place_label(PLACE_DOCS), base, open);
    fk(focus, Act::Place(PLACE_PICS)); rail_btn(dc, cx, f, v, Some(focus.len() - 1), from(3), Act::Place(PLACE_PICS), place_glyph(PLACE_PICS), &place_label(PLACE_PICS), base, open);
    fk(focus, Act::Place(PLACE_SETTINGS)); rail_btn(dc, cx, f, v, Some(focus.len() - 1), from(2), Act::Place(PLACE_SETTINGS), place_glyph(PLACE_SETTINGS), &place_label(PLACE_SETTINGS), base, open);
    let pw = from(1);
    fk(focus, Act::PowerMenu);
    rail_btn(dc, cx, f, v, Some(focus.len() - 1), pw, Act::PowerMenu, "\u{E7E8}", t_power(), base, open);
    pw
}

fn gpu_hash_act10(a: Option<Act>) -> u64 {
    match a {
        None => 0,
        Some(Act::User) => 1,
        Some(Act::PowerMenu) => 2,
        Some(Act::Place(p)) => 10 + p as u64,
        Some(Act::Model(m)) => 100 + m as u64,
        Some(Act::Item(l, i)) => 1000 + (l as u64) * 100_000 + i as u64,
        _ => 9999,
    }
}

unsafe fn try_gpu_paint(cx: &Ctx, d: &Data, f: &Fonts) -> Option<(Vec<(RECT, Act)>, Vec<Act>, usize)> {
    use super::gpu::panel::{render_panel_with_overlay, PanelScene, PanelSprite, PanelViewport};
    use super::gpu::scene::SceneOverlay;
    use super::gpu::tiles::{hash_bytes, hash_words};

    let alpha_glass = super::host::alpha_gpu_steady();
    let opaque_gpu = super::host::has_opaque_gpu();
    if (!opaque_gpu && !alpha_glass)
        || !d.query.is_empty()
        || cx.power
        || cx.user
        || group_pick_active()
        || lifted().is_some()
        || OPEN.get()
        || d.pinned.iter().all(|&k| k == DESKTOP_PIN_IDX)
    {
        return None;
    }

    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let hover_col = pal().text;

    // ---- Viewport 1: Right pinned tiles (built first to keep exact focus order: tiles -> list -> rail)
    enum Tile10Item {
        GroupCap(usize, String, String),
        Tile(usize, TileSize),
    }
    let tile_area = rc(sc(RAIL + LIST_W), 0, cx.w, cx.h - sc(STRIP));
    let tile_scroll = scroll_area(1, tile_area, false);
    let x0 = tile_area.left + sc(PAD);
    let top = tile_area.top + sc(16) - tile_scroll;
    let more_tiles = crate::charms::settings::tiles_flags().more_tiles;
    let gw = group_w(more_tiles);
    let ncols = (((tile_area.right - tile_area.left) * 100 / sc(100).max(1) - 2 * PAD + GROUP_GAP) / (gw + GROUP_GAP)).clamp(1, 3);
    let base = focus.len();
    let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
    let ctx = ctx10(d, more_tiles);
    let preview = DRAG10.with_borrow(|slot| slot.as_ref().and_then(|st| st.preview.clone()));
    let gs = compute_layout10(&ctx.sizes, &ctx.ranges, &ctx.pin_idx, ctx.cols, preview.as_ref(), &|k| saved10(d, k));
    let mut colh = [0i32; 3];
    let mut geo_groups: Vec<Geo10Group> = Vec::with_capacity(gs.len());
    let mut lay_groups: Vec<G10GroupSnap> = Vec::with_capacity(gs.len());
    let mut tile_items: Vec<Tile10Item> = Vec::new();
    let mut tile_sprites: Vec<PanelSprite> = Vec::new();

    let rad_px = |diam: i32| if style().square() { 0.0 } else { diam as f32 * 0.5 };
    let t_glass = tile_glass();
    let t_names = crate::opt(crate::Opt::TileNames);
    for (gi, g) in gs.iter().enumerate() {
        let c = (0..ncols as usize).min_by_key(|&col| colh[col]).unwrap_or(0);
        let gx = x0 + sc(c as i32 * (gw + GROUP_GAP));
        let gy = top + sc(colh[c]);
        let gh = GROUP_CAP + g.rows * (CELL + GAP) - GAP;
        colh[c] += gh + GROUP_SKIP;
        let title = ctx.meta.get(gi).map(|m| m.2.as_str()).unwrap_or("");
        let fallback = group_title(gi, gs.len());
        let cap = rc(gx, gy, gx + sc(gw), gy + sc(GROUP_CAP));
        if visible(cap, tile_area) {
            let act_g = Act::Model(M_GROUP + gi as u16);
            let idx = tile_items.len();
            tile_items.push(Tile10Item::GroupCap(gi, title.to_string(), fallback.clone()));
            let key = hash_words(&[
                101, gi as u64, hash_bytes(0, title.as_bytes()), hash_bytes(0, fallback.as_bytes()),
                (cap.right - cap.left) as u64, (cap.bottom - cap.top) as u64,
                pal().text as u64, (cx.over == Some(act_g)) as u64,
            ]);
            tile_sprites.push(PanelSprite {
                key, idx, x: cap.left, y: cap.top, w: cap.right - cap.left, h: cap.bottom - cap.top,
                hover_alpha: 0.0, hover_color: hover_col, hover_rad: 0.0, focus_ring: false, opaque: false,
            });
            push_clipped(&mut v, cap, tile_area, act_g);
        }
        let tile_top = gy + sc(GROUP_CAP);
        let content_top = tile_top + tile_scroll;
        geo_groups.push(Geo10Group {
            group: gi, left: gx, top: content_top, right: gx + sc(gw), bottom: content_top + sc(g.rows * (CELL + GAP) - GAP),
        });
        let mut snap_tiles: Vec<G10TileSnap> = Vec::new();
        for p in &g.items {
            let (tw, th) = p.size.cells();
            let (px, py) = (gx + sc(p.col * (CELL + GAP)), tile_top + sc(p.row * (CELL + GAP)));
            let r = rc(px, py, px + sc(tw * (CELL + GAP) - GAP), py + sc(th * (CELL + GAP) - GAP));
            let a = Act::Item(LIST_PINNED, p.k);
            keep_in_view(cx, base + p.k, r, 1);
            let Some(app) = d.item(LIST_PINNED, p.k) else { continue };
            snap_tiles.push(G10TileSnap { id: p.k, path: Data::path_of(app), w: tw, h: th, col: p.col, row: p.row });
            if visible(r, tile_area) {
                let idx = tile_items.len();
                tile_items.push(Tile10Item::Tile(p.k, p.size));
                let ipx = super::start::tile_icon_px(p.size);
                let has_ic = !icon(&app.1, ipx).is_null();
                let is_sel = sel_has(&Data::path_of(app));
                let live_state = super::livetile::gpu_tile_state(app, p.size);
                let (tw_px, th_px) = (r.right - r.left, r.bottom - r.top);
                let logo_ok = super::custom::icon_override(&Data::path_of(app)).is_none()
                    && super::livetile::lookup(app).uwp_aumid().is_some_and(|a| super::uwptile::logo_ready(a, tw_px, th_px));
                let icon_col = (crate::opt(crate::Opt::StartTileIconColor) != 0) as u64;
                let key = hash_words(&[
                    102, p.k as u64, p.size as u64, has_ic as u64, logo_ok as u64, icon_col, t_glass as u64, t_names as u64,
                    hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()),
                    tw_px as u64, th_px as u64,
                    pal().accent as u64, pal().bg as u64, pal().text as u64, tile_rad() as u64,
                    live_state, is_sel as u64, super::custom::rev(),
                ]);
                tile_sprites.push(PanelSprite {
                    key, idx, x: r.left, y: r.top, w: tw_px, h: th_px,
                    hover_alpha: if cx.over == Some(a) { 0.14 } else { 0.0 },
                    hover_color: hover_col, hover_rad: rad_px(tile_rad()),
                    focus_ring: focus_shown() && cx.focus == base + p.k,
                    opaque: !t_glass && tile_rad() == 0,
                });
                push_clipped(&mut v, r, tile_area, a);
            }
        }
        if !snap_tiles.is_empty() {
            lay_groups.push(G10GroupSnap { group: gi, tiles: snap_tiles });
        }
    }
    GEO10.set(Some(Geo10 { groups: geo_groups, step: sc(CELL + GAP), gap: sc(GAP), area: tile_area }));
    LAY10.set(Some(Lay10Snap { cols: ctx.cols, groups: lay_groups }));
    for &k in &pin_idx {
        focus.push(Act::Item(LIST_PINNED, k));
    }
    let tile_len = sc(16) + sc(colh.iter().copied().max().unwrap_or(0));
    scroll_content(1, tile_len + sc(8));

    // ---- Viewport 0: Left A-Z app list
    enum List10Item {
        AddedCap,
        UsedCap,
        AddedRow(usize),
        UsedRow(usize),
        Letter(char),
        AllRow(usize),
    }
    let list_area = rc(sc(RAIL), 0, sc(RAIL + LIST_W), cx.h);
    let added_n = if start_opt("recently-added") { d.added.len() } else { 0 };
    let used_n = if start_opt("most-used") { d.used.len().min(USED_MAX) } else { 0 };
    if let Some(letter) = JUMP.take() {
        let start = sc(8) + [added_n, used_n].into_iter().filter(|&n| n > 0).map(|n| sc(CAP) + n as i32 * sc(ROW)).sum::<i32>();
        if let Some(position) = jump_position(d.apps.iter().map(|app| letter_of(&app.0)), letter, start, sc(ROW), sc(HEAD), sc(8), cx.h) {
            scroll_to(0, position);
        }
    }
    let mut hi = 0u16;
    let list_scroll = scroll_area(0, list_area, false);
    let (l, r) = (list_area.left, list_area.right - sc(4));
    let mut y = list_area.top + sc(8) - list_scroll;
    let mut list_items: Vec<List10Item> = Vec::new();
    let mut list_sprites: Vec<PanelSprite> = Vec::new();

    if added_n > 0 {
        if y + sc(CAP) > list_area.top && y < list_area.bottom {
            let idx = list_items.len();
            list_items.push(List10Item::AddedCap);
            list_sprites.push(PanelSprite {
                key: hash_words(&[103, (r - l) as u64, sc(CAP) as u64, pal().dim as u64]),
                idx, x: l, y, w: r - l, h: sc(CAP),
                hover_alpha: 0.0, hover_color: hover_col, hover_rad: 0.0, focus_ring: false, opaque: false,
            });
        }
        y += sc(CAP);
        for i in 0..added_n {
            let row = rc(l, y, r, y + sc(ROW));
            let a = Act::Item(LIST_ADDED, i);
            keep_in_view(cx, focus.len(), row, 0);
            if visible(row, list_area) {
                if let Some(app) = d.item(LIST_ADDED, i) {
                    let idx = list_items.len();
                    list_items.push(List10Item::AddedRow(i));
                    let has_ic = !icon(&app.1, sc(32)).is_null();
                    list_sprites.push(PanelSprite {
                        key: hash_words(&[104, i as u64, has_ic as u64, hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()), (r - l) as u64, sc(ROW) as u64, pal().text as u64]),
                        idx, x: row.left, y: row.top, w: row.right - row.left, h: row.bottom - row.top,
                        hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                        hover_color: hover_col, hover_rad: rad_px(sc(4)),
                        focus_ring: focus_shown() && cx.focus == focus.len(),
                        opaque: false,
                    });
                    push_clipped(&mut v, row, list_area, a);
                }
            }
            focus.push(a);
            y += sc(ROW);
        }
    }
    if used_n > 0 {
        if y + sc(CAP) > list_area.top && y < list_area.bottom {
            let idx = list_items.len();
            list_items.push(List10Item::UsedCap);
            list_sprites.push(PanelSprite {
                key: hash_words(&[105, (r - l) as u64, sc(CAP) as u64, pal().dim as u64]),
                idx, x: l, y, w: r - l, h: sc(CAP),
                hover_alpha: 0.0, hover_color: hover_col, hover_rad: 0.0, focus_ring: false, opaque: false,
            });
        }
        y += sc(CAP);
        for i in 0..used_n {
            let row = rc(l, y, r, y + sc(ROW));
            let a = Act::Item(LIST_USED, i);
            keep_in_view(cx, focus.len(), row, 0);
            if visible(row, list_area) {
                if let Some(app) = d.item(LIST_USED, i) {
                    let idx = list_items.len();
                    list_items.push(List10Item::UsedRow(i));
                    let has_ic = !icon(&app.1, sc(32)).is_null();
                    list_sprites.push(PanelSprite {
                        key: hash_words(&[106, i as u64, has_ic as u64, hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()), (r - l) as u64, sc(ROW) as u64, pal().text as u64]),
                        idx, x: row.left, y: row.top, w: row.right - row.left, h: row.bottom - row.top,
                        hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                        hover_color: hover_col, hover_rad: rad_px(sc(4)),
                        focus_ring: focus_shown() && cx.focus == focus.len(),
                        opaque: false,
                    });
                    push_clipped(&mut v, row, list_area, a);
                }
            }
            focus.push(a);
            y += sc(ROW);
        }
    }
    let mut last = '\0';
    for (i, app) in d.apps.iter().enumerate() {
        let ltr = letter_of(&app.0);
        if ltr != last {
            last = ltr;
            let head = rc(l, y, r, y + sc(HEAD));
            if visible(head, list_area) {
                let ha = Act::Model(A_HEAD + hi);
                let idx = list_items.len();
                list_items.push(List10Item::Letter(ltr));
                list_sprites.push(PanelSprite {
                    key: hash_words(&[107, ltr as u64, (r - l) as u64, sc(HEAD) as u64, pal().text as u64]),
                    idx, x: head.left, y: head.top, w: head.right - head.left, h: head.bottom - head.top,
                    hover_alpha: if cx.over == Some(ha) { 0.08 } else { 0.0 },
                    hover_color: hover_col, hover_rad: rad_px(sc(4)), focus_ring: false, opaque: false,
                });
                push_clipped(&mut v, head, list_area, ha);
            }
            hi += 1;
            y += sc(HEAD);
        }
        let row = rc(l, y, r, y + sc(ROW));
        let a = Act::Item(LIST_ALL, i);
        keep_in_view(cx, focus.len(), row, 0);
        if visible(row, list_area) {
            let idx = list_items.len();
            list_items.push(List10Item::AllRow(i));
            let has_ic = !icon(&app.1, sc(32)).is_null();
            list_sprites.push(PanelSprite {
                key: hash_words(&[108, i as u64, has_ic as u64, hash_bytes(0, app.0.as_bytes()), hash_bytes(0, Data::path_of(app).as_bytes()), (r - l) as u64, sc(ROW) as u64, pal().text as u64]),
                idx, x: row.left, y: row.top, w: row.right - row.left, h: row.bottom - row.top,
                hover_alpha: if cx.over == Some(a) { 0.08 } else { 0.0 },
                hover_color: hover_col, hover_rad: rad_px(sc(4)),
                focus_ring: focus_shown() && cx.focus == focus.len(),
                opaque: false,
            });
            push_clipped(&mut v, row, list_area, a);
        }
        focus.push(a);
        y += sc(ROW);
    }
    scroll_content(0, y + list_scroll + sc(8) - list_area.top);

    // Rail hit rects (collapsed rail: 48 px)
    let rw = sc(RAIL);
    let bh = sc(RAIL);
    v.push((rc(0, sc(4), rw, sc(4) + bh), Act::Model(A_RAIL)));
    let rail_acts = [Act::PowerMenu, Act::Place(PLACE_SETTINGS), Act::Place(PLACE_PICS), Act::Place(PLACE_DOCS), Act::User];
    for (idx_b, a) in rail_acts.iter().enumerate() {
        let by = cx.h - sc(4) - (idx_b as i32 + 1) * bh;
        v.push((rc(0, by, rw, by + bh), *a));
        focus.push(*a);
    }

    let strip_left = sc(RAIL + LIST_W + PAD);
    let rail_over = match cx.over {
        Some(a @ (Act::User | Act::PowerMenu | Act::Place(_) | Act::Model(A_RAIL))) => Some(a),
        _ => None,
    };
    let chrome_key = hash_words(&[
        100, cx.w as u64, cx.h as u64, alpha_glass as u64,
        hash_bytes(0, cx.note.as_bytes()), hash_bytes(0, user_name().as_bytes()),
        gpu_hash_act10(rail_over), super::host::panel_bg_key(),
        pal().bg as u64, pal().text as u64, pal().accent as u64, pal().line as u64,
    ]);

    let scene = PanelScene {
        screen_w: cx.w,
        screen_h: cx.h,
        chrome_key,
        focus_color: pal().accent,
        focus_stroke: sc(2) as f32,
        viewports: vec![
            PanelViewport {
                clip: (list_area.left, list_area.top, list_area.right, list_area.bottom),
                sprites: list_sprites,
                thumb: None,
            },
            PanelViewport {
                clip: (tile_area.left, tile_area.top, tile_area.right, tile_area.bottom),
                sprites: tile_sprites,
                thumb: None,
            },
        ],
    };

    let alpha_lay = if alphabet_open() {
        Some(alphabet_layout(cx, rc(sc(RAIL), 0, sc(RAIL + LIST_W).min(cx.w), cx.h), d.apps.iter().map(|app| letter_of(&app.0)), &mut v, &mut focus))
    } else {
        None
    };
    let alpha_ov = alpha_lay.as_ref().map(|al| {
        let pw = (al.panel.right - al.panel.left).max(1);
        let ph = (al.panel.bottom - al.panel.top).max(1);
        SceneOverlay {
            key: hash_words(&[71, pw as u64, ph as u64, al.avail_mask, pal().bg as u64, pal().text as u64, pal().accent as u64]),
            x: al.panel.left,
            y: al.panel.top,
            w: pw,
            h: ph,
            scale: al.zoom_scale,
            hover_rect: al.hover_rect.map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top, pal().text, 0.18)),
            focus_rect: al.focus_rect.map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top, pal().accent)),
        }
    });
    let alpha_cols = alpha_lay.as_ref().map_or(1, |al| al.cols);

    let clean_cx = Ctx { w: cx.w, h: cx.h, view: cx.view, focus: usize::MAX, power: false, user: false, over: None, confirm: 0, note: String::new() };
    let res = super::host::with_gpu(|p| {
        render_panel_with_overlay(
            p,
            &scene,
            alpha_ov.as_ref(),
            |sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                if !alpha_glass {
                    if !super::host::blit_panel_bg(sdc, sw, sh) {
                        fill(sdc, rc(0, 0, sw, sh), pal().bg, 0);
                    }
                }
                SetBkMode(sdc, TRANSPARENT as i32);
                strip(sdc, cx, f, strip_left);
                let mut dummy_v = Vec::new();
                let mut dummy_f = Vec::new();
                let _ = rail(sdc, cx, f, &mut dummy_v, &mut dummy_f);
            },
            |vp_i, idx, sdc, sw, sh| {
                let _g = super::host::host_begin_paint_g(sdc);
                SetBkMode(sdc, TRANSPARENT as i32);
                let r = rc(0, 0, sw, sh);
                if vp_i == 0 {
                    let Some(it) = list_items.get(idx) else { return };
                    match *it {
                        List10Item::AddedCap => {
                            SelectObject(sdc, f.small);
                            text(sdc, t!("Недавно добавленные", "Recently added", ja: "最近追加された項目", pt: "Adicionados recentemente", zh: "最近添加"), rc(sc(14), 0, sw, sh), pal().dim, DT_LEFT);
                        }
                        List10Item::UsedCap => {
                            SelectObject(sdc, f.small);
                            text(sdc, t_most_used(), rc(sc(14), 0, sw, sh), pal().dim, DT_LEFT);
                        }
                        List10Item::AddedRow(i) => {
                            if let Some(app) = d.item(LIST_ADDED, i) {
                                item_row(sdc, &clean_cx, f, Act::Item(LIST_ADDED, i), None, r, app, "", sc(32));
                            }
                        }
                        List10Item::UsedRow(i) => {
                            if let Some(app) = d.item(LIST_USED, i) {
                                item_row(sdc, &clean_cx, f, Act::Item(LIST_USED, i), None, r, app, "", sc(32));
                            }
                        }
                        List10Item::Letter(ltr) => {
                            SelectObject(sdc, f.semi);
                            text(sdc, &ltr.to_string(), rc(sc(14), 0, sw, sh), pal().text, DT_LEFT);
                        }
                        List10Item::AllRow(i) => {
                            if let Some(app) = d.apps.get(i) {
                                item_row(sdc, &clean_cx, f, Act::Item(LIST_ALL, i), None, r, app, "", sc(32));
                            }
                        }
                    }
                } else {
                    let Some(it) = tile_items.get(idx) else { return };
                    match it {
                        Tile10Item::GroupCap(gi, title, fallback) => {
                            group_caption(sdc, cx, f.small, r, *gi, title, fallback, pal().text);
                        }
                        Tile10Item::Tile(k, sz) => {
                            if let Some(app) = d.item(LIST_PINNED, *k) {
                                // Keep tile fill/border painted into the cached sprite instead of deferred to CPU GLASS_TILES.
                                set_per_pixel_tiles(false);
                                tile(sdc, &clean_cx, f, Act::Item(LIST_PINNED, *k), None, r, app, *sz);
                                if sel_has(&Data::path_of(app)) {
                                    paint_sel_check(sdc, r);
                                }
                                set_per_pixel_tiles(alpha_glass);
                            }
                        }
                    }
                }
            },
            |sdc, _, _| {
                if let Some(ref al) = alpha_lay {
                    let _g = super::host::host_begin_paint_g(sdc);
                    paint_alphabet_static(sdc, f, al);
                }
            },
        )
    });

    match res {
        Some(Ok(())) => {
            super::host::mark_gpu_frame_presented();
            Some((v, focus, alpha_cols))
        }
        Some(Err(e)) => {
            open_trace(&format!("gpu-start10-error {e} fallback=gdi"));
            super::host::drop_gpu_presenter();
            None
        }
        None => None,
    }
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let _profile = start_profile::span(start_profile::Phase::Win10);
    if let Some(r) = try_gpu_paint(cx, d, f) {
        return r;
    }
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    if !d.query.is_empty() {
        close_alphabet();
        JUMP.set(None);
    }
    let strip_left;
    if d.query.is_empty() {
        // focus order: the pinned tiles first (a few), then the app list (long), then the strip and the rail
        tiles(dc, cx, d, f, &mut v, &mut focus);
        list_col(dc, cx, d, f, &mut v, &mut focus);
        strip_left = sc(RAIL + LIST_W + PAD);
    } else {
        search_page(dc, cx, d, f, &mut v, &mut focus);
        strip_left = sc(RAIL + PAD);
    }
    strip(dc, cx, f, strip_left);
    let pw = rail(dc, cx, f, &mut v, &mut focus);
    if cx.power {
        v.extend(power_card(dc, cx, f, pw, false));
    }
    if cx.user {
        v.extend(user_card(dc, cx, f, pw, false));
    }
    if group_pick_active() {
        v.extend(group_pick_card(dc, cx, f));
    }
    let cols = if alphabet_open() {
        paint_alphabet(dc, cx, f, rc(sc(RAIL), 0, sc(RAIL + LIST_W).min(cx.w), cx.h),
            d.apps.iter().map(|app| letter_of(&app.0)), &mut v, &mut focus)
    } else { 1 };
    (v, focus, cols)
}

/// Start opened: this model's own state starts fresh.
pub(super) fn begin() {
    OPEN.set(false);
    JUMP.set(None);
    drag_cancel();
    GEO10.set(None);
    LAY10.set(None);
    if let Ok(saved) = std::fs::read_to_string(size_file())
        && let Some((cols, height)) = saved.trim().split_once('x').and_then(|(c, h)| Some((c.parse::<i32>().ok()?, h.parse::<i32>().ok()?)))
    {
        CUSTOM.set((cols.clamp(1, 3), height.clamp(364, 1200)));
    }
}

/// Esc folds the expanded rail after the shared alphabet overlay has closed.
pub(super) fn escape() -> bool {
    if OPEN.get() {
        OPEN.set(false);
        return true;
    }
    false
}

/// This model's own action (Act::Model(n)); true = the panel closes.
pub(super) unsafe fn act(n: u16) -> bool {
    match n {
        A_RAIL | A_RAIL_BG => OPEN.set(!OPEN.get()),
        A_GRID_OFF => { close_alphabet(); }
        n if n >= A_HEAD => {
            open_alphabet();
            OPEN.set(false);
        }
        n if n >= A_LETTER => {
            if let Some(letter) = choose_letter(n) {
                JUMP.set(Some(letter));
            }
        }
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pv(group: usize, tiles: &[(usize, i32, i32, i32, i32)]) -> G10Preview {
        G10Preview {
            group,
            tiles: tiles.iter().map(|&(id, x, y, w, h)| G10PreviewTile { id, path: format!("p{id}"), x, y, w, h }).collect(),
        }
    }

    fn at(gs: &[Group], gi: usize, id: usize) -> (i32, i32) {
        let p = gs[gi].items.iter().find(|p| p.k == id).expect("tile present");
        (p.col, p.row)
    }

    #[test]
    fn win10_saved_cells_win_when_valid_and_ignore_foreign_or_misaligned_entries() {
        let sizes = vec![TileSize::Medium; 3];
        let pin_idx = [0usize, 1, 2];
        let saved = |k: usize| match k {
            0 => Some((0, 0, 4)),
            1 => Some((0, 0, 0)),
            2 => Some((1, 4, 0)), // wrong group ordinal: ignored
            _ => None,
        };
        let gs = compute_layout10(&sizes, &[(0, 3)], &pin_idx, 6, None, &saved);
        assert_eq!(gs.len(), 1);
        assert_eq!(at(&gs, 0, 0), (0, 4));
        assert_eq!(at(&gs, 0, 1), (0, 0));
        assert_eq!(at(&gs, 0, 2), (4, 0), "a foreign saved entry falls back to the base packer slot");
        assert_eq!(gs[0].rows, 6);
        // Small tiles keep any cell; Medium tiles need even coordinates.
        let sizes = vec![TileSize::Small, TileSize::Medium];
        let saved = |k: usize| if k == 0 { Some((0, 1, 1)) } else { Some((0, 1, 1)) };
        let gs = compute_layout10(&sizes, &[(0, 2)], &[7, 8], 6, None, &saved);
        assert_eq!(at(&gs, 0, 7), (1, 1), "Small saved cell accepted");
        assert_eq!(at(&gs, 0, 8), (2, 0), "odd Medium saved cell rejected and the tile re-aligns");
    }

    #[test]
    fn win10_preview_overrides_the_target_group_and_carries_a_cross_group_drag() {
        let sizes = vec![TileSize::Medium; 3];
        let pin_idx = [0usize, 1, 2];
        let saved = |k: usize| match k {
            0 => Some((0, 0, 0)),
            1 => Some((0, 2, 0)),
            2 => Some((1, 0, 0)),
            _ => None,
        };
        // Same-group preview swapping tile 0 and tile 1.
        let swap = pv(0, &[(0, 2, 0, 2, 2), (1, 0, 0, 2, 2)]);
        let gs = compute_layout10(&sizes, &[(0, 2), (2, 3)], &pin_idx, 6, Some(&swap), &saved);
        assert_eq!(at(&gs, 0, 0), (2, 0));
        assert_eq!(at(&gs, 0, 1), (0, 0));
        assert_eq!(at(&gs, 1, 2), (0, 0));
        // Cross-group preview: tile 2 is dropped into group 0 at (0,0), pushing tile 0 to (0,2); group 1 keeps its
        // frozen layout so the source slot stays visible as a placeholder.
        let cross = pv(0, &[(2, 0, 0, 2, 2), (1, 2, 0, 2, 2), (0, 0, 2, 2, 2)]);
        let gs = compute_layout10(&sizes, &[(0, 2), (2, 3)], &pin_idx, 6, Some(&cross), &saved);
        assert_eq!(gs[0].items.len(), 3, "the dropped tile joins the target group's layout");
        assert_eq!(at(&gs, 0, 2), (0, 0));
        assert_eq!(at(&gs, 0, 1), (2, 0));
        assert_eq!(at(&gs, 0, 0), (0, 2));
        assert_eq!(gs[0].rows, 4);
        assert_eq!(at(&gs, 1, 2), (0, 0), "source group keeps the frozen slot");
    }

    #[test]
    fn win10_first_free_fills_even_columns_then_grows_down_and_respects_cols() {
        let mut occ: Vec<[bool; 8]> = Vec::new();
        occ_mark(&mut occ, 0, 0, 2, 2);
        assert_eq!(first_free10(&occ, 6, 2, 2), (2, 0));
        occ_mark(&mut occ, 2, 0, 2, 2);
        occ_mark(&mut occ, 4, 0, 2, 2);
        assert_eq!(first_free10(&occ, 6, 2, 2), (0, 2), "a full row band pushes down");
        assert_eq!(first_free10(&occ, 8, 4, 4), (0, 2), "Large only fits as wide as the columns allow and on even rows");
        let mut occ: Vec<[bool; 8]> = Vec::new();
        occ_mark(&mut occ, 0, 0, 1, 1);
        assert_eq!(first_free10(&occ, 6, 1, 1), (1, 0), "Small tiles may take any single cell");
    }

    #[test]
    fn win10_base_layout_packs_four_medium_per_row_with_more_tiles() {
        let sizes = vec![TileSize::Medium; 5];
        let pin_idx: Vec<usize> = (0..5).collect();
        let none = |_: usize| None;
        let three = compute_layout10(&sizes, &[(0, 5)], &pin_idx, 6, None, &none);
        let four = compute_layout10(&sizes, &[(0, 5)], &pin_idx, 8, None, &none);
        assert_eq!(at(&three, 0, 3), (0, 2), "six columns wrap the fourth Medium to the next band");
        assert_eq!(at(&four, 0, 3), (6, 0), "eight columns fit four Mediums in the first band");
        assert_eq!(at(&four, 0, 4), (0, 2));
    }

    #[test]
    fn alphabet_jump_accounts_for_prefix_and_clamps_at_end() {
        let letters = ['#', 'A', 'A', 'B', 'Z'];
        assert_eq!(jump_position(letters, 'B', 60, 40, 40, 8, 150), Some(260));
        assert_eq!(jump_position(letters, 'Z', 60, 40, 40, 8, 150), Some(278));
        assert_eq!(jump_position(letters, 'C', 60, 40, 40, 8, 150), None);
    }

    #[test]
    fn more_tiles_group_packs_four_medium_per_row_instead_of_three() {
        let sizes = vec![super::TileSize::Medium; 8];
        let pin_idx: Vec<usize> = (0..8).collect();
        let three = super::groups_cols(&sizes, &[(0, 8)], &pin_idx, crate::charms::settings::group_cell_cols(false));
        let four = super::groups_cols(&sizes, &[(0, 8)], &pin_idx, crate::charms::settings::group_cell_cols(true));
        assert_eq!(three[0].items.iter().filter(|p| p.row == 0).count(), 3, "default group row has 3 medium tiles");
        assert_eq!(four[0].items.iter().filter(|p| p.row == 0).count(), 4, "Show more tiles group row has 4 medium tiles");
        assert!(four[0].items.iter().all(|p| p.col >= 0 && p.col + 2 <= 8), "all tiles fit inside 8-cell group width");
    }
}
