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

/// Clips drawing to `area` until the returned region is passed to `unclip`.
unsafe fn clip(dc: HDC, area: RECT) -> HRGN {
    let rg = CreateRectRgn(area.left, area.top, area.right, area.bottom);
    SelectClipRgn(dc, rg);
    rg
}

unsafe fn unclip(dc: HDC, rg: HRGN) {
    SelectClipRgn(dc, null_mut());
    DeleteObject(rg as _);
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

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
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
        // home: Pinned (scrolls inside its three rows) and Recommended
        caption(dc, f, RECT { left: sc(M), top, right: w - sc(M), bottom: top + sc(24) }, t_pinned());
        let aw = chip_w(dc, f, t_all());
        let all = RECT { left: w - sc(M) - aw, top: top - sc(2), right: w - sc(M), bottom: top + sc(26) };
        chip(dc, cx, f, all, Act::AllApps, t_all(), false);
        v.push((all, Act::AllApps));
        let grid = RECT { left: sc(M), top: top + sc(34), right: w - sc(M), bottom: top + sc(34 + CELL_H * GRID_ROWS) };
        cols = COLS;
        let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
        if pin_idx.is_empty() {
            SelectObject(dc, f.txt);
            text(dc, t!("Закрепляйте приложения: правый щелчок по приложению → «Закрепить на начальном экране»", "Pin apps here: right-click an app → Pin to Start", ja: "アプリを右クリック → [スタートにピン留めする] でここに追加", pt: "Fixe apps aqui: clique com o botão direito → Fixar no Iniciar", zh: "右键单击应用 → “固定到‘开始’屏幕”即可添加到这里"), RECT { left: grid.left + sc(8), top: grid.top, right: grid.right, bottom: grid.top + sc(40) }, pal().dim, DT_LEFT);
        }
        let scroll = scroll_area(0, grid, false);
        let rg = clip(dc, grid);
        for (i, &k) in pin_idx.iter().enumerate() {
            let (c, r) = ((i % COLS) as i32, (i / COLS) as i32);
            let x = grid.left + sc(CELL_W) * c;
            let y = grid.top + sc(CELL_H) * r - scroll;
            let rc = RECT { left: x + sc(2), top: y + sc(2), right: x + sc(CELL_W) - sc(2), bottom: y + sc(CELL_H) - sc(2) };
            let a = Act::Item(LIST_PINNED, k);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > grid.top && rc.top < grid.bottom {
                let app = d.item(LIST_PINNED, k).unwrap();
                hover(dc, cx, a, rc, pal().bg, sc(6));
                focus_ring(dc, cx, focus.len(), rc, sc(6));
                let ipx = sc(32);
                icon_at(dc, &app.1, (rc.left + rc.right - ipx) / 2, rc.top + sc(12), ipx);
                SelectObject(dc, f.small);
                text(dc, &app.0, RECT { left: rc.left + sc(4), top: rc.top + sc(50), right: rc.right - sc(4), bottom: rc.bottom - sc(6) }, pal().text, DT_CENTER);
                push_clipped(&mut v, rc, grid, a);
            }
            focus.push(a);
        }
        unclip(dc, rg);
        let rows = pin_idx.len().div_ceil(COLS) as i32;
        scroll_content(0, rows * sc(CELL_H));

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
pub(super) fn begin() {}

/// This model's own action (Act::Model(n)); true = the panel closes.
pub(super) unsafe fn act(_n: u16) -> bool {
    false
}
