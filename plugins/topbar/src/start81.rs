//! topbar: the Start menu model like Windows 8.1 (full screen) (start.rs has the shared core). The Start screen covers the
//! whole monitor, the bar included: the blurred wallpaper (glass tiles) or a solid dark theme colour behind, "Start" in
//! light type at the top left, the user, power and search at the top right. The pinned apps are tiles on a 70 px grid
//! with 10 px between cells (small 70, medium 150, wide 310 x 150, large 310 x 310), packed column by column in groups
//! that flow from left to right; the area scrolls sideways. A round arrow at the bottom left opens the Apps view (every
//! app in columns under letter headings, sorted by name or by most used); typing shows the search results in the same
//! columns. Layout in logical px (sc()), drawn from the theme's colours over a dark background (white text).
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;
use std::ffi::c_void;

const LM: i32 = 120; // left margin (8.1 has about this much)
const CELL: i32 = 70;
const GAP: i32 = 10;
const STEP: i32 = CELL + GAP;
const GROUP_GAP: i32 = 50; // between two tile groups
const HEAD: i32 = 104; // where the header ends (the area below scrolls)
const FOOT: i32 = 76; // the bottom bar (round arrow, status line)
const CAP: i32 = 30; // group caption height
const COL_W: i32 = 260; // a column of the Apps view
const ROW_H: i32 = 46; // an app row
const BTN: i32 = 44; // round header buttons
const LIST_TOP: i32 = 164; // the Apps view's first row (under the sort buttons)
const WHITE: u32 = 0x00FF_FFFF;

/// Act::Model(n): the sort choice of the Apps view.
const M_NAME: u16 = 1;
const M_USED: u16 = 2;

/// Hover animation keys: at or above 1_000_000, the range fly clears each time a panel opens (no stale glow).
const HK: i32 = 1_500_000_000;

thread_local! {
    static BG: Cell<(i32, i32, u32, u64, isize)> = const { Cell::new((0, 0, 0, 0, 0)) }; // w, h, colour, wallpaper / glass key, bitmap (0 none yet, -1 no wallpaper)
    static SORT: Cell<u8> = const { Cell::new(0) }; // Apps view: 0 by name, 1 by most used
    static JUMP: Cell<Option<char>> = const { Cell::new(None) };
    static LAY: RefCell<AppsLay> = RefCell::new(AppsLay::default()); // the Apps view / results layout
    static HOME: RefCell<HomeLay> = RefCell::new(HomeLay::default()); // the tile layout
    static CHECK: Cell<Option<std::time::Instant>> = const { Cell::new(None) }; // when the tile sizes were last compared
    static APPS_MODE: Cell<bool> = const { Cell::new(false) }; // the last paint showed the Apps view or results (key())
    static SWITCH: Cell<Option<std::time::Instant>> = const { Cell::new(None) }; // the Apps view's short slide-in
    static DESKTOP_BG: Cell<isize> = const { Cell::new(0) }; // the desktop's thumbnail when Start opened
    static DESKTOP_MIGRATED: Cell<bool> = const { Cell::new(false) }; // old file-based hide flag migrated to the pin list
    static SEE_THROUGH: Cell<Option<bool>> = const { Cell::new(None) }; // cached see-through setting
    static SEE_BMP: Cell<(i32, i32, isize, i32, i32)> = const { Cell::new((0, 0, 0, 0, 0)) }; // screen_w, screen_h, bitmap, cap_w, cap_h
    static BG_RETRY: Cell<u64> = const { Cell::new(0) };
    static BG_KEY: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    static SEE_COMPOSED: Cell<(i32, i32, u32, isize)> = const { Cell::new((0, 0, 0, 0)) };
    static SEE_RETRY: Cell<u64> = const { Cell::new(0) };
}

#[allow(dead_code)]
pub(super) fn size() -> (i32, i32) {
    (1280, 720) // not used: the 8.1 screen takes the monitor (start::size)
}

fn t_start() -> &'static str {
    t!("Начальный экран", "Start", ja: "スタート", pt: "Início", zh: "开始")
}
fn t_apps() -> &'static str {
    t!("Приложения", "Apps", ja: "アプリ", pt: "Aplicativos", zh: "应用")
}
fn t_search() -> &'static str {
    t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索")
}
fn t_pinned() -> &'static str {
    t!("Закреплённые", "Pinned", ja: "ピン留め済み", pt: "Fixado", zh: "已固定")
}
fn t_most_used() -> &'static str {
    t!("Часто используемые", "Most used", ja: "よく使うアプリ", pt: "Mais usados", zh: "最常用")
}
fn t_by_name() -> &'static str {
    t!("по имени", "by name", ja: "名前順", pt: "por nome", zh: "按名称")
}
fn t_by_used() -> &'static str {
    t!("по частоте использования", "by most used", ja: "使用頻度順", pt: "por mais usados", zh: "按最常用")
}
fn t_none() -> &'static str {
    t!("Ничего не найдено", "No results", ja: "結果はありません", pt: "Nenhum resultado", zh: "没有结果")
}

fn desktop_hidden() -> bool {
    if !DESKTOP_MIGRATED.get() {
        DESKTOP_MIGRATED.set(true);
        let old = appdata_file("topbar-start81-desktop-hidden");
        if old.exists() {
            let was_hidden = std::fs::read_to_string(&old).ok().is_some_and(|s| s.trim() == "1");
            let _ = std::fs::remove_file(&old);
            if was_hidden {
                super::start_toggle(super::start::DESKTOP_PIN_PATH);
            } else {
                super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
            }
        }
    }
    !super::start_pinned(super::start::DESKTOP_PIN_PATH)
}

fn desktop_hide(hidden: bool) {
    let currently = !desktop_hidden();
    if hidden == currently {
        return;
    }
    if hidden {
        super::start_toggle(super::start::DESKTOP_PIN_PATH); // remove if present
    } else {
        super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
    }
}

/// True when the 8.1 Start background should show the actual desktop (with open apps) instead of only the wallpaper.
fn see_through() -> bool {
    SEE_THROUGH.get().unwrap_or_else(|| {
        let on = winrust_common::style::start81_see_through();
        SEE_THROUGH.set(Some(on));
        on
    })
}

/// Activating Desktop always puts its home tile back, then Start closes to reveal the previous desktop.
pub(super) fn desktop_open() {
    if !super::start_pinned(super::start::DESKTOP_PIN_PATH) {
        super::start_pin_at(super::start::DESKTOP_PIN_PATH, 0);
    }
}

/// Resize or unpin the desktop tile. Apps keeps a permanent entry, so unpin is recoverable.
pub(super) unsafe fn desktop_menu(hw: HWND, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, popup, At, Pick};
    clear_press();
    clear_lift();
    let mut m = Menu::new();
    let mut sub = Menu::new();
    let now = tile_size("desktop");
    for (k, s) in TILE_SIZES.iter().enumerate() {
        sub.item(10 + k as u32, "", s.label()).radio(*s == now);
    }
    m.submenu("", t!("Изменить размер", "Resize", ja: "サイズ変更", pt: "Redimensionar", zh: "调整大小"), sub);
    m.item(4, "", t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar do Iniciar", zh: "从“开始”屏幕取消固定"));
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, 16, None);
    match picked {
        Pick::Item(4) => desktop_hide(true),
        Pick::Item(id) if (10..=13).contains(&id) => set_tile_size("desktop", TILE_SIZES[(id - 10) as usize]),
        _ => {}
    }
    false
}

unsafe fn capture_desktop() -> isize {
    if PREVIEW_SCREEN.load(Relaxed) != 0 {
        return 0; // server renders must never capture the live desktop
    }
    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    if w <= 0 || h <= 0 {
        return 0;
    }
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let bmp = CreateCompatibleBitmap(scr, 480, 270);
    let old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, HALFTONE);
    SetBrushOrgEx(mem, 0, 0, null_mut());
    let ok = StretchBlt(mem, 0, 0, 480, 270, scr, 0, 0, w, h, SRCCOPY | 0x4000_0000);
    SelectObject(mem, old);
    DeleteDC(mem);
    ReleaseDC(null_mut(), scr);
    if ok != 0 { bmp as isize } else { DeleteObject(bmp as _); 0 }
}

/// Captures the whole desktop to a 32-bpp DIB at quarter size, blurs it, and returns the bitmap handle.
/// `hash` is a cheap fingerprint used to cache the result while Start stays open.
unsafe fn capture_see_through(w: i32, h: i32) -> Option<(isize, i32, i32, u64)> {
    if PREVIEW_SCREEN.load(Relaxed) != 0 {
        return None; // server renders must never capture the live desktop
    }
    if w <= 0 || h <= 0 {
        return None;
    }
    let (sw, sh) = ((w / 4).max(1), (h / 4).max(1));
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = sw;
    bmi.bmiHeader.biHeight = -sh; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits: *mut u8 = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits as *mut _ as *mut *mut c_void, null_mut(), 0);
    if bmp.is_null() {
        return None;
    }
    let scr = GetDC(null_mut());
    let mem = CreateCompatibleDC(scr);
    let old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, HALFTONE);
    SetBrushOrgEx(mem, 0, 0, null_mut());
    let ok = StretchBlt(mem, 0, 0, sw, sh, scr, 0, 0, w, h, SRCCOPY | CAPTUREBLT);
    SelectObject(mem, old);
    DeleteDC(mem);
    ReleaseDC(null_mut(), scr);
    if ok == 0 {
        DeleteObject(bmp as _);
        return None;
    }
    // blur the quarter image
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (sw * sh) as usize);
    winrust_common::glass::box_blur(px, sw as usize, sh as usize, 6);
    winrust_common::glass::box_blur(px, sw as usize, sh as usize, 6);
    // cheap hash
    let hash = px.iter().step_by(7).fold(0xcbf2_9ce4_8422_2325u64, |a, &p| (a ^ (p & 0x00F0_F0F0) as u64).wrapping_mul(0x0100_0000_01b3));
    Some((bmp as isize, sw, sh, hash))
}

unsafe fn desktop_tile_body(dc: HDC, f: &Fonts, rc: RECT) {
    fill_a(dc, rc, pal().accent, 220, tile_rad());
    let bmp = DESKTOP_BG.get();
    if bmp != 0 {
        let src = CreateCompatibleDC(dc);
        let old = SelectObject(src, bmp as _);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        StretchBlt(dc, rc.left + 1, rc.top + 1, rc.right - rc.left - 2, rc.bottom - rc.top - 2, src, 0, 0, 480, 270, SRCCOPY);
        SelectObject(src, old);
        DeleteDC(src);
    } else {
        SelectObject(dc, f.glyph);
        text(dc, "\u{E7F4}", rc, WHITE, DT_CENTER);
    }
    SelectObject(dc, f.small);
    let label = RECT { left: rc.left + sc(8), top: rc.bottom - sc(26), right: rc.right - sc(6), bottom: rc.bottom - sc(4) };
    text(dc, t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面"), label, WHITE, DT_LEFT);
}

unsafe fn desktop_tile(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT) {
    desktop_tile_body(dc, f, rc);
    if cx.over == Some(Act::Desktop) {
        stroke_a(dc, rc, WHITE, 220, tile_rad(), sc(2) as f32);
    }
}

/// The lifted Desktop tile (drawn by start::lift_draw).
pub(super) unsafe fn desktop_tile_lift(dc: HDC, f: &Fonts, rc: RECT) {
    desktop_tile_body(dc, f, rc);
}

/// The solid background: a dark mix of the theme background and the accent (also the veil over the wallpaper).
fn bg_color() -> u32 {
    let k = mix(pal().bg, pal().accent, 0.40);
    mix(k, 0, if style().light() { 0.62 } else { 0.30 })
}

/// Pushes `a` at `rc` where it shows on screen (a tile scrolled half out is clickable in its visible half).
fn push_clipped(v: &mut Vec<(RECT, Act)>, rc: RECT, area: RECT, a: Act) {
    let c = RECT { left: rc.left.max(area.left), top: rc.top.max(area.top), right: rc.right.min(area.right), bottom: rc.bottom.min(area.bottom) };
    if c.right > c.left && c.bottom > c.top {
        v.push((c, a));
    }
}

fn background_key() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", winrust_common::wallpaper::stamp()).hash(&mut h);
    (i18n::glass::strength(), i18n::glass::effective() as u8).hash(&mut h);
    h.finish()
}

fn drop_see_composed() {
    let (_, _, _, bitmap) = SEE_COMPOSED.replace((0, 0, 0, 0));
    if bitmap != 0 { unsafe { DeleteObject(bitmap as _) }; }
}

/// The background, drawn once into a cached screen-sized bitmap (the blurred wallpaper or the see-through desktop capture
/// under a veil) and copied each paint; a solid fill when the tiles are not glass or there is no picture wallpaper.
unsafe fn background(dc: HDC, cx: &Ctx, bgc: u32) {
    let _profile = start_profile::span(start_profile::Phase::Background81);
    if tile_glass() {
        // see-through: capture the actual desktop (with any open apps) and blur it
        if see_through() {
            let mut see = SEE_BMP.get();
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let retry = see.2 < 0 && now_ms().saturating_sub(SEE_RETRY.get()) >= 2000;
            if see.2 == 0 || retry || see.0 != sw || see.1 != sh {
                drop_see_composed();
                let _profile = start_profile::span(start_profile::Phase::Rebuild81);
                SEE_RETRY.set(now_ms());
                if see.2 > 0 {
                    DeleteObject(see.2 as _);
                }
                if let Some((bmp, cw, ch, _hash)) = capture_see_through(sw, sh) {
                    see = (sw, sh, bmp, cw, ch);
                } else {
                    see = (sw, sh, -1, 0, 0);
                }
                SEE_BMP.set(see);
            }
            if see.2 > 0 {
                let src = CreateCompatibleDC(dc);
                let mut composed = SEE_COMPOSED.get();
                if (composed.0, composed.1, composed.2) != (cx.w, cx.h, bgc) {
                    drop_see_composed();
                    let temp = CreateCompatibleDC(dc);
                    let bitmap = CreateCompatibleBitmap(dc, cx.w, cx.h);
                    if !temp.is_null() && !bitmap.is_null() && !src.is_null() {
                        let old = SelectObject(src, see.2 as _);
                        let previous = SelectObject(temp, bitmap);
                        SetStretchBltMode(temp, HALFTONE);
                        SetBrushOrgEx(temp, 0, 0, null_mut());
                        StretchBlt(temp, 0, 0, cx.w, cx.h, src, 0, 0, see.3, see.4, SRCCOPY);
                        i18n::glass::veil(temp, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 190);
                        SelectObject(temp, previous);
                        SelectObject(src, old);
                        composed = (cx.w, cx.h, bgc, bitmap as isize);
                        SEE_COMPOSED.set(composed);
                    } else {
                        if !bitmap.is_null() { DeleteObject(bitmap); }
                        composed = (0, 0, 0, 0);
                    }
                    if !temp.is_null() { DeleteDC(temp); }
                }
                if composed.3 == 0 || src.is_null() {
                    if !src.is_null() { DeleteDC(src); }
                } else {
                let old = SelectObject(src, composed.3 as _);
                BitBlt(dc, 0, 0, cx.w, cx.h, src, 0, 0, SRCCOPY);
                SelectObject(src, old);
                DeleteDC(src);
                return;
                }
            }
        }
        let mut e = BG.get();
        let now = now_ms();
        let key = match BG_KEY.get() {
            Some((at, key)) if now.saturating_sub(at) < 1000 => key,
            _ => { let key = background_key(); BG_KEY.set(Some((now, key))); key }
        };
        let retry = e.4 < 0 && now_ms().saturating_sub(BG_RETRY.get()) >= 2000;
        if e.4 == 0 || retry || (e.0, e.1, e.2, e.3) != (cx.w, cx.h, bgc, key) {
            let _profile = start_profile::span(start_profile::Phase::Rebuild81);
            BG_RETRY.set(now_ms());
            if e.4 > 0 {
                DeleteObject(e.4 as _);
            }
            let mdc = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, cx.w, cx.h);
            let old = SelectObject(mdc, bmp);
            fill(mdc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 0); // what the picture does not cover stays the solid colour
            let s = screen();
            let ok = i18n::glass::paint_wallpaper(mdc, RECT { left: s.left, top: s.top, right: s.left + cx.w, bottom: s.top + cx.h }, bgc, 190);
            SelectObject(mdc, old);
            DeleteDC(mdc);
            let h = if ok {
                bmp as isize
            } else {
                DeleteObject(bmp as _);
                -1
            };
            e = (cx.w, cx.h, bgc, key, h);
            BG.set(e);
        }
        if e.4 > 0 {
            let src = CreateCompatibleDC(dc);
            let old = SelectObject(src, e.4 as _);
            BitBlt(dc, 0, 0, cx.w, cx.h, src, 0, 0, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
            return;
        }
    }
    fill(dc, RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, bgc, 0);
}

/// A white highlight that fades in over `rc` while `a` is hovered (the animation key is stable while the area scrolls).
unsafe fn lit(dc: HDC, cx: &Ctx, a: Act, key: i32, rc: RECT, rad: i32) {
    let t = hv(key, cx.over == Some(a));
    if t > 0.01 {
        fill_a(dc, rc, WHITE, (t * 46.0) as u8, rad);
    }
}

/// Anti-aliased circle outlines inside each of `rcs`, `wpx` px thick (one Graphics and one Pen for all).
unsafe fn rings_draw(dc: HDC, rcs: &[RECT], col: u32, wpx: f32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut p: *mut GpPen = null_mut();
    GdipCreatePen1(0xFF00_0000 | (col & 255) << 16 | (col & 0xFF00) | (col >> 16 & 255), wpx, UnitPixel, &mut p);
    if !p.is_null() {
        let hw = wpx / 2.0;
        for rc in rcs {
            GdipDrawArc(g, p, rc.left as f32 + hw, rc.top as f32 + hw, (rc.right - rc.left) as f32 - wpx, (rc.bottom - rc.top) as f32 - wpx, 0.0, 360.0);
        }
        GdipDeletePen(p);
    }
    GdipDeleteGraphics(g);
}

/// A round button's hover glow and glyph (8.1's power, search and arrow buttons; the outline comes from `rings_draw`).
unsafe fn round_btn(dc: HDC, cx: &Ctx, f: &Fonts, a: Act, key: i32, rc: RECT, glyph: &str) {
    lit(dc, cx, a, key, rc, rc.right - rc.left);
    SelectObject(dc, f.get(18, 400, true));
    text(dc, glyph, rc, WHITE, DT_CENTER);
}

/// A text button (the sort choices): the chosen one in the accent colour, the other see-through white.
unsafe fn pill(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, a: Act, key: i32, label: &str, chosen: bool) {
    let rad = if tile_rad() > 0 { rc.bottom - rc.top } else { 0 };
    if chosen {
        fill(dc, rc, pal().accent, rad);
    } else {
        fill_a(dc, rc, WHITE, 30, rad);
        lit(dc, cx, a, key, rc, rad);
    }
    SelectObject(dc, f.txt);
    text(dc, label, rc, if chosen { ink_on(pal().accent) } else { WHITE }, DT_CENTER);
}

/// Are the cells (c, r) .. (c + w, r + h) free? Columns past the end of `occ` are empty.
fn free(occ: &[u32], c: i32, r: i32, w: i32, h: i32) -> bool {
    let m = ((1u32 << h) - 1) << r;
    (c..c + w).all(|x| occ.get(x as usize).map_or(true, |o| o & m == 0))
}

/// Packs tiles of `sizes` into a grid of `rows` cell rows (even), as many columns as it takes: every tile in the first
/// free place going column by column (medium, wide and large on even rows, small tiles in 2 x 2 blocks filled row by
/// row, like 8.1). Returns each tile's (column, row) in cells and the column count.
fn pack(sizes: &[TileSize], rows: i32) -> (Vec<(i32, i32)>, i32) {
    let mut occ: Vec<u32> = Vec::new();
    let mut out = Vec::with_capacity(sizes.len());
    for &s in sizes {
        let (cw, ch) = s.cells();
        let mut pos = None;
        let mut c = 0;
        while pos.is_none() {
            if s == TileSize::Small {
                let bc = c * 2; // block column c: two cell columns
                'blocks: for br in (0..rows).step_by(2) {
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        if br + dy < rows && free(&occ, bc + dx, br + dy, 1, 1) {
                            pos = Some((bc + dx, br + dy));
                            break 'blocks;
                        }
                    }
                }
            } else {
                for r in (0..=(rows - ch)).step_by(2) {
                    if free(&occ, c, r, cw, ch) {
                        pos = Some((c, r));
                        break;
                    }
                }
            }
            c += 1;
        }
        let (pc, pr) = pos.unwrap();
        while occ.len() < (pc + cw) as usize {
            occ.push(0);
        }
        for x in pc..pc + cw {
            occ[x as usize] |= ((1u32 << ch) - 1) << pr;
        }
        out.push((pc, pr));
    }
    (out, occ.len() as i32)
}

/// One placed tile (x, y in content px, before scrolling).
struct Placed {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    a: Act,
    list: u8,
    i: usize,
    size: TileSize,
}

/// The home layout, kept between paints: rebuilt only when its inputs change (see `paint`).
#[derive(Default)]
struct HomeLay {
    key: (i32, i32, i32, i32, u64),
    items: Vec<(u8, usize, TileSize)>, // the tiles in group order, with the sizes they were laid out with
    placed: Vec<Placed>,               // sorted column by column: the order of the focus list
    caps: Vec<(i32, i32, u8)>,         // group captions: x, width, 0 pinned / 1 most used
    end: i32,
    focus: Vec<Act>,
}

/// The Apps view / results layout, kept between paints.
#[derive(Default)]
struct AppsLay {
    key: (u8, usize, i32, u64),
    ents: Vec<(i32, i32, u8, usize)>, // column, row, list, index (in column order)
    heads: Vec<(i32, i32, char)>,     // letter headings: column, row, letter
    ncols: i32,
}

impl AppsLay {
    fn jump_position(&self, letter: char, colw: i32, limit: i32) -> Option<i32> {
        self.heads.iter().find(|head| head.2 == letter).map(|head| (head.0 * colw).min(limit.max(0)))
    }
}

/// A hash of two index lists (the layout cache keys).
fn fnv(a: &[usize], b: &[usize]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &x in a.iter().chain(&[usize::MAX]).chain(b) {
        h = (h ^ x as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The home tiles: group 0 is the pinned apps (the Desktop tile lives in the pin list like any other), group 1 up to 6
/// most used ones that are not pinned. Returns them and the size of group 0.
fn home_items(d: &Data) -> (Vec<(u8, usize, TileSize)>, usize) {
    let mut items: Vec<(u8, usize, TileSize)> = Vec::new();
    for i in 0..d.pinned.len() {
        let Some(app) = d.item(LIST_PINNED, i) else { continue };
        let size = tile_size(&Data::path_of(app));
        if d.pinned[i] == DESKTOP_PIN_IDX {
            items.push((LIST_DESKTOP, 0, size));
        } else {
            items.push((LIST_PINNED, i, size));
        }
    }
    let n1 = items.len();
    let used = d.used.iter().enumerate().filter(|(_, k)| !d.pinned.contains(k)).take(6);
    items.extend(used.filter_map(|(i, _)| d.item(LIST_USED, i).map(|a| (LIST_USED, i, tile_size(&Data::path_of(a))))));
    (items, n1)
}

/// Lays the Apps view (`by_used` false: A to Z with letter headings) or the results out in columns of `rows` rows.
fn build_apps(d: &Data, searching: bool, by_used: bool, rows: i32) -> AppsLay {
    let n = if searching { d.results.len() } else { d.apps.len() };
    let order: Vec<usize> = if by_used {
        let mut k: Vec<(u32, usize)> = d.apps.iter().enumerate().map(|(i, a)| (uses(&a.0.to_lowercase()), i)).collect();
        k.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1))); // most launched first, the rest A to Z
        k.into_iter().map(|x| x.1).collect()
    } else {
        Vec::new()
    };
    let mut lay = AppsLay { ents: Vec::with_capacity(n + 1), ..Default::default() };
    if !searching {
        lay.ents.push((0, 0, LIST_DESKTOP, 0));
    }
    let (mut col, mut row, mut last) = (0i32, if searching { 0 } else { 1 }, '\0');
    for k in 0..n {
        let (list, i) = if searching { (LIST_RESULTS, k) } else { (LIST_ALL, if by_used { order.get(k).copied().unwrap_or(k) } else { k }) };
        let Some(app) = d.item(list, i) else { continue };
        if !searching && !by_used {
            let l = letter_of(&app.0);
            if l != last {
                last = l;
                if row == rows - 1 {
                    col += 1;
                    row = 0; // a heading never ends a column
                }
                lay.heads.push((col, row, l));
                row += 1;
            }
        }
        lay.ents.push((col, row, list, i));
        row += 1;
        if row == rows {
            row = 0;
            col += 1;
        }
    }
    lay.ncols = col + if row > 0 { 1 } else { 0 };
    lay
}

/// The keyboard mark on a button: a white double frame just outside `rc` while focus entry `fi` is the focused one.
unsafe fn fring(dc: HDC, cx: &Ctx, fi: usize, rc: RECT) {
    if cx.focus == fi && focus_shown() {
        let b = CreateSolidBrush(WHITE);
        for g in [sc(2), sc(3)] {
            FrameRect(dc, &RECT { left: rc.left - g, top: rc.top - g, right: rc.right + g, bottom: rc.bottom + g }, b);
        }
        DeleteObject(b as _);
    }
}

pub(super) unsafe fn paint(dc: HDC, cx: &Ctx, d: &Data, f: &Fonts) -> (Vec<(RECT, Act)>, Vec<Act>, usize) {
    let _profile = start_profile::span(start_profile::Phase::Win81);
    let (w, h) = (cx.w, cx.h);
    let screen_rc = RECT { left: 0, top: 0, right: w, bottom: h };
    let bgc = bg_color();
    let dim = mix(WHITE, bgc, 0.32);
    background(dc, cx, bgc);
    let mut v: Vec<(RECT, Act)> = Vec::new();
    let mut focus: Vec<Act> = Vec::new();
    let searching = !d.query.is_empty();
    let apps_view = !searching && cx.view == View::AllApps;
    let apps_mode = searching || apps_view;
    if APPS_MODE.replace(apps_mode) != apps_mode && !i18n::style::reduce_motion() {
        SWITCH.set(Some(std::time::Instant::now()));
    }
    let slide = if apps_mode {
        SWITCH.get().map_or(0, |t| {
            let k = (t.elapsed().as_secs_f32() / 0.16).min(1.0);
            if k >= 1.0 {
                SWITCH.set(None);
                0
            } else {
                BUSY.set(true);
                ((1.0 - k * k * (3.0 - 2.0 * k)) * sc(28) as f32) as i32
            }
        })
    } else {
        SWITCH.set(None);
        0
    };
    let lm = sc(LM).min(w / 10).max(sc(24));
    let rm = sc(48).min(w / 20);
    let foot_top = h - sc(FOOT);
    let ad = sc(BTN);
    let mut rings: Vec<RECT> = Vec::with_capacity(3);

    // ---- the body: the Apps view or the results (columns of rows), else the tile groups
    if searching || apps_view {
        let top = sc(LIST_TOP);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let (colw, rowh) = (sc(COL_W), sc(ROW_H));
        let rows = ((foot_top - top) / rowh).max(2);
        let by_used = apps_view && SORT.get() == 1;
        let n = if searching { d.results.len() } else { d.apps.len() };
        let key = (if searching { 2 } else { by_used as u8 }, n, rows, d.serial);
        let mut lay = LAY.take();
        if lay.key != key || (lay.ents.is_empty() && n > 0) {
            let _profile = start_profile::span(start_profile::Phase::Layout81);
            lay = build_apps(d, searching, by_used, rows);
            lay.key = key;
        }
        let content_w = lm + lay.ncols * colw + lm / 2;
        if let Some(letter) = JUMP.take() {
            if let Some(position) = lay.jump_position(letter, colw, content_w - w) {
                scroll_to(0, position);
            }
        }
        let scroll = scroll_area(0, area, true);
        let ipx = sc(30);
        let rc_of = |col: i32, row: i32| {
            let x = lm + col * colw - scroll + slide;
            RECT { left: x, top: top + row * rowh, right: x + colw - sc(10), bottom: top + (row + 1) * rowh - sc(2) }
        };
        // only the columns that show are looked at (the layout above is cached)
        let lo = ((scroll - lm) / colw - 1).max(0);
        let hi = (scroll + w - lm) / colw + 1;
        let s0 = lay.ents.partition_point(|e| e.0 < lo);
        for (k, e) in lay.ents.iter().enumerate().skip(s0) {
            if e.0 > hi {
                break;
            }
            let rc = rc_of(e.0, e.1);
            if rc.right <= 0 || rc.left >= w {
                continue;
            }
            let Some(app) = d.item(e.2, e.3) else { continue };
            let a = Act::Item(e.2, e.3);
            lit(dc, cx, a, HK + 100_000 + e.2 as i32 * 1_000_000 + e.3 as i32, rc, 0);
            if cx.focus == k && focus_shown() {
                fill_a(dc, rc, WHITE, 40, 0);
                let b = CreateSolidBrush(WHITE);
                FrameRect(dc, &rc, b);
                DeleteObject(b as _);
            }
            icon_at(dc, &app.1, rc.left + sc(8), (rc.top + rc.bottom - ipx) / 2, ipx);
            SelectObject(dc, f.get(15, 400, false));
            text(dc, &app.0, RECT { left: rc.left + sc(8 + 30 + 14), right: rc.right - sc(6), ..rc }, WHITE, DT_LEFT);
            push_clipped(&mut v, rc, screen_rc, a);
        }
        if let Some(e) = lay.ents.get(cx.focus) {
            let rc = rc_of(e.0, e.1);
            keep_in_view(cx, cx.focus, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
        }
        if !lay.heads.is_empty() {
            let first = lay.heads.partition_point(|head| head.0 < lo);
            for (index, &(col, row, letter)) in lay.heads.iter().enumerate().skip(first).take_while(|(_, head)| head.0 <= hi) {
                let rect = rc_of(col, row);
                if rect.right <= 0 || rect.left >= w { continue; }
                let action = Act::Model(A_HEAD + index as u16);
                lit(dc, cx, action, HK + 200 + index as i32, rect, 0);
                SelectObject(dc, f.get(22, 300, false));
                text(dc, &letter.to_string(), RECT { left: rect.left + sc(8), ..rect }, WHITE, DT_LEFT);
                push_clipped(&mut v, rect, screen_rc, action);
            }
        }
        if n == 0 {
            SelectObject(dc, f.get(16, 300, false));
            text(dc, t_none(), RECT { left: lm, top, right: w - rm, bottom: top + rowh }, dim, DT_LEFT);
        }
        scroll_content(0, content_w);
        focus.extend(lay.ents.iter().map(|e| Act::Item(e.2, e.3)));
        LAY.set(lay);
        // under the title: the sort choice, or how many results
        let (y0, y1) = (sc(HEAD + 4), sc(HEAD + 4 + BTN));
        if searching {
            SelectObject(dc, f.get(16, 300, false));
            text(dc, &format!("{} ({})", t_apps(), d.results.len()), RECT { left: lm, top: y0, right: w / 2, bottom: y1 }, dim, DT_LEFT);
        } else {
            let (sn, su) = (t_by_name(), t_by_used());
            let (wn, wu) = (text_size(dc, f.txt, sn).0 + sc(36), text_size(dc, f.txt, su).0 + sc(36));
            let a = RECT { left: lm, top: y0, right: lm + wn, bottom: y1 };
            let b = RECT { left: a.right + sc(10), top: y0, right: a.right + sc(10) + wu, bottom: y1 };
            for (rc, act, key, label, chosen) in [(a, Act::Model(M_NAME), HK + 10, sn, SORT.get() == 0), (b, Act::Model(M_USED), HK + 11, su, SORT.get() == 1)] {
                pill(dc, cx, f, rc, act, key, label, chosen);
                fring(dc, cx, focus.len(), rc);
                focus.push(act);
                v.push((rc, act));
            }
        }
    } else {
        // home: the tile groups
        let step = sc(STEP);
        let gap = sc(GAP);
        let zone_top = sc(HEAD) + sc(CAP);
        let avail = foot_top - zone_top;
        let rows = (((avail + gap) / step) & !1).clamp(4, 16);
        let content_h = rows * step - gap;
        let ty = zone_top + ((avail - content_h) / 2).max(0);
        let area = RECT { left: 0, top: sc(HEAD), right: w, bottom: h };
        let scroll = scroll_area(0, area, true);

        // The layout (sizes, packing, sort) is kept between paints. It is rebuilt when the screen numbers or the pinned /
        // most used lists change, and when a tile size changed (looked at every 400 ms: the sizes live in the core).
        let key = (rows, ty, lm, step, (fnv(&d.pinned, &d.used) ^ (tiles_ver() as u64) << 40) ^ (desktop_hidden() as u64) << 41);
        let mut lay = HOME.take();
        let mut stale = lay.key != key;
        if !stale && CHECK.get().map_or(true, |t| t.elapsed().as_millis() > 400) {
            CHECK.set(Some(std::time::Instant::now()));
            stale = home_items(d).0 != lay.items;
        }
        if stale {
            CHECK.set(Some(std::time::Instant::now()));
            let (items, n1) = home_items(d);
            let hint_w = 4 * step - gap;
            let mut nl = HomeLay { key, ..Default::default() };
            let mut x0 = lm;
            nl.end = lm;
            if n1 == 0 {
                nl.caps.push((x0, hint_w, 0));
                nl.end = x0 + hint_w;
                x0 = nl.end + sc(GROUP_GAP);
            }
            for (gi, range) in [(0u8, 0..n1), (1u8, n1..items.len())] {
                let g = &items[range];
                if g.is_empty() {
                    continue;
                }
                let sizes: Vec<TileSize> = g.iter().map(|x| x.2).collect();
                let (pos, ncols) = pack(&sizes, rows);
                for (k, &(c, r)) in pos.iter().enumerate() {
                    let (cw, ch) = sizes[k].cells();
                    nl.placed.push(Placed { x: x0 + c * step, y: ty + r * step, w: cw * step - gap, h: ch * step - gap, a: Act::Item(g[k].0, g[k].1), list: g[k].0, i: g[k].1, size: sizes[k] });
                }
                nl.caps.push((x0, ncols * step - gap, gi));
                nl.end = x0 + ncols * step - gap;
                x0 = nl.end + sc(GROUP_GAP);
            }
            // the keys walk the tiles column by column (top to bottom, then the next column)
            nl.placed.sort_by_key(|p| (p.x, p.y));
            nl.focus = nl.placed.iter().map(|p| p.a).collect();
            nl.items = items;
            lay = nl;
        }
        scroll_content(0, lay.end + lm / 2);

        SelectObject(dc, f.get(16, 300, false));
        for &(x, cw, g) in &lay.caps {
            let l = x - scroll;
            if l + cw > 0 && l < w {
                text(dc, if g == 0 { t_pinned() } else { t_most_used() }, RECT { left: l, top: ty - sc(CAP), right: l + cw, bottom: ty - sc(4) }, dim, DT_LEFT);
            }
        }
        if !lay.items.iter().any(|x| matches!(x.0, LIST_PINNED | LIST_DESKTOP)) {
            let hint = t!(
                "Здесь пока нет закреплённых приложений. Откройте «Приложения» стрелкой внизу, нажмите на приложение правой кнопкой мыши (или удерживайте палец) и выберите «Закрепить на начальном экране».",
                "No pinned apps yet. Open Apps with the arrow below, right-click an app (or touch and hold it) and choose Pin to Start.",
                ja: "ピン留めされたアプリはまだありません。下の矢印で [アプリ] を開き、アプリを右クリック (長押し) して [スタートにピン留めする] を選びます。",
                pt: "Nenhum aplicativo fixado ainda. Abra Aplicativos na seta abaixo, clique com o botão direito (ou toque e segure) e escolha Fixar no Iniciar.",
                zh: "还没有固定的应用。点击下方箭头打开“应用”，右键单击(或长按)应用，然后选择“固定到‘开始’屏幕”。"
            );
            let (hint_w, hl) = (4 * step - gap, lm - scroll);
            if hl + hint_w > 0 && hl < w {
                SelectObject(dc, f.get(16, 300, false));
                SetTextColor(dc, dim);
                let mut r = RECT { left: hl, top: ty, right: hl + hint_w, bottom: ty + 3 * step };
                let wh = wide(hint);
                DrawTextW(dc, wh.as_ptr(), -1, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
        }
        for (k, p) in lay.placed.iter().enumerate() {
            let rc = RECT { left: p.x - scroll, top: p.y, right: p.x - scroll + p.w, bottom: p.y + p.h };
            if cx.focus == k {
                keep_in_view(cx, k, RECT { left: rc.left - lm / 2, right: rc.right + lm / 2, ..rc }, 0);
            }
            if rc.right > 0 && rc.left < w {
                if p.list == LIST_DESKTOP {
                    let desktop_lifted = super::pin_index(super::start::DESKTOP_PIN_PATH) == lifted();
                    if desktop_lifted {
                        lift_slot(dc, rc);
                    } else {
                        desktop_tile(dc, cx, f, rc);
                        fring(dc, cx, k, rc);
                    }
                    push_clipped(&mut v, rc, screen_rc, Act::Desktop);
                    continue;
                }
                if let Some(app) = d.item(p.list, p.i) {
                    if lifted() == Some(p.i) && p.list == LIST_PINNED {
                        lift_slot(dc, rc);
                    } else {
                        tile(dc, cx, f, p.a, Some(k), rc, app, p.size);
                    }
                    fring(dc, cx, k, rc); // white, so it shows in the light style too
                    push_clipped(&mut v, rc, screen_rc, p.a);
                }
            }
        }
        focus.extend_from_slice(&lay.focus);
        lift_draw(dc, cx, f, d, step, gap);
        lift_scroll(0);
        HOME.set(lay);
    }

    // ---- the header: the title, then (from the right) the user, power and search
    SelectObject(dc, f.get(42, 300, false));
    text(dc, if searching { t_search() } else if apps_view { t_apps() } else { t_start() }, RECT { left: lm, top: sc(28), right: w / 2, bottom: sc(92) }, WHITE, DT_LEFT);
    let bt = sc(38);
    let name = user_name();
    let nfont = f.get(18, 300, false);
    let nw = if name.is_empty() { 0 } else { text_size(dc, nfont, &name).0.min(sc(200)) };
    let av = RECT { left: w - rm - ad, top: bt, right: w - rm, bottom: bt + ad };
    let user = RECT { left: av.left - if nw > 0 { nw + sc(12) } else { 0 }, ..av };
    lit(dc, cx, Act::User, HK + 1, user, 0);
    if nw > 0 {
        SelectObject(dc, nfont);
        text(dc, &name, RECT { left: user.left, top: bt, right: av.left - sc(12), bottom: bt + ad }, WHITE, DT_RIGHT);
    }
    avatar(dc, f, av);
    fring(dc, cx, focus.len(), user);
    focus.push(Act::User);
    v.push((user, Act::User));
    let pw = RECT { left: user.left - sc(24) - ad, top: bt, right: user.left - sc(24), bottom: bt + ad };
    round_btn(dc, cx, f, Act::PowerMenu, HK + 2, pw, "\u{E7E8}");
    rings.push(pw);
    fring(dc, cx, focus.len(), pw);
    focus.push(Act::PowerMenu);
    v.push((pw, Act::PowerMenu));
    if searching {
        let sb = RECT { left: (pw.left - sc(16) - sc(360)).max(w / 3), top: bt, right: pw.left - sc(16), bottom: bt + ad };
        let kb = search_box(dc, cx, f, sb, d, t_search(), sc(4));
        v.push((sb, Act::Keyboard));
        v.push((kb, Act::Keyboard));
    } else {
        let sb = RECT { left: pw.left - sc(16) - ad, top: bt, right: pw.left - sc(16), bottom: bt + ad };
        round_btn(dc, cx, f, Act::Keyboard, HK + 3, sb, "\u{E721}");
        rings.push(sb);
        fring(dc, cx, focus.len(), sb);
        focus.push(Act::Keyboard);
        v.push((sb, Act::Keyboard));
    }

    // ---- the bottom bar: the round arrow, the status line
    let by = h - sc(FOOT) + sc(16);
    let mut note_left = lm;
    if !searching {
        let (a, g) = if apps_view { (Act::Back, "\u{E74A}") } else { (Act::AllApps, "\u{E74B}") };
        let rc = RECT { left: lm, top: by, right: lm + ad, bottom: by + ad };
        round_btn(dc, cx, f, a, HK + 4, rc, g);
        rings.push(rc);
        fring(dc, cx, focus.len(), rc);
        focus.push(a);
        v.push((rc, a));
        note_left = rc.right + sc(20);
    }
    if !cx.note.is_empty() {
        SelectObject(dc, f.small);
        text(dc, &cx.note, RECT { left: note_left, top: by, right: w - rm, bottom: by + ad }, dim, DT_LEFT);
    }
    rings_draw(dc, &rings, mix(WHITE, bgc, 0.12), (sc(2) as f32).max(1.5)); // all the round outlines with one pen
    if cx.power {
        v.extend(power_card(dc, cx, f, pw, true));
    }
    if cx.user {
        v.extend(user_card(dc, cx, f, user, true));
    }
    let cols = if apps_view && SORT.get() == 0 && alphabet_open() {
        LAY.with_borrow(|lay| paint_alphabet(dc, cx, f, RECT { top: sc(HEAD), bottom: foot_top, ..screen_rc },
            lay.heads.iter().map(|head| head.2), &mut v, &mut focus))
    } else { 1 };
    (v, focus, cols)
}

/// Start opened: this model's own state starts fresh (the background is read again: the wallpaper may have changed).
pub(super) fn begin() {
    BG_KEY.set(None);
    drop_see_composed();
    let e = BG.replace((0, 0, 0, 0, 0));
    if e.4 > 0 {
        unsafe { DeleteObject(e.4 as _) };
    }
    let desktop = DESKTOP_BG.get();
    DESKTOP_BG.set(unsafe { capture_desktop() });
    if desktop != 0 {
        unsafe { DeleteObject(desktop as _) };
    }
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
    SORT.set(0);
    JUMP.set(None);
    LAY.take();
    HOME.take();
    CHECK.set(None);
}

/// Start closed: the screen-sized background (8 MB at 1920 x 1080) and the layouts go; the next open makes them again.
pub(super) fn end() {
    BG_KEY.set(None);
    drop_see_composed();
    let desktop = DESKTOP_BG.get();
    DESKTOP_BG.set(0);
    if desktop != 0 {
        unsafe { DeleteObject(desktop as _) };
    }
    let e = BG.replace((0, 0, 0, 0, 0));
    if e.4 > 0 {
        unsafe { DeleteObject(e.4 as _) };
    }
    let see = SEE_BMP.get();
    if see.2 > 0 {
        unsafe { DeleteObject(see.2 as _) };
    }
    SEE_BMP.set((0, 0, 0, 0, 0));
    BG_RETRY.set(0);
    SEE_RETRY.set(0);
    LAY.take();
    HOME.take();
}

/// The arrow keys by where things are (the core asks first; None = its own stepping, e.g. for the header and footer
/// buttons after the tiles). Tiles: left / right to the nearest tile of the next column over, up / down inside the
/// column. The Apps view and results: left / right to the nearest row of the next column; up / down go on in list order.
pub(super) fn key(vk: u32, i: usize) -> Option<usize> {
    let dir = match vk {
        0x25 => (-1, 0),
        0x27 => (1, 0),
        0x26 => (0, -1),
        0x28 => (0, 1),
        _ => return None,
    };
    if APPS_MODE.get() {
        if dir.0 == 0 {
            return None;
        }
        return LAY.with_borrow(|lay| {
            let cur = *lay.ents.get(i)?;
            let col = cur.0 + dir.0;
            let best = lay.ents.iter().enumerate().filter(|(_, e)| e.0 == col).min_by_key(|(_, e)| (e.1 - cur.1).abs()).map(|(k, _)| k);
            Some(best.unwrap_or(i))
        });
    }
    HOME.with_borrow(|h| {
        let c = h.placed.get(i)?;
        let (cx0, cy0) = (c.x + c.w / 2, c.y + c.h / 2);
        let best = h
            .placed
            .iter()
            .enumerate()
            .filter(|(k, p)| {
                *k != i
                    && match dir {
                        (1, _) => p.x >= c.x + c.w,
                        (-1, _) => p.x + p.w <= c.x,
                        (_, 1) => p.y >= c.y + c.h && p.x < c.x + c.w && p.x + p.w > c.x,
                        _ => p.y + p.h <= c.y && p.x < c.x + c.w && p.x + p.w > c.x,
                    }
            })
            // nearest along the direction first, then the nearest across it
            .min_by_key(|(_, p)| {
                let (px, py) = (p.x + p.w / 2, p.y + p.h / 2);
                if dir.0 != 0 { ((px - cx0).abs(), (py - cy0).abs()) } else { ((py - cy0).abs(), (px - cx0).abs()) }
            })
            .map(|(k, _)| k);
        Some(best.unwrap_or(i))
    })
}

/// This model's own action (Act::Model(n)): the Apps view's sort choice; false = the panel stays.
pub(super) unsafe fn act(n: u16) -> bool {
    match n {
        M_NAME | M_USED => {
            SORT.set(if n == M_USED { 1 } else { 0 });
            JUMP.set(None);
            set_view(View::AllApps);
        }
        A_GRID_OFF => { close_alphabet(); }
        n if n >= A_HEAD => open_alphabet(),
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
    use super::AppsLay;

    #[test]
    fn alphabet_jump_uses_heading_column_even_below_first_row() {
        let layout = AppsLay { heads: vec![(0, 1, 'A'), (3, 4, 'B'), (8, 0, 'Z')], ..Default::default() };
        assert_eq!(layout.jump_position('B', 260, 1200), Some(780));
        assert_eq!(layout.jump_position('Z', 260, 1200), Some(1200));
        assert_eq!(layout.jump_position('C', 260, 1200), None);
    }
}
