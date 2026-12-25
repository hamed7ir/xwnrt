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

unsafe fn clip(dc: HDC, area: RECT) -> HRGN {
    let rg = CreateRectRgn(area.left, area.top, area.right, area.bottom);
    SelectClipRgn(dc, rg);
    rg
}

unsafe fn unclip(dc: HDC, rg: HRGN) {
    SelectClipRgn(dc, null_mut());
    DeleteObject(rg as _);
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

/// Packs each group's tiles into the first free spot of the group grid (6 columns normally, 8 with more_tiles).
fn groups(sizes: &[TileSize], ranges: &[(usize, usize)], pin_idx: &[usize], more: bool) -> Vec<Group> {
    groups_cols(sizes, ranges, pin_idx, crate::charms::settings::group_cell_cols(more))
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
        let sizes: Vec<TileSize> = pin_idx.iter().map(|&k| d.item(LIST_PINNED, k).map_or(TileSize::Medium, |a| tile_size(&Data::path_of(a)))).collect();
        let mut auto = vec![0];
        let mut cells = 0;
        for (k, size) in sizes.iter().enumerate() {
            if cells >= group_cell_cap(more_tiles) {
                auto.push(k);
                cells = 0;
            }
            let (w, h) = size.cells();
            cells += w * h;
        }
        let meta = tile_groups(d, &auto, &pin_idx);
        let ranges: Vec<(usize, usize)> = meta.iter().map(|g| (g.0, g.1)).collect();
        let gs = groups(&sizes, &ranges, &pin_idx, more_tiles);
        let mut colh = [0i32; 3]; // logical px
        for (gi, g) in gs.iter().enumerate() {
            let c = (0..ncols as usize).min_by_key(|&c| colh[c]).unwrap_or(0);
            let gx = x0 + sc(c as i32 * (gw + GROUP_GAP));
            let gy = top + sc(colh[c]);
            let gh = GROUP_CAP + g.rows * (CELL + GAP) - GAP;
            colh[c] += gh + GROUP_SKIP;
            let cap = rc(gx, gy, gx + sc(gw), gy + sc(GROUP_CAP));
            if visible(cap, area) {
                group_caption(dc, cx, f.small, cap, gi, &meta[gi].2, &group_title(gi, gs.len()), pal().text);
                push_clipped(v, cap, area, Act::Model(M_GROUP + gi as u16));
            }
            for p in &g.items {
                let (tw, th) = p.size.cells();
                let (px, py) = (gx + sc(p.col * (CELL + GAP)), gy + sc(GROUP_CAP + p.row * (CELL + GAP)));
                let r = rc(px, py, px + sc(tw * (CELL + GAP) - GAP), py + sc(th * (CELL + GAP) - GAP));
                let a = Act::Item(LIST_PINNED, p.k);
                keep_in_view(cx, base + p.k, r, 1);
                if visible(r, area) {
                    if lifted() == Some(p.k) {
                        lift_slot(dc, r);
                    } else if let Some(app) = d.item(LIST_PINNED, p.k) {
                        tile(dc, cx, f, a, Some(base + p.k), r, app, p.size);
                    }
                    push_clipped(v, r, area, a);
                }
            }
        }
        len += sc(colh.iter().copied().max().unwrap_or(0));
        if lifted().is_some() {
            let c = (0..ncols as usize).min_by_key(|&c| colh[c]).unwrap_or(0);
            let zone = rc(x0 + sc(c as i32 * (gw + GROUP_GAP)), top + sc(colh[c]), x0 + sc(c as i32 * (gw + GROUP_GAP) + gw), top + sc(colh[c] + 104));
            new_group_zone(dc, cx, f, zone, pal().text);
            push_clipped(v, zone, area, Act::Model(M_NEW_GROUP));
            len = len.max(sc(colh[c] + 112));
        }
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

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let _profile = start_profile::span(start_profile::Phase::Win10);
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
    use super::jump_position;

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
