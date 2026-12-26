//! topbar: the Start menu model like Windows 7 (start.rs has the shared core). Two columns: on the left an opaque card with
//! the pinned apps, a thin line and the most used apps, "All Programs" and the search field at the bottom; on the right
//! the user's picture frame, the places as plain text rows and the split shut-down button, drawn straight on the panel so
//! the user's glass shows through. "All Programs" turns the left card into the compact A-Z list (scrolls) with "Back" at
//! the bottom; typing turns it into the search results. Layout in logical px (sc()), colours from the theme only.
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;

const W: i32 = 410;
const H: i32 = 540;
const M: i32 = 6; // outer margin
const LEFT_W: i32 = 258; // the left card
const ROW: i32 = 40; // home rows (pinned, most used)
const ROW_ALL: i32 = 36; // all programs rows
const ROW_RES: i32 = 40; // search result rows
const FOOT_ROW: i32 = 40; // "All Programs" / "Back"
const SEARCH_H: i32 = 36; // the search field
const PLACE_H: i32 = 36; // the right column's text rows
const FRAME: i32 = 48; // the user picture frame
const POWER_H: i32 = 36; // shut-down button
const ARROW_W: i32 = 30; // its arrow part

pub(super) fn size() -> (i32, i32) {
    (W, H)
}

fn t_all() -> &'static str {
    t!("Все программы", "All Programs", ja: "すべてのプログラム", pt: "Todos os Programas", zh: "所有程序")
}
fn t_back() -> &'static str {
    t!("Назад", "Back", ja: "戻る", pt: "Voltar", zh: "返回")
}
fn t_search() -> &'static str {
    t!("Поиск программ и файлов", "Search programs and files", ja: "プログラムとファイルの検索", pt: "Pesquisar programas e arquivos", zh: "搜索程序和文件")
}
fn t_programs(n: usize) -> String {
    format!("{} ({n})", t!("Программы", "Programs", ja: "プログラム", pt: "Programas", zh: "程序"))
}
fn t_none() -> &'static str {
    t!("Ничего не найдено", "No items match your search.", ja: "検索条件に一致する項目はありません。", pt: "Nenhum item corresponde à pesquisa.", zh: "没有与搜索条件匹配的项。")
}
fn t_hint() -> &'static str {
    t!("Закрепите приложения: правый щелчок по приложению → «Закрепить на начальном экране»", "Pin apps here: right-click an app, then Pin to Start", ja: "アプリを右クリック → [スタートにピン留めする] でここに追加", pt: "Fixe aplicativos aqui: clique com o botão direito e escolha Fixar no Iniciar", zh: "右键单击应用，然后选择“固定到‘开始’屏幕”")
}
fn t_shut() -> &'static str {
    t!("Завершение работы", "Shut down", ja: "シャットダウン", pt: "Desligar", zh: "关机")
}
fn t_again() -> &'static str {
    t!("Нажмите ещё раз", "Click again", ja: "もう一度クリック", pt: "Clique de novo", zh: "再次单击")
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

/// A one-pixel horizontal line from `x0` to `x1` at `y`.
unsafe fn hline(dc: HDC, x0: i32, x1: i32, y: i32) {
    fill(dc, RECT { left: x0, top: y, right: x1, bottom: y + 1 }, pal().line, 0);
}

/// A row with a label and an arrow glyph ("All Programs >", "< Back"); `back` puts the arrow before the label.
unsafe fn nav_row(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, a: Act, focus: usize, label: &str, back: bool) {
    hover(dc, cx, a, rc, card(), sc(6));
    focus_ring(dc, cx, focus, rc, sc(6));
    let (g, gr, tr) = if back {
        ("\u{E76B}", RECT { left: rc.left + sc(10), right: rc.left + sc(38), ..rc }, RECT { left: rc.left + sc(44), right: rc.right - sc(8), ..rc })
    } else {
        ("\u{E76C}", RECT { left: rc.right - sc(38), right: rc.right - sc(10), ..rc }, RECT { left: rc.left + sc(12), right: rc.right - sc(40), ..rc })
    };
    SelectObject(dc, f.semi);
    text(dc, label, tr, pal().text, DT_LEFT);
    SelectObject(dc, f.glyph);
    text(dc, g, gr, pal().dim, DT_CENTER);
}

/// A thin overlay scrollbar thumb on the right edge of `area` (only when the content is longer than the area).
unsafe fn thumb(dc: HDC, area: RECT, scroll: i32, content: i32) {
    let shown = area.bottom - area.top;
    if content <= shown + 1 {
        return;
    }
    let th = (shown * shown / content).max(sc(24));
    let y = area.top + (shown - th) * scroll.min(content - shown) / (content - shown);
    fill_a(dc, RECT { left: area.right - sc(4), top: y, right: area.right - sc(1), bottom: y + th }, pal().text, 90, sc(3));
}

/// A wrapped dim paragraph (the hints).
unsafe fn para(dc: HDC, f: &Fonts, s: &str, mut rc: RECT) {
    SelectObject(dc, f.small);
    SetTextColor(dc, pal().dim);
    let w = wide(s);
    DrawTextW(dc, w.as_ptr(), -1, &mut rc, DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let (w, h) = (cx.w, cx.h);
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let searching = !d.query.is_empty();
    let all_view = !searching && cx.view == View::AllApps;

    // ---- the left card
    let left = RECT { left: sc(M), top: sc(M), right: sc(M + LEFT_W).min(w - sc(M + 100)), bottom: h - sc(M) };
    surface(dc, left, card(), sc(8));
    let note_h = if cx.note.is_empty() { 0 } else { sc(20) };
    let strip_top = left.bottom - sc(SEARCH_H + 16) - note_h;
    // the search strip: a slightly different tone, the field on it
    fill(dc, RECT { left: left.left + 1, top: strip_top, right: left.right - 1, bottom: left.bottom - 1 }, mix(card(), pal().text, 0.04), 0);
    hline(dc, left.left + 1, left.right - 1, strip_top);
    if note_h > 0 {
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: left.left + sc(10), top: strip_top + sc(2), right: left.right - sc(8), bottom: strip_top + note_h }, pal().dim, DT_LEFT);
    }
    let sb = RECT { left: left.left + sc(8), top: left.bottom - sc(8 + SEARCH_H), right: left.right - sc(8), bottom: left.bottom - sc(8) };
    let kb = search_box(dc, cx, f, sb, d, t_search(), sc(6));
    v.push((sb, Act::SearchField));
    v.push((kb, Act::Keyboard));

    let foot = RECT { left: left.left + sc(4), top: strip_top - sc(FOOT_ROW), right: left.right - sc(4), bottom: strip_top };
    let list_bottom = if searching { strip_top } else { foot.top };
    let list = RECT { left: left.left + sc(4), top: left.top + sc(4), right: left.right - sc(4), bottom: list_bottom - sc(2) };

    if searching {
        // "Programs (N)" and the results; the first is focused
        SelectObject(dc, f.semi);
        let head = RECT { left: list.left + sc(10), top: list.top, right: list.right, bottom: list.top + sc(28) };
        if !d.results.is_empty() {
            text(dc, &t_programs(d.results.len()), head, pal().accent, DT_LEFT);
            hline(dc, list.left + sc(10), list.right - sc(10), head.bottom);
        }
        let area = RECT { top: head.bottom + sc(4), ..list };
        let scroll = scroll_area(0, area, false);
        if d.results.is_empty() {
            para(dc, f, t_none(), RECT { left: area.left + sc(12), top: area.top + sc(8), right: area.right - sc(12), bottom: area.top + sc(60) });
        }
        let rg = clip(dc, area);
        for i in 0..d.results.len() {
            let y = area.top + sc(ROW_RES) * i as i32 - scroll;
            let rc = RECT { left: area.left, top: y, right: area.right, bottom: y + sc(ROW_RES) };
            let a = Act::Item(LIST_RESULTS, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if let Some(app) = d.item(LIST_RESULTS, i).filter(|_| rc.bottom > area.top && rc.top < area.bottom) {
                item_row(dc, cx, f, a, Some(focus.len()), rc, app, "", sc(24));
                push_clipped(&mut v, rc, area, a);
            }
            focus.push(a);
        }
        unclip(dc, rg);
        thumb(dc, area, scroll, d.results.len() as i32 * sc(ROW_RES));
        scroll_content(0, d.results.len() as i32 * sc(ROW_RES));
    } else if all_view {
        // every app, A to Z, compact
        let scroll = scroll_area(0, list, false);
        let rg = clip(dc, list);
        for i in 0..d.apps.len() {
            let y = list.top + sc(ROW_ALL) * i as i32 - scroll;
            let rc = RECT { left: list.left, top: y, right: list.right, bottom: y + sc(ROW_ALL) };
            let a = Act::Item(LIST_ALL, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > list.top && rc.top < list.bottom {
                item_row(dc, cx, f, a, Some(focus.len()), rc, &d.apps[i], "", sc(20));
                push_clipped(&mut v, rc, list, a);
            }
            focus.push(a);
        }
        unclip(dc, rg);
        thumb(dc, list, scroll, d.apps.len() as i32 * sc(ROW_ALL));
        scroll_content(0, d.apps.len() as i32 * sc(ROW_ALL));
    } else {
        // home: pinned, a thin line, most used (not pinned); one scrolling list
        let scroll = scroll_area(0, list, false);
        let rg = clip(dc, list);
        let mut y = list.top - scroll;
        let rh = sc(ROW);
        let pin_idx: Vec<usize> = (0..d.pinned.len()).filter(|&k| d.pinned[k] != DESKTOP_PIN_IDX).collect();
        for &i in &pin_idx {
            let rc = RECT { left: list.left, top: y, right: list.right, bottom: y + rh };
            let a = Act::Item(LIST_PINNED, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > list.top && rc.top < list.bottom {
                item_row(dc, cx, f, a, Some(focus.len()), rc, d.item(LIST_PINNED, i).unwrap(), "", sc(32));
                push_clipped(&mut v, rc, list, a);
            }
            focus.push(a);
            y += rh;
        }
        let mut sep = !pin_idx.is_empty();
        for i in 0..d.used.len() {
            if d.pinned.contains(&d.used[i]) {
                continue;
            }
            if sep {
                sep = false;
                if y + sc(9) > list.top && y < list.bottom {
                    hline(dc, list.left + sc(10), list.right - sc(10), y + sc(4));
                }
                y += sc(9);
            }
            let rc = RECT { left: list.left, top: y, right: list.right, bottom: y + rh };
            let a = Act::Item(LIST_USED, i);
            keep_in_view(cx, focus.len(), rc, 0);
            if rc.bottom > list.top && rc.top < list.bottom {
                item_row(dc, cx, f, a, Some(focus.len()), rc, d.item(LIST_USED, i).unwrap(), "", sc(32));
                push_clipped(&mut v, rc, list, a);
            }
            focus.push(a);
            y += rh;
        }
        if focus.is_empty() {
            para(dc, f, t_hint(), RECT { left: list.left + sc(12), top: list.top + sc(8), right: list.right - sc(12), bottom: list.top + sc(80) });
        }
        unclip(dc, rg);
        thumb(dc, list, scroll, y + scroll - list.top);
        scroll_content(0, y + scroll - list.top);
    }

    // "All Programs" / "Back" under the list (not while searching)
    if !searching {
        hline(dc, left.left + sc(10), left.right - sc(10), foot.top - 1);
        let a = if all_view { Act::Back } else { Act::AllApps };
        nav_row(dc, cx, f, foot, a, focus.len(), if all_view { t_back() } else { t_all() }, all_view);
        v.push((foot, a));
        focus.push(a);
    }

    // ---- the right column, on the panel itself (glass shows through)
    let rx0 = left.right + sc(6);
    let rx1 = w - sc(M + 2);
    // while searching without results Enter must not open a place: the places stay out of the key list
    let keys_right = !searching || !d.results.is_empty();

    // a faint scrim under the column keeps the text readable on any glass or wallpaper
    fill_a(dc, RECT { left: rx0, top: sc(M), right: w - sc(M), bottom: h - sc(M) }, pal().bg, 60, sc(8));

    // the picture frame: the user's picture, or the glyph of the place under the pointer
    let fr = RECT { left: rx0 + sc(10), top: sc(12), right: rx0 + sc(10 + FRAME), bottom: sc(12 + FRAME) };
    let shown_place = match cx.over {
        Some(Act::Place(p)) => Some(p),
        Some(_) => None,
        None if focus_shown() => match focused() {
            Some(Act::Place(p)) => Some(p),
            _ => None,
        },
        None => None,
    };
    surface(dc, fr, card(), sc(8));
    hover(dc, cx, Act::User, RECT { left: fr.left + 1, top: fr.top + 1, right: fr.right - 1, bottom: fr.bottom - 1 }, card(), sc(8));
    match shown_place {
        Some(p) => {
            SelectObject(dc, f.get(26, 400, true));
            text(dc, place_glyph(p), fr, pal().accent, DT_CENTER);
        }
        None => avatar(dc, f, RECT { left: fr.left + sc(5), top: fr.top + sc(5), right: fr.right - sc(5), bottom: fr.bottom - sc(5) }),
    }
    v.push((fr, Act::User));

    // text rows (255 = a separator)
    let mut y = fr.bottom + sc(12);
    // on a short panel the rows shrink (down to 26 px) so they never run into the shut-down button
    let ph = ((h - sc(M + 6 + POWER_H + 8) - y - sc(9)) / 8).clamp(sc(26), sc(PLACE_H));
    let places = [PLACE_USER, PLACE_DOCS, PLACE_PICS, PLACE_MUSIC, PLACE_DOWNLOADS, 255, PLACE_PC, PLACE_CONTROL, PLACE_SETTINGS];
    for &p in &places {
        if p == 255 {
            hline(dc, rx0 + sc(10), rx1 - sc(10), y + sc(4));
            y += sc(9);
            continue;
        }
        let rc = RECT { left: rx0 + sc(4), top: y, right: rx1 - sc(4), bottom: y + ph };
        let a = Act::Place(p);
        hover(dc, cx, a, rc, pal().bg, sc(6));
        if keys_right {
            focus_ring(dc, cx, focus.len(), rc, sc(6));
        }
        SelectObject(dc, if p == PLACE_USER { f.semi } else { f.txt });
        text(dc, &place_label(p), RECT { left: rc.left + sc(10), right: rc.right - sc(6), ..rc }, pal().text, DT_LEFT);
        v.push((rc, a));
        if keys_right {
            focus.push(a);
        }
        y += ph;
    }

    // the split shut-down button at the bottom
    let pb = RECT { left: rx0 + sc(8), top: h - sc(M + 6 + POWER_H), right: rx1 - sc(4), bottom: h - sc(M + 6) };
    let arrow = RECT { left: pb.right - sc(ARROW_W), ..pb };
    let main = RECT { right: arrow.left, ..pb };
    let armed = cx.confirm == 3;
    surface(dc, pb, card(), sc(8));
    let inner = RECT { left: main.left + 1, top: main.top + 1, right: main.right, bottom: main.bottom - 1 };
    if armed {
        fill(dc, inner, BAD, sc(6));
    } else {
        hover(dc, cx, Act::Power(3), inner, card(), sc(6));
    }
    hover(dc, cx, Act::PowerMenu, RECT { left: arrow.left, top: arrow.top + 1, right: arrow.right - 1, bottom: arrow.bottom - 1 }, card(), sc(6));
    fill(dc, RECT { left: arrow.left, top: pb.top + sc(7), right: arrow.left + 1, bottom: pb.bottom - sc(7) }, pal().line, 0);
    if keys_right {
        focus_ring(dc, cx, focus.len(), main, sc(6));
    }
    SelectObject(dc, f.small);
    text(dc, if armed { t_again() } else { t_shut() }, RECT { left: main.left + sc(6), right: main.right - sc(2), ..main }, if armed { ink_on(BAD) } else { pal().text }, DT_CENTER);
    SelectObject(dc, f.glyph);
    text(dc, "\u{E76C}", arrow, pal().dim, DT_CENTER);
    v.push((main, Act::Power(3)));
    v.push((arrow, Act::PowerMenu));
    if keys_right {
        focus.push(Act::Power(3));
    }

    if cx.power {
        v.extend(power_card(dc, cx, f, arrow, false));
    }
    if cx.user {
        v.extend(user_card(dc, cx, f, fr, false));
    }
    (v, focus, 1)
}

/// Start opened: this model's own state starts fresh (none).
pub(super) fn begin() {}

/// This model's own action (Act::Model(n)); true = the panel closes.
pub(super) unsafe fn act(_n: u16) -> bool {
    false
}
