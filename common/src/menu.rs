//! The WinRust context menu: one look in every program (the style's palette, font and corners, dark or light), drawn in
//! our own popup windows. Windows 10 15035 and RT 8.1 have no dark mode for Win32 menus (that came with 1809), so the
//! system menu would stay white; this one never uses it.
//!
//! - Our own rows (glyph, label, shortcut hint, check / radio mark, red "danger" rows, headers, submenus) and the Windows
//!   shell's rows next to them (`Shell`): Open with, Send to, New and the entries installed apps add, with their icons
//!   (the 32-bit bitmaps 7-Zip and Notepad++ hand over, check-mark bitmaps, owner-drawn icons) and their submenus, which
//!   fill themselves when opened (some, like Send to, a moment later: an open shell submenu is read again for a while).
//! - Keyboard: arrows, Home / End, Enter / Space, Esc / Left closes a submenu, Right opens one, access keys (the letter
//!   after '&', else the first letter), Alt or F10 closes. Access keys are underlined once a key was pressed.
//! - Touch: opened by touch or pen the rows are taller; a tap opens a submenu (no hover there); a long menu scrolls by
//!   dragging, with the wheel or with the arrows at its ends.
//! - `popup` is modal like TrackPopupMenu: it returns what was picked. A picked shell command runs right away (Pick::Ran),
//!   unless the caller asked to handle that verb itself (Pick::Verb). `track` is a drop-in for TrackPopupMenu
//!   (TPM_RETURNCMD) on a menu built with AppendMenu / InsertMenuItem.
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(unsafe_op_in_unsafe_fn)]
use crate::style::{self, pal};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::DwmSetWindowAttribute,
        Gdi::*,
        GdiPlus::{
            FillModeAlternate, GdipAddPathArc, GdipAddPathRectangle, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush,
            GdipDeleteGraphics, GdipDeletePath, GdipDeletePen, GdipDrawPath, GdipFillEllipse, GdipFillPath, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdiplusStartup,
            GdiplusStartupInput, GpBrush, GpGraphics, GpPath, GpPen, GpSolidFill, PixelOffsetModeHalf, SmoothingModeAntiAlias, UnitPixel,
        },
    },
    System::{LibraryLoader::*, SystemInformation::GetTickCount64, Threading::GetCurrentThreadId},
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODA_DRAWENTIRE, ODS_DISABLED, ODS_SELECTED, ODT_MENU},
        Input::{GetCurrentInputMessageSource, IMDT_KEYBOARD, IMDT_PEN, IMDT_TOUCH, INPUT_MESSAGE_SOURCE, KeyboardAndMouse::*},
        WindowsAndMessaging::*,
    },
};

mod shell;
pub use shell::Shell;
mod native;
pub use native::{native as native_popup, track_with_icons};

// ---------------------------------------------------------------- the builder

/// What a row shows left of its label.
#[derive(Clone, Copy)]
pub enum Icon {
    None,
    /// A Segoe MDL2 Assets / Segoe Fluent Icons code point (`style::icon_face`).
    Glyph(&'static str),
    /// Drawn at the small icon size; the caller keeps owning it.
    Hicon(HICON),
    /// Drawn as it is (32 bpp: premultiplied alpha, like menu bitmaps); the caller keeps owning it.
    Bitmap(HBITMAP),
    /// A colour sample (COLORREF).
    Swatch(u32),
}

/// One of our rows. Built with `Menu::item` / `Menu::submenu`, then adjusted with the setters.
pub struct Item {
    quick: bool,
    id: u32,
    label: String,
    hint: String,
    icon: Icon,
    check: u8, // 0 none, 1 check mark, 2 radio dot
    disabled: bool,
    bold: bool,
    danger: bool,
    sub: Option<Menu>,
}

impl Item {
    pub fn checked(&mut self, on: bool) -> &mut Self {
        self.check = if on { 1 } else { 0 };
        self
    }
    pub fn radio(&mut self, on: bool) -> &mut Self {
        self.check = if on { 2 } else { 0 };
        self
    }
    pub fn disabled(&mut self, on: bool) -> &mut Self {
        self.disabled = on;
        self
    }
    /// The default action (what a double click does), in bold.
    pub fn bold(&mut self) -> &mut Self {
        self.bold = true;
        self
    }
    /// A destructive action, in red.
    pub fn danger(&mut self) -> &mut Self {
        self.danger = true;
        self
    }
    /// Right-aligned dim text: a shortcut ("Ctrl+C", "Alt+F4").
    pub fn hint(&mut self, h: &str) -> &mut Self {
        self.hint = h.to_string();
        self
    }
    pub fn icon(&mut self, i: Icon) -> &mut Self {
        self.icon = i;
        self
    }
}

enum Entry {
    Item(Item),
    Sep,
    Head(Icon, String, String),
    ShellRows,
    Rows(Vec<Row>), // already read from an HMENU (`track`)
}

/// A menu to show with `popup`.
#[derive(Default)]
pub struct Menu {
    scroll_only: bool,
    entries: Vec<Entry>,
    shell: Option<Shell>,
    hide_verbs: Vec<String>,
    ctxitems_mask: Option<u64>,
    hide_labels: Vec<String>,
    intercept: Vec<String>,
}

impl Menu {
    pub fn new() -> Menu {
        Menu::default()
    }

    /// A row that returns `id` when picked (`glyph` may be "").
    pub fn item(&mut self, id: u32, glyph: &'static str, label: &str) -> &mut Item {
        let icon = if glyph.is_empty() { Icon::None } else { Icon::Glyph(glyph) };
        self.entries.push(Entry::Item(Item { quick: false, id, label: label.to_string(), hint: String::new(), icon, check: 0, disabled: false, bold: false, danger: false, sub: None }));
        match self.entries.last_mut() {
            Some(Entry::Item(i)) => i,
            _ => unreachable!(),
        }
    }

    pub fn quick(&mut self, id: u32, glyph: &'static str, label: &str) {
        self.item(id, glyph, label).quick = true;
    }

    /// A tiled action that opens `sub`, with the same mouse, touch and keyboard behavior as a regular submenu.
    pub fn quick_submenu(&mut self, glyph: &'static str, label: &str, sub: Menu) {
        self.submenu(glyph, label, sub).quick = true;
    }

    pub fn scroll_only(&mut self) {
        self.scroll_only = true;
    }

    /// A row that opens `sub`.
    pub fn submenu(&mut self, glyph: &'static str, label: &str, sub: Menu) -> &mut Item {
        let it = self.item(0, glyph, label);
        it.sub = Some(sub);
        it
    }

    pub fn sep(&mut self) {
        self.entries.push(Entry::Sep);
    }

    /// Removes leading, trailing, and consecutive separators (used after filtering items).
    pub fn clean_seps(&mut self) {
        let mut out = Vec::with_capacity(self.entries.len());
        for e in self.entries.drain(..) {
            if matches!(e, Entry::Sep) {
                if !out.is_empty() && !matches!(out.last(), Some(Entry::Sep)) {
                    out.push(e);
                }
            } else {
                out.push(e);
            }
        }
        while matches!(out.last(), Some(Entry::Sep)) {
            out.pop();
        }
        self.entries = out;
    }

    pub fn has_items(&self) -> bool {
        self.entries.iter().any(|e| !matches!(e, Entry::Sep))
    }

    /// A header row (not pickable): an icon or glyph, a title and a dim subtitle, like the bar's app menus.
    pub fn head(&mut self, icon: Icon, title: &str, subtitle: &str) {
        self.entries.push(Entry::Head(icon, title.to_string(), subtitle.to_string()));
    }

    /// The shell's rows go here (one shell menu per menu; a second call replaces the first).
    pub fn shell(&mut self, sh: Shell) -> &mut Self {
        self.entries.retain(|e| !matches!(e, Entry::ShellRows));
        self.entries.push(Entry::ShellRows);
        self.shell = Some(sh);
        self
    }

    /// Leaves out the shell's rows with these verbs ("open", "runas", "opencontaining"...): ours do the same.
    pub fn hide_verbs(&mut self, verbs: &[&str]) -> &mut Self {
        self.hide_verbs.extend(verbs.iter().map(|v| v.to_ascii_lowercase()));
        self
    }

    pub fn ctxitems_mask(&mut self, mask: u64) {
        self.ctxitems_mask = Some(mask);
    }

    /// Leaves out shell rows with this label (at any depth; '&' and case ignored).
    pub fn hide_label(&mut self, label: &str) -> &mut Self {
        self.hide_labels.push(plain(label).to_lowercase());
        self
    }

    /// A picked shell row with one of these verbs is not run: `popup` returns Pick::Verb and the caller does it.
    pub fn intercept(&mut self, verbs: &[&str]) -> &mut Self {
        self.intercept.extend(verbs.iter().map(|v| v.to_ascii_lowercase()));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Where the menu opens.
#[derive(Clone, Copy)]
pub enum At {
    /// At the pointer.
    Cursor,
    /// At a screen point.
    Point(i32, i32),
    /// At a screen point, opened from the keyboard (Shift+F10, the menu key): first row lit, access keys underlined.
    Keys(i32, i32),
}

/// What `popup` returns.
#[derive(Debug, PartialEq, Eq)]
pub enum Pick {
    /// Closed without a pick.
    None,
    /// One of our rows.
    Item(u32),
    /// A shell row whose verb the caller intercepts (`Menu::intercept`): not run.
    Verb(String),
    /// A shell row: already run; its verb ("" when it has none).
    Ran(String),
}

// ---------------------------------------------------------------- rows (what a popup shows)

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Item,
    Quick,
    Sep,
    Head,
}

#[derive(Clone, Copy)]
enum RIcon {
    None,
    Glyph(&'static str),
    Hicon(HICON),
    Bitmap(HBITMAP), // shell icons: their pixels may arrive a moment later (painted by a background thread)
    Mono(HBITMAP),   // a 1-bit check-mark bitmap: drawn in the text colour
    Swatch(u32),
    Callback { id: u32, data: usize, menu: HMENU }, // HBMMENU_CALLBACK: the shell handler draws it (WM_DRAWITEM)
    Owner { id: u32, data: usize, menu: HMENU, w: i32, h: i32 }, // MFT_OWNERDRAW: the handler draws the whole row
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    None,
    Ours(u32),
    Shell(u32),
}

#[derive(Clone)]
enum Sub {
    None,
    Ours(Vec<Row>),
    Shell(HMENU, u32), // the submenu and its position in the parent HMENU (for WM_INITMENUPOPUP)
}

#[derive(Clone)]
struct Row {
    kind: Kind,
    text: Vec<u16>, // DrawText string: '&' marks the access key, "&&" is one '&'
    sub_text: Vec<u16>,
    hint: Vec<u16>,
    access: u16, // lower-case access key, 0 = none
    icon: RIcon,
    check: u8,
    disabled: bool,
    bold: bool,
    danger: bool,
    act: Act,
    sub: Sub,
}

impl Row {
    fn sep() -> Row {
        Row { kind: Kind::Sep, text: vec![0], sub_text: vec![0], hint: vec![0], access: 0, icon: RIcon::None, check: 0, disabled: true, bold: false, danger: false, act: Act::None, sub: Sub::None }
    }
    /// Can it be lit (keyboard / pointer)?
    fn lit(&self) -> bool {
        matches!(self.kind, Kind::Item | Kind::Quick)
    }
    /// Does it do something when picked?
    fn live(&self) -> bool {
        self.lit() && !self.disabled && (self.act != Act::None || !matches!(self.sub, Sub::None))
    }
    fn label(&self) -> String {
        plain(&String::from_utf16_lossy(&self.text[..self.text.len().saturating_sub(1)]))
    }
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A label without its access key marks.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' {
            if it.peek() == Some(&'&') {
                out.push('&');
                it.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The access key of a DrawText label: the letter after a single '&'.
fn access_of(s: &str) -> u16 {
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' {
            match it.next() {
                Some('&') => continue,
                Some(k) => return k.to_lowercase().next().map_or(0, |l| l as u32 as u16),
                None => break,
            }
        }
    }
    0
}

fn our_rows(m: &Menu, sh: Option<&Shell>, f: &Filters) -> Vec<Row> {
    let mut v = Vec::new();
    for e in &m.entries {
        match e {
            Entry::Sep => v.push(Row::sep()),
            Entry::Head(icon, t, s) => v.push(Row { kind: Kind::Head, text: w(&t.replace('&', "&&")), sub_text: w(s), icon: ricon(*icon), ..Row::sep() }),
            Entry::ShellRows => {
                if let Some(sh) = sh {
                    v.extend(unsafe { shell_rows(sh, sh.hmenu(), f) });
                }
            }
            Entry::Rows(rs) => v.extend(rs.iter().cloned()),
            Entry::Item(i) => {
                let text = i.label.replace('&', "&&");
                v.push(Row {
                    kind: if i.quick { Kind::Quick } else { Kind::Item },
                    access: 0,
                    text: w(&text),
                    sub_text: vec![0],
                    hint: w(&i.hint),
                    icon: ricon(i.icon),
                    check: i.check,
                    disabled: i.disabled,
                    bold: i.bold,
                    danger: i.danger,
                    act: if i.sub.is_some() { Act::None } else { Act::Ours(i.id) },
                    sub: i.sub.as_ref().map_or(Sub::None, |s| Sub::Ours(our_rows(s, sh, f))),
                });
            }
        }
    }
    tidy(v)
}

fn ricon(i: Icon) -> RIcon {
    match i {
        Icon::None => RIcon::None,
        Icon::Glyph(g) => RIcon::Glyph(g),
        Icon::Hicon(h) => RIcon::Hicon(h),
        Icon::Bitmap(b) => unsafe { bitmap_icon(b) },
        Icon::Swatch(c) => RIcon::Swatch(c),
    }
}

/// No separator at either end or twice in a row.
fn tidy(v: Vec<Row>) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::with_capacity(v.len());
    for r in v {
        if r.kind == Kind::Sep && out.last().is_none_or(|l| l.kind == Kind::Sep) {
            continue;
        }
        out.push(r);
    }
    while out.last().is_some_and(|l| l.kind == Kind::Sep) {
        out.pop();
    }
    out
}

fn hidden_shell_verb(filters: &[String], verb: &str) -> bool {
    let verb = verb.to_ascii_lowercase();
    filters.iter().any(|f| f.strip_suffix('*').map_or(verb == *f, |prefix| verb.starts_with(prefix)))
}

struct Filters {
    verbs: Vec<String>,
    labels: Vec<String>,
}

/// Rows of an HMENU: the shell's (`sh` = its handlers) or a plain one built with AppendMenu (`sh` = None).
unsafe fn hmenu_rows(sh: Option<&Shell>, m: HMENU, f: &Filters) -> Vec<Row> {
    let n = GetMenuItemCount(m);
    let mut v = Vec::new();
    for pos in 0..n.max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA | MIIM_BITMAP | MIIM_CHECKMARKS | MIIM_STRING;
        if GetMenuItemInfoW(m, pos, 1, &mut mi) == 0 {
            continue;
        }
        if mi.fType & MFT_SEPARATOR != 0 {
            v.push(Row::sep());
            continue;
        }
        let mut text = Vec::new();
        if mi.cch > 0 {
            let mut b = vec![0u16; mi.cch as usize + 1];
            mi.dwTypeData = b.as_mut_ptr();
            mi.cch += 1;
            if GetMenuItemInfoW(m, pos, 1, &mut mi) != 0 {
                let len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                text = b[..len].to_vec();
            }
        }
        let s = String::from_utf16_lossy(&text);
        let (label, hint) = s.split_once('\t').map_or((s.as_str(), ""), |(a, b)| (a, b));
        if !f.labels.is_empty() && f.labels.contains(&plain(label).to_lowercase()) {
            continue;
        }
        let sub = !mi.hSubMenu.is_null();
        let id = mi.wID;
        if let (Some(log), Some(sh)) = (menu_log(), sh) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
                let _ = writeln!(f, "{}{label} | verb {:?} | id {id}", if sub { "> " } else { "" }, if Shell::owns(id) { sh.verb(id) } else { String::new() });
            }
        }
        if let Some(sh) = sh {
            // winrust-rt: submenu rows too (the shell's "New" row has a verb; rust-explorer shows its own New)
            if !f.verbs.is_empty() && Shell::owns(id) && hidden_shell_verb(&f.verbs, &sh.verb(id)) {
                continue;
            }
        }
        let checked = mi.fState & MFS_CHECKED != 0;
        let owner = mi.fType & MFT_OWNERDRAW != 0;
        let supplied = if owner && sh.is_none() { native::owner_icon(mi.dwItemData) } else { Icon::None };
        let icon = if !matches!(supplied, Icon::None) {
            ricon(supplied)
        } else if owner && sh.is_some() {
            let (w, h) = measure_item(sh.unwrap(), id, mi.dwItemData);
            RIcon::Owner { id, data: mi.dwItemData, menu: m, w, h }
        } else if mi.hbmpItem == HBMMENU_CALLBACK {
            if sh.is_some() { RIcon::Callback { id, data: mi.dwItemData, menu: m } } else { RIcon::None }
        } else if !mi.hbmpItem.is_null() && !(1..=11).contains(&(mi.hbmpItem as usize)) {
            // 1..=11 are HBMMENU_* system glyphs (window menus), none in context menus; compare unsigned: a GDI handle
            // with its top bit set is a negative number
            bitmap_icon(mi.hbmpItem)
        } else if checked && !mi.hbmpChecked.is_null() {
            bitmap_icon(mi.hbmpChecked)
        } else if !checked && !mi.hbmpUnchecked.is_null() {
            bitmap_icon(mi.hbmpUnchecked) // "Share", 7-Zip's classic logo: a check-mark bitmap that is really an icon
        } else {
            RIcon::None
        };
        // An owner-supplied bitmap is the row's icon, not a shell-provided checked bitmap: keep its check mark.
        let owner_bitmap = matches!(supplied, Icon::Bitmap(_));
        let check = if checked && (owner_bitmap || !matches!(icon, RIcon::Bitmap(_) | RIcon::Mono(_))) { if mi.fType & MFT_RADIOCHECK != 0 { 2 } else { 1 } } else { 0 };
        let act = if sub {
            Act::None
        } else if let Some(sh) = sh {
            if Shell::owns(id) { Act::Shell(id) } else if sh.host_ids { Act::Ours(id) } else { Act::None }
        } else {
            Act::Ours(id)
        };
        v.push(Row {
            kind: Kind::Item,
            access: access_of(label),
            text: w(label),
            sub_text: vec![0],
            hint: w(hint),
            icon,
            check,
            disabled: mi.fState & MFS_DISABLED != 0,
            bold: mi.fState & MFS_DEFAULT != 0,
            danger: false,
            act,
            sub: if sub { if sh.is_some() { Sub::Shell(mi.hSubMenu, pos) } else { Sub::Ours(hmenu_rows(None, mi.hSubMenu, f)) } } else { Sub::None },
        });
    }
    tidy(v)
}

/// winrust-rt: WINRUST_MENU_LOG=<file> lists every shell row (label, verb, id) as menus are read: to see on a device
/// what a row is called before hiding or replacing it. Off (no cost but one check) when the variable is not set.
fn menu_log() -> Option<&'static std::path::Path> {
    static LOG: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    LOG.get_or_init(|| std::env::var_os("WINRUST_MENU_LOG").map(Into::into)).as_deref()
}

unsafe fn shell_rows(sh: &Shell, m: HMENU, f: &Filters) -> Vec<Row> {
    hmenu_rows(Some(sh), m, f)
}

unsafe fn bitmap_icon(b: HBITMAP) -> RIcon {
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(b, size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut _) == 0 {
        return RIcon::None;
    }
    if bm.bmBitsPixel == 1 { RIcon::Mono(b) } else { RIcon::Bitmap(b) }
}

unsafe fn measure_item(sh: &Shell, id: u32, data: usize) -> (i32, i32) {
    let mut ms: MEASUREITEMSTRUCT = std::mem::zeroed();
    ms.CtlType = ODT_MENU;
    ms.itemID = id;
    ms.itemData = data;
    sh.msg(WM_MEASUREITEM, 0, &mut ms as *mut MEASUREITEMSTRUCT as isize);
    (ms.itemWidth as i32, ms.itemHeight as i32)
}

// ---------------------------------------------------------------- the open menu

struct Level {
    hwnd: HWND,
    rows: Vec<Row>,
    ys: Vec<(i32, i32)>, // each row's top / bottom in content pixels
    content_h: i32,
    scrolling: bool,
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    scroll: i32,
    hot: Option<usize>,
    from: usize, // the parent level's row that opened it
    shell_menu: HMENU, // a shell submenu that may still fill itself: read again until `reread_until`
    reread_until: u64,
    sig: u64, // `menu_sig` when last read
    dwm_round: bool,
    /// WinRust's own blur (glass.rs): the popup paints the blurred wallpaper under it instead of its flat colour
    own: bool,
    repaint_until: u64, // shell icons may still be painted in: repaint now and then until then // Windows 11 rounds and outlines it (else a region + our outline)
}

impl Level {
    fn scrolls(&self) -> bool {
        self.scrolling
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Done {
    Cancel,
    Ours(u32),
    Shell(u32),
}

struct Fonts {
    text: HFONT,
    bold: HFONT,
    glyph: HFONT,
    big_glyph: HFONT,
    title: HFONT,
    small: HFONT,
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.text, self.bold, self.glyph, self.big_glyph, self.title, self.small] {
            unsafe { DeleteObject(f) };
        }
    }
}

struct Session {
    scroll_only: bool,
    owner: HWND,
    levels: Vec<Level>,
    shell: Option<Shell>,
    filters: Filters,
    touch: bool,
    cues: bool,
    scale: f32,
    fonts: Fonts,
    done: Option<Done>,
    armed: bool,
    open_pt: POINT,
    pick_pt: POINT,
    pending: Option<(usize, Option<usize>, u64)>, // after a hover pause: (level, row, when): close deeper levels, open row's submenu
    drag: Option<(usize, i32, i32, bool)>,         // (level, start y, start scroll, dragging)
    fg: HWND,
    alt_alone: bool,
    mon: RECT,
    /// winrust-rt: the monitor without the taskbar: no menu is taller than this (Hamed, kit 19: "sometimes it is too tall")
    work: RECT,
}

thread_local! {
    static S: RefCell<Option<Session>> = const { RefCell::new(None) };
    static REPAINT: Cell<bool> = const { Cell::new(false) };
}

const T_TICK: usize = 0x5752; // "WR"
const PAD: i32 = 6;
const ARROW: i32 = 22;
const TEXT_X: i32 = 44;
const RIGHT_W: i32 = 32;
const HINT_GAP: i32 = 28;
const HOVER_MS: u64 = 320;
const REREAD_MS: u64 = 4000;

impl Session {
    fn sc(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }
    fn row_h(&self) -> i32 {
        self.sc(if self.touch { 40 } else { 34 }) // winrust-rt: 40 (was 44): Windows' own touch rows, two more fit
    }
    /// The tallest a popup may be: the work area less a small margin.
    fn max_h(&self) -> i32 {
        (self.work.bottom - self.work.top - self.sc(8)).min(self.mon.bottom - self.mon.top).max(self.row_h() * 3)
    }
    fn sep_h(&self) -> i32 {
        self.sc(if self.touch { 13 } else { 9 })
    }
    fn head_h(&self) -> i32 {
        self.sc(58)
    }
    fn corner(&self) -> i32 {
        if style::style().square() { 0 } else { self.sc(16) }
    }
    fn view_top(&self, lv: &Level) -> i32 {
        if lv.scrolls() { self.sc(ARROW) } else { 0 }
    }
    fn view_bottom(&self, lv: &Level) -> i32 {
        if lv.scrolls() { lv.h - self.sc(ARROW) } else { lv.h }
    }
}

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

static CLASS: AtomicBool = AtomicBool::new(false);

unsafe fn module() -> HINSTANCE {
    let mut h = null_mut();
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, wndproc as *const () as *const u16, &mut h);
    h
}

unsafe fn class() -> *const u16 {
    static NAME: [u16; 12] = [b'W' as u16, b'i' as u16, b'n' as u16, b'R' as u16, b'u' as u16, b's' as u16, b't' as u16, b'M' as u16, b'e' as u16, b'n' as u16, b'u' as u16, 0];
    if !CLASS.swap(true, Relaxed) {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: module(),
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: NAME.as_ptr(),
        };
        RegisterClassW(&wc);
    }
    NAME.as_ptr()
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_ERASEBKGND => 1,
        WM_NCHITTEST => HTCLIENT as isize,
        WM_PRINTCLIENT => {
            // PrintWindow (tests, screenshots): the same picture into the DC it hands over
            S.with(|c| {
                if let Ok(s) = c.try_borrow() {
                    if let Some(s) = s.as_ref() {
                        if let Some(li) = s.levels.iter().position(|l| l.hwnd == h) {
                            paint(s, li, wp as HDC);
                        }
                    }
                }
            });
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            let ok = S.with(|c| match c.try_borrow() {
                Ok(s) => {
                    if let Some(s) = s.as_ref() {
                        if let Some(li) = s.levels.iter().position(|l| l.hwnd == h) {
                            paint(s, li, dc);
                        }
                    }
                    true
                }
                Err(_) => false, // painting from inside a shell call: paint again when it returns
            });
            if !ok {
                REPAINT.set(true);
            }
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

unsafe fn gdiplus() {
    static ON: AtomicBool = AtomicBool::new(false);
    if !ON.swap(true, Relaxed) {
        let mut tok = 0usize;
        let mut inp: GdiplusStartupInput = std::mem::zeroed();
        inp.GdiplusVersion = 1;
        GdiplusStartup(&mut tok, &inp, null_mut());
    }
}

unsafe fn font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr())
}

thread_local! {
    static NEXT_TOUCH_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Hints that the next `popup()` on this thread was triggered by touch (used by deferred touch-hold menus posted with
/// `PostMessageW`, where `GetCurrentInputMessageSource` / `GetMessageExtraInfo` would otherwise report mouse or none).
pub fn note_touch_open() {
    NEXT_TOUCH_OPEN.with(|c| c.set(true));
}

/// Was this menu opened by touch / pen (taller rows) or the keyboard (first row lit, access keys shown)?
unsafe fn opened_by() -> (bool, bool) {
    let mut src: INPUT_MESSAGE_SOURCE = std::mem::zeroed();
    let have = GetCurrentInputMessageSource(&mut src) != 0;
    let touch = (have && (src.deviceType == IMDT_TOUCH || src.deviceType == IMDT_PEN)) || (GetMessageExtraInfo() as usize as u32 & 0xFFFF_FF00) == 0xFF51_5700;
    (touch, have && src.deviceType == IMDT_KEYBOARD)
}

/// True while handling a message the keyboard sent (the menu key, Shift+F10): a caller can then open its menu at the
/// focused item (`At::Keys`) instead of at the pointer.
pub fn from_keyboard() -> bool {
    unsafe { opened_by().1 }
}

/// Closes the active popup without choosing a row. A host can call this from its window procedure inside the popup loop.
pub fn cancel() {
    finish(Done::Cancel);
}

/// Shows `menu` and waits until a row is picked or the menu is closed. One menu at a time per thread (a second call while
/// one is open returns Pick::None).
pub fn popup(owner: HWND, menu: Menu, at: At) -> Pick {
    popup_impl(owner, menu, at, true)
}

fn popup_impl(owner: HWND, menu: Menu, at: At, invoke_shell: bool) -> Pick {
    let has_shell = menu.shell.is_some();
    if S.with_borrow(|s| s.is_some()) {
        crate::trace::log("menu", &format!("menu popup rejected=busy shell={has_shell} owner=0x{:x}", owner as isize));
        return Pick::None;
    }
    unsafe {
        gdiplus();
        let (touch0, keys) = opened_by();
        let touch = touch0 || NEXT_TOUCH_OPEN.with(|c| c.replace(false));
        let keys = keys || matches!(at, At::Keys(..));
        let mut pt = POINT { x: 0, y: 0 };
        match at {
            At::Cursor => {
                GetCursorPos(&mut pt);
            }
            At::Point(x, y) | At::Keys(x, y) => pt = POINT { x, y },
        }
        let dc = GetDC(null_mut());
        let scale = GetDeviceCaps(dc, LOGPIXELSY as _) as f32 / 96.0;
        ReleaseDC(null_mut(), dc);
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let (tp, gp) = if touch { (15, 16) } else { (14, 15) };
        let fonts = Fonts {
            text: font(px(tp), 400, style::ui_face()),
            bold: font(px(tp), 600, style::ui_face()),
            glyph: font(px(gp), 400, style::icon_face()),
            big_glyph: font(px(24), 400, style::icon_face()),
            title: font(px(15), 600, style::ui_face()),
            small: font(px(12), 400, style::ui_face()),
        };
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi);
        // winrust-rt: WINRUST_MENU_TEST_H=<px> pretends the work area is that tall (tests of the fold on a big screen)
        if let Some(th) = std::env::var("WINRUST_MENU_TEST_H").ok().and_then(|v| v.parse::<i32>().ok()) {
            mi.rcWork.bottom = mi.rcWork.top + th;
        }
        let filters = Filters { verbs: menu.hide_verbs.clone(), labels: menu.hide_labels.clone() };
        // Native TrackPopupMenuEx initializes the root Shell menu too; extensions may fill it before its rows are read.
        if let Some(sh) = &menu.shell {
            sh.msg(WM_INITMENUPOPUP, sh.hmenu() as usize, 0);
        }
        let rows = our_rows(&menu, menu.shell.as_ref(), &filters);
        if let Some(mask) = menu.ctxitems_mask {
            crate::trace::log("menu", &format!(
                "win11_ctx disabled={mask:#011x} hidden_verbs={:?} hidden_labels={:?} rows={}",
                filters.verbs, filters.labels, rows.len(),
            ));
        }
        if rows.is_empty() {
            if let Some(sh) = &menu.shell {
                sh.msg(WM_UNINITMENUPOPUP, sh.hmenu() as usize, 0);
            }
            crate::trace::log("menu", &format!("menu popup rejected=empty shell={has_shell} owner=0x{:x}", owner as isize));
            return Pick::None;
        }
        let row_count = rows.len();
        let Menu { shell, intercept, .. } = menu;
        // keyboard and mouse capture need the owner's thread in front (as TrackPopupMenu does)
        let mut fg = GetForegroundWindow();
        if GetWindowThreadProcessId(fg, null_mut()) != GetCurrentThreadId() && !owner.is_null() {
            SetForegroundWindow(owner);
            fg = GetForegroundWindow();
        }
        S.set(Some(Session {
            scroll_only: menu.scroll_only,
            owner,
            levels: Vec::new(),
            shell,
            filters,
            touch,
            cues: keys,
            scale,
            fonts,
            done: None,
            armed: keys,
            open_pt: pt,
            pick_pt: pt,
            pending: None,
            drag: None,
            fg,
            alt_alone: false,
            // winrust-rt: a menu opened inside the work area stays inside it; one opened on the bar itself (its own
            // menus) may use the whole monitor, so it can sit next to the bar
            mon: if PtInRect(&mi.rcWork, pt) != 0 { mi.rcWork } else { mi.rcMonitor },
            work: mi.rcWork,
        }));
        open_level(rows, pt, None, keys);
        let root = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.first().map(|l| l.hwnd))).unwrap_or(null_mut());
        if root.is_null() {
            S.with_borrow(|s| {
                if let Some(s) = s.as_ref() {
                    if let Some(sh) = &s.shell {
                        sh.msg(WM_UNINITMENUPOPUP, sh.hmenu() as usize, 0);
                    }
                }
            });
            crate::trace::log("menu", &format!("menu popup failed=create-root shell={has_shell} owner=0x{:x} error={}", owner as isize, GetLastError()));
            S.set(None);
            return Pick::None;
        }
        SetCapture(root);
        SetTimer(root, T_TICK, 40, None);
        crate::trace::log("menu", &format!("menu root shown shell={has_shell} owner=0x{:x} root=0x{:x} rows={row_count} visible={} capture=0x{:x}", owner as isize, root as isize, IsWindowVisible(root), GetCapture() as isize));
        let mut msg: MSG = std::mem::zeroed();
        loop {
            if S.with_borrow(|s| s.as_ref().is_none_or(|s| s.done.is_some())) {
                break;
            }
            let r = GetMessageW(&mut msg, null_mut(), 0, 0);
            if r == 0 {
                PostQuitMessage(msg.wParam as i32); // the program is quitting: let its own loop see it
                finish(Done::Cancel);
                break;
            }
            if r == -1 {
                finish(Done::Cancel);
                break;
            }
            if !handle(&msg) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if REPAINT.replace(false) {
                S.with_borrow(|s| {
                    if let Some(s) = s.as_ref() {
                        s.levels.iter().for_each(|l| {
                            InvalidateRect(l.hwnd, null(), 0);
                        });
                    }
                });
            }
        }
        KillTimer(root, T_TICK);
        if GetCapture() == root {
            ReleaseCapture();
        }
        let s = S.take();
        let Some(mut s) = s else { return Pick::None };
        while !s.levels.is_empty() {
            close_last(&mut s);
        }
        let shell = s.shell.take();
        let (done, at) = (s.done.unwrap_or(Done::Cancel), s.pick_pt);
        drop(s);
        let result = match done { Done::Cancel => "cancel".to_string(), Done::Ours(id) => format!("ours:{id}"), Done::Shell(id) => format!("shell:{id}") };
        crate::trace::log("menu", &format!("menu closed shell={has_shell} root=0x{:x} result={result}", root as isize));
        match done {
            Done::Cancel => Pick::None,
            Done::Ours(id) => Pick::Item(id),
            Done::Shell(id) if !invoke_shell => Pick::Item(id),
            Done::Shell(id) => {
                let Some(sh) = shell else { return Pick::None };
                let verb = sh.verb(id);
                if intercept.contains(&verb.to_ascii_lowercase()) {
                    return Pick::Verb(verb);
                }
                sh.invoke(owner, id, at);
                Pick::Ran(verb)
            }
        }
    }
}

/// Drop-in for `TrackPopupMenu(m, TPM_RETURNCMD, x, y, 0, owner, null)` on a menu built with AppendMenuW /
/// InsertMenuItemW (text, separators, submenus, checked / disabled / default states, bitmaps): the picked id, 0 for none.
/// The menu is left as it is (the caller still destroys it).
pub fn track(owner: HWND, m: HMENU, x: i32, y: i32) -> u32 {
    let rows = unsafe { hmenu_rows(None, m, &Filters { verbs: vec![], labels: vec![] }) };
    let menu = Menu { entries: vec![Entry::Rows(rows)], ..Menu::default() };
    match popup(owner, menu, At::Point(x, y)) {
        Pick::Item(id) => id,
        _ => 0,
    }
}

/// Custom presentation of an existing Shell HMENU, returning either a Shell command ID or the host's own ID without
/// invoking it. Dynamic submenus and owner-draw callbacks still go through the borrowed IContextMenu handlers.
pub fn track_shell(owner: HWND, shell: Shell, x: i32, y: i32) -> u32 {
    let mut menu = Menu::new();
    menu.shell(shell);
    match popup_impl(owner, menu, At::Point(x, y), false) {
        Pick::Item(id) => id,
        _ => 0,
    }
}

// ---------------------------------------------------------------- levels

/// Fits content into a popup. A scrolling level replaces the ordinary outer padding with its arrow bands: otherwise the
/// first row starts one extra PAD below the top arrow and the popup grows by two invisible padding strips.
/// Returns the adjusted row positions, actual content height, window height and whether the level scrolls.
fn fit_level(mut ys: Vec<(i32, i32)>, content_h: i32, max_h: i32, pad: i32, arrow: i32) -> (Vec<(i32, i32)>, i32, i32, bool) {
    if content_h <= max_h {
        return (ys, content_h, content_h, false);
    }
    for (top, bottom) in &mut ys {
        *top -= pad;
        *bottom -= pad;
    }
    let content_h = (content_h - 2 * pad).max(0);
    let h = (content_h + 2 * arrow).min(max_h);
    (ys, content_h, h, true)
}

/// Opens a popup with `rows` at `pt` (the root) or next to row `from` of the last level (a submenu).
unsafe fn open_level(rows: Vec<Row>, pt: POINT, from: Option<(usize, HMENU)>, light_first: bool) {
    // winrust-rt: the menus' own glass switch, in whatever program the menu opens (not around the whole menu loop: the
    // owner window repaints during it under its own switch)
    let _part = crate::glass::scope(crate::glass::Part::Menus);
    let rows = if rows.is_empty() {
        let mut r = Row::sep();
        r.kind = Kind::Item;
        r.text = w(crate::t!("(пусто)", "(empty)", ja: "(空)", pt: "(vazio)", zh: "(空)"));
        vec![r]
    } else {
        rows
    };
    let hwnd = S.with_borrow_mut(|s| {
        let Some(s) = s.as_mut() else { return null_mut() };
        let (ys, content_h, width) = layout(s, &rows);
        let mon = s.mon;
        let max_h = s.max_h();
        // winrust-rt: a root menu taller than the work area folds the end of the shell's rows into "Show more options"
        let (rows, ys, content_h, width) = if from.is_none() && content_h > max_h && !s.scroll_only {
            let rows = fold(s, rows, &ys, content_h - max_h);
            let (ys, content_h, width) = layout(s, &rows);
            (rows, ys, content_h, width)
        } else {
            (rows, ys, content_h, width)
        };
        let (ys, content_h, h, scrolling) = fit_level(ys, content_h, max_h, s.sc(PAD), s.sc(ARROW));
        let (x, y) = match from {
            None => {
                let x = if pt.x + width > mon.right { (pt.x - width).max(mon.left) } else { pt.x };
                let y = if pt.y + h > mon.bottom { if pt.y - h >= mon.top { pt.y - h } else { (mon.bottom - h).max(mon.top) } } else { pt.y };
                (x, y)
            }
            Some((row, _)) => {
                let p = s.levels.last().unwrap();
                let (top, _) = p.ys[row];
                let ry = p.y + s.view_top(p) + top - p.scroll;
                let ov = s.sc(3);
                let x = if p.x + p.w - ov + width <= mon.right { p.x + p.w - ov } else { (p.x - width + ov).max(mon.left) };
                let y = (ry - s.sc(PAD)).min(mon.bottom - h).max(mon.top);
                (x, y)
            }
        };
        let hot = if light_first { rows.iter().position(|r| r.lit()) } else { None };
        let late = rows.iter().any(|r| matches!(r.icon, RIcon::Bitmap(_) | RIcon::Callback { .. }) && matches!(r.act, Act::Shell(_)) || matches!(r.sub, Sub::Shell(..)));
        let repaint_until = if late || from.is_some_and(|f| !f.1.is_null()) { now() + REREAD_MS } else { 0 };
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, class(), null(), WS_POPUP, x, y, width, h, s.owner, null_mut(), module(), null());
        if hwnd.is_null() {
            return null_mut();
        }
        // Windows 11 rounds and outlines it itself (DWMWCP_ROUND = 2 gives 8px Win11 context-menu corners); before that a window region gives the corners
        let pref: i32 = if style::style().square() { 1 } else { 2 }; // DWMWCP_DONOTROUND / DWMWCP_ROUND
        let dwm_round = DwmSetWindowAttribute(hwnd, 33, &pref as *const i32 as _, 4) >= 0;
        if dwm_round {
            let border = pal().line;
            DwmSetWindowAttribute(hwnd, 34, &border as *const u32 as _, 4);
        } else if s.corner() > 0 {
            SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, width + 1, h + 1, s.corner(), s.corner()), 0);
        }
        let (shell_menu, sig) = match from {
            Some((_, m)) if !m.is_null() => (m, menu_sig(m)),
            _ => (null_mut(), 0),
        };
        // winrust-rt: the chosen glass, like the bar's menus (Hamed after ui kit 11: the blur on the whole ui). Under
        // Windows' see-through kinds the popup is drawn per pixel (glass.rs Canvas): text and icons stay solid, only the
        // background lets the blur through (Hamed after ui kit 12: "on windows blur only the darker area is readable").
        let _part = crate::glass::scope(crate::glass::Part::Menus);
        let own = if crate::glass::per_pixel_now() {
            crate::glass::per_pixel(hwnd, true);
            crate::glass::apply(hwnd, pal().bg);
            false
        } else {
            crate::glass::popup(hwnd, pal().bg)
        };
        s.levels.push(Level { hwnd, rows, ys, content_h, scrolling, w: width, h, x, y, scroll: 0, hot, from: from.map_or(0, |f| f.0), shell_menu, reread_until: now() + REREAD_MS, sig, dwm_round, own, repaint_until });
        hwnd
    });
    if !hwnd.is_null() {
        // winrust-rt: WinRust's live blur: what is behind this level (the other WinRust windows and the level it came
        // from too), captured before it shows; its paint uses that capture
        let _part = crate::glass::scope(crate::glass::Part::Menus);
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        crate::glass::live_pin(hwnd, r);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// winrust-rt: makes a root menu `over` pixels shorter: the last of the shell's rows (the entries apps add, Send to...)
/// move into a "Show more options" submenu, as Windows 11 does. Our own rows and the shell's first ones (Open...) stay
/// where they are. Without shell rows nothing changes (the menu scrolls).
fn fold(s: &Session, rows: Vec<Row>, ys: &[(i32, i32)], over: i32) -> Vec<Row> {
    let shell = |r: &Row| matches!(r.act, Act::Shell(_)) || matches!(r.sub, Sub::Shell(..));
    let (Some(first), Some(last)) = (rows.iter().position(shell), rows.iter().rposition(shell)) else { return rows };
    // from the end of the shell's block upwards until enough height is gone (the new row takes one row itself)
    let need = over + s.row_h();
    let mut cut = last + 1;
    let mut gone = 0;
    while cut > first + 1 && gone < need {
        cut -= 1;
        gone += ys[cut].1 - ys[cut].0;
    }
    if last + 1 - cut < 2 {
        return rows; // one row would only swap places with the new one
    }
    let mut out = rows;
    let more: Vec<Row> = out.drain(cut..=last).collect();
    let label = crate::t!("Показать дополнительные параметры", "Show more options", ja: "その他のオプションを表示", pt: "Mostrar mais opções", zh: "显示更多选项");
    out.insert(cut, Row { kind: Kind::Item, text: w(label), icon: RIcon::Glyph("\u{E712}"), disabled: false, sub: Sub::Ours(tidy(more)), ..Row::sep() });
    tidy(out)
}

/// Row tops / bottoms, content height and width for `rows`.
unsafe fn layout(s: &Session, rows: &[Row]) -> (Vec<(i32, i32)>, i32, i32) {
    let dc = GetDC(null_mut());
    let old = SelectObject(dc, s.fonts.text);
    let mut width = 0;
    let mut y = s.sc(PAD);
    let mut ys = Vec::with_capacity(rows.len());
    let mut in_quick = false;
    for (index, r) in rows.iter().enumerate() {
        let h = match r.kind {
            Kind::Quick => {
                let count = rows[index..].iter().take_while(|row| row.kind == Kind::Quick).count();
                if !in_quick { width = width.max(s.sc(58) * count as i32); }
                in_quick = count > 1;
                s.sc(if s.touch { 48 } else { 42 })
            }
            Kind::Sep => s.sep_h(),
            Kind::Head => {
                let tw = text_w(dc, s.fonts.title, &r.text, 0).max(text_w(dc, s.fonts.small, &r.sub_text, DT_NOPREFIX));
                width = width.max(s.sc(70) + tw + s.sc(16));
                s.head_h()
            }
            Kind::Item => {
                if let RIcon::Owner { w, h, .. } = r.icon {
                    width = width.max(w + s.sc(16));
                    h.max(s.row_h())
                } else {
                    let lw = text_w(dc, if r.bold { s.fonts.bold } else { s.fonts.text }, &r.text, 0);
                    let hw = if r.hint.len() > 1 { text_w(dc, s.fonts.text, &r.hint, DT_NOPREFIX) + s.sc(HINT_GAP) } else { 0 };
                    width = width.max(s.sc(TEXT_X) + lw + hw + s.sc(RIGHT_W));
                    s.row_h()
                }
            }
        };
        ys.push((y, y + h));
        if !in_quick { y += h; }
    }
    SelectObject(dc, old);
    ReleaseDC(null_mut(), dc);
    let mon_w = s.mon.right - s.mon.left;
    let width = width.clamp(s.sc(if s.touch { 220 } else { 200 }), s.sc(520).min(mon_w * 9 / 10));
    (ys, y + s.sc(PAD), width)
}

unsafe fn text_w(dc: HDC, f: HFONT, t: &[u16], flags: u32) -> i32 {
    if t.len() <= 1 {
        return 0;
    }
    let old = SelectObject(dc, f);
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    DrawTextW(dc, t.as_ptr(), -1, &mut r, flags | DT_CALCRECT | DT_SINGLELINE);
    SelectObject(dc, old);
    r.right - r.left
}

unsafe fn close_last(s: &mut Session) {
    if let Some(lv) = s.levels.pop() {
        if !lv.shell_menu.is_null() {
            if let Some(sh) = &s.shell {
                sh.msg(WM_UNINITMENUPOPUP, lv.shell_menu as usize, 0);
            }
        }
        DestroyWindow(lv.hwnd);
    }
}

fn finish(d: Done) {
    S.with_borrow_mut(|s| {
        if let Some(s) = s.as_mut() {
            s.done.get_or_insert(d);
        }
    });
}

/// Opens the submenu of row `row` in level `li` (closing anything deeper first).
unsafe fn open_sub(li: usize, row: usize, light_first: bool) {
    // what to show, read while borrowed; the shell's WM_INITMENUPOPUP goes out with the borrow released
    let what = S.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        while s.levels.len() > li + 1 {
            close_last(s);
        }
        let lv = s.levels.get_mut(li)?;
        lv.hot = Some(row);
        let r = lv.rows.get(row)?;
        if r.disabled {
            return None;
        }
        Some(r.sub.clone())
    });
    let Some(sub) = what else { return };
    let (rows, shell_menu) = match sub {
        Sub::None => return,
        Sub::Ours(rows) => (rows, null_mut()),
        Sub::Shell(hm, pos) => {
            let rows = S.with_borrow(|s| {
                let s = s.as_ref()?;
                let sh = s.shell.as_ref()?;
                sh.msg(WM_INITMENUPOPUP, hm as usize, pos as isize);
                Some(shell_rows(sh, hm, &s.filters))
            });
            (rows.unwrap_or_default(), hm)
        }
    };
    open_level(rows, POINT { x: 0, y: 0 }, Some((row, shell_menu)), light_first);
    let hw = S.with_borrow(|s| s.as_ref().map(|s| s.levels[li].hwnd));
    if let Some(hw) = hw {
        InvalidateRect(hw, null(), 0);
    }
}

/// Picks row `row` of level `li`: runs its submenu or ends the menu with its action.
unsafe fn activate(li: usize, row: usize, light_first: bool, pt: POINT) {
    let r = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.get(li).and_then(|l| l.rows.get(row)).map(|r| (r.live(), r.act, !matches!(r.sub, Sub::None)))));
    let Some((live, act, sub)) = r else { return };
    if !live {
        return;
    }
    if sub {
        let open = S.with_borrow(|s| s.as_ref().is_some_and(|s| s.levels.len() > li + 1 && s.levels[li + 1].from == row));
        if !open {
            open_sub(li, row, light_first);
        } else if light_first {
            S.with_borrow_mut(|s| {
                if let Some(lv) = s.as_mut().and_then(|s| s.levels.get_mut(li + 1)) {
                    lv.hot = lv.rows.iter().position(|r| r.lit());
                    InvalidateRect(lv.hwnd, null(), 0);
                }
            });
        }
        return;
    }
    S.with_borrow_mut(|s| {
        if let Some(s) = s.as_mut() {
            s.pick_pt = pt;
            s.done = Some(match act {
                Act::Ours(id) => Done::Ours(id),
                Act::Shell(id) => Done::Shell(id),
                Act::None => Done::Cancel,
            });
        }
    });
}

// ---------------------------------------------------------------- input

enum Hit {
    Row(usize, usize),
    Blank(usize),
    Arrow(usize, i32), // -1 up, 1 down
    Outside,
}

fn hit(s: &Session, pt: POINT) -> Hit {
    for (li, lv) in s.levels.iter().enumerate().rev() {
        if pt.x < lv.x || pt.x >= lv.x + lv.w || pt.y < lv.y || pt.y >= lv.y + lv.h {
            continue;
        }
        let y = pt.y - lv.y;
        if lv.scrolls() {
            if y < s.view_top(lv) {
                return Hit::Arrow(li, -1);
            }
            if y >= s.view_bottom(lv) {
                return Hit::Arrow(li, 1);
            }
        }
        let cy = y - s.view_top(lv) + lv.scroll;
        let x = pt.x - lv.x;
        return match lv.ys.iter().enumerate().position(|(index, &(a, b))| {
            let (left, right) = row_span(s, lv, index);
            cy >= a && cy < b && x >= left && x < right
        }) {
            Some(r) if lv.rows[r].lit() => Hit::Row(li, r),
            _ => Hit::Blank(li),
        };
    }
    Hit::Outside
}

fn row_span(s: &Session, level: &Level, index: usize) -> (i32, i32) {
    if level.rows[index].kind != Kind::Quick { return (0, level.w); }
    let range = level.ys[index];
    let start = index - level.ys[..index].iter().rev().take_while(|&&rect| rect == range).count();
    let count = level.ys[start..].iter().take_while(|&&rect| rect == range).count() as i32;
    let part = (index - start) as i32;
    let pad = s.sc(5);
    let width = level.w - 2 * pad;
    (pad + width * part / count, pad + width * (part + 1) / count)
}

unsafe fn set_hot(li: usize, hot: Option<usize>) {
    S.with_borrow_mut(|s| {
        if let Some(lv) = s.as_mut().and_then(|s| s.levels.get_mut(li)) {
            if lv.hot != hot {
                lv.hot = hot;
                InvalidateRect(lv.hwnd, null(), 0);
            }
        }
    });
}

unsafe fn scroll_by(li: usize, dy: i32) {
    S.with_borrow_mut(|s| {
        let Some(s) = s.as_mut() else { return };
        let (vt, vb) = match s.levels.get(li) {
            Some(lv) => (s.view_top(lv), s.view_bottom(lv)),
            None => return,
        };
        let lv = &mut s.levels[li];
        let max = (lv.content_h - (vb - vt)).max(0);
        let v = (lv.scroll + dy).clamp(0, max);
        if v != lv.scroll {
            lv.scroll = v;
            InvalidateRect(lv.hwnd, null(), 0);
        }
    });
}

/// Keeps row `row` of level `li` inside the visible part (keyboard moves).
unsafe fn reveal(li: usize, row: usize) {
    let d = S.with_borrow(|s| {
        let s = s.as_ref()?;
        let lv = s.levels.get(li)?;
        let (a, b) = *lv.ys.get(row)?;
        let view = s.view_bottom(lv) - s.view_top(lv);
        Some(if a < lv.scroll { a - lv.scroll } else if b > lv.scroll + view { b - lv.scroll - view } else { 0 })
    });
    if let Some(d) = d.filter(|&d| d != 0) {
        scroll_by(li, d);
    }
}

/// One message of the menu's loop; true = handled here (not dispatched).
unsafe fn handle(msg: &MSG) -> bool {
    let m = msg.message;
    if m == WM_POINTERDOWN {
        // Touch WM_POINTER* messages bypass legacy SetCapture, and Start claims PT_TOUCH WM_POINTERDOWN without calling
        // DefWindowProcW (so no WM_LBUTTONDOWN is promoted either). A finger tapping outside the menu used to be dispatched
        // straight to Start's window procedure: the menu stayed open while the tile underneath got pressed. Dismiss and
        // swallow an outside pointer-down, like Windows menus swallow outside clicks; inside-menu touches keep their
        // normal DefWindowProc mouse-promotion path below.
        let outside = S.with_borrow(|s| {
            s.as_ref().is_some_and(|s| {
                let mut pt = POINT { x: (msg.lParam & 0xFFFF) as u16 as i16 as i32, y: ((msg.lParam >> 16) & 0xFFFF) as u16 as i16 as i32 };
                let id = (msg.wParam & 0xFFFF) as u32;
                let mut pi = windows_sys::Win32::UI::Input::Pointer::POINTER_INFO::default();
                if windows_sys::Win32::UI::Input::Pointer::GetPointerInfo(id, &mut pi) != 0 {
                    pt = pi.ptPixelLocation;
                }
                matches!(hit(s, pt), Hit::Outside)
            })
        });
        if outside {
            crate::trace::log("menu", "menu cancel=outside-pointer");
            finish(Done::Cancel);
            return true;
        }
        return false;
    }
    // Clicking another window can take mouse capture before that click reaches us. Do not leave a no-activate popup stuck open.
    if m == WM_CANCELMODE || m == WM_CAPTURECHANGED {
        let root = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.first().map(|l| l.hwnd)));
        if Some(msg.hwnd) == root && (m != WM_CAPTURECHANGED || msg.lParam as HWND != msg.hwnd) {
            crate::trace::log("menu", &format!("menu cancel=capture message=0x{m:04x} new_capture=0x{:x}", msg.lParam as isize));
            finish(Done::Cancel);
            return true;
        }
    }
    if (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&m) || (WM_NCMOUSEMOVE..=WM_NCMBUTTONDBLCLK).contains(&m) {
        mouse(msg);
        return true;
    }
    if (WM_KEYFIRST..=WM_KEYLAST).contains(&m) {
        key(msg);
        return true;
    }
    if m == WM_TIMER && msg.wParam == T_TICK && S.with_borrow(|s| s.as_ref().is_some_and(|s| s.levels.first().is_some_and(|l| l.hwnd == msg.hwnd))) {
        tick();
        return true;
    }
    false
}

/// Where a mouse message happened, on screen: client messages carry client coordinates (of the capture window), the
/// non-client ones and the wheel screen coordinates.
unsafe fn screen_pt(msg: &MSG) -> POINT {
    let m = msg.message;
    let mut p = POINT { x: (msg.lParam & 0xFFFF) as u16 as i16 as i32, y: ((msg.lParam >> 16) & 0xFFFF) as u16 as i16 as i32 };
    let screen = (WM_NCMOUSEMOVE..=WM_NCMBUTTONDBLCLK).contains(&m) || m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL;
    if !screen && !msg.hwnd.is_null() {
        ClientToScreen(msg.hwnd, &mut p);
    }
    p
}

unsafe fn mouse(msg: &MSG) {
    let m = msg.message;
    let pt = screen_pt(msg);
    let Some((h, touchy)) = S.with_borrow(|s| s.as_ref().map(|s| (hit(s, pt), s.touch))) else { return };
    let touch_msg = (GetMessageExtraInfo() as usize as u32 & 0xFFFF_FF00) == 0xFF51_5700;
    match m {
        WM_MOUSEMOVE | WM_NCMOUSEMOVE => {
            // drag-scrolling a long menu (touch, or a held button)
            let dragging = S.with_borrow_mut(|s| {
                let s = s.as_mut()?;
                if !s.armed && ((pt.x - s.open_pt.x).abs() > s.sc(4) || (pt.y - s.open_pt.y).abs() > s.sc(4)) {
                    s.armed = true;
                }
                let thr = s.sc(8);
                let (li, y0, sc0, active) = s.drag?;
                if !active && (pt.y - y0).abs() <= thr {
                    return None;
                }
                s.drag = Some((li, y0, sc0, true));
                Some((li, sc0 + (y0 - pt.y)))
            });
            if let Some((li, target)) = dragging {
                let cur = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.get(li).map(|l| l.scroll))).unwrap_or(0);
                scroll_by(li, target - cur);
                return;
            }
            match h {
                Hit::Row(li, r) => {
                    set_hot(li, Some(r));
                    // after a pause: close what is open deeper (unless it is this row's) and open this row's submenu
                    let (has_sub, open_here, depth) = S.with_borrow(|s| {
                        let s = s.as_ref().unwrap();
                        let lv = &s.levels[li];
                        let open_here = s.levels.len() > li + 1 && s.levels[li + 1].from == r;
                        (lv.rows[r].live() && !matches!(lv.rows[r].sub, Sub::None), open_here, s.levels.len())
                    });
                    S.with_borrow_mut(|s| {
                        let s = s.as_mut().unwrap();
                        if open_here {
                            s.pending = None;
                        } else if has_sub || depth > li + 1 {
                            if s.pending.is_none_or(|p| p.0 != li || p.1 != Some(r)) {
                                s.pending = Some((li, Some(r), now() + if touchy || touch_msg { 0 } else { HOVER_MS }));
                            }
                        } else {
                            s.pending = None;
                        }
                    });
                }
                Hit::Blank(li) | Hit::Arrow(li, _) => {
                    // the parent's row that opened the deeper level stays lit
                    let keep = S.with_borrow(|s| s.as_ref().is_some_and(|s| s.levels.len() > li + 1));
                    if !keep {
                        set_hot(li, None);
                    }
                }
                Hit::Outside => {
                    let last = S.with_borrow(|s| s.as_ref().map(|s| s.levels.len().saturating_sub(1))).unwrap_or(0);
                    set_hot(last, None);
                    S.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            if s.pending.is_some_and(|p| p.1.is_none()) {
                                s.pending = None;
                            }
                        }
                    });
                }
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN => match h {
            Hit::Outside => {
                crate::trace::log("menu", &format!("menu cancel=outside-mouse message=0x{m:04x}"));
                finish(Done::Cancel); // a click elsewhere closes the menu and is not passed on, like Windows menus
            }
            Hit::Arrow(li, d) => {
                let step = S.with_borrow(|s| s.as_ref().map_or(0, |s| s.row_h()));
                scroll_by(li, d * step);
            }
            Hit::Row(li, _) | Hit::Blank(li) => {
                S.with_borrow_mut(|s| {
                    if let Some(s) = s.as_mut() {
                        s.armed = true;
                        let scrolls = s.levels.get(li).is_some_and(|l| l.scrolls());
                        let sc = s.levels.get(li).map_or(0, |l| l.scroll);
                        s.drag = if scrolls { Some((li, pt.y, sc, false)) } else { None };
                    }
                });
            }
        },
        WM_LBUTTONUP | WM_RBUTTONUP | WM_NCLBUTTONUP | WM_NCRBUTTONUP => {
            let (armed, dragged) = S.with_borrow_mut(|s| {
                let s = s.as_mut().unwrap();
                let d = s.drag.take().is_some_and(|d| d.3);
                (s.armed, d)
            });
            if !armed || dragged {
                return; // the release of the click that opened the menu, or the end of a drag
            }
            if let Hit::Row(li, r) = h {
                activate(li, r, false, pt);
            }
        }
        WM_MOUSEWHEEL => {
            let li = match h {
                Hit::Row(li, _) | Hit::Blank(li) | Hit::Arrow(li, _) => li,
                Hit::Outside => S.with_borrow(|s| s.as_ref().map_or(0, |s| s.levels.len().saturating_sub(1))),
            };
            let delta = ((msg.wParam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = S.with_borrow(|s| s.as_ref().map_or(0, |s| s.row_h()));
            scroll_by(li, -delta * 3 * step / 120);
        }
        _ => {}
    }
}

unsafe fn key(msg: &MSG) {
    let m = msg.message;
    let vk = msg.wParam as u16;
    let deepest = S.with_borrow(|s| s.as_ref().map_or(0, |s| s.levels.len().saturating_sub(1)));
    match m {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            S.with_borrow_mut(|s| {
                if let Some(s) = s.as_mut() {
                    if !s.cues {
                        s.cues = true;
                        s.levels.iter().for_each(|l| {
                            InvalidateRect(l.hwnd, null(), 0);
                        });
                    }
                    s.alt_alone = vk == VK_MENU;
                    s.armed = true;
                }
            });
            match vk {
                VK_UP | VK_DOWN | VK_TAB | VK_HOME | VK_END => {
                    let back = vk == VK_UP || (vk == VK_TAB && GetKeyState(VK_SHIFT as i32) < 0);
                    let next = S.with_borrow(|s| {
                        let lv = s.as_ref()?.levels.get(deepest)?;
                        let n = lv.rows.len();
                        let lit: Vec<usize> = (0..n).filter(|&i| lv.rows[i].lit()).collect();
                        if lit.is_empty() {
                            return None;
                        }
                        Some(match vk {
                            VK_HOME => lit[0],
                            VK_END => *lit.last().unwrap(),
                            _ => match lv.hot.and_then(|h| lit.iter().position(|&i| i == h)) {
                                None => if back { *lit.last().unwrap() } else { lit[0] },
                                Some(p) => lit[(p + if back { lit.len() - 1 } else { 1 }) % lit.len()],
                            },
                        })
                    });
                    if let Some(r) = next {
                        set_hot(deepest, Some(r));
                        reveal(deepest, r);
                    }
                }
                VK_RIGHT | VK_RETURN | VK_SPACE => {
                    let hot = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.get(deepest).and_then(|l| l.hot)));
                    if let Some(r) = hot {
                        let has_sub = S.with_borrow(|s| s.as_ref().is_some_and(|s| !matches!(s.levels[deepest].rows[r].sub, Sub::None)));
                        if vk != VK_RIGHT || has_sub {
                            let pt = row_point(deepest, r);
                            activate(deepest, r, true, pt);
                        }
                    }
                }
                VK_LEFT | VK_ESCAPE => {
                    if deepest == 0 {
                        if vk == VK_ESCAPE {
                            finish(Done::Cancel);
                        }
                    } else {
                        S.with_borrow_mut(|s| {
                            if let Some(s) = s.as_mut() {
                                close_last(s);
                                s.pending = None;
                                if let Some(l) = s.levels.last() {
                                    InvalidateRect(l.hwnd, null(), 0);
                                }
                            }
                        });
                    }
                }
                VK_F10 => finish(Done::Cancel),
                VK_MENU | VK_SHIFT | VK_CONTROL | VK_APPS => {}
                _ => {
                    TranslateMessage(msg); // the letter comes back as WM_CHAR / WM_SYSCHAR: access keys
                }
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let alone = S.with_borrow(|s| s.as_ref().is_some_and(|s| s.alt_alone));
            if vk == VK_MENU && alone {
                finish(Done::Cancel); // Alt pressed and released alone closes the menu, as in Windows
            }
        }
        WM_CHAR | WM_SYSCHAR => {
            let c = char::from_u32(msg.wParam as u32).map(|c| c.to_lowercase().next().unwrap_or(c)).unwrap_or('\0');
            if c == '\0' || c.is_control() {
                return;
            }
            let k = c as u32 as u16;
            let pick = S.with_borrow(|s| {
                let lv = s.as_ref()?.levels.get(deepest)?;
                let by_key: Vec<usize> = (0..lv.rows.len()).filter(|&i| lv.rows[i].lit() && lv.rows[i].access == k).collect();
                let list = if by_key.is_empty() {
                    (0..lv.rows.len()).filter(|&i| lv.rows[i].lit() && lv.rows[i].label().to_lowercase().starts_with(c)).collect()
                } else {
                    by_key
                };
                if list.is_empty() {
                    return None;
                }
                let next = match lv.hot.and_then(|h| list.iter().position(|&i| i == h)) {
                    Some(p) => list[(p + 1) % list.len()],
                    None => list[0],
                };
                Some((next, list.len() == 1))
            });
            if let Some((r, only)) = pick {
                set_hot(deepest, Some(r));
                reveal(deepest, r);
                if only {
                    let pt = row_point(deepest, r);
                    activate(deepest, r, true, pt);
                }
            }
        }
        _ => {}
    }
}

/// The middle of a row on screen (where a keyboard pick "happened", for dialogs the command opens).
fn row_point(li: usize, r: usize) -> POINT {
    S.with_borrow(|s| {
        let s = s.as_ref()?;
        let lv = s.levels.get(li)?;
        let (a, b) = *lv.ys.get(r)?;
        Some(POINT { x: lv.x + lv.w / 2, y: lv.y + s.view_top(lv) + (a + b) / 2 - lv.scroll })
    })
    .unwrap_or(POINT { x: 0, y: 0 })
}

unsafe fn tick() {
    // the menu ends when another window comes to the front or the owner goes away
    let gone = S.with_borrow(|s| {
        let s = s.as_ref()?;
        let fg = GetForegroundWindow();
        let ours = s.levels.iter().any(|l| l.hwnd == fg);
        Some((!s.owner.is_null() && IsWindow(s.owner) == 0) || (fg != s.fg && !ours && !fg.is_null()))
    });
    if gone == Some(true) {
        finish(Done::Cancel);
        return;
    }
    // keep the capture: clicks elsewhere must reach the menu to close it
    let root = S.with_borrow(|s| s.as_ref().and_then(|s| s.levels.first().map(|l| l.hwnd)));
    if let Some(root) = root {
        if GetCapture() != root {
            SetCapture(root);
        }
    }
    // a hover pause ran out
    let due = S.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        let p = s.pending?;
        if now() < p.2 {
            return None;
        }
        s.pending = None;
        Some(p)
    });
    if let Some((li, row, _)) = due {
        let still = S.with_borrow(|s| s.as_ref().is_some_and(|s| s.levels.get(li).is_some_and(|l| l.hot == row)));
        if still {
            match row {
                Some(r) => {
                    let has_sub = S.with_borrow(|s| s.as_ref().is_some_and(|s| s.levels[li].rows[r].live() && !matches!(s.levels[li].rows[r].sub, Sub::None)));
                    if has_sub {
                        open_sub(li, r, false);
                    } else {
                        S.with_borrow_mut(|s| {
                            if let Some(s) = s.as_mut() {
                                while s.levels.len() > li + 1 {
                                    close_last(s);
                                }
                            }
                        });
                    }
                }
                None => {}
            }
        }
    }
    // the pointer resting on a scroll arrow
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    let arrow = S.with_borrow(|s| s.as_ref().map(|s| (hit(s, p), s.sc(6))));
    if let Some((Hit::Arrow(li, d), step)) = arrow {
        scroll_by(li, d * step);
    }
    // shell submenus that fill themselves later (Send to)
    let grown: Vec<usize> = S.with_borrow(|s| {
        let Some(s) = s.as_ref() else { return vec![] };
        let t = now();
        s.levels.iter().enumerate().filter(|(_, l)| !l.shell_menu.is_null() && t < l.reread_until && menu_sig(l.shell_menu) != l.sig).map(|(i, _)| i).collect()
    });
    for li in grown {
        reread(li);
    }
    // icons the shell paints in after the menu opened
    TICKS.set(TICKS.get().wrapping_add(1));
    if TICKS.get() % 5 == 0 {
        S.with_borrow(|s| {
            if let Some(s) = s.as_ref() {
                let t = now();
                s.levels.iter().filter(|l| t < l.repaint_until).for_each(|l| {
                    InvalidateRect(l.hwnd, null(), 0);
                });
            }
        });
    }
}

thread_local! {
    static TICKS: Cell<u32> = const { Cell::new(0) };
}

/// Changes when items or their bitmaps change (Send to adds its entries first and their icons later).
unsafe fn menu_sig(m: HMENU) -> u64 {
    let n = GetMenuItemCount(m);
    let mut h = n as u64;
    for pos in 0..n.max(0) as u32 {
        let mut mi: MENUITEMINFOW = std::mem::zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_ID | MIIM_BITMAP | MIIM_FTYPE | MIIM_STATE;
        GetMenuItemInfoW(m, pos, 1, &mut mi);
        h = h.wrapping_mul(0x0100_0000_01B3) ^ mi.wID as u64 ^ (mi.hbmpItem as usize as u64).rotate_left(17) ^ (mi.fState as u64) << 40 ^ (mi.fType as u64) << 48;
    }
    h
}

/// Reads a shell submenu again (it filled itself in after it was opened) and resizes its popup.
unsafe fn reread(li: usize) {
    S.with_borrow_mut(|s| {
        let Some(s) = s.as_mut() else { return };
        let (hm, sh) = match (s.levels.get(li), s.shell.as_ref()) {
            (Some(l), Some(sh)) => (l.shell_menu, sh),
            _ => return,
        };
        let rows = shell_rows(sh, hm, &s.filters);
        if rows.is_empty() {
            return;
        }
        // anything opened from this level was opened from the old rows
        while s.levels.len() > li + 1 {
            close_last(s);
        }
        let (ys, content_h, width) = layout(s, &rows);
        let mon = s.mon;
        let max_h = s.max_h();
        let (ys, content_h, h, scrolling) = fit_level(ys, content_h, max_h, s.sc(PAD), s.sc(ARROW));
        let corner = s.corner();
        let lv = &mut s.levels[li];
        lv.sig = menu_sig(hm);
        lv.rows = rows;
        lv.ys = ys;
        lv.content_h = content_h;
        lv.scrolling = scrolling;
        lv.hot = None;
        lv.scroll = 0;
        let x = if lv.x + width > mon.right { (mon.right - width).max(mon.left) } else { lv.x };
        let y = lv.y.min(mon.bottom - h).max(mon.top);
        (lv.x, lv.y, lv.w, lv.h) = (x, y, width, h);
        SetWindowPos(lv.hwnd, null_mut(), x, y, width, h, SWP_NOZORDER | SWP_NOACTIVATE);
        if corner > 0 && !lv.dwm_round {
            SetWindowRgn(lv.hwnd, CreateRoundRectRgn(0, 0, width + 1, h + 1, corner, corner), 1);
        }
        InvalidateRect(lv.hwnd, null(), 0);
    });
}

// ---------------------------------------------------------------- painting

unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let b = CreateSolidBrush(c);
    FillRect(dc, &r, b);
    DeleteObject(b);
}

fn argb(c: u32) -> u32 {
    0xFF00_0000 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255)
}

/// A rounded rectangle (d = corner diameter, 0 = square), filled or outlined, anti-aliased with GDI+.
unsafe fn round(dc: HDC, r: RECT, c: u32, d: i32, outline: bool) {
    let (wd, ht) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if wd <= 0.0 || ht <= 0.0 {
        return;
    }
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        if !outline {
            fill(dc, r, c);
        }
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let (x, y) = if outline { (r.left as f32 + 0.5, r.top as f32 + 0.5) } else { (r.left as f32, r.top as f32) };
    let (wd, ht) = if outline { (wd - 1.0, ht - 1.0) } else { (wd, ht) };
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    let d = (d as f32).min(wd).min(ht);
    if d < 1.0 {
        GdipAddPathRectangle(path, x, y, wd, ht);
    } else {
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + wd - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + wd - d, y + ht - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + ht - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }
    if outline {
        let mut pen: *mut GpPen = null_mut();
        GdipCreatePen1(argb(c), 1.0, UnitPixel, &mut pen);
        GdipDrawPath(g, pen, path);
        GdipDeletePen(pen);
    } else {
        let mut br: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(argb(c), &mut br);
        GdipFillPath(g, br as *mut GpBrush, path);
        GdipDeleteBrush(br as *mut GpBrush);
    }
    GdipDeletePath(path);
    GdipDeleteGraphics(g);
}

unsafe fn dot(dc: HDC, cx: i32, cy: i32, d: i32, c: u32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(argb(c), &mut br);
    GdipFillEllipse(g, br as *mut GpBrush, cx as f32 - d as f32 / 2.0, cy as f32 - d as f32 / 2.0, d as f32, d as f32);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeleteGraphics(g);
}

unsafe fn text(dc: HDC, f: HFONT, t: &[u16], mut r: RECT, c: u32, flags: u32) {
    if t.len() <= 1 {
        return;
    }
    let old = SelectObject(dc, f);
    SetTextColor(dc, c);
    DrawTextW(dc, t.as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    SelectObject(dc, old);
}

/// How to draw a 32-bit bitmap: None = still empty (the shell paints its icons in later), Some(true) = with its alpha,
/// Some(false) = opaque (it has no alpha: AlphaBlend would make it invisible).
unsafe fn alpha_of(b: HBITMAP, bm: &BITMAP) -> Option<bool> {
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 || w * h > 512 * 512 {
        return Some(true);
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut px = vec![0u32; (w * h) as usize];
    let dc = GetDC(null_mut());
    let n = GetDIBits(dc, b, 0, h as u32, px.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS);
    ReleaseDC(null_mut(), dc);
    if n == 0 {
        return Some(true);
    }
    if px.iter().all(|&p| p == 0) {
        return None;
    }
    Some(px.iter().any(|p| p >> 24 != 0))
}

/// A private copy of a 32-bit DIB section (premultiplied; made opaque when it has no alpha). The shell paints its menu
/// icons in from another thread and may keep a bitmap selected into its own DC, and a bitmap can be selected into one DC
/// only, so drawing the shell's bitmap itself fails now and then.
/// The pixels come through GetDIBits as top-down rows: GDI knows the source's row order, GetObject does not tell it
/// (dsBmih.biHeight is positive for a top-down DIB section too), and reading the memory in place turned top-down
/// bitmaps upside down (7-Zip RT's icon, his ui kit 7 photo). The memory is read only when GetDIBits fails.
/// None: not a 32-bit DIB section; Some(None): still empty (not painted in yet).
unsafe fn dib_copy(b: HBITMAP) -> Option<Option<(HBITMAP, i32, i32)>> {
    let mut ds: DIBSECTION = std::mem::zeroed();
    if GetObjectW(b, size_of::<DIBSECTION>() as i32, &mut ds as *mut DIBSECTION as *mut _) as usize != size_of::<DIBSECTION>() {
        return None;
    }
    let bm = ds.dsBm;
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if bm.bmBits.is_null() || bm.bmBitsPixel != 32 || w <= 0 || h <= 0 || w > 1024 || h > 1024 {
        return None;
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h; // top-down
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut px = vec![0u32; (w * h) as usize];
    let sdc = GetDC(null_mut());
    let got = GetDIBits(sdc, b, 0, h as u32, px.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS);
    ReleaseDC(null_mut(), sdc);
    let mut top_down = true;
    if got != h {
        // the memory as it is; its row order is unknown here, so it is taken as bottom-up (the usual DIB order)
        let stride = bm.bmWidthBytes as usize;
        let src = std::slice::from_raw_parts(bm.bmBits as *const u8, stride * h as usize);
        px.clear();
        for row in 0..h as usize {
            for col in 0..w as usize {
                let o = row * stride + col * 4;
                px.push(u32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]));
            }
        }
        top_down = false;
    }
    if px.iter().all(|&p| p == 0) {
        return Some(None);
    }
    if !px.iter().any(|p| p >> 24 != 0) {
        px.iter_mut().for_each(|p| *p |= 0xFF00_0000);
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = if top_down { -h } else { h }; // the row order of `px`
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let ours = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if ours.is_null() || bits.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
    Some(Some((ours, w, h)))
}

unsafe fn draw_bitmap(dc: HDC, b: HBITMAP, cx: i32, cy: i32, max: i32, dim: bool, mono_color: Option<u32>) {
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(b, size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut _) == 0 {
        return;
    }
    let (bw, bh) = (bm.bmWidth, bm.bmHeight.abs());
    if bw <= 0 || bh <= 0 {
        return;
    }
    let k = (max as f32 / bw.max(bh) as f32).min(1.0);
    let (tw, th) = (((bw as f32) * k).round() as i32, ((bh as f32) * k).round() as i32);
    if bm.bmBitsPixel == 32 && mono_color.is_none() {
        match dib_copy(b) {
            Some(None) => return, // not painted in yet
            Some(Some((ours, w, h))) => {
                let src = CreateCompatibleDC(dc);
                let old = SelectObject(src, ours);
                let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: if dim { 110 } else { 255 }, AlphaFormat: AC_SRC_ALPHA as u8 };
                AlphaBlend(dc, cx - tw / 2, cy - th / 2, tw, th, src, 0, 0, w, h, bf);
                SelectObject(src, old);
                DeleteDC(src);
                DeleteObject(ours);
                return;
            }
            None => {} // not a DIB section: drawn from the bitmap itself below
        }
    }
    let alpha = if bm.bmBitsPixel == 32 && mono_color.is_none() {
        match alpha_of(b, &bm) {
            None => return, // not painted in yet
            Some(a) => a,
        }
    } else {
        false
    };
    let (x, y) = (cx - tw / 2, cy - th / 2);
    let src = CreateCompatibleDC(dc);
    let old = SelectObject(src, b);
    if let Some(c) = mono_color {
        // 1-bit: black pixels are the mark (text colour), white ones are transparent
        let (otc, obk) = (SetTextColor(dc, 0), SetBkColor(dc, 0xFFFFFF));
        StretchBlt(dc, x, y, tw, th, src, 0, 0, bw, bh, SRCAND);
        SetTextColor(dc, c);
        SetBkColor(dc, 0);
        StretchBlt(dc, x, y, tw, th, src, 0, 0, bw, bh, SRCPAINT);
        SetTextColor(dc, otc);
        SetBkColor(dc, obk);
    } else if alpha {
        let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: if dim { 110 } else { 255 }, AlphaFormat: AC_SRC_ALPHA as u8 };
        AlphaBlend(dc, x, y, tw, th, src, 0, 0, bw, bh, bf);
    } else {
        SetStretchBltMode(dc, HALFTONE);
        StretchBlt(dc, x, y, tw, th, src, 0, 0, bw, bh, SRCCOPY);
    }
    SelectObject(src, old);
    DeleteDC(src);
}

unsafe fn paint(s: &Session, li: usize, wdc: HDC) {
    let _part = crate::glass::scope(crate::glass::Part::Menus); // winrust-rt: the menus' glass switch
    let lv = &s.levels[li];
    let (wd, ht) = (lv.w, lv.h);
    // winrust-rt: Windows' see-through glass: drawn per pixel (glass.rs Canvas), so text and icons stay solid
    let mut canvas = if crate::glass::is_per_pixel(lv.hwnd) { crate::glass::Canvas::new(wdc, wd, ht) } else { None };
    let (dc, bmp) = match &canvas {
        Some(c) => (c.dc, null_mut()),
        None => (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, wd, ht)),
    };
    let oldb = if bmp.is_null() { null_mut() } else { SelectObject(dc, bmp) };
    let p = pal();
    // WinRust's own blur: the blurred wallpaper under the popup's place on the screen; else its colour
    let blurred = lv.own && crate::glass::paint_own(dc, RECT { left: lv.x, top: lv.y, right: lv.x + wd, bottom: lv.y + ht }, p.bg, style::style().light());
    if !blurred {
        fill(dc, RECT { left: 0, top: 0, right: wd, bottom: ht }, p.bg);
    }
    if let Some(c) = canvas.as_mut() {
        c.snapshot(); // what is still this background at the end is glass
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let (vt, vb) = (s.view_top(lv), s.view_bottom(lv));
    let clip = CreateRectRgn(0, vt, wd, vb);
    SelectClipRgn(dc, clip);
    for (i, r) in lv.rows.iter().enumerate() {
        let (a, b) = lv.ys[i];
        let (top, bottom) = (a - lv.scroll + vt, b - lv.scroll + vt);
        if bottom <= vt || top >= vb {
            continue;
        }
        let (left, right) = row_span(s, lv, i);
        row(s, lv, i, r, dc, RECT { left, top, right, bottom });
    }
    SelectClipRgn(dc, null_mut());
    DeleteObject(clip);
    if lv.scrolls() {
        let max = lv.content_h - (vb - vt);
        let up = RECT { left: 0, top: 0, right: wd, bottom: vt };
        let down = RECT { left: 0, top: vb, right: wd, bottom: ht };
        let off = style::mix(p.dim, p.bg, 0.6);
        text(dc, s.fonts.glyph, &w("\u{E70E}"), up, if lv.scroll > 0 { p.dim } else { off }, DT_CENTER | DT_NOPREFIX);
        text(dc, s.fonts.glyph, &w("\u{E70D}"), down, if lv.scroll < max { p.dim } else { off }, DT_CENTER | DT_NOPREFIX);
    }
    if !lv.dwm_round {
        round(dc, RECT { left: 0, top: 0, right: wd, bottom: ht }, p.line, s.corner(), true); // Windows 11 outlines it itself
    }
    match canvas.as_mut() {
        Some(c) => {
            c.matte(crate::glass::panel_glass_alpha());
            crate::glass::present(wdc, c, 255);
        }
        None => {
            BitBlt(wdc, 0, 0, wd, ht, dc, 0, 0, SRCCOPY);
            SelectObject(dc, oldb);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}

unsafe fn row(s: &Session, lv: &Level, i: usize, r: &Row, dc: HDC, rc: RECT) {
    let p = pal();
    let sc = |v: i32| s.sc(v);
    match r.kind {
        Kind::Quick => {
            if lv.hot == Some(i) {
                round(dc, RECT { left: rc.left + sc(2), top: rc.top + sc(1), right: rc.right - sc(2), bottom: rc.bottom - sc(1) }, p.hover, if style::style().square() { 0 } else { sc(5) }, false);
            }
            let split = rc.bottom - sc(16);
            if let RIcon::Glyph(glyph) = r.icon {
                text(dc, s.fonts.glyph, &w(glyph), RECT { bottom: split, ..rc }, p.text, DT_CENTER | DT_NOPREFIX);
            }
            text(dc, s.fonts.small, &r.text, RECT { left: rc.left + sc(2), right: rc.right - sc(2), top: split - sc(2), ..rc }, p.text, DT_CENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
        Kind::Sep => {
            let y = (rc.top + rc.bottom) / 2;
            fill(dc, RECT { left: rc.left + sc(12), top: y, right: rc.right - sc(12), bottom: y + 1 }, p.line);
        }
        Kind::Head => {
            let icon_box = RECT { left: rc.left + sc(14), top: rc.top + sc(9), right: rc.left + sc(54), bottom: rc.bottom - sc(9) };
            let (cx, cy) = ((icon_box.left + icon_box.right) / 2, (icon_box.top + icon_box.bottom) / 2);
            match r.icon {
                RIcon::Hicon(h) => {
                    DrawIconEx(dc, cx - sc(16), cy - sc(16), h, sc(32), sc(32), 0, null_mut(), DI_NORMAL);
                }
                RIcon::Bitmap(b) => draw_bitmap(dc, b, cx, cy, sc(32), false, None),
                RIcon::Glyph(g) => text(dc, s.fonts.big_glyph, &w(g), icon_box, p.text, DT_CENTER | DT_NOPREFIX),
                _ => {}
            }
            let mid = (rc.top + rc.bottom) / 2;
            text(dc, s.fonts.title, &r.text, RECT { left: rc.left + sc(64), top: rc.top + sc(6), right: rc.right - sc(12), bottom: mid + sc(2) }, p.text, if s.cues { 0 } else { DT_HIDEPREFIX });
            text(dc, s.fonts.small, &r.sub_text, RECT { left: rc.left + sc(64), top: mid, right: rc.right - sc(12), bottom: rc.bottom - sc(8) }, p.dim, DT_NOPREFIX);
            fill(dc, RECT { left: rc.left, top: rc.bottom - 1, right: rc.right, bottom: rc.bottom }, p.line);
        }
        Kind::Item => {
            let hot = lv.hot == Some(i);
            let sel = hot && !r.disabled;
            if hot {
                let pill = RECT { left: rc.left + sc(4), top: rc.top + sc(1), right: rc.right - sc(4), bottom: rc.bottom - sc(1) };
                round(dc, pill, if r.disabled { style::mix(p.bg, p.hover, 0.5) } else { p.hover }, if style::style().square() { 0 } else { sc(8) }, false);
            }
            if let RIcon::Owner { id, data, menu, .. } = r.icon {
                if let Some(sh) = &s.shell {
                    let mut di: DRAWITEMSTRUCT = std::mem::zeroed();
                    di.CtlType = ODT_MENU;
                    di.itemID = id;
                    di.itemAction = ODA_DRAWENTIRE;
                    di.itemState = if sel { ODS_SELECTED } else { 0 } | if r.disabled { ODS_DISABLED } else { 0 };
                    di.hwndItem = menu as HWND;
                    di.hDC = dc;
                    di.rcItem = rc;
                    di.itemData = data;
                    sh.msg(WM_DRAWITEM, 0, &di as *const DRAWITEMSTRUCT as isize);
                }
                return;
            }
            let off = style::mix(p.dim, p.bg, 0.45);
            let color = if r.disabled { off } else if r.danger { style::BAD } else { p.text };
            let (cx, cy) = (rc.left + sc(24), (rc.top + rc.bottom) / 2);
            let icon_px = sc(if s.touch { 20 } else { 16 });
            match r.icon {
                RIcon::Glyph(g) => text(dc, s.fonts.glyph, &w(g), RECT { left: rc.left + sc(12), right: rc.left + sc(36), ..rc }, if r.disabled { off } else if r.danger { style::BAD } else { p.dim }, DT_CENTER | DT_NOPREFIX),
                RIcon::Hicon(h) => {
                    DrawIconEx(dc, cx - icon_px / 2, cy - icon_px / 2, h, icon_px, icon_px, 0, null_mut(), DI_NORMAL);
                }
                RIcon::Bitmap(b) => draw_bitmap(dc, b, cx, cy, sc(24), r.disabled, None),
                RIcon::Mono(b) => draw_bitmap(dc, b, cx, cy, sc(24), r.disabled, Some(if r.disabled { off } else { p.dim })),
                RIcon::Swatch(c) => {
                    let q = RECT { left: cx - sc(7), top: cy - sc(7), right: cx + sc(7), bottom: cy + sc(7) };
                    round(dc, q, c, sc(5), false);
                    round(dc, q, p.line, sc(5), true);
                }
                RIcon::Callback { id, data, menu } => {
                    if let Some(sh) = &s.shell {
                        let mut di: DRAWITEMSTRUCT = std::mem::zeroed();
                        di.CtlType = ODT_MENU;
                        di.itemID = id;
                        di.itemAction = ODA_DRAWENTIRE;
                        di.itemState = if sel { ODS_SELECTED } else { 0 } | if r.disabled { ODS_DISABLED } else { 0 };
                        di.hwndItem = menu as HWND;
                        di.hDC = dc;
                        let half = sc(8);
                        di.rcItem = RECT { left: cx - half, top: cy - half, right: cx + half, bottom: cy + half };
                        di.itemData = data;
                        sh.msg(WM_DRAWITEM, 0, &di as *const DRAWITEMSTRUCT as isize);
                    }
                }
                RIcon::None | RIcon::Owner { .. } => {}
            }
            let right = rc.right - sc(RIGHT_W);
            let hint_w = if r.hint.len() > 1 { text_w(dc, s.fonts.text, &r.hint, DT_NOPREFIX) } else { 0 };
            if hint_w > 0 {
                text(dc, s.fonts.text, &r.hint, RECT { left: right - hint_w, right, ..rc }, if r.disabled { off } else { p.dim }, DT_RIGHT | DT_NOPREFIX);
            }
            let label_r = RECT { left: rc.left + sc(TEXT_X), right: right - if hint_w > 0 { hint_w + sc(HINT_GAP) / 2 } else { 0 }, ..rc };
            text(dc, if r.bold { s.fonts.bold } else { s.fonts.text }, &r.text, label_r, color, if s.cues { 0 } else { DT_HIDEPREFIX });
            let mark = RECT { left: rc.right - sc(RIGHT_W), right: rc.right - sc(6), ..rc };
            if !matches!(r.sub, Sub::None) {
                text(dc, s.fonts.glyph, &w("\u{E76C}"), mark, if r.disabled { off } else { p.dim }, DT_CENTER | DT_NOPREFIX);
            } else if r.check == 1 {
                text(dc, s.fonts.glyph, &w("\u{E73E}"), mark, if r.disabled { off } else { p.accent }, DT_CENTER | DT_NOPREFIX);
            } else if r.check == 2 {
                dot(dc, (mark.left + mark.right) / 2, cy, sc(7), if r.disabled { off } else { p.accent });
            }
        }
    }
}

/// Offscreen BMP snapshot of `menu` painted by the real menu renderer without opening a modal window loop; used by
/// UI preview tests so context menu layout can be reviewed before packaging. Never called by production shell code.
#[doc(hidden)]
pub fn debug_snapshot(menu: &Menu, scale: f32, hot_row: Option<usize>, path: &std::path::Path) {
    unsafe {
        gdiplus();
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let fonts = Fonts {
            text: font(px(15), 400, style::ui_face()),
            bold: font(px(15), 600, style::ui_face()),
            glyph: font(px(16), 400, style::icon_face()),
            big_glyph: font(px(24), 400, style::icon_face()),
            title: font(px(15), 600, style::ui_face()),
            small: font(px(12), 400, style::ui_face()),
        };
        let filters = Filters { verbs: menu.hide_verbs.clone(), labels: menu.hide_labels.clone() };
        let rows = our_rows(menu, menu.shell.as_ref(), &filters);
        let mon = RECT { left: 0, top: 0, right: 2400, bottom: 2400 };
        let mut s = Session {
            scroll_only: menu.scroll_only,
            owner: null_mut(),
            levels: Vec::new(),
            shell: None,
            filters,
            touch: true,
            cues: false,
            scale,
            fonts,
            done: None,
            armed: false,
            open_pt: POINT { x: 0, y: 0 },
            pick_pt: POINT { x: 0, y: 0 },
            pending: None,
            drag: None,
            fg: null_mut(),
            alt_alone: false,
            mon,
            work: mon,
        };
        let (ys, content_h, width) = layout(&s, &rows);
        let (ys, content_h, h, scrolling) = fit_level(ys, content_h, mon.bottom, s.sc(PAD), s.sc(ARROW));
        s.levels.push(Level { hwnd: null_mut(), rows, ys, content_h, scrolling, w: width, h, x: 0, y: 0, scroll: 0, hot: hot_row,
            from: 0, shell_menu: null_mut(), reread_until: 0, sig: 0, dwm_round: false, own: false, repaint_until: 0 });
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        assert!(!bitmap.is_null());
        let previous = SelectObject(dc, bitmap);
        paint(&s, 0, dc);
        GdiFlush();
        let data = std::slice::from_raw_parts(pixels.cast::<u8>(), (width * h * 4) as usize);
        let mut out = Vec::with_capacity(54 + data.len());
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54u32 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(std::slice::from_raw_parts((&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(), 40));
        out.extend_from_slice(data);
        std::fs::write(path, out).unwrap();
        SelectObject(dc, previous);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_filter_matches_exact_verbs_and_explicit_prefixes() {
        let filters = vec!["open".into(), "windows.terminal.*".into()];
        assert!(super::hidden_shell_verb(&filters, "Open"));
        assert!(super::hidden_shell_verb(&filters, "Windows.Terminal.OpenHere"));
        assert!(!super::hidden_shell_verb(&filters, "openwith"));
        assert!(!super::hidden_shell_verb(&filters, "Windows.TerminalPreview"));
    }

    #[test]
    fn stacked_separators_and_empty_filtered_groups_are_cleaned() {
        let mut menu = super::Menu::new();
        menu.sep();
        let filters = super::Filters { verbs: vec![], labels: vec![] };
        assert!(super::our_rows(&menu, None, &filters).is_empty());
        menu.item(1, "", "First");
        menu.sep();
        menu.sep();
        menu.item(2, "", "Last");
        menu.sep();
        let rows = super::our_rows(&menu, None, &filters);
        assert_eq!(rows.len(), 3);
        assert!(rows[1].kind == super::Kind::Sep);
    }

    #[test]
    fn scrolling_replaces_outer_padding_with_the_arrow_bands() {
        let rows = vec![(6, 40), (40, 74), (74, 108)];
        let (ys, content, h, scrolls) = fit_level(rows.clone(), 114, 90, 6, 22);
        assert!(scrolls);
        assert_eq!(content, 102);
        assert_eq!(h, 90);
        assert_eq!(ys, vec![(0, 34), (34, 68), (68, 102)]);
        assert_eq!(content - (h - 2 * 22), 56); // the last row aligns with the bottom arrow at full scroll

        let (ys, content, h, scrolls) = fit_level(rows, 80, 90, 6, 22);
        assert!(!scrolls);
        assert_eq!((content, h), (80, 80));
        assert_eq!(ys[0], (6, 40)); // a fitting menu keeps its ordinary padding
    }

    #[test]
    fn tiled_submenus_keep_their_rows_and_action() {
        let mut sub = Menu::new();
        sub.item(42, "", "Command");
        let mut menu = Menu::new();
        menu.quick_submenu("", "More", sub);
        let rows = our_rows(&menu, None, &Filters { verbs: vec![], labels: vec![] });
        assert_eq!(rows.len(), 1);
        assert!(rows[0].kind == Kind::Quick);
        assert!(rows[0].act == Act::None);
        let Sub::Ours(sub) = &rows[0].sub else { panic!("tile lost its submenu") };
        assert_eq!(sub.len(), 1);
        assert!(sub[0].act == Act::Ours(42));
    }

    #[test]
    fn outside_touch_pointer_down_cancels_and_is_swallowed_not_dispatched() {
        // Drives the real modal-loop filter handle() with a synthetic WM_POINTERDOWN. Unknown pointer id falls back to
        // lParam screen coordinates, so the test needs no window and no real finger.
        unsafe {
            let rows = vec![Row::sep()];
            let mon = RECT { left: 0, top: 0, right: 2400, bottom: 2400 };
            let mk_session = || Session {
                scroll_only: false,
                owner: null_mut(),
                levels: vec![Level {
                    hwnd: null_mut(),
                    rows: rows.clone(),
                    ys: vec![(0, 40)],
                    content_h: 40,
                    scrolling: false,
                    w: 220,
                    h: 80,
                    x: 100,
                    y: 100,
                    scroll: 0,
                    hot: None,
                    from: 0,
                    shell_menu: null_mut(),
                    reread_until: 0,
                    sig: 0,
                    dwm_round: false,
                    own: false,
                    repaint_until: 0,
                }],
                shell: None,
                filters: Filters { verbs: vec![], labels: vec![] },
                touch: true,
                cues: false,
                scale: 1.0,
                fonts: std::mem::zeroed(),
                done: None,
                armed: true,
                open_pt: POINT { x: 150, y: 120 },
                pick_pt: POINT { x: 150, y: 120 },
                pending: None,
                drag: None,
                fg: null_mut(),
                alt_alone: false,
                mon,
                work: mon,
            };
            let pm_msg = |x: i32, y: i32| MSG {
                hwnd: null_mut(),
                message: WM_POINTERDOWN,
                wParam: 0x77_0000 + 1, // high bits ignored: id = 1 (no live pointer 1 during unit test)
                lParam: (((y as u32) & 0xFFFF) << 16 | ((x as u32) & 0xFFFF)) as isize,
                time: 0,
                pt: POINT { x, y },
            };

            S.set(Some(mk_session()));
            // Far outside (on the Start tiles behind the menu): handled/swallowed and menu cancelled.
            assert!(handle(&pm_msg(20, 500)));
            assert!(S.with_borrow(|s| s.as_ref().is_some_and(|s| matches!(s.done, Some(Done::Cancel)))));

            // Right edge is exclusive (x=320 is outside w=220 from x=100).
            S.set(Some(mk_session()));
            assert!(handle(&pm_msg(320, 120)));
            assert!(S.with_borrow(|s| s.as_ref().is_some_and(|s| s.done.is_some())));

            // Inside the menu: NOT consumed here (returns false so normal menu touch handling promotes mouse messages),
            // and menu stays open.
            S.set(Some(mk_session()));
            assert!(!handle(&pm_msg(150, 110)));
            assert!(S.with_borrow(|s| s.as_ref().is_some_and(|s| s.done.is_none())));
            assert!(!handle(&pm_msg(100, 100)));
            assert!(!handle(&pm_msg(319, 179)));
            assert!(S.with_borrow(|s| s.as_ref().is_some_and(|s| s.done.is_none())));
            S.set(None);
        }
    }

    #[test]
    fn owner_supplied_bitmaps_keep_their_native_check_marks() {
        static BMP: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
        fn icon(_: usize) -> Icon { Icon::Bitmap(BMP.load(Relaxed) as HBITMAP) }
        unsafe {
            let pixel = [0x80u8, 0x80, 0x80, 0xff];
            let bitmap = CreateBitmap(1, 1, 1, 32, pixel.as_ptr().cast());
            assert!(!bitmap.is_null());
            BMP.store(bitmap as isize, Relaxed);
            let menu = CreatePopupMenu();
            assert_ne!(AppendMenuW(menu, MF_OWNERDRAW | MF_CHECKED, 77, 55usize as *const u16), 0);

            let previous = native::put_owner_icon(Some(icon));
            let rows = hmenu_rows(None, menu, &Filters { verbs: vec![], labels: vec![] });
            assert_eq!(rows.len(), 1);
            assert!(matches!(rows[0].act, Act::Ours(77)));
            assert_eq!(rows[0].check, 1);
            assert!(matches!(rows[0].icon, RIcon::Bitmap(b) if b == bitmap));

            // A bitmap already stored on an ordinary owner-drawn HMENU row is its checked image, as before.
            native::put_owner_icon(previous);
            let mi = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_BITMAP, hbmpItem: bitmap, ..Default::default() };
            assert_ne!(SetMenuItemInfoW(menu, 0, 1, &mi), 0);
            let rows = hmenu_rows(None, menu, &Filters { verbs: vec![], labels: vec![] });
            assert_eq!(rows[0].check, 0);
            DestroyMenu(menu);
            DeleteObject(bitmap);
        }
    }
}
