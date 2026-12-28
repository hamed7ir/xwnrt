//! The picker window: our own title bar, a toolbar (back, forward, up, new folder, address, search), the places on the
//! left, the folder's entries (name, date, size; sortable, multi-select when the program allows it), the program's own
//! controls (Notepad's encoding...), the file name box and file type, Open / Save and Cancel. Drawn in the WinRust style
//! (dark or light), touch friendly (big rows, drag to scroll), the boxes are real edit controls (the touch keyboard
//! comes by itself). Questions (replace a file?) and errors are drawn in the same look, inside the window.
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    Ctl, Kind, Req,
    files::{self, Entry, Place, w},
    proto,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount},
    UI::{
        Controls::{EM_SETSEL, ILD_TRANSPARENT, ImageList_Draw, ImageList_GetIcon},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use winrust_common::{
    menu::{self as wm, At, Menu, Pick, Shell},
    style::{self, pal},
    t, tf,
};

// FILEOPENDIALOGOPTIONS
pub const FOS_OVERWRITEPROMPT: u32 = 0x2;
pub const FOS_STRICTFILETYPES: u32 = 0x4;
pub const FOS_PICKFOLDERS: u32 = 0x20;
pub const FOS_ALLOWMULTISELECT: u32 = 0x200;
pub const FOS_PATHMUSTEXIST: u32 = 0x800;
pub const FOS_FILEMUSTEXIST: u32 = 0x1000;
pub const FOS_FORCESHOWHIDDEN: u32 = 0x1000_0000;

const TITLE_H: i32 = 42;
const TOOL_H: i32 = 52;
const PANE_W: i32 = 210; // the places pane at full width; narrower windows get less (pane_px)
const HEAD_H: i32 = 32;
const ROW_H: i32 = 36;
const LINE_H: i32 = 52; // the file name row, the buttons row, a row of the program's controls
const BTN_W: i32 = 116;
const SB_W: i32 = 10;
const EDGE: i32 = 6; // resize border

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Caption,
    Close,
    Back,
    Fwd,
    Up,
    NewFolder,
    ViewMenu,
    Place(usize),
    Head(u8),
    Row(usize),
    Check(usize),
    ListBlank,
    Track,
    Type,
    Ok,
    Cancel,
    WindowsDialog,
    Ctl(usize),
    Radio(usize, usize),
    Yes,
    No,
}

#[derive(Clone)]
enum Then {
    Overwrite(Vec<String>),
    Nothing,
}

struct Confirm {
    text: String,
    yes: String,
    no: Option<String>,
    then: Then,
}

struct Fonts {
    text: HFONT,
    small: HFONT,
    bold: HFONT,
    glyph: HFONT,
    title: HFONT,
}

pub struct App {
    req: Req,
    proxy: HWND,
    hwnd: HWND,
    dir: PathBuf, // empty = This PC
    back: Vec<PathBuf>,
    fwd: Vec<PathBuf>,
    all: Vec<Entry>,
    rows: Vec<usize>,  // indices into `all`, filtered and sorted
    sel: Vec<usize>,   // selected positions in `rows`
    focus: Option<usize>,
    anchor: Option<usize>,
    scroll: i32,
    view: u8, // 0 Details, 1 List, 2 Large icons
    boxes: bool,
    sort_col: u8, // 0 name, 1 date, 2 size
    sort_asc: bool,
    places: Vec<Place>,
    filter: usize,
    search: String,
    hot: Hit,
    addr: HWND,
    find: HWND,
    name: HWND,
    hits: Vec<(RECT, Hit)>,
    rows_rc: RECT,
    confirm: Option<Confirm>,
    scale: f32,
    fonts: Fonts,
    pill_brush: HBRUSH,
    sb_drag: Option<(i32, i32)>,
    list_drag: Option<(i32, i32, bool)>,
    type_ahead: (String, u32),
    last_click: (Option<usize>, u32),
    loading_error: Option<String>,
    finished: bool,
    /// winrust-rt: WinRust's own blur (common glass.rs): the blurred wallpaper behind the content
    own_glass: bool,
    /// winrust-rt: Windows' blur / clear glass, drawn per pixel in bands (`glass_bands`): text and controls stay solid
    glass: bool,
}

/// winrust-rt: the glass bands [left, top, right, bottom] under Windows' glass: the title bar, and the places pane as far
/// as the address box (a real edit control) leaves it. The toolbar's boxes, the list and the rows below with the file
/// name box stay solid: GDI draws edit controls without alpha.
fn glass_bands(_a: &App) -> [i32; 4] {
    [-1; 4]
}

thread_local! {
    /// Test mode: the file the picked paths are written to (--out).
    pub static OUT: RefCell<Option<String>> = const { RefCell::new(None) };
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DRAG_ORIGIN: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    static PENDING_STATE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REQUEST: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| c.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

// ---------------------------------------------------------------- colours and drawing

fn listbg() -> u32 {
    if style::style().light() { style::card() } else { style::mix(pal().bg, 0, 0.22) }
}

fn pill() -> u32 {
    if style::style().light() { style::mix(pal().bg, pal().text, 0.06) } else { style::mix(pal().bg, 0, 0.35) }
}

fn off() -> u32 {
    style::mix(pal().dim, pal().bg, 0.45)
}

unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let b = CreateSolidBrush(c);
    FillRect(dc, &r, b);
    DeleteObject(b);
}

unsafe fn round(dc: HDC, r: RECT, c: u32, d: i32) {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let d = if style::style().square() { 0 } else { d };
    let (wd, ht) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if wd <= 0.0 || ht <= 0.0 {
        return;
    }
    let mut g: *mut GpGraphics = null_mut();
    if d <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        fill(dc, r, c);
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let (x, y, d) = (r.left as f32, r.top as f32, (d as f32).min(wd).min(ht));
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + wd - d, y + ht - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + ht - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), &mut br);
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

unsafe fn text(dc: HDC, f: HFONT, s: &str, mut r: RECT, c: u32, flags: u32) {
    let old = SelectObject(dc, f);
    SetTextColor(dc, c);
    DrawTextW(dc, w(s).as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
    SelectObject(dc, old);
}

unsafe fn text_w(dc: HDC, f: HFONT, s: &str) -> i32 {
    let old = SelectObject(dc, f);
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    DrawTextW(dc, w(s).as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    r.right - r.left
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

impl App {
    fn sc(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }
    /// The places pane: a quarter of the window, between 150 and 210 (logical px), so a narrow window keeps a usable
    /// file name box.
    fn pane_px(&self) -> i32 {
        let wd = self.client().right as f32 / self.scale.max(0.5);
        self.sc(((wd * 0.24) as i32).clamp(150, PANE_W))
    }
    fn multi(&self) -> bool {
        self.req.options & FOS_ALLOWMULTISELECT != 0 && self.req.kind == Kind::Open
    }
    fn entry(&self, row: usize) -> Option<&Entry> {
        self.rows.get(row).and_then(|&i| self.all.get(i))
    }
    fn client(&self) -> RECT {
        let mut r: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(self.hwnd, &mut r) };
        r
    }
    fn visible_ctls(&self) -> Vec<usize> {
        (0..self.req.controls.len()).filter(|&i| self.req.controls[i].state & proto::CDCS_VISIBLE != 0 && self.req.controls[i].kind != proto::CTL_OPEN_DROPDOWN).collect()
    }
}

// ---------------------------------------------------------------- layout

/// Places the edit boxes and works out every clickable rectangle.
unsafe fn layout(a: &mut App) {
    let cr = a.client();
    let s = |v: i32| a.sc(v);
    let (wd, ht) = (cr.right, cr.bottom);
    let mut hits: Vec<(RECT, Hit)> = Vec::new();
    // title bar: the close button, the rest moves the window
    hits.push((RECT { left: wd - s(46), top: 0, right: wd, bottom: s(TITLE_H) }, Hit::Close));
    hits.push((RECT { left: 0, top: 0, right: wd, bottom: s(TITLE_H) }, Hit::Caption));
    // toolbar
    let ty = s(TITLE_H);
    let bh = s(36);
    let by = ty + (s(TOOL_H) - bh) / 2;
    let mut x = s(10);
    for h in [Hit::Back, Hit::Fwd, Hit::Up, Hit::NewFolder, Hit::ViewMenu] {
        hits.push((RECT { left: x, top: by, right: x + bh, bottom: by + bh }, h));
        x += bh + s(4);
    }
    let find_w = s(220).min(wd / 4);
    let addr = RECT { left: x + s(6), top: by, right: wd - find_w - s(20), bottom: by + bh };
    let find = RECT { left: wd - find_w - s(10), top: by, right: wd - s(10), bottom: by + bh };
    place_edit(a.addr, addr, a.scale);
    place_edit(a.find, find, a.scale);
    // bottom: the program's controls, the file name row, the buttons row
    let ctls = a.visible_ctls();
    let plain: Vec<usize> = ctls.iter().copied().filter(|&i| !a.req.controls[i].prominent).collect();
    let prominent: Vec<usize> = ctls.iter().copied().filter(|&i| a.req.controls[i].prominent).collect();
    let dc = GetDC(a.hwnd);
    let ctl_w = |i: usize| -> i32 {
        let c = &a.req.controls[i];
        let lw = if c.label.is_empty() { 0 } else { text_w(dc, a.fonts.text, &c.label) + s(10) };
        match c.kind {
            proto::CTL_COMBO | proto::CTL_MENU => lw + s(190),
            proto::CTL_CHECK => text_w(dc, a.fonts.text, &c.label) + s(40),
            proto::CTL_PUSH => text_w(dc, a.fonts.text, &c.label) + s(36),
            proto::CTL_EDIT => lw + s(200),
            proto::CTL_TEXT => text_w(dc, a.fonts.text, &c.label) + s(12),
            proto::CTL_SEP => s(16),
            proto::CTL_RADIO => c.items.iter().map(|it| text_w(dc, a.fonts.text, &it.1) + s(40)).sum::<i32>() + lw,
            _ => s(120),
        }
    };
    // the plain controls flow in rows above the file name row
    let pw = a.pane_px();
    let avail = wd - pw - s(24);
    let mut rows_of: Vec<Vec<(usize, i32)>> = vec![];
    let mut cur: Vec<(usize, i32)> = vec![];
    let mut used = 0;
    for &i in &plain {
        let cw = ctl_w(i);
        if !cur.is_empty() && used + cw > avail {
            rows_of.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push((i, cw));
        used += cw + s(14);
    }
    if !cur.is_empty() {
        rows_of.push(cur);
    }
    let bottom_h = s(LINE_H) * (2 + rows_of.len() as i32);
    let btn_row = RECT { left: 0, top: ht - s(LINE_H), right: wd, bottom: ht };
    let name_row = RECT { left: 0, top: btn_row.top - s(LINE_H), right: wd, bottom: btn_row.top };
    let mut cy = ht - bottom_h;
    for row in &rows_of {
        let mut cx = pw + s(12);
        for &(i, cw) in row {
            let r = RECT { left: cx, top: cy + s(8), right: cx + cw, bottom: cy + s(LINE_H) - s(8) };
            ctl_hits(a, dc, i, r, &mut hits);
            cx += cw + s(14);
        }
        cy += s(LINE_H);
    }
    // the file name row: label, box, file type
    let label = name_label(a);
    let lw = text_w(dc, a.fonts.text, &label) + s(14);
    let show_type = a.req.kind != Kind::Folder && !a.req.filters.is_empty();
    let type_w = if show_type { s(250).min(wd / 3) } else { 0 };
    let name_box = RECT { left: pw + s(12) + lw, top: name_row.top + s(8), right: wd - s(12) - if show_type { type_w + s(10) } else { 0 }, bottom: name_row.bottom - s(8) };
    place_edit(a.name, name_box, a.scale);
    if show_type {
        hits.push((RECT { left: wd - s(12) - type_w, top: name_box.top, right: wd - s(12), bottom: name_box.bottom }, Hit::Type));
    }
    // buttons (right), prominent controls (left of them), optional Windows dialog fallback (far left)
    let cancel = RECT { left: wd - s(12) - s(BTN_W), top: btn_row.top + s(8), right: wd - s(12), bottom: btn_row.bottom - s(10) };
    let ok = RECT { left: cancel.left - s(10) - s(BTN_W), right: cancel.left - s(10), ..cancel };
    hits.push((ok, Hit::Ok));
    hits.push((cancel, Hit::Cancel));
    if !a.proxy.is_null() {
        let win_w = s(146);
        let win_r = RECT { left: s(12), top: cancel.top, right: (s(12) + win_w).min(ok.left - s(16)), bottom: cancel.bottom };
        if win_r.right - win_r.left >= s(80) {
            hits.push((win_r, Hit::WindowsDialog));
        }
    }
    let mut px = ok.left - s(16);
    for &i in prominent.iter().rev() {
        let cw = ctl_w(i);
        let r = RECT { left: px - cw, top: cancel.top, right: px, bottom: cancel.bottom };
        ctl_hits(a, dc, i, r, &mut hits);
        px -= cw + s(14);
    }
    ReleaseDC(a.hwnd, dc);
    // places and the list
    let body_top = ty + s(TOOL_H);
    let body_bottom = ht - bottom_h;
    let mut py = body_top + s(6);
    let prow = s(ROW_H);
    for (i, p) in a.places.iter().enumerate() {
        if py + prow > body_bottom {
            break;
        }
        if !p.head {
            hits.push((RECT { left: s(6), top: py, right: pw - s(6), bottom: py + prow }, Hit::Place(i)));
        }
        py += prow;
    }
    let list = RECT { left: pw, top: body_top, right: wd, bottom: body_bottom };
    let head = RECT { left: list.left, top: list.top, right: list.right - s(SB_W), bottom: list.top + s(HEAD_H) };
    let cols = cols(a, &head);
    if a.view == 0 {
        hits.push((RECT { left: cols[0], right: cols[1], ..head }, Hit::Head(0)));
        hits.push((RECT { left: cols[1], right: cols[2], ..head }, Hit::Head(1)));
        hits.push((RECT { left: cols[2], right: head.right, ..head }, Hit::Head(2)));
    }
    a.rows_rc = RECT { left: list.left, top: if a.view == 0 { head.bottom } else { list.top }, right: list.right - s(SB_W), bottom: list.bottom };
    // confirm card buttons sit on top of everything
    if a.confirm.is_some() {
        let (yes, no) = confirm_buttons(a, &cr);
        let mut v = vec![(yes, Hit::Yes)];
        if let Some(n) = no {
            v.push((n, Hit::No));
        }
        v.extend(hits);
        hits = v;
    }
    a.hits = hits;
    clamp_scroll(a);
}

/// The clickable parts of control `i` placed in `r`.
unsafe fn ctl_hits(a: &App, dc: HDC, i: usize, r: RECT, hits: &mut Vec<(RECT, Hit)>) {
    let c = &a.req.controls[i];
    let lw = if c.label.is_empty() || matches!(c.kind, proto::CTL_CHECK | proto::CTL_PUSH | proto::CTL_TEXT) { 0 } else { text_w(dc, a.fonts.text, &c.label) + a.sc(10) };
    match c.kind {
        proto::CTL_EDIT => place_edit(c.edit, RECT { left: r.left + lw, ..r }, a.scale),
        proto::CTL_RADIO => {
            let mut x = r.left + lw;
            for (k, it) in c.items.iter().enumerate() {
                let iw = text_w(dc, a.fonts.text, &it.1) + a.sc(40);
                hits.push((RECT { left: x, top: r.top, right: x + iw, bottom: r.bottom }, Hit::Radio(i, k)));
                x += iw;
            }
        }
        proto::CTL_TEXT | proto::CTL_SEP => {}
        _ => hits.push((RECT { left: r.left + lw, ..r }, Hit::Ctl(i))),
    }
    // remembered for painting: the label goes left of the hit area
    CTL_RECTS.with_borrow_mut(|v| {
        v.retain(|x| x.0 != i);
        v.push((i, r, lw));
    });
}

thread_local! {
    static CTL_RECTS: RefCell<Vec<(usize, RECT, i32)>> = const { RefCell::new(Vec::new()) };
}

unsafe fn place_edit(h: HWND, r: RECT, scale: f32) {
    if h.is_null() {
        return;
    }
    let pad = (10.0 * scale) as i32;
    // vertically centred inside its pill: one line of text
    let lh = (20.0 * scale) as i32;
    let top = r.top + ((r.bottom - r.top) - lh) / 2;
    MoveWindow(h, r.left + pad, top, (r.right - r.left - 2 * pad).max(10), lh, 1);
    PILLS.with_borrow_mut(|v| {
        v.retain(|p| p.0 != h);
        v.push((h, r));
    });
}

thread_local! {
    static PILLS: RefCell<Vec<(HWND, RECT)>> = const { RefCell::new(Vec::new()) };
}

/// The x of each column of the list: name, date, size.
fn cols(a: &App, head: &RECT) -> [i32; 3] {
    let wd = head.right - head.left;
    let size_w = a.sc(110);
    let date_w = a.sc(170).min(wd / 3);
    [head.left, head.right - size_w - date_w, head.right - size_w]
}

fn name_label(a: &App) -> String {
    if !a.req.name_label.is_empty() {
        return a.req.name_label.trim_end_matches(':').to_string() + ":";
    }
    match a.req.kind {
        Kind::Folder => t!("Папка:", "Folder:").into(),
        _ => t!("Имя файла:", "File name:", ja: "ファイル名:", pt: "Nome do arquivo:", zh: "文件名:").into(),
    }
}

fn ok_label(a: &App) -> String {
    if !a.req.ok.is_empty() {
        return a.req.ok.replace('&', "");
    }
    match a.req.kind {
        Kind::Open => t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开").into(),
        Kind::Save => t!("Сохранить", "Save", ja: "保存", pt: "Salvar", zh: "保存").into(),
        Kind::Folder => t!("Выбрать папку", "Select folder", ja: "フォルダーの選択", pt: "Selecionar pasta", zh: "选择文件夹").into(),
    }
}

fn title_text(a: &App) -> String {
    if !a.req.title.is_empty() {
        return a.req.title.clone();
    }
    match a.req.kind {
        Kind::Open => t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开").into(),
        Kind::Save => t!("Сохранить как", "Save As", ja: "名前を付けて保存", pt: "Salvar como", zh: "另存为").into(),
        Kind::Folder => t!("Выбор папки", "Select Folder", ja: "フォルダーの選択", pt: "Selecionar pasta", zh: "选择文件夹").into(),
    }
}

fn confirm_buttons(a: &App, cr: &RECT) -> (RECT, Option<RECT>) {
    let card = confirm_card(a, cr);
    let bw = a.sc(BTN_W);
    let y = card.bottom - a.sc(56);
    let no = a.confirm.as_ref().and_then(|c| c.no.as_ref()).map(|_| RECT { left: card.right - a.sc(20) - bw, top: y, right: card.right - a.sc(20), bottom: y + a.sc(38) });
    let yes_right = no.map_or(card.right - a.sc(20), |n| n.left - a.sc(10));
    (RECT { left: yes_right - bw, top: y, right: yes_right, bottom: y + a.sc(38) }, no)
}

fn confirm_card(a: &App, cr: &RECT) -> RECT {
    let (cw, ch) = (a.sc(460).min(cr.right - a.sc(40)), a.sc(180));
    let x = (cr.right - cw) / 2;
    let y = (cr.bottom - ch) / 2;
    RECT { left: x, top: y, right: x + cw, bottom: y + ch }
}

fn row_h(a: &App) -> i32 {
    a.sc(match a.view { 1 => 32, 2 => 104, _ => ROW_H })
}

fn view_cols(a: &App) -> i32 {
    if a.view == 2 { ((a.rows_rc.right - a.rows_rc.left) / a.sc(120)).max(1) } else { 1 }
}

fn content_h(a: &App) -> i32 {
    let cols = view_cols(a);
    (a.rows.len() as i32 + cols - 1) / cols * row_h(a)
}

fn row_rect(a: &App, pos: usize) -> RECT {
    let cols = view_cols(a);
    let (cw, rh) = ((a.rows_rc.right - a.rows_rc.left) / cols, row_h(a));
    let (c, r) = (pos as i32 % cols, pos as i32 / cols);
    let y = a.rows_rc.top + r * rh - a.scroll;
    RECT { left: a.rows_rc.left + c * cw + a.sc(4), top: y + 1, right: a.rows_rc.left + (c + 1) * cw - a.sc(4), bottom: y + rh - 1 }
}

fn clamp_scroll(a: &mut App) {
    let view = a.rows_rc.bottom - a.rows_rc.top;
    let max = (content_h(a) - view).max(0);
    a.scroll = a.scroll.clamp(0, max);
}

fn view_file() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"WinRust\picker-view.txt")
}

fn view_choice() -> (u8, bool) {
    let touch = unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) } > 0;
    std::fs::read_to_string(view_file()).ok().and_then(|s| s.trim().split_once(',').and_then(|(v, b)| Some((v.parse().ok()?, b == "1")))).map_or((0, touch), |(v, b)| (if v <= 2 { v } else { 0 }, b))
}

fn save_view(a: &App) {
    let f = view_file();
    if let Some(parent) = f.parent() { let _ = std::fs::create_dir_all(parent); }
    let _ = std::fs::write(f, format!("{},{}", a.view, a.boxes as u8));
}

fn checkbox_rect(a: &App, pos: usize) -> RECT {
    let r = row_rect(a, pos);
    if a.view == 2 {
        RECT { left: r.left + a.sc(4), top: r.top + a.sc(4), right: r.left + a.sc(24), bottom: r.top + a.sc(24) }
    } else {
        let x = r.left + a.sc(5);
        RECT { left: x, top: (r.top + r.bottom - a.sc(18)) / 2, right: x + a.sc(18), bottom: (r.top + r.bottom + a.sc(18)) / 2 }
    }
}

unsafe fn item_checkbox(dc: HDC, a: &App, pos: usize, selected: bool) {
    let r = checkbox_rect(a, pos);
    round(dc, r, if selected { pal().accent } else { pill() }, a.sc(5));
    if selected {
        text(dc, a.fonts.glyph, "\u{E73E}", r, style::on_accent(), DT_CENTER);
    }
}

// ---------------------------------------------------------------- painting

unsafe fn paint(a: &App, wdc: HDC) {
    let cr = a.client();
    let (wd, ht) = (cr.right, cr.bottom);
    // winrust-rt: Windows' glass: drawn per pixel (glass.rs Canvas), glass only in the bands
    let mut canvas = if a.glass { winrust_common::glass::Canvas::new(wdc, wd.max(1), ht.max(1)) } else { None };
    let (dc, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, wd.max(1), ht.max(1))),
    };
    let oldb = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp) };
    SetBkMode(dc, TRANSPARENT as i32);
    let p = pal();
    let s = |v: i32| a.sc(v);
    // winrust-rt: WinRust's own blur under the whole window (the panes show it through), else the flat colour
    // (a kept copy, common backdrop.rs: hovering repaints the whole window)
    let blurred = a.own_glass && if let Some((left, top)) = DRAG_ORIGIN.get() {
        let screen = RECT { left, top, right: left + wd, bottom: top + ht };
        winrust_common::backdrop::paint_at(a.hwnd as isize, screen, dc, cr, 0, 0, p.bg, style::style().light())
    } else {
        winrust_common::backdrop::paint(a.hwnd, dc, cr, 0, 0, p.bg, style::style().light())
    };
    if !blurred {
        fill(dc, cr, p.bg);
    }
    style::backdrop(dc, RECT { left: 0, top: 0, right: wd, bottom: s(TITLE_H) + s(TOOL_H) }, a.scale);
    if let Some(c) = canvas.as_mut() {
        c.snapshot(); // what still shows this background at the end is glass (in the bands)
    }
    // title bar
    let glyph = match a.req.kind {
        Kind::Open => "\u{E8E5}",
        Kind::Save => "\u{E74E}",
        Kind::Folder => "\u{E838}",
    };
    text(dc, a.fonts.glyph, glyph, RECT { left: s(12), top: 0, right: s(40), bottom: s(TITLE_H) }, p.accent, DT_CENTER);
    text(dc, a.fonts.title, &title_text(a), RECT { left: s(44), top: 0, right: wd - s(60), bottom: s(TITLE_H) }, p.text, DT_LEFT);
    let close = RECT { left: wd - s(46), top: 0, right: wd, bottom: s(TITLE_H) };
    if a.hot == Hit::Close {
        fill(dc, close, style::BAD);
    }
    text(dc, a.fonts.glyph, "\u{E8BB}", close, if a.hot == Hit::Close { 0xFFFFFF } else { p.dim }, DT_CENTER);
    // toolbar buttons
    let can = [!a.back.is_empty(), !a.fwd.is_empty(), !a.dir.as_os_str().is_empty(), !a.dir.as_os_str().is_empty(), true];
    for (k, (h, g)) in [(Hit::Back, "\u{E72B}"), (Hit::Fwd, "\u{E72A}"), (Hit::Up, "\u{E74A}"), (Hit::NewFolder, "\u{E8F4}"), (Hit::ViewMenu, "\u{E8A9}")].iter().enumerate() {
        if let Some((r, _)) = a.hits.iter().find(|x| x.1 == *h) {
            if a.hot == *h && can[k] {
                round(dc, *r, p.hover, s(10));
            }
            text(dc, a.fonts.glyph, g, *r, if can[k] { p.text } else { off() }, DT_CENTER);
        }
    }
    // the boxes behind the edit controls
    PILLS.with_borrow(|v| {
        for (h, r) in v {
            if IsWindowVisible(*h) != 0 {
                round(dc, *r, pill(), s(12));
                if GetFocus() == *h {
                    let u = RECT { left: r.left + s(10), top: r.bottom - s(2), right: r.right - s(10), bottom: r.bottom };
                    round(dc, u, p.accent, s(2));
                }
            }
        }
    });
    // places
    let body_top = s(TITLE_H) + s(TOOL_H);
    let pw = a.pane_px();
    if blurred {
        winrust_common::glass::veil(dc, RECT { left: 0, top: body_top, right: pw, bottom: ht }, p.bg, 60); // the places pane: a little apart
    } else if !a.glass {
        fill(dc, RECT { left: 0, top: body_top, right: pw, bottom: ht }, p.bg);
    }
    for (r, h) in &a.hits {
        if let Hit::Place(i) = h {
            let pl = &a.places[*i];
            let cur = pl.path == a.dir;
            if cur {
                round(dc, *r, style::mix(p.bg, p.accent, 0.22), s(10));
                round(dc, RECT { left: r.left, top: r.top + s(9), right: r.left + s(3), bottom: r.bottom - s(9) }, p.accent, s(3));
            } else if a.hot == *h {
                round(dc, *r, p.hover, s(10));
            }
            text(dc, a.fonts.glyph, pl.glyph, RECT { left: r.left + s(8), right: r.left + s(34), ..*r }, if cur { p.accent } else { p.dim }, DT_CENTER);
            text(dc, a.fonts.text, &pl.label, RECT { left: r.left + s(40), right: r.right - s(6), ..*r }, p.text, DT_LEFT);
        }
    }
    // the list
    let list = RECT { left: pw, top: body_top, right: wd, bottom: a.rows_rc.bottom };
    if !blurred && !a.glass {
        fill(dc, list, listbg()); // (with our own blur or Windows glass the list shows it, like Settings and Task Manager)
    }
    let head = RECT { left: list.left, top: list.top, right: list.right - s(SB_W), bottom: list.top + s(HEAD_H) };
    let c = cols(a, &head);
    if a.view == 0 {
        let arrow = if a.sort_asc { " \u{2191}" } else { " \u{2193}" };
        for (k, (label, x0, x1)) in [(t!("Имя", "Name", ja: "名前", pt: "Nome", zh: "名称"), c[0], c[1]), (t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期"), c[1], c[2]), (t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小"), c[2], head.right)].iter().enumerate() {
            let lbl = if a.sort_col as usize == k { format!("{label}{arrow}") } else { label.to_string() };
            let r = RECT { left: x0 + s(14), right: x1 - s(10), ..head };
            text(dc, a.fonts.small, &lbl, r, if a.hot == Hit::Head(k as u8) { p.text } else { p.dim }, if k == 2 { DT_RIGHT } else { DT_LEFT });
        }
        fill(dc, RECT { left: head.left + s(10), top: head.bottom - 1, right: head.right - s(10), bottom: head.bottom }, p.line);
    }
    let rr = a.rows_rc;
    let clip = CreateRectRgn(rr.left, rr.top, rr.right, rr.bottom);
    SelectClipRgn(dc, clip);
    let rh = row_h(a);
    let il = files::image_list();
    let icon = if a.view == 2 { s(48) } else { GetSystemMetrics(SM_CXSMICON) };
    for (pos, &ix) in a.rows.iter().enumerate() {
        let r = row_rect(a, pos);
        if r.bottom < rr.top {
            continue;
        }
        if r.top >= rr.bottom {
            break;
        }
        let e = &a.all[ix];
        let selected = a.sel.contains(&pos);
        if selected {
            round(dc, r, style::mix(listbg(), p.accent, 0.30), s(10));
        } else if a.hot == Hit::Row(pos) || a.hot == Hit::Check(pos) {
            round(dc, r, style::mix(listbg(), p.text, 0.07), s(10));
        }
        if a.focus == Some(pos) && GetFocus() == a.hwnd {
            round(dc, RECT { left: r.left, top: r.top + s(8), right: r.left + s(3), bottom: r.bottom - s(8) }, p.accent, s(3));
        }
        if a.boxes && a.multi() {
            item_checkbox(dc, a, pos, selected);
        }
        let ii = files::icon(e);
        if a.view == 2 {
            if ii >= 0 && il != 0 {
                let large = ImageList_GetIcon(il as _, ii, ILD_TRANSPARENT);
                if !large.is_null() {
                    DrawIconEx(dc, (r.left + r.right - icon) / 2, r.top + s(12), large, icon, icon, 0, null_mut(), DI_NORMAL);
                    DestroyIcon(large);
                }
            }
            text(dc, a.fonts.small, &e.name, RECT { left: r.left + s(6), top: r.bottom - s(34), right: r.right - s(6), bottom: r.bottom - s(4) }, p.text, DT_CENTER);
        } else {
            let box_w = if a.boxes && a.multi() { s(26) } else { 0 };
            if ii >= 0 && il != 0 {
                ImageList_Draw(il as _, ii, dc, r.left + s(6) + box_w, r.top + (rh - icon) / 2, ILD_TRANSPARENT);
            }
            let name_right = if a.view == 0 { c[1] - s(8) } else { r.right - s(8) };
            text(dc, a.fonts.text, &e.name, RECT { left: r.left + s(14) + box_w + icon, top: r.top, right: name_right, bottom: r.bottom }, p.text, DT_LEFT);
            if a.view == 0 {
                text(dc, a.fonts.small, &files::time_text(e.time), RECT { left: c[1] + s(14), top: r.top, right: c[2] - s(8), bottom: r.bottom }, p.dim, DT_LEFT);
                if !e.dir {
                    text(dc, a.fonts.small, &files::size_text(e.size), RECT { left: c[2], top: r.top, right: head.right - s(14), bottom: r.bottom }, p.dim, DT_RIGHT);
                }
            }
        }
    }
    SelectClipRgn(dc, null_mut());
    DeleteObject(clip);
    if a.rows.is_empty() {
        let msg = a.loading_error.clone().unwrap_or_else(|| if a.search.is_empty() { t!("Здесь ничего нет", "This folder is empty").into() } else { t!("Ничего не найдено", "No items match your search").into() });
        text(dc, a.fonts.text, &msg, RECT { left: rr.left, top: rr.top + s(30), right: rr.right, bottom: rr.top + s(70) }, p.dim, DT_CENTER);
    }
    // scrollbar: a thin pill, wider under the pointer
    let total = content_h(a);
    let view = rr.bottom - rr.top;
    if total > view && view > 0 {
        let track = RECT { left: rr.right, top: rr.top, right: rr.right + s(SB_W), bottom: rr.bottom };
        let th = (view as i64 * view as i64 / total as i64).max(s(30) as i64) as i32;
        let ty = track.top + ((view - th) as i64 * a.scroll as i64 / (total - view).max(1) as i64) as i32;
        let hot = a.hot == Hit::Track || a.sb_drag.is_some();
        let wthumb = if hot { s(8) } else { s(4) };
        round(dc, RECT { left: track.right - wthumb - s(2), top: ty, right: track.right - s(2), bottom: ty + th }, if hot { p.dim } else { style::mix(listbg(), p.dim, 0.6) }, s(8));
    }
    // the program's controls
    CTL_RECTS.with_borrow(|v| {
        for &(i, r, lw) in v {
            let Some(cl) = a.req.controls.get(i) else { continue };
            if cl.state & proto::CDCS_VISIBLE == 0 {
                continue;
            }
            let enabled = cl.state & proto::CDCS_ENABLED != 0;
            let col = if enabled { p.text } else { off() };
            if lw > 0 {
                text(dc, a.fonts.text, &cl.label, RECT { left: r.left, right: r.left + lw, ..r }, p.dim, DT_LEFT);
            }
            let body = RECT { left: r.left + lw, ..r };
            match cl.kind {
                proto::CTL_COMBO | proto::CTL_MENU => {
                    round(dc, body, if a.hot == Hit::Ctl(i) { style::mix(pill(), p.text, 0.08) } else { pill() }, s(12));
                    let cur = if cl.kind == proto::CTL_MENU { cl.label.clone() } else { cl.selected.and_then(|sid| cl.items.iter().find(|it| it.0 == sid)).map(|it| it.1.clone()).unwrap_or_default() };
                    text(dc, a.fonts.text, &cur, RECT { left: body.left + s(12), right: body.right - s(30), ..body }, col, DT_LEFT);
                    text(dc, a.fonts.glyph, "\u{E70D}", RECT { left: body.right - s(30), right: body.right - s(8), ..body }, p.dim, DT_CENTER);
                }
                proto::CTL_CHECK => {
                    let bx = RECT { left: body.left, top: (body.top + body.bottom) / 2 - s(9), right: body.left + s(18), bottom: (body.top + body.bottom) / 2 + s(9) };
                    round(dc, bx, if cl.checked { p.accent } else { pill() }, s(5));
                    if cl.checked {
                        text(dc, a.fonts.glyph, "\u{E73E}", bx, style::on_accent(), DT_CENTER);
                    }
                    text(dc, a.fonts.text, &cl.label, RECT { left: body.left + s(26), ..body }, col, DT_LEFT);
                }
                proto::CTL_PUSH => {
                    round(dc, body, if a.hot == Hit::Ctl(i) { style::mix(pill(), p.text, 0.08) } else { pill() }, s(12));
                    text(dc, a.fonts.text, &cl.label, body, col, DT_CENTER);
                }
                proto::CTL_TEXT => text(dc, a.fonts.text, &cl.label, body, p.dim, DT_LEFT),
                proto::CTL_RADIO => {
                    for (rect, h) in &a.hits {
                        if let Hit::Radio(ci, k) = h {
                            if *ci != i {
                                continue;
                            }
                            let it = &cl.items[*k];
                            let on = cl.selected == Some(it.0);
                            let cy = (rect.top + rect.bottom) / 2;
                            let dotr = RECT { left: rect.left, top: cy - s(9), right: rect.left + s(18), bottom: cy + s(9) };
                            round(dc, dotr, if on { p.accent } else { pill() }, s(18));
                            if on {
                                round(dc, RECT { left: dotr.left + s(6), top: dotr.top + s(6), right: dotr.right - s(6), bottom: dotr.bottom - s(6) }, style::on_accent(), s(6));
                            }
                            text(dc, a.fonts.text, &it.1, RECT { left: rect.left + s(26), ..*rect }, col, DT_LEFT);
                        }
                    }
                }
                _ => {}
            }
        }
    });
    // file name label, file type, buttons
    if let Some((_, nr)) = PILLS.with_borrow(|v| v.iter().find(|x| x.0 == a.name).copied()) {
        let label = name_label(a);
        text(dc, a.fonts.text, &label, RECT { left: pw + s(12), top: nr.top, right: nr.left - s(6), bottom: nr.bottom }, p.dim, DT_LEFT);
    }
    for (r, h) in &a.hits {
        match h {
            Hit::Type => {
                round(dc, *r, if a.hot == Hit::Type { style::mix(pill(), p.text, 0.08) } else { pill() }, s(12));
                let label = a.req.filters.get(a.filter).map(|f| f.0.clone()).unwrap_or_default();
                text(dc, a.fonts.text, &label, RECT { left: r.left + s(12), right: r.right - s(30), ..*r }, p.text, DT_LEFT);
                text(dc, a.fonts.glyph, "\u{E70D}", RECT { left: r.right - s(30), right: r.right - s(8), ..*r }, p.dim, DT_CENTER);
            }
            Hit::Ok => {
                round(dc, *r, if a.hot == Hit::Ok { style::mix(p.accent, 0xFFFFFF, 0.12) } else { p.accent }, s(12));
                text(dc, a.fonts.bold, &ok_label(a), *r, style::on_accent(), DT_CENTER);
            }
            Hit::Cancel => {
                round(dc, *r, if a.hot == Hit::Cancel { style::mix(pill(), p.text, 0.10) } else { pill() }, s(12));
                let label = if a.req.cancel.is_empty() { t!("Отмена", "Cancel", ja: "キャンセル", pt: "Cancelar", zh: "取消").to_string() } else { a.req.cancel.replace('&', "") };
                text(dc, a.fonts.text, &label, *r, p.text, DT_CENTER);
            }
            Hit::WindowsDialog => {
                round(dc, *r, if a.hot == Hit::WindowsDialog { style::mix(pill(), p.text, 0.10) } else { pill() }, s(12));
                let label = t!("Диалог Windows", "Windows dialog", ja: "Windows ダイアログ", pt: "Diálogo do Windows", zh: "Windows 对话框");
                text(dc, a.fonts.small, label, *r, p.dim, DT_CENTER);
            }
            _ => {}
        }
    }
    // a question or an error, over everything else
    if let Some(cf) = &a.confirm {
        let card = confirm_card(a, &cr);
        round(dc, RECT { left: card.left - 1, top: card.top - 1, right: card.right + 1, bottom: card.bottom + 1 }, p.line, s(18));
        round(dc, card, style::card(), s(18));
        let mut tr = RECT { left: card.left + s(24), top: card.top + s(20), right: card.right - s(24), bottom: card.bottom - s(70) };
        let old = SelectObject(dc, a.fonts.text);
        SetTextColor(dc, p.text);
        DrawTextW(dc, w(&cf.text).as_ptr(), -1, &mut tr, DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(dc, old);
        let (yes, no) = confirm_buttons(a, &cr);
        round(dc, yes, if a.hot == Hit::Yes { style::mix(p.accent, 0xFFFFFF, 0.12) } else { p.accent }, s(12));
        text(dc, a.fonts.bold, &cf.yes, yes, style::on_accent(), DT_CENTER);
        if let (Some(nr), Some(nl)) = (no, &cf.no) {
            round(dc, nr, if a.hot == Hit::No { style::mix(pill(), p.text, 0.10) } else { pill() }, s(12));
            text(dc, a.fonts.text, nl, nr, p.text, DT_CENTER);
        }
    }
    // the window's outline (Windows 11 draws its own)
    let pen = CreatePen(PS_SOLID, 1, p.line);
    let oldp = SelectObject(dc, pen);
    let oldbr = SelectObject(dc, GetStockObject(NULL_BRUSH));
    Rectangle(dc, 0, 0, wd, ht);
    SelectObject(dc, oldbr);
    SelectObject(dc, oldp);
    DeleteObject(pen);
    match canvas.as_mut() {
        Some(c) => {
            c.matte_bands(winrust_common::glass::window_glass_alpha(), glass_bands(a));
            winrust_common::glass::present(wdc, c, 255);
        }
        None => {
            BitBlt(wdc, 0, 0, wd, ht, dc, 0, 0, SRCCOPY);
            SelectObject(dc, oldb);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}

// ---------------------------------------------------------------- the folder

fn sort_rows(a: &mut App) {
    let pats: Vec<String> = a.req.filters.get(a.filter).map(|f| files::patterns(&f.1)).unwrap_or_default();
    let q = a.search.to_lowercase();
    let folder_only = a.req.kind == Kind::Folder;
    let mut v: Vec<usize> = (0..a.all.len())
        .filter(|&i| {
            let e = &a.all[i];
            if !q.is_empty() && !e.name.to_lowercase().contains(&q) {
                return false;
            }
            if e.dir {
                return true;
            }
            if folder_only {
                return false;
            }
            pats.is_empty() || pats.iter().any(|p| files::glob(p, &e.name))
        })
        .collect();
    let (col, asc) = (a.sort_col, a.sort_asc);
    let all = &a.all;
    v.sort_by(|&x, &y| {
        let (ex, ey) = (&all[x], &all[y]);
        ey.dir.cmp(&ex.dir).then_with(|| {
            let o = match col {
                1 => ex.time.cmp(&ey.time),
                2 => ex.size.cmp(&ey.size),
                _ => files::natural(&ex.name, &ey.name),
            };
            let o = o.then_with(|| files::natural(&ex.name, &ey.name));
            if asc { o } else { o.reverse() }
        })
    });
    a.rows = v;
    a.sel.clear();
    a.focus = None;
    a.anchor = None;
}

/// Shows `dir` (an empty path = This PC). `history`: remember where we were (back / forward).
unsafe fn navigate(dir: PathBuf, history: bool) -> bool {
    let listed = files::list(&dir, with(|a| a.req.options & FOS_FORCESHOWHIDDEN != 0).unwrap_or(false));
    let entries = match listed {
        Ok(v) => v,
        Err(e) => {
            let msg = tf!("Не удалось открыть {} (ошибка {})", "Cannot open {} (error {})", dir.display(), e);
            ask(&msg, t!("ОК", "OK"), None, Then::Nothing);
            return false;
        }
    };
    let changed = with(|a| {
        if history && a.dir != dir {
            let old = std::mem::replace(&mut a.dir, dir.clone());
            a.back.push(old);
            a.fwd.clear();
        } else {
            a.dir = dir.clone();
        }
        a.all = entries;
        a.loading_error = None;
        a.scroll = 0;
        a.last_click = (None, 0); // a fresh folder never inherits the previous folder's double-click timer
        a.search.clear();
        SetWindowTextW(a.find, w("").as_ptr());
        sort_rows(a);
        SetWindowTextW(a.addr, w(&a.dir.to_string_lossy()).as_ptr());
        if a.dir.as_os_str().is_empty() {
            SetWindowTextW(a.addr, w(t!("Этот компьютер", "This PC")).as_ptr());
        }
        layout(a);
        InvalidateRect(a.hwnd, null(), 0);
        true
    })
    .unwrap_or(false);
    if changed {
        event(&["folder"]);
    }
    changed
}

unsafe fn refresh() {
    if let Some(d) = with(|a| a.dir.clone()) {
        let keep = with(|a| a.sel.iter().filter_map(|&p| a.entry(p).map(|e| e.path.clone())).collect::<Vec<_>>()).unwrap_or_default();
        navigate(d, false);
        with(|a| {
            a.sel = (0..a.rows.len()).filter(|&p| a.entry(p).is_some_and(|e| keep.contains(&e.path))).collect();
            InvalidateRect(a.hwnd, null(), 0);
        });
    }
}

unsafe fn go_up() {
    let up = with(|a| {
        if a.dir.as_os_str().is_empty() {
            return None;
        }
        Some(a.dir.parent().map(|p| p.to_path_buf()).unwrap_or_default())
    })
    .flatten();
    if let Some(p) = up {
        let from = with(|a| a.dir.clone()).unwrap_or_default();
        navigate(p, true);
        // the folder we came from stays selected
        with(|a| {
            if let Some(pos) = (0..a.rows.len()).find(|&r| a.entry(r).is_some_and(|e| e.path == from)) {
                a.sel = vec![pos];
                a.focus = Some(pos);
                a.anchor = Some(pos);
                reveal(a, pos);
            }
        });
    }
}

fn reveal(a: &mut App, pos: usize) {
    let r = row_rect(a, pos);
    let view = a.rows_rc.bottom - a.rows_rc.top;
    let top = r.top + a.scroll - a.rows_rc.top;
    if top < a.scroll {
        a.scroll = top;
    } else if top + row_h(a) > a.scroll + view {
        a.scroll = top + row_h(a) - view;
    }
    clamp_scroll(a);
}

/// The selection changed: the file name box follows it (files only; in Save mode too) and the program hears of it.
unsafe fn selection_changed() {
    with(|a| {
        let files: Vec<String> = a.sel.iter().filter_map(|&p| a.entry(p)).filter(|e| !e.dir || a.req.kind == Kind::Folder).map(|e| e.file_name()).collect();
        if !files.is_empty() {
            let t = if files.len() == 1 { files[0].clone() } else { files.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(" ") };
            SetWindowTextW(a.name, w(&t).as_ptr());
        }
        InvalidateRect(a.hwnd, null(), 0);
    });
    event(&["selchange"]);
}

// ---------------------------------------------------------------- talking to the proxy

fn send(to: HWND, kind: usize, text: &str) -> isize {
    let v: Vec<u16> = text.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: kind, cbData: (v.len() * 2) as u32, lpData: v.as_ptr() as *mut _ };
    let from = with(|a| a.hwnd).unwrap_or(null_mut());
    unsafe { SendMessageW(to, WM_COPYDATA, from as usize, &cds as *const COPYDATASTRUCT as isize) }
}

unsafe fn edit_text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h);
    if n <= 0 {
        return String::new();
    }
    let mut b = vec![0u16; n as usize + 1];
    let got = GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&b[..got])
}

/// What we know now, for the program: the name box, the file type, the folder, the selection, its controls.
unsafe fn state_lines(a: &App) -> String {
    let mut s = proto::line(&["name", &edit_text(a.name)]);
    s += &proto::line(&["filterindex", &(a.filter + 1).to_string()]);
    s += &proto::line(&["folder", &a.dir.to_string_lossy()]);
    let sel: Vec<String> = a.sel.iter().filter_map(|&p| a.entry(p).map(|e| e.path.to_string_lossy().into_owned())).collect();
    if sel.is_empty() {
        s += &proto::line(&["noselection"]);
    }
    for p in sel {
        s += &proto::line(&["selection", &p]);
    }
    for c in &a.req.controls {
        match c.kind {
            proto::CTL_CHECK => s += &proto::line(&["check", &c.id.to_string(), if c.checked { "1" } else { "0" }]),
            proto::CTL_EDIT => s += &proto::line(&["edittext", &c.id.to_string(), &edit_text(c.edit)]),
            _ => {
                if let Some(sel) = c.selected {
                    s += &proto::line(&["sel", &c.id.to_string(), &sel.to_string()]);
                }
            }
        }
    }
    s
}

/// Tells the program (through the proxy) and returns its answer (1 when there is no program: standalone test mode).
pub unsafe fn event(fields: &[&str]) -> isize {
    let Some((proxy, state)) = with(|a| (a.proxy, state_lines(a))) else { return 1 };
    if proxy.is_null() {
        return 1;
    }
    let r = send(proxy, proto::MSG_EVENT, &(proto::line(fields) + &state));
    apply_pending();
    r
}

/// STATE from the proxy (sent while we wait for an event's answer): applied as soon as the window state is free.
pub fn queue_state(text: String) {
    PENDING_STATE.with_borrow_mut(|v| v.push(text));
}

pub unsafe fn apply_pending() {
    let texts: Vec<String> = PENDING_STATE.with_borrow_mut(std::mem::take);
    for t in texts {
        let lines = proto::parse(&t);
        if lines.iter().any(|l| proto::f(l, 0) == "close") {
            finish_quietly();
            return;
        }
        with(|a| {
            let mut new_ctls: Option<Vec<Ctl>> = None;
            for l in &lines {
                match proto::f(l, 0) {
                    "name" => {
                        let n = proto::f(l, 1);
                        if edit_text(a.name) != n {
                            SetWindowTextW(a.name, w(n).as_ptr());
                        }
                    }
                    "filterindex" => {
                        let i = (proto::n(l, 1) as usize).saturating_sub(1);
                        if i < a.req.filters.len() && i != a.filter {
                            a.filter = i;
                            sort_rows(a);
                        }
                    }
                    "controls" => new_ctls = Some(Vec::new()),
                    "ctl" | "item" | "sel" => {
                        if let Some(v) = new_ctls.as_mut() {
                            crate::control_line(v, l);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(mut v) = new_ctls {
                // keep our edit windows, take the program's texts / states
                for c in v.iter_mut() {
                    if let Some(old) = a.req.controls.iter().find(|o| o.id == c.id) {
                        c.edit = old.edit;
                        if c.kind == proto::CTL_EDIT && !c.edit.is_null() && edit_text(c.edit) != c.text {
                            SetWindowTextW(c.edit, w(&c.text).as_ptr());
                        }
                    }
                }
                a.req.controls = v;
            }
            layout(a);
            InvalidateRect(a.hwnd, null(), 0);
        });
    }
}

/// The program closed the dialog itself (IFileDialog::Close): no result, no question.
unsafe fn finish_quietly() {
    let h = with(|a| {
        a.finished = true;
        a.hwnd
    });
    if let Some(h) = h {
        DestroyWindow(h);
    }
}

/// Done: the result (or nothing: cancel) goes to the proxy, then the window closes.
unsafe fn finish(result: Option<Vec<String>>) {
    let Some((proxy, state, hwnd, apppid, done)) = with(|a| (a.proxy, state_lines(a), a.hwnd, a.req.apppid, a.finished)) else { return };
    if done {
        return;
    }
    with(|a| a.finished = true);
    if let Some(r) = &result {
        remember_folder();
        if proxy.is_null() {
            for p in r {
                println!("{p}");
            }
            if let Some(f) = OUT.with_borrow(|o| o.clone()) {
                let _ = std::fs::write(f, r.join("\r\n") + "\r\n");
            }
        }
    }
    if !proxy.is_null() {
        if apppid != 0 {
            AllowSetForegroundWindow(apppid);
        }
        match &result {
            Some(r) => {
                let mut t = String::new();
                for p in r {
                    t += &proto::line(&["result", p]);
                }
                send(proxy, proto::MSG_RESULT, &(t + &state));
            }
            None => {
                send(proxy, proto::MSG_CANCEL, "");
            }
        }
    }
    DestroyWindow(hwnd);
}

unsafe fn fallback_windows() {
    let (proxy, hwnd, apppid) = APP.with_borrow(|o| {
        o.as_ref().map(|a| (a.proxy, a.hwnd, a.req.apppid)).unwrap_or((null_mut(), null_mut(), 0))
    });
    if !proxy.is_null() {
        if apppid != 0 {
            AllowSetForegroundWindow(apppid);
        }
        send(proxy, proto::MSG_FALLBACK, "");
    }
    if !hwnd.is_null() {
        DestroyWindow(hwnd);
    }
}

/// The last folder per program (%LOCALAPPDATA%\WinRust\picker-folders.txt): where the next picker of it opens.
fn folders_file() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"WinRust\picker-folders.txt")
}

pub fn last_folder(app: &str) -> Option<PathBuf> {
    let t = std::fs::read_to_string(folders_file()).ok()?;
    t.lines().find_map(|l| l.split_once('\t').filter(|(k, _)| k.eq_ignore_ascii_case(app)).map(|(_, v)| PathBuf::from(v))).filter(|p| p.is_dir())
}

fn remember_folder() {
    let Some((app, dir)) = with(|a| (a.req.app.clone(), a.dir.clone())) else { return };
    if app.is_empty() || dir.as_os_str().is_empty() {
        return;
    }
    let mut lines: Vec<String> = std::fs::read_to_string(folders_file()).unwrap_or_default().lines().filter(|l| !l.split('\t').next().unwrap_or("").eq_ignore_ascii_case(&app)).map(String::from).collect();
    lines.insert(0, format!("{app}\t{}", dir.display()));
    lines.truncate(64);
    let f = folders_file();
    let _ = std::fs::create_dir_all(f.parent().unwrap());
    let _ = std::fs::write(f, lines.join("\r\n"));
}

// ---------------------------------------------------------------- OK: what the name box and the selection mean

fn ask(textv: &str, yes: &str, no: Option<&str>, then: Then) {
    with(|a| {
        a.confirm = Some(Confirm { text: textv.to_string(), yes: yes.to_string(), no: no.map(String::from), then });
        unsafe {
            layout(a);
            InvalidateRect(a.hwnd, null(), 0);
            SetFocus(a.hwnd);
        }
    });
}

/// The names typed in the box: one, or several in quotes ("a.txt" "b.txt").
fn split_names(s: &str) -> Vec<String> {
    let s = s.trim();
    if !s.contains('"') {
        return if s.is_empty() { vec![] } else { vec![s.to_string()] };
    }
    let mut v = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    for c in s.chars() {
        match c {
            '"' => {
                if q && !cur.is_empty() {
                    v.push(std::mem::take(&mut cur));
                }
                q = !q;
            }
            c if q => cur.push(c),
            _ => {}
        }
    }
    v
}

unsafe fn ok() {
    let Some((kind, options, dir, typed, sel_dirs, filters, filter, defext)) = with(|a| {
        let sel_dirs: Vec<PathBuf> = a.sel.iter().filter_map(|&p| a.entry(p)).filter(|e| e.dir).map(|e| e.path.clone()).collect();
        (a.req.kind, a.req.options, a.dir.clone(), edit_text(a.name), sel_dirs, a.req.filters.clone(), a.filter, a.req.defext.clone())
    }) else {
        return;
    };
    let names = split_names(&files::expand(&typed));
    // a folder picked in the list with an empty name box: open it (or pick it, in folder mode)
    if names.is_empty() {
        if kind == Kind::Folder {
            let target = sel_dirs.first().cloned().unwrap_or(dir.clone());
            if !target.as_os_str().is_empty() {
                return accept(vec![target.to_string_lossy().into_owned()]);
            }
            return;
        }
        if let Some(d) = sel_dirs.first() {
            navigate(d.clone(), true);
        }
        return;
    }
    // a wildcard is a filter, as in Windows' dialog
    if names.len() == 1 && names[0].contains(['*', '?']) {
        with(|a| {
            a.req.filters.insert(0, (names[0].clone(), names[0].clone()));
            a.filter = 0;
            sort_rows(a);
            layout(a);
            InvalidateRect(a.hwnd, null(), 0);
        });
        return;
    }
    let resolve = |n: &str| -> PathBuf {
        let p = PathBuf::from(n);
        if p.is_absolute() || n.starts_with("\\\\") { p } else if dir.as_os_str().is_empty() { PathBuf::from(n) } else { dir.join(n) }
    };
    // one name that is a folder: go there (in folder mode: that is the answer)
    if names.len() == 1 {
        let p = resolve(&names[0]);
        if p.is_dir() {
            if kind == Kind::Folder {
                return accept(vec![p.to_string_lossy().into_owned()]);
            }
            SetWindowTextW(with(|a| a.name).unwrap_or(null_mut()), w("").as_ptr());
            navigate(p, true);
            return;
        }
    }
    let mut paths: Vec<PathBuf> = names.iter().map(|n| resolve(n)).collect();
    match kind {
        Kind::Folder => {
            let p = &paths[0];
            if !p.is_dir() {
                return ask(&tf!("Папка «{}» не найдена.", "The folder \"{}\" was not found.", p.display()), t!("ОК", "OK"), None, Then::Nothing);
            }
            accept(vec![p.to_string_lossy().into_owned()]);
        }
        Kind::Open => {
            for p in &paths {
                if options & FOS_FILEMUSTEXIST != 0 && !p.exists() {
                    return ask(&tf!("Файл «{}» не найден. Проверьте имя.", "\"{}\" was not found. Check the file name and try again.", files::name_of(p)), t!("ОК", "OK"), None, Then::Nothing);
                }
                if options & FOS_PATHMUSTEXIST != 0 && p.parent().is_some_and(|d| !d.as_os_str().is_empty() && !d.is_dir()) {
                    return ask(&tf!("Путь «{}» не найден.", "The path \"{}\" does not exist.", p.display()), t!("ОК", "OK"), None, Then::Nothing);
                }
            }
            accept(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect());
        }
        Kind::Save => {
            let p = &mut paths[0];
            // no extension: the file type's (or the program's default)
            let has_ext = p.extension().is_some_and(|e| !e.is_empty());
            let want = filters.get(filter).and_then(|f| files::spec_ext(&f.1)).or(Some(defext.clone()).filter(|e| !e.is_empty()));
            if let Some(ext) = want {
                let strict = options & FOS_STRICTFILETYPES != 0;
                let matches = p.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(&ext));
                if !has_ext || (strict && !matches) {
                    let n = format!("{}.{}", files::name_of(p), ext.trim_start_matches('.'));
                    p.set_file_name(n);
                }
            }
            if options & FOS_PATHMUSTEXIST != 0 && p.parent().is_some_and(|d| !d.is_dir()) {
                return ask(&tf!("Папка «{}» не найдена.", "The folder \"{}\" does not exist.", p.parent().unwrap().display()), t!("ОК", "OK"), None, Then::Nothing);
            }
            let path = p.to_string_lossy().into_owned();
            if p.exists() && options & FOS_OVERWRITEPROMPT != 0 {
                // the program may answer first (OnOverwrite): 1 = default (we ask), 2 = accept, 3 = refuse
                match event(&["overwrite", &path]) {
                    2 => return accept(vec![path]),
                    3 => return,
                    _ => {}
                }
                return ask(&tf!("Файл «{}» уже существует.\nЗаменить его?", "\"{}\" already exists.\nDo you want to replace it?", files::name_of(p)), t!("Заменить", "Replace"), Some(t!("Отмена", "Cancel")), Then::Overwrite(vec![path]));
            }
            accept(vec![path]);
        }
    }
}

/// The program checks the answer (OnFileOk); when it agrees, the picker is done.
unsafe fn accept(paths: Vec<String>) {
    if let Some(n) = with(|a| a.name) {
        if paths.len() == 1 {
            // the program reads the name box too (GetFileName)
            SetWindowTextW(n, w(&files::name_of(Path::new(&paths[0]))).as_ptr());
        }
    }
    let mut fields: Vec<&str> = vec!["fileok"];
    fields.extend(paths.iter().map(|s| s.as_str()));
    if event(&fields) == 0 {
        return; // refused: the program said why (its own message), the picker stays
    }
    finish(Some(paths));
}

// ---------------------------------------------------------------- menus (file type, the program's combo boxes)

unsafe fn view_menu() {
    let Some((hwnd, view, boxes, multi, r)) = with(|a| (a.hwnd, a.view, a.boxes, a.multi(), a.hits.iter().find(|x| x.1 == Hit::ViewMenu).map(|x| x.0))) else { return };
    let mut m = Menu::new();
    for (id, glyph, label) in [
        (0, "\u{E8FD}", t!("Таблица", "Details", ja: "詳細", pt: "Detalhes", zh: "详细信息")),
        (1, "\u{E8A5}", t!("Список", "List", ja: "一覧", pt: "Lista", zh: "列表")),
        (2, "\u{E8B9}", t!("Крупные значки", "Large icons", ja: "大アイコン", pt: "Ícones grandes", zh: "大图标")),
    ] {
        m.item(id + 1, glyph, label).radio(view == id as u8);
    }
    if multi {
        m.sep();
        m.item(4, "\u{E73E}", t!("Флажки элементов", "Item check boxes", ja: "項目のチェック ボックス", pt: "Caixas de seleção de itens", zh: "项目复选框")).checked(boxes);
    }
    if let Pick::Item(id) = wm::popup(hwnd, m, below(hwnd, r)) {
        with(|a| {
            if id == 4 {
                a.boxes = !a.boxes;
            } else {
                a.view = (id - 1) as u8;
                a.scroll = 0;
            }
            save_view(a);
            layout(a);
            InvalidateRect(a.hwnd, null(), 0);
        });
    }
}

unsafe fn type_menu() {
    let Some((hwnd, filters, cur, r)) = with(|a| (a.hwnd, a.req.filters.clone(), a.filter, a.hits.iter().find(|x| x.1 == Hit::Type).map(|x| x.0))) else { return };
    let mut m = Menu::new();
    for (i, (name, _)) in filters.iter().enumerate() {
        m.item(i as u32 + 1, "", name).radio(i == cur);
    }
    let pt = below(hwnd, r);
    if let Pick::Item(id) = wm::popup(hwnd, m, pt) {
        let i = id as usize - 1;
        if i != cur {
            with(|a| {
                a.filter = i;
                sort_rows(a);
                // Save: the name's extension follows the type
                if a.req.kind == Kind::Save {
                    if let Some(ext) = a.req.filters.get(i).and_then(|f| files::spec_ext(&f.1)) {
                        let n = edit_text(a.name);
                        if !n.is_empty() && !n.contains(['*', '?']) {
                            let stem = Path::new(&n).file_stem().map_or(n.clone(), |s| s.to_string_lossy().into_owned());
                            SetWindowTextW(a.name, w(&format!("{stem}.{ext}")).as_ptr());
                        }
                    }
                }
                InvalidateRect(a.hwnd, null(), 0);
            });
            event(&["typechange"]);
        }
    }
}

fn below(hwnd: HWND, r: Option<RECT>) -> At {
    let Some(r) = r else { return At::Cursor };
    let mut pt = POINT { x: r.left, y: r.bottom };
    unsafe { ClientToScreen(hwnd, &mut pt) };
    At::Point(pt.x, pt.y)
}

unsafe fn ctl_click(i: usize) {
    let Some((hwnd, c, r)) = with(|a| (a.hwnd, a.req.controls.get(i).map(|c| (c.id, c.kind, c.state, c.items.clone(), c.selected, c.checked)), a.hits.iter().find(|x| x.1 == Hit::Ctl(i)).map(|x| x.0))) else { return };
    let Some((id, kind, state, items, selected, checked)) = c else { return };
    if state & proto::CDCS_ENABLED == 0 {
        return;
    }
    match kind {
        proto::CTL_COMBO | proto::CTL_MENU => {
            if kind == proto::CTL_MENU {
                event(&["activating", &id.to_string()]);
            }
            let items = with(|a| a.req.controls.get(i).map(|c| c.items.clone())).flatten().unwrap_or(items);
            let mut m = Menu::new();
            for (iid, label, st) in &items {
                if st & proto::CDCS_VISIBLE == 0 {
                    continue;
                }
                let it = m.item(*iid + 1, "", label);
                it.disabled(st & proto::CDCS_ENABLED == 0);
                if kind == proto::CTL_COMBO {
                    it.radio(selected == Some(*iid));
                }
            }
            if let Pick::Item(p) = wm::popup(hwnd, m, below(hwnd, r)) {
                let item = p - 1;
                if kind == proto::CTL_COMBO {
                    with(|a| if let Some(c) = a.req.controls.get_mut(i) { c.selected = Some(item) });
                }
                event(&["item", &id.to_string(), &item.to_string()]);
                with(|a| InvalidateRect(a.hwnd, null(), 0));
            }
        }
        proto::CTL_CHECK => {
            with(|a| if let Some(c) = a.req.controls.get_mut(i) { c.checked = !checked });
            event(&["checktoggle", &id.to_string(), if checked { "0" } else { "1" }]);
            with(|a| InvalidateRect(a.hwnd, null(), 0));
        }
        proto::CTL_PUSH => {
            event(&["button", &id.to_string()]);
        }
        _ => {}
    }
}

unsafe fn radio_click(i: usize, k: usize) {
    let Some(Some((id, item))) = with(|a| {
        let c = a.req.controls.get_mut(i)?;
        if c.state & proto::CDCS_ENABLED == 0 {
            return None;
        }
        let item = c.items.get(k)?.0;
        c.selected = Some(item);
        InvalidateRect(a.hwnd, null(), 0);
        Some((c.id, item))
    }) else {
        return;
    };
    event(&["item", &id.to_string(), &item.to_string()]);
}

/// Right click in the list: the shared WinRust menu with the shell's own items for the selection (or the folder).
unsafe fn context_menu(row: Option<usize>) {
    let Some((hwnd, dir, paths)) = with(|a| {
        if let Some(r) = row {
            if !a.sel.contains(&r) {
                a.sel = vec![r];
                a.focus = Some(r);
                a.anchor = Some(r);
            }
        }
        InvalidateRect(a.hwnd, null(), 0);
        let paths: Vec<PathBuf> = if row.is_some() { a.sel.iter().filter_map(|&p| a.entry(p).map(|e| e.path.clone())).collect() } else { vec![] };
        (a.hwnd, a.dir.clone(), paths)
    }) else {
        return;
    };
    let mut m = Menu::new();
    if paths.is_empty() {
        if dir.as_os_str().is_empty() {
            return;
        }
        m.item(1, "\u{E8F4}", t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹"));
        m.item(2, "\u{E72C}", t!("Обновить", "Refresh", ja: "最新の情報に更新", pt: "Atualizar", zh: "刷新")).hint("F5");
        if let Some(sh) = Shell::background(hwnd, &dir) {
            m.sep();
            m.shell(sh);
            m.hide_verbs(&["newfolder"]);
        }
    } else {
        selection_changed();
        if let Some(sh) = Shell::items(hwnd, &paths) {
            m.shell(sh);
        }
    }
    match wm::popup(hwnd, m, At::Cursor) {
        Pick::Item(1) => new_folder(),
        Pick::Item(2) | Pick::Ran(_) => refresh(),
        _ => {}
    }
}

unsafe fn new_folder() {
    let Some(dir) = with(|a| a.dir.clone()) else { return };
    if dir.as_os_str().is_empty() {
        return;
    }
    let base = t!("Новая папка", "New folder", ja: "新しいフォルダー", pt: "Nova pasta", zh: "新建文件夹");
    let mut p = dir.join(base);
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n})"));
        n += 1;
    }
    if std::fs::create_dir(&p).is_err() {
        return ask(&tf!("Не удалось создать папку в {}.", "Could not make a folder in {}.", dir.display()), t!("ОК", "OK"), None, Then::Nothing);
    }
    refresh();
    with(|a| {
        if let Some(pos) = (0..a.rows.len()).find(|&r| a.entry(r).is_some_and(|e| e.path == p)) {
            a.sel = vec![pos];
            a.focus = Some(pos);
            reveal(a, pos);
        }
        InvalidateRect(a.hwnd, null(), 0);
    });
}

// ---------------------------------------------------------------- input

fn hit_at(a: &App, x: i32, y: i32) -> Hit {
    if let Some(cf) = &a.confirm {
        let _ = cf;
        return a.hits.iter().find(|(r, h)| matches!(h, Hit::Yes | Hit::No) && inside(r, x, y)).map_or(Hit::None, |x| x.1);
    }
    if let Some((_, h)) = a.hits.iter().find(|(r, _)| inside(r, x, y)) {
        return *h;
    }
    let rr = a.rows_rc;
    if x >= rr.right && x < rr.right + a.sc(SB_W) && y >= rr.top && y < rr.bottom {
        return Hit::Track;
    }
    if inside(&rr, x, y) {
        for pos in 0..a.rows.len() {
            let r = row_rect(a, pos);
            if inside(&r, x, y) {
                if a.boxes && a.multi() && inside(&checkbox_rect(a, pos), x, y) {
                    return Hit::Check(pos);
                }
                return Hit::Row(pos);
            }
        }
        return Hit::ListBlank;
    }
    Hit::None
}

unsafe fn click_row(pos: usize, ctrl: bool, shift: bool) {
    let dbl = with(|a| {
        let t = GetTickCount();
        let dbl = a.last_click.0 == Some(pos) && t.wrapping_sub(a.last_click.1) < GetDoubleClickTime();
        a.last_click = (Some(pos), t);
        if a.multi() && shift {
            let from = a.anchor.unwrap_or(pos);
            let (lo, hi) = (from.min(pos), from.max(pos));
            a.sel = (lo..=hi).collect();
        } else if a.multi() && ctrl {
            if let Some(i) = a.sel.iter().position(|&s| s == pos) {
                a.sel.remove(i);
            } else {
                a.sel.push(pos);
            }
            a.anchor = Some(pos);
        } else {
            a.sel = vec![pos];
            a.anchor = Some(pos);
        }
        a.focus = Some(pos);
        dbl && !ctrl && !shift
    })
    .unwrap_or(false);
    if dbl {
        open_row(pos);
    } else {
        selection_changed();
    }
}

/// Double click / Enter on a row: a folder opens, a file is the answer.
unsafe fn open_row(pos: usize) {
    let Some((path, dir, kind)) = with(|a| a.entry(pos).map(|e| (e.path.clone(), e.dir, a.req.kind))).flatten() else { return };
    if dir {
        // the name typed so far stays (his ui kit 5 test: it was blanked); in folder mode the box held this folder's name
        if kind == Kind::Folder {
            SetWindowTextW(with(|a| a.name).unwrap_or(null_mut()), w("").as_ptr());
        }
        navigate(path, true);
    } else if kind != Kind::Folder {
        SetWindowTextW(with(|a| a.name).unwrap_or(null_mut()), w(&files::name_of(&path)).as_ptr());
        ok();
    }
}

unsafe fn key_list(vk: u16) -> bool {
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    let (page, cols) = with(|a| ((((a.rows_rc.bottom - a.rows_rc.top) / row_h(a)).max(1) * view_cols(a)) as usize, view_cols(a) as usize)).unwrap_or((10, 1));
    let n = with(|a| a.rows.len()).unwrap_or(0);
    let mv = |to: usize| {
        with(|a| {
            if a.multi() && shift {
                let from = a.anchor.unwrap_or(to);
                a.sel = (from.min(to)..=from.max(to)).collect();
            } else {
                a.sel = vec![to];
                a.anchor = Some(to);
            }
            a.focus = Some(to);
            reveal(a, to);
        });
    };
    let cur = with(|a| a.focus).flatten();
    match vk {
        VK_DOWN | VK_UP | VK_LEFT | VK_RIGHT | VK_NEXT | VK_PRIOR | VK_HOME | VK_END if n > 0 => {
            let c = cur.unwrap_or(0);
            let to = match vk {
                VK_DOWN => if cur.is_none() { 0 } else { (c + cols).min(n - 1) },
                VK_UP => c.saturating_sub(cols),
                VK_LEFT => c.saturating_sub(1),
                VK_RIGHT => (c + 1).min(n - 1),
                VK_NEXT => (c + page).min(n - 1),
                VK_PRIOR => c.saturating_sub(page),
                VK_HOME => 0,
                _ => n - 1,
            };
            mv(to);
            selection_changed();
        }
        VK_RETURN => {
            if let Some(c) = cur {
                open_row(c);
            } else {
                ok();
            }
        }
        VK_BACK => go_up(),
        VK_F5 => refresh(),
        0x41 if ctrl => {
            with(|a| {
                if a.multi() {
                    a.sel = (0..a.rows.len()).collect();
                }
            });
            selection_changed();
        }
        _ => return false,
    }
    with(|a| InvalidateRect(a.hwnd, null(), 0));
    true
}

/// Letters typed in the list jump to the first name that starts with them.
unsafe fn type_ahead(c: char) {
    let pos = with(|a| {
        let t = GetTickCount();
        if t.wrapping_sub(a.type_ahead.1) > 900 {
            a.type_ahead.0.clear();
        }
        a.type_ahead.1 = t;
        a.type_ahead.0.extend(c.to_lowercase());
        let q = a.type_ahead.0.clone();
        (0..a.rows.len()).find(|&r| a.entry(r).is_some_and(|e| e.name.to_lowercase().starts_with(&q)))
    })
    .flatten();
    if let Some(p) = pos {
        with(|a| {
            a.sel = vec![p];
            a.focus = Some(p);
            a.anchor = Some(p);
            reveal(a, p);
        });
        selection_changed();
    }
}

/// Keys before they reach a window (like IsDialogMessage): Enter, Esc, Tab between the boxes and the list.
pub unsafe fn pre_translate(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return false;
    }
    let vk = msg.wParam as u16;
    let Some((hwnd, addr, find, name, edits, confirm)) = with(|a| (a.hwnd, a.addr, a.find, a.name, a.req.controls.iter().filter(|c| !c.edit.is_null()).map(|c| c.edit).collect::<Vec<_>>(), a.confirm.is_some())) else { return false };
    // keys go to the window with the focus: the message's own window says which box they are for
    let focus = if msg.hwnd.is_null() { GetFocus() } else { msg.hwnd };
    let alt = msg.message == WM_SYSKEYDOWN;
    if confirm {
        match vk {
            VK_RETURN => confirm_answer(true),
            VK_ESCAPE => confirm_answer(false),
            _ => {}
        }
        return true;
    }
    match vk {
        VK_ESCAPE => {
            finish(None);
            return true;
        }
        VK_TAB => {
            let mut order = vec![addr, find, hwnd, name];
            order.extend(edits);
            let i = order.iter().position(|&h| h == focus).unwrap_or(2);
            let n = order.len();
            let next = if GetKeyState(VK_SHIFT as i32) < 0 { (i + n - 1) % n } else { (i + 1) % n };
            SetFocus(order[next]);
            if order[next] != hwnd {
                SendMessageW(order[next], EM_SETSEL, 0, -1);
            }
            InvalidateRect(hwnd, null(), 0);
            return true;
        }
        VK_RETURN if focus == addr => {
            let t = files::expand(edit_text(addr).trim());
            let p = PathBuf::from(&t);
            if p.is_dir() {
                navigate(p, true);
                SetFocus(hwnd);
            } else if p.is_file() {
                if let Some(d) = p.parent() {
                    navigate(d.to_path_buf(), true);
                }
                SetWindowTextW(name, w(&files::name_of(&p)).as_ptr());
                SetFocus(name);
            } else {
                ask(&tf!("Не удаётся найти «{}».", "Windows can't find \"{}\". Check the spelling and try again.", t), t!("ОК", "OK"), None, Then::Nothing);
            }
            return true;
        }
        VK_RETURN if focus == name || focus == find => {
            ok();
            return true;
        }
        VK_LEFT | VK_RIGHT | VK_UP if alt => {
            match vk {
                VK_LEFT => history(true),
                VK_RIGHT => history(false),
                _ => go_up(),
            }
            return true;
        }
        0x44 if alt => {
            SetFocus(addr);
            SendMessageW(addr, EM_SETSEL, 0, -1);
            return true;
        }
        0x4C | 0x46 if GetKeyState(VK_CONTROL as i32) < 0 => {
            let to = if vk == 0x4C { addr } else { find };
            SetFocus(to);
            SendMessageW(to, EM_SETSEL, 0, -1);
            return true;
        }
        _ => {}
    }
    false
}

unsafe fn history(back: bool) {
    let target = with(|a| {
        let from = if back { a.back.pop() } else { a.fwd.pop() }?;
        let cur = std::mem::replace(&mut a.dir, from.clone());
        if back { a.fwd.push(cur) } else { a.back.push(cur) }
        Some(from)
    })
    .flatten();
    if let Some(t) = target {
        navigate(t, false);
    }
}

unsafe fn confirm_answer(yes: bool) {
    let Some(Some(cf)) = with(|a| {
        let c = a.confirm.take();
        layout(a);
        InvalidateRect(a.hwnd, null(), 0);
        c
    }) else {
        return;
    };
    if yes {
        if let Then::Overwrite(p) = cf.then {
            accept(p);
        }
    }
}

unsafe fn mouse_down(x: i32, y: i32, right: bool) {
    let Some(h) = with(|a| hit_at(a, x, y)) else { return };
    let (ctrl, shift) = (GetKeyState(VK_CONTROL as i32) < 0, GetKeyState(VK_SHIFT as i32) < 0);
    if !right {
        // the list keeps the keyboard unless a box was clicked
        if matches!(h, Hit::Row(_) | Hit::Check(_) | Hit::ListBlank | Hit::Head(_) | Hit::Place(_) | Hit::Track) {
            if let Some(hw) = with(|a| a.hwnd) {
                SetFocus(hw);
            }
        }
    }
    match h {
        Hit::Row(pos) if right => context_menu(Some(pos)),
        Hit::ListBlank if right => context_menu(None),
        Hit::Row(_) | Hit::ListBlank => {
            // a touch drag scrolls instead of selecting: decided on release / when moving
            with(|a| {
                a.list_drag = Some((y, a.scroll, false));
                SetCapture(a.hwnd);
            });
            if let Hit::Row(pos) = h {
                PRESS_ROW.set(Some((pos, ctrl, shift)));
            } else {
                PRESS_ROW.set(None);
            }
        }
        Hit::Track => {
            with(|a| {
                // a click on the track jumps there, then the thumb follows the pointer
                let rr = a.rows_rc;
                let total = content_h(a);
                let view = rr.bottom - rr.top;
                if total > view {
                    a.scroll = ((y - rr.top) as i64 * (total - view) as i64 / view.max(1) as i64) as i32;
                    clamp_scroll(a);
                }
                a.sb_drag = Some((y, a.scroll));
                SetCapture(a.hwnd);
                InvalidateRect(a.hwnd, null(), 0);
            });
        }
        _ => {
            PRESSED.set(h);
        }
    }
}

thread_local! {
    static PRESSED: Cell<Hit> = const { Cell::new(Hit::None) };
    static PRESS_ROW: Cell<Option<(usize, bool, bool)>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListRelease {
    ClickRow { pos: usize, ctrl: bool, shift: bool },
    ClearBlank,
    NoClick,
}

/// Pure decision for a left-button release after a row/list drag or scrollbar drag started on mouse-down.
/// A row tap (finger or mouse never exceeded slop) clicks its row; blank release clears selection; a dragged
/// finger or scrollbar drag never clicks. Consumed before ReleaseCapture so synchronous WM_CAPTURECHANGED cannot
/// eat the pending press.
fn list_release_action(d: Option<(i32, i32, bool)>, press_row: Option<(usize, bool, bool)>) -> ListRelease {
    match d {
        Some((_, _, false)) => match press_row {
            Some((pos, ctrl, shift)) => ListRelease::ClickRow { pos, ctrl, shift },
            None => ListRelease::ClearBlank,
        },
        _ => ListRelease::NoClick,
    }
}

unsafe fn mouse_up(x: i32, y: i32) {
    let drag = with(|a| (a.list_drag.take(), a.sb_drag.take())).unwrap_or((None, None));
    if drag.0.is_some() || drag.1.is_some() {
        // Consume the press BEFORE ReleaseCapture: ReleaseCapture delivers WM_CAPTURECHANGED synchronously.
        let row_press = PRESS_ROW.take();
        if let Some(h) = with(|a| a.hwnd) {
            if !h.is_null() && GetCapture() == h {
                ReleaseCapture();
            }
        }
        match list_release_action(drag.0, row_press) {
            ListRelease::ClickRow { pos, ctrl, shift } => click_row(pos, ctrl, shift),
            ListRelease::ClearBlank => {
                with(|a| {
                    a.sel.clear();
                    a.focus = None;
                    InvalidateRect(a.hwnd, null(), 0);
                });
                event(&["selchange"]);
            }
            ListRelease::NoClick => {}
        }
        return;
    }
    let pressed = PRESSED.replace(Hit::None);
    let Some(h) = with(|a| hit_at(a, x, y)) else { return };
    if h != pressed {
        return;
    }
    match h {
        Hit::Close | Hit::Cancel => finish(None),
        Hit::WindowsDialog => fallback_windows(),
        Hit::Ok => ok(),
        Hit::Back => history(true),
        Hit::Fwd => history(false),
        Hit::Up => go_up(),
        Hit::NewFolder => new_folder(),
        Hit::ViewMenu => view_menu(),
        Hit::Check(pos) => {
            with(|a| {
                if let Some(i) = a.sel.iter().position(|&p| p == pos) {
                    a.sel.remove(i);
                } else {
                    a.sel.push(pos);
                }
                a.focus = Some(pos);
                a.anchor = Some(pos);
            });
            selection_changed();
        }
        Hit::Place(i) => {
            if let Some(p) = with(|a| a.places.get(i).map(|p| p.path.clone())).flatten() {
                navigate(p, true);
            }
        }
        Hit::Head(c) => with(|a| {
            if a.sort_col == c {
                a.sort_asc = !a.sort_asc;
            } else {
                a.sort_col = c;
                a.sort_asc = c == 0; // dates and sizes: newest / biggest first
            }
            sort_rows(a);
            InvalidateRect(a.hwnd, null(), 0);
        })
        .unwrap_or(()),
        Hit::Type => type_menu(),
        Hit::Ctl(i) => ctl_click(i),
        Hit::Radio(i, k) => radio_click(i, k),
        Hit::Yes => confirm_answer(true),
        Hit::No => confirm_answer(false),
        _ => {}
    }
}

unsafe fn mouse_move(x: i32, y: i32) {
    with(|a| {
        if let Some((y0, s0)) = a.sb_drag {
            let rr = a.rows_rc;
            let total = content_h(a);
            let view = rr.bottom - rr.top;
            if total > view {
                a.scroll = s0 + ((y - y0) as i64 * total as i64 / view.max(1) as i64) as i32;
                clamp_scroll(a);
                InvalidateRect(a.hwnd, null(), 0);
            }
            return;
        }
        if let Some((y0, s0, dragged)) = a.list_drag {
            if dragged || (y - y0).abs() > a.sc(10) {
                a.list_drag = Some((y0, s0, true));
                a.scroll = s0 - (y - y0);
                clamp_scroll(a);
                InvalidateRect(a.hwnd, null(), 0);
            }
            return;
        }
        let h = hit_at(a, x, y);
        if h != a.hot {
            a.hot = h;
            InvalidateRect(a.hwnd, null(), 0);
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: a.hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
        }
    });
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp & 0xFFFF) as u16 as i16 as i32;
    let y = ((lp >> 16) & 0xFFFF) as u16 as i16 as i32;
    match m {
        WM_NCCALCSIZE => 0, // the whole window is ours: no Windows frame (both wp == 0 and wp != 0)
        WM_NCPAINT => 0,
        WM_NCACTIVATE => if IsIconic(h) != 0 { DefWindowProcW(h, m, wp, lp) } else { 1 },
        WM_NCHITTEST => {
            let mut p = POINT { x, y };
            ScreenToClient(h, &mut p);
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            let e = with(|a| a.sc(EDGE)).unwrap_or(6);
            let (l, t, rr, b) = (p.x < e, p.y < e, p.x >= r.right - e, p.y >= r.bottom - e);
            let code = match (l, t, rr, b) {
                (true, true, _, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, _, true, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, _, true, _) => HTRIGHT,
                (_, true, ..) => HTTOP,
                (.., true) => HTBOTTOM,
                _ => {
                    let hit = with(|a| if a.confirm.is_none() { hit_at(a, p.x, p.y) } else { Hit::None }).unwrap_or(Hit::None);
                    if hit == Hit::Caption { HTCAPTION } else { HTCLIENT }
                }
            };
            code as isize
        }
        WM_GETMINMAXINFO => {
            let mi = &mut *(lp as *mut MINMAXINFO);
            let s = with(|a| a.scale).unwrap_or(1.0);
            mi.ptMinTrackSize = POINT { x: (680.0 * s) as i32, y: (460.0 * s) as i32 };
            0
        }
        WM_SIZE => {
            // winrust-rt: WinRust's live blur: a resize outside a drag (maximise, restore, snap) is captured at once
            if with(|a| a.own_glass).unwrap_or(false) && DRAG_ORIGIN.get().is_none() {
                winrust_common::backdrop::live_capture(h);
            }
            with(|a| {
                layout(a);
                round_window(a);
                if a.glass {
                    winrust_common::glass::bands(h, glass_bands(a)); // winrust-rt: the bands follow the layout
                }
                InvalidateRect(h, null(), 0);
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_ENTERSIZEMOVE => {
            let mut origin = POINT::default();
            if ClientToScreen(h, &mut origin) != 0 { DRAG_ORIGIN.set(Some((origin.x, origin.y))); }
            DefWindowProcW(h, m, wp, lp)
        }
        // winrust-rt: WinRust's own blur shows the wallpaper under the window: moved, another part
        WM_MOVE => {
            if DRAG_ORIGIN.get().is_none() && with(|a| a.own_glass).unwrap_or(false) && winrust_common::backdrop::repaint_on_move() {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        // winrust-rt: WinRust's live blur (a capture of what is behind): taken again once the move ends, not on every step
        WM_EXITSIZEMOVE => {
            DRAG_ORIGIN.set(None);
            if with(|a| a.own_glass).unwrap_or(false) {
                winrust_common::backdrop::live_capture(h);
            }
            RedrawWindow(h, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
            DefWindowProcW(h, m, wp, lp)
        }
        WM_PRINTCLIENT => {
            // PrintWindow (tests): the same picture into the DC it hands over
            APP.with(|c| {
                if let Ok(a) = c.try_borrow() {
                    if let Some(a) = a.as_ref() {
                        paint(a, wp as HDC);
                    }
                }
            });
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            APP.with(|c| {
                if let Ok(a) = c.try_borrow() {
                    if let Some(a) = a.as_ref() {
                        paint(a, dc);
                    }
                }
            });
            EndPaint(h, &ps);
            0
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            SetTextColor(dc, pal().text);
            SetBkColor(dc, pill());
            with(|a| a.pill_brush as isize).unwrap_or(0)
        }
        WM_COMMAND => {
            let code = (wp >> 16) as u32;
            if code == EN_CHANGE {
                let ctl = lp as HWND;
                let is_find = with(|a| a.find == ctl).unwrap_or(false);
                if is_find {
                    with(|a| {
                        a.search = edit_text(a.find);
                        sort_rows(a);
                        a.scroll = 0;
                        InvalidateRect(a.hwnd, null(), 0);
                    });
                }
            } else if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                if code == EN_SETFOCUS { winrust_common::touch::field_focus(); }
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            InvalidateRect(h, null(), 0);
            0
        }
        WM_CAPTURECHANGED => {
            // Leftover drags only: normal button release already consumed list_drag / PRESS_ROW before ReleaseCapture.
            let dirty = with(|a| {
                let had = a.list_drag.is_some() || a.sb_drag.is_some();
                a.list_drag = None;
                a.sb_drag = None;
                had
            }).unwrap_or(false);
            let had_p = PRESSED.replace(Hit::None) != Hit::None || PRESS_ROW.take().is_some();
            if dirty || had_p {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_CANCELMODE => {
            with(|a| {
                a.list_drag = None;
                a.sb_drag = None;
                a.hot = Hit::None;
            });
            PRESSED.set(Hit::None);
            PRESS_ROW.set(None);
            if GetCapture() == h {
                ReleaseCapture();
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            mouse_move(x, y);
            0
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with(|a| {
                if std::mem::replace(&mut a.hot, Hit::None) != Hit::None {
                    InvalidateRect(h, null(), 0);
                }
            });
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            mouse_down(x, y, false);
            0
        }
        WM_RBUTTONDOWN => 0,
        WM_RBUTTONUP => {
            mouse_down(x, y, true);
            0
        }
        WM_LBUTTONUP => {
            mouse_up(x, y);
            0
        }
        WM_MOUSEWHEEL => {
            let d = ((wp >> 16) & 0xFFFF) as u16 as i16 as i32;
            with(|a| {
                a.scroll -= d * row_h(a) * 3 / 120;
                clamp_scroll(a);
                InvalidateRect(h, null(), 0);
            });
            0
        }
        WM_KEYDOWN => {
            if !key_list(wp as u16) {
                return DefWindowProcW(h, m, wp, lp);
            }
            0
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp as u32).filter(|c| !c.is_control()) {
                type_ahead(c);
            }
            0
        }
        WM_CONTEXTMENU if lp == -1 => {
            let f = with(|a| a.focus).flatten();
            context_menu(f);
            0
        }
        WM_COPYDATA => {
            let cds = &*(lp as *const COPYDATASTRUCT);
            let t = if cds.lpData.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2)) };
            match cds.dwData {
                proto::MSG_REQUEST => REQUEST.with_borrow_mut(|r| *r = Some(t)),
                proto::MSG_STATE => queue_state(t),
                _ => {}
            }
            1
        }
        WM_TIMER if wp == 1 => {
            // the program went away (crashed, killed): nobody waits for an answer
            if let Some(p) = with(|a| a.proxy) {
                if !p.is_null() && IsWindow(p) == 0 {
                    with(|a| a.finished = true);
                    DestroyWindow(h);
                }
            }
            0
        }
        WM_CLOSE => {
            finish(None);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Rounded corners: Windows 11 does them itself, before that a window region.
unsafe fn round_window(a: &App) {
    let pref: i32 = if style::style().square() { 1 } else { 2 };
    if DwmSetWindowAttribute(a.hwnd, 33, &pref as *const i32 as _, 4) >= 0 {
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(a.hwnd, &mut r);
    let d = if style::style().square() { 0 } else { a.sc(16) };
    SetWindowRgn(a.hwnd, if d > 0 { CreateRoundRectRgn(0, 0, r.right - r.left + 1, r.bottom - r.top + 1, d, d) } else { null_mut() }, 1);
}

pub fn take_request() -> Option<String> {
    REQUEST.with_borrow_mut(|r| r.take())
}

fn offscreen() -> bool {
    std::env::var_os("WINRUST_PICKER_OFFSCREEN").is_some()
}

/// Registers the class and makes the (hidden) window: it has to exist before the proxy can send the request.
pub unsafe fn create_window() -> HWND {
    let cls = w("WinRustPicker");
    let wc = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: GetModuleHandleW(null()),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: cls.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc);
    CreateWindowExW(WS_EX_APPWINDOW | if offscreen() { WS_EX_NOACTIVATE } else { 0 }, cls.as_ptr(), w("").as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 0, 0, 100, 100, null_mut(), null_mut(), GetModuleHandleW(null()), null())
}

unsafe fn make_edit(parent: HWND, text: &str, font: HFONT) -> HWND {
    let e = CreateWindowExW(0, w("EDIT").as_ptr(), w(text).as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, parent, null_mut(), GetModuleHandleW(null()), null());
    SendMessageW(e, WM_SETFONT, font as usize, 1);
    e
}

/// Fills the window from the request and shows it, centred on the program's window.
pub unsafe fn show(hwnd: HWND, mut req: Req, proxy: HWND) {
    let dc = GetDC(null_mut());
    let scale = GetDeviceCaps(dc, LOGPIXELSY as _) as f32 / 96.0;
    ReleaseDC(null_mut(), dc);
    let px = |v: i32| (v as f32 * scale).round() as i32;
    let font = |size: i32, weight: i32, face: &str| CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr());
    let fonts = Fonts {
        text: font(14, 400, style::ui_face()),
        small: font(13, 400, style::ui_face()),
        bold: font(14, 600, style::ui_face()),
        glyph: font(15, 400, style::icon_face()),
        title: font(15, 600, style::ui_face()),
    };
    // the owner: the program's window, so the picker stays above it
    if !req.owner.is_null() && IsWindow(req.owner) != 0 {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, req.owner as isize);
    }
    let addr = make_edit(hwnd, "", fonts.text);
    let find = make_edit(hwnd, "", fonts.text);
    // the search box's hint, drawn by the edit itself (comctl32 6): "Search"
    let cue = w(t!("Поиск", "Search", ja: "検索", pt: "Pesquisar", zh: "搜索"));
    SendMessageW(find, 0x1501, 1, cue.as_ptr() as isize); // EM_SETCUEBANNER, shown while focused too
    let name_text = req.name.clone();
    let name = make_edit(hwnd, &name_text, fonts.text);
    for c in req.controls.iter_mut() {
        if c.kind == proto::CTL_EDIT {
            c.edit = make_edit(hwnd, &c.text.clone(), fonts.text);
        }
    }
    let top: Vec<PathBuf> = req.places.iter().filter(|p| p.1).map(|p| p.0.clone()).collect();
    let bottom: Vec<PathBuf> = req.places.iter().filter(|p| !p.1).map(|p| p.0.clone()).collect();
    let start = req.folder.clone().filter(|p| p.is_dir()).or_else(|| last_folder(&req.app)).or(req.default_folder.clone().filter(|p| p.is_dir())).or_else(|| files::known(&windows_sys::Win32::UI::Shell::FOLDERID_Documents)).unwrap_or_default();
    let filter = req.filter_index.min(req.filters.len().saturating_sub(1));
    APP.with(|c| {
        *c.borrow_mut() = Some(App {
            req,
            proxy,
            hwnd,
            dir: PathBuf::new(),
            back: vec![],
            fwd: vec![],
            all: vec![],
            rows: vec![],
            sel: vec![],
            focus: None,
            anchor: None,
            scroll: 0,
            view: view_choice().0,
            boxes: view_choice().1,
            sort_col: 0,
            sort_asc: true,
            places: files::places(&top, &bottom),
            filter,
            search: String::new(),
            hot: Hit::None,
            addr,
            find,
            name,
            hits: vec![],
            rows_rc: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            confirm: None,
            scale,
            fonts,
            pill_brush: CreateSolidBrush(pill()),
            sb_drag: None,
            list_drag: None,
            type_ahead: (String::new(), 0),
            last_click: (None, 0),
            loading_error: None,
            finished: false,
            own_glass: false,
            glass: false,
        })
    });
    // size: about 920 x 600 at 100 %, at most 95 % of the monitor; centred on the program's window, inside the work area
    // when it fits there. The monitor and not only its work area decides the size: his ui kit 5 shot showed a 900 x 825
    // picker on a 1920 x 1080 screen (the work area must have been about 947 x 868 after the bar had crashed)
    let owner = with(|a| a.req.owner).unwrap_or(null_mut());
    let mut work: RECT = std::mem::zeroed();
    let mut screen: RECT = std::mem::zeroed();
    let mon = if owner.is_null() { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) } else { MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST) };
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        work = mi.rcWork;
        screen = mi.rcMonitor;
    }
    let (ww, wh) = (px(920).min((screen.right - screen.left) * 95 / 100), px(600).min((screen.bottom - screen.top) * 95 / 100));
    if work.right - work.left < ww || work.bottom - work.top < wh {
        work = screen; // the window does not fit the work area: the whole monitor then
    }
    let mut center = POINT { x: (work.left + work.right) / 2, y: (work.top + work.bottom) / 2 };
    if !owner.is_null() {
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(owner, &mut r) != 0 && IsIconic(owner) == 0 {
            center = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        }
    }
    let x = (center.x - ww / 2).clamp(work.left, (work.right - ww).max(work.left));
    let y = (center.y - wh / 2).clamp(work.top, (work.bottom - wh).max(work.top));
    let title = with(|a| title_text(a)).unwrap_or_default();
    SetWindowTextW(hwnd, w(&title).as_ptr());
    // Topmost so the picker never lands below a topmost 8.1 Start (also when the owner is gone or non-topmost).
    SetWindowPos(hwnd, if offscreen() { null_mut() } else { HWND_TOPMOST }, if offscreen() { -20000 } else { x }, y, ww, wh, (if offscreen() { SWP_NOZORDER } else { 0 }) | SWP_FRAMECHANGED | if offscreen() { SWP_NOACTIVATE } else { 0 });
    // Suppress stock DWM non-client frame on Win11 (matching Settings, Explorer, and Task Manager) so Blur/Acrylic/Mica composites cleanly.
    if winrust_common::glass::build() >= 22000 {
        let policy: i32 = 1; // DWMNCRP_DISABLED
        let _ = DwmSetWindowAttribute(hwnd, 2 /* DWMWA_NCRENDERING_POLICY */, &policy as *const i32 as _, 4);
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    let dark: i32 = (!style::style().light()) as i32;
    let _ = DwmSetWindowAttribute(hwnd, 20 /* DWMWA_USE_IMMERSIVE_DARK_MODE */, &dark as *const i32 as _, 4);
    navigate(start, false);
    with(|a| {
        layout(a);
        round_window(a);
    });
    // winrust-rt: the chosen glass, like the other WinRust windows (Hamed after ui kit 11: the blur on the whole ui);
    // Windows' blur drawn per pixel in bands, so text and the edit boxes stay solid (after ui kit 13)
    let native_blur = winrust_common::glass::effective().dwm();
    let edits_isolated = !native_blur || with(|a| {
        [a.addr, a.find, a.name].into_iter().chain(a.req.controls.iter().map(|control| control.edit))
            .filter(|edit| !edit.is_null()).fold(true, |ok, edit| {
                let style = GetWindowLongW(edit, GWL_EXSTYLE);
                SetWindowLongW(edit, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
                let layered = SetLayeredWindowAttributes(edit, 0, 255, LWA_ALPHA) != 0;
                if !layered { SetWindowLongW(edit, GWL_EXSTYLE, style); }
                ok && layered
            })
    }).unwrap_or(false);
    let look = winrust_common::glass::window_look(hwnd, pal().bg, !edits_isolated);
    with(|a| {
        a.own_glass = look == winrust_common::glass::Look::Own;
        a.glass = look == winrust_common::glass::Look::Glass;
        if a.glass {
            winrust_common::glass::bands(hwnd, glass_bands(a));
        }
    });
    winrust_common::backdrop::live_capture(hwnd); // WinRust's live blur: what is behind it (it shows next)
    if offscreen() {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 1000, None);
        return;
    }
    ShowWindow(hwnd, SW_SHOW);
    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    SetForegroundWindow(hwnd);
    // focus: the name box in Save mode (the name is selected for typing over), the list otherwise
    let kind = with(|a| a.req.kind).unwrap_or(Kind::Open);
    if kind == Kind::Save && !name_text.contains(['*', '?']) {
        SetFocus(name);
        // select the name without its extension, as Windows does
        let stem = Path::new(&name_text).file_stem().map_or(0, |s| s.to_string_lossy().encode_utf16().count());
        SendMessageW(name, EM_SETSEL, 0, stem as isize);
    } else {
        SetFocus(hwnd);
    }
    SetTimer(hwnd, 1, 1000, None);
}

#[cfg(test)]
mod touch_and_click_tests {
    use super::*;

    #[test]
    fn row_tap_clicks_only_when_press_row_survives_until_release() {
        // Normal button release: mouse_up takes list_drag and PRESS_ROW before ReleaseCapture.
        let r = list_release_action(Some((400, 200, false)), Some((3, false, false)));
        assert_eq!(r, ListRelease::ClickRow { pos: 3, ctrl: false, shift: false });
    }

    #[test]
    fn drag_or_scrollbar_release_never_clicks_a_row() {
        // Finger dragged past slop: no click even though PRESS_ROW was still Some.
        assert_eq!(list_release_action(Some((400, 200, true)), Some((3, false, false))), ListRelease::NoClick);
        // Scrollbar thumb drag only: d is None.
        assert_eq!(list_release_action(None, None), ListRelease::NoClick);
    }

    #[test]
    fn genuine_mid_press_capture_loss_clears_press_row_so_release_cannot_click() {
        // Simulate capture lost mid-press BEFORE mouse_up: WM_CAPTURECHANGED clears PRESS_ROW, then mouse_up runs.
        PRESS_ROW.set(Some((5, false, false)));
        PRESS_ROW.set(None); // what WM_CAPTURECHANGED does
        let row_press = PRESS_ROW.take();
        assert_eq!(list_release_action(Some((400, 200, false)), row_press), ListRelease::ClearBlank);
        assert_eq!(PRESS_ROW.take(), None);
    }
}
