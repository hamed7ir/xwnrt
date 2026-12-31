use super::*;
use std::{collections::HashMap, time::Duration};
use windows_sys::Win32::{Foundation::POINT, UI::Input::KeyboardAndMouse::GetCapture};
use winrust_common::virtual_desktops::Desktops;
use windows::{core::GUID, Win32::{
    Foundation::HWND as ComWindow,
    System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
    UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager},
}};
use windows_sys::Win32::{System::{Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW}, RemoteDesktop::ProcessIdToSessionId},
    UI::Input::KeyboardAndMouse::{INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VK_CONTROL, VK_DELETE, VK_F4, VK_LEFT, VK_LWIN, VK_RIGHT, VK_TAB}};

pub(super) const LOAD: usize = 11;
pub(super) const PREVIEW: usize = 12;
pub(super) const ACTION: usize = 13;
const SCROLL: usize = 14;
const HOLD_MENU: usize = 15;
const CARD_BAND: i32 = 22;
const TILE_COLS: usize = 3; // three square desktop buttons per row; rows appear only as desktops are added
const MENU_ID_SWITCH: u32 = 1;
const MENU_ID_SHOW_DESK: u32 = 2;
const MENU_ID_SHOW_ALL: u32 = 3;
const MENU_ID_CLOSE_KEEP: u32 = 4;
const MENU_ID_CLOSE_OPTIONS: u32 = 5;

/// What a press-and-hold is aiming at: an app card or a desktop button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HoldWhat { Card(usize), Desktop(usize) }

thread_local! {
    static HOLD_TARGET: std::cell::Cell<Option<(HoldWhat, i32, i32)>> = const { std::cell::Cell::new(None) };
    static LAST_MENU_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Swallows a duplicate context menu request (e.g. Windows' own touch-hold WM_CONTEXTMENU arriving after ours).
fn menu_cooldown_ok(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|at| now.duration_since(at) >= Duration::from_millis(800))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View { All, Desk(usize), Add }

struct Entry {
    window: HWND,
    pid: u32,
    desk: Option<GUID>,
    app: String,
    label: String,
    title: String,
    icon: HICON,
    thumb: Option<(isize, SIZE)>,
    thumb_visible: bool,
    last_props: Option<(RECT, RECT, u8)>,
}

struct Browser {
    ids: Vec<GUID>,
    current: Option<GUID>,
    entries: Vec<Entry>,
    selected: View,
    hover: Option<View>,
    focus: Option<View>,
    preview: Option<View>,
    cards: Vec<(usize, RECT)>,
    headings: Vec<(usize, i32)>,
    active: Option<usize>,
    scroll: i32,
    scroll_target: i32,
    scrolling: bool,
    loaded: bool,
    alt_order: Option<(Vec<usize>, usize)>,
    end: i32,
    width: i32,
    height: i32,
    press: Option<(i32, i32, bool)>,
    modal: bool,
}

enum Goal { Switch, Activate(HWND, u32), Close(bool) }

struct Pending {
    target: GUID,
    goal: Goal,
    deadline: Instant,
    last_step: Option<(GUID, Instant)>,
    close_sent: bool,
}

thread_local! {
    static BROWSER: RefCell<Option<Browser>> = const { RefCell::new(None) };
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

fn manager() -> Option<IVirtualDesktopManager> {
    unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).ok() }
}

fn desktop_of(manager: &IVirtualDesktopManager, window: HWND) -> Option<GUID> {
    unsafe { manager.GetWindowDesktopId(ComWindow(window)).ok().filter(|id| *id != GUID::zeroed()) }
}

const DESKTOP_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

fn registry_ids(name: &str) -> Vec<GUID> { read_ids(DESKTOP_KEY, name) }

fn desktop_ids(service: Option<&Desktops>) -> Vec<GUID> {
    service.and_then(|service| service.ids().ok())
        .map(|ids| ids.into_iter().map(GUID::from_u128).collect())
        .unwrap_or_else(|| registry_ids("VirtualDesktopIDs"))
}

fn read_ids(key: &str, name: &str) -> Vec<GUID> {
    let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let key = wide(key);
    let mut bytes = [0u8; 4096];
    let mut len = bytes.len() as u32;
    let result = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), wide(name).as_ptr(),
        RRF_RT_REG_BINARY, null_mut(), bytes.as_mut_ptr().cast(), &mut len) };
    if result != 0 || len % 16 != 0 || len as usize > bytes.len() { return Vec::new(); }
    bytes[..len as usize].chunks_exact(16)
        .map(|chunk| GUID::from_values(u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
            u16::from_le_bytes(chunk[4..6].try_into().unwrap()),
            u16::from_le_bytes(chunk[6..8].try_into().unwrap()), chunk[8..].try_into().unwrap()))
        .collect()
}

fn current_id(manager: Option<&IVirtualDesktopManager>, ids: &[GUID]) -> Option<GUID> {
    if ids.len() == 1 { return ids.first().copied(); }
    let mut session = 0;
    let session_id = (unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } != 0)
        .then(|| format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\VirtualDesktops"))
        .and_then(|key| read_ids(&key, "CurrentVirtualDesktop").into_iter().find(|id| ids.contains(id)));
    session_id.or_else(|| registry_ids("CurrentVirtualDesktop").into_iter().find(|id| ids.contains(id)))
        .or_else(|| unsafe {
            let manager = manager?;
            let mut identified = None;
            for window in apps() {
                if !manager.IsWindowOnCurrentVirtualDesktop(ComWindow(window)).is_ok_and(|on_current| on_current.as_bool()) { continue; }
                let Some(id) = desktop_of(manager, window).filter(|id| ids.contains(id)) else { continue; };
                if identified.is_some_and(|existing| existing != id) { return None; }
                identified = Some(id);
            }
            identified
        })
}

unsafe extern "system" fn collect(window: HWND, context: LPARAM) -> i32 {
    if app_window(window) { (*(context as *mut Vec<HWND>)).push(window); }
    1
}

unsafe fn windows() -> Vec<HWND> {
    let mut windows = Vec::new();
    EnumWindows(Some(collect), (&mut windows as *mut Vec<HWND>) as LPARAM);
    windows
}

unsafe fn entries(manager: Option<&IVirtualDesktopManager>, current: Option<GUID>) -> Vec<Entry> {
    let mut labels = HashMap::new();
    windows().into_iter().filter_map(|window| {
        let desk = manager.and_then(|manager| desktop_of(manager, window));
        if desk.is_none() || desk == current {
            if !listable(window) { return None; }
        } else {
            // On other virtual desktops, Windows cloaks windows with DWM_CLOAKED_SHELL (2).
            // Still exclude suspended/hidden UWP apps (DWM_CLOAKED_APP = 1 | DWM_CLOAKED_INHERITED = 4).
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), size_of::<u32>() as u32);
            if (cloaked & !2) != 0 { return None; }
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        let exe = labels.entry(pid).or_insert_with(|| winrust_common::proc::exe_name(pid).unwrap_or_default());
        let aumid = if exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") { crate::win_aumid(window) } else { String::new() };
        let mut text = [0u16; 192];
        let count = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
        let title = String::from_utf16_lossy(&text[..count]);
        let (app, label) = if !aumid.is_empty() {
            (aumid, title.clone())
        } else if exe.is_empty() || exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            (format!("window:{}", window as usize), title.clone())
        } else {
            (exe.to_lowercase(), exe.trim_end_matches(".exe").to_string())
        };
        let icon = GetClassLongPtrW(window, GCLP_HICON) as HICON;
        Some(Entry { window, pid, desk, app, label, title, icon, thumb: None, thumb_visible: false, last_props: None })
    }).collect()
}

pub(super) fn active() -> bool { BROWSER.with_borrow(Option::is_some) }
pub(super) fn modal() -> bool { BROWSER.with_borrow(|state| state.as_ref().is_some_and(|state| state.modal)) }

pub(super) unsafe fn reset(window: HWND) {
    for timer in [LOAD, PREVIEW, SCROLL, HOLD_MENU] { KillTimer(window, timer); }
    HOLD_TARGET.set(None);
    LAST_MENU_AT.set(None);
    SCROLL_WHEEL_POS.set(None);
    SCROLL_WHEEL_FRAC.set(0.0);
    DRAG_VEL.set(None);
    if let Some(state) = BROWSER.take() {
        for entry in state.entries {
            if let Some((thumb, _)) = entry.thumb.filter(|(thumb, _)| *thumb != 0) {
                DwmUnregisterThumbnail(thumb);
            }
        }
    }
}

pub(super) unsafe fn begin(window: HWND, width: i32, height: i32) {
    BROWSER.set(Some(Browser { ids: Vec::new(), current: None, entries: Vec::new(), selected: View::All,
        hover: None, focus: None, preview: None, cards: Vec::new(), headings: Vec::new(), active: None,
        scroll: 0, scroll_target: 0, scrolling: false, loaded: false, alt_order: None,
        end: 0, width, height, press: None, modal: false }));
    SetTimer(window, LOAD, 30, None);
}

/// On the first load select the current desktop; on refresh keep the user's chosen desktop view by GUID (the list of
/// desktop GUIDs may have grown or shrunk, so an index alone can point at the wrong desktop) and fall back to current.
fn resolve_selected_view(loaded: bool, prev: View, prev_ids: &[GUID], new_ids: &[GUID], current: Option<GUID>) -> View {
    if loaded {
        match prev {
            View::All => View::All,
            View::Desk(i) => prev_ids.get(i)
                .and_then(|g| new_ids.iter().position(|n| n == g))
                .map(View::Desk)
                .unwrap_or_else(|| new_ids.iter().position(|id| Some(*id) == current).map_or(View::All, View::Desk)),
            View::Add => View::All,
        }
    } else {
        new_ids.iter().position(|id| Some(*id) == current).map_or(View::All, View::Desk)
    }
}

thread_local! {
    // (sc12, sc14, face) -> (body font, glyph font); cached so each paint does not CreateFontW + DeleteObject twice
    static DESK_FONTS: std::cell::RefCell<Option<((i32, i32, String), (HFONT, HFONT))>> = const { std::cell::RefCell::new(None) };
}

fn desk_fonts() -> (HFONT, HFONT) {
    let face = style::ui_face().to_string();
    let key = (draw::sc(12), draw::sc(14), face.clone());
    let cached = DESK_FONTS.with(|c| c.borrow().as_ref().and_then(|(k, f)| if *k == key { Some(*f) } else { None }));
    if let Some(f) = cached { return f; }
    let pair = unsafe { (draw::font(12, 400, &face), draw::font(14, 400, "Segoe MDL2 Assets")) };
    DESK_FONTS.with(|c| {
        if let Some((_, old)) = c.borrow_mut().replace((key, pair)) {
            unsafe { DeleteObject(old.0 as _); DeleteObject(old.1 as _); }
        }
    });
    pair
}

unsafe fn load(window: HWND) {
    let manager = manager();
    let service = Desktops::open();
    let ids = desktop_ids(service.as_ref().ok());
    let current = service.as_ref().ok().and_then(|service| service.current().ok())
        .map(GUID::from_u128).filter(|id| ids.contains(id))
        .or_else(|| current_id(manager.as_ref(), &ids));
    let entries = entries(manager.as_ref(), current);
    let status = service.as_ref().map_or_else(|hr| format!("HRESULT {hr:#010x}"), |_| "connected".into());
    winrust_common::trace::log("switcher", &format!("desktop strip: {} desktops, {} windows, current known={}, service {status}", ids.len(), entries.len(), current.is_some()));
    BROWSER.with_borrow_mut(|state| if let Some(state) = state {
        let prev_selected = state.selected;
        let prev_ids = std::mem::take(&mut state.ids);
        state.selected = resolve_selected_view(state.loaded, prev_selected, &prev_ids, &ids, current);
        state.ids = ids;
        state.current = current;
        for entry in std::mem::replace(&mut state.entries, entries) {
            if let Some((thumb, _)) = entry.thumb.filter(|(thumb, _)| *thumb != 0) { DwmUnregisterThumbnail(thumb); }
        }
        state.loaded = true;
        // keep alt_order across timer refreshes; a finished Alt+Tab action clears it itself
        state.active = None;
        state.layout();
    });
    refresh(window);
}

/// Wide filter button on the left of the bar below the grid ("All windows", or the filtered "Desktop N": tap for all).
fn all_bar_rect(width: i32, top: i32) -> RECT { rc(sc(8), top - sc(25), width - sc(62), top - sc(2)) }

/// Finger-sized "+" (new desktop) button on the right of that bar.
fn add_bar_rect(width: i32, top: i32) -> RECT { rc(width - sc(52), top - sc(25), width - sc(8), top - sc(2)) }

fn tile_h() -> i32 { sc(52).max(1) }

fn grid_last_bottom(count: usize) -> Option<i32> {
    if count == 0 { return None; }
    let pitch = tile_h() + sc(6).max(1);
    let rows = (count + TILE_COLS - 1) / TILE_COLS;
    Some(sc(8) + (rows as i32 - 1) * pitch + tile_h())
}

/// Three equal square desktop buttons per row starting at the top of the strip; short last rows stay left-aligned.
fn tile_rects(count: usize, width: i32) -> Vec<RECT> {
    let gap = sc(6).max(1);
    let side = sc(8);
    let tile_w = ((width - 2 * side - (TILE_COLS as i32 - 1) * gap) / TILE_COLS as i32).max(1);
    (0..count).map(|i| {
        let row = (i / TILE_COLS) as i32;
        let col = (i % TILE_COLS) as i32;
        let left = side + col * (tile_w + gap);
        let top = sc(8) + row * (tile_h() + gap);
        rc(left, top, left + tile_w, top + tile_h())
    }).collect()
}

/// Row budget so desktop buttons never take more than roughly the top third of the strip away from app cards.
fn max_grid_desktops(height: i32) -> usize {
    let pitch = tile_h() + sc(6).max(1);
    let budget = (height / 3).max(sc(8) + tile_h());
    let (mut total, mut rows) = (0usize, 0i32);
    loop {
        let bottom = sc(8) + rows * pitch + tile_h();
        if rows > 0 && bottom > budget { break; }
        total += TILE_COLS;
        rows += 1;
        if rows >= 8 { break; }
    }
    total.max(TILE_COLS)
}

fn grid_views(desktops: usize, height: i32) -> Vec<View> {
    (0..desktops.min(max_grid_desktops(height))).map(View::Desk).collect()
}

impl Browser {
    fn tiles(&self) -> Vec<(View, RECT)> {
        let views = grid_views(self.ids.len(), self.height);
        let rects = tile_rects(views.len(), self.width);
        let top = self.top();
        let mut out = Vec::with_capacity(views.len() + 2);
        out.extend(views.into_iter().zip(rects));
        out.push((View::All, all_bar_rect(self.width, top)));
        out.push((View::Add, add_bar_rect(self.width, top)));
        out
    }

    fn top(&self) -> i32 {
        let count = grid_views(self.ids.len(), self.height).len();
        grid_last_bottom(count).map_or(sc(8), |b| b) + sc(27)
    }

    fn view(&self) -> View { self.preview.unwrap_or(self.selected) }

    fn layout(&mut self) {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut lookup = HashMap::new();
        let filter = match self.view() { View::Desk(index) => self.ids.get(index).copied(), _ => None };
        for (index, entry) in self.entries.iter().enumerate() {
            if filter.is_some() && entry.desk != filter && !(entry.desk.is_none() && filter == self.current) { continue; }
            let group = *lookup.entry(&entry.app).or_insert_with(|| { groups.push(Vec::new()); groups.len() - 1 });
            groups[group].push(index);
        }
        self.cards.clear();
        self.headings.clear();
        let mut top = self.top();
        for group in groups {
            let paired = group.len() > 1;
            let columns = if paired { 2 } else { 1 };
            let card_width = (self.width - sc(22) - (columns - 1) * sc(6)) / columns;
            let card_height = sc(if paired { 69 + CARD_BAND } else { BOX_H + TITLE_H + CARD_BAND });
            if paired {
                self.headings.push((group[0], top));
                top += sc(20);
            }
            for (offset, index) in group.into_iter().enumerate() {
                let left = sc(11) + (offset as i32 % columns) * (card_width + sc(6));
                self.cards.push((index, rc(left, top, left + card_width, top + card_height)));
                if offset as i32 % columns == columns - 1 { top += card_height + sc(5); }
            }
            if paired && self.cards.last().is_some_and(|(_, rect)| rect.top == top) { top += card_height + sc(5); }
            top += sc(7);
        }
        self.end = top;
        self.clamp();
    }

    fn clamp(&mut self) {
        let max = (self.end - self.height).max(0);
        self.scroll = self.scroll.clamp(0, max);
        self.scroll_target = self.scroll_target.clamp(0, max);
    }

    fn reveal(&mut self, entry: usize) {
        if let Some((_, rect)) = self.cards.iter().find(|(index, _)| *index == entry) {
            if rect.top - self.scroll < self.top() { self.scroll = rect.top - self.top(); }
            if rect.bottom - self.scroll > self.height { self.scroll = rect.bottom - self.height; }
            self.scroll_target = self.scroll;
            SCROLL_WHEEL_POS.set(None);
            self.clamp();
        }
    }

    fn badge(&self, entry: &Entry) -> String {
        self.ids.iter().position(|id| Some(*id) == entry.desk)
            .map_or_else(|| "D?".into(), |index| format!("D{}", index + 1))
    }

    fn card(&self, x: i32, y: i32) -> Option<usize> {
        if y < self.top() { return None; }
        self.cards.iter().find(|(_, rect)| draw::inside(rect, x, y + self.scroll)).map(|(index, _)| *index)
    }

    fn card_close(&self, x: i32, y: i32) -> Option<usize> {
        if y < self.top() { return None; }
        self.cards.iter().find(|(_, rect)| draw::inside(&card_close_rect(*rect), x, y + self.scroll)).map(|(index, _)| *index)
    }
}

fn desktop_tile_at(state: &Browser, x: i32, y: i32) -> Option<usize> {
    state.tiles().into_iter().find_map(|(view, rect)| match view {
        View::Desk(index) if draw::inside(&rect, x, y) => Some(index),
        _ => None,
    })
}

/// Top-right close button of an app card; lives in the top band ABOVE the DWM thumbnail destination so Windows'
/// live preview never paints over it.
fn card_close_rect(card: RECT) -> RECT {
    rc(card.right - sc(24), card.top + sc(1), card.right - sc(2), card.top + sc(CARD_BAND - 1))
}

thread_local! {
    static THUMB_RECTS: std::cell::RefCell<Vec<Option<RECT>>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) unsafe fn place(window: HWND, fade: u8, register: bool) {
    BROWSER.with_borrow_mut(|state| THUMB_RECTS.with_borrow_mut(|nearby| {
        let Some(state) = state else { return };
        let top = state.top();
        let margin = sc(BOX_H * 2);
        nearby.clear();
        nearby.resize(state.entries.len(), None);
        let first = state.cards.partition_point(|(_, rect)| rect.bottom <= state.scroll + top - margin);
        for &(index, mut rect) in &state.cards[first..] {
            if rect.top >= state.scroll + state.height + margin { break; }
            rect.top -= state.scroll;
            rect.bottom -= state.scroll;
            if rect.bottom > top - margin && rect.top < state.height + margin {
                nearby[index] = Some(rc(rect.left + sc(3), rect.top + sc(CARD_BAND + 3), rect.right - sc(3), rect.bottom - sc(19)));
            }
        }
        for (entry, rect) in state.entries.iter_mut().zip(nearby.iter().copied()) {
            let Some(rect) = rect else {
                if let Some((thumb, _)) = entry.thumb.take().filter(|(thumb, _)| *thumb != 0) {
                    DwmUnregisterThumbnail(thumb);
                }
                entry.thumb_visible = false;
                entry.last_props = None;
                continue;
            };
            if register && entry.thumb.is_none() && rect.bottom > top && rect.top < state.height {
                entry.thumb = Some(register_thumbnail(window, entry.window).unwrap_or((0, SIZE::default())));
            }
            let Some((thumb, size)) = entry.thumb.filter(|(thumb, _)| *thumb != 0) else { continue; };
            let dest = fit(size, rect);
            let clipped = rc(dest.left, dest.top.max(top), dest.right, dest.bottom.min(state.height));
            if clipped.bottom <= clipped.top {
                if entry.thumb_visible {
                    DwmUpdateThumbnailProperties(thumb, &DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_VISIBLE, fVisible: 0, ..std::mem::zeroed()
                    });
                    entry.thumb_visible = false;
                    entry.last_props = None;
                }
            } else {
                let height = i64::from(dest.bottom - dest.top);
                let source_y = |y| (i64::from(y - dest.top) * i64::from(size.cy) / height) as i32;
                let bottom = source_y(clipped.bottom);
                let source = rc(0, source_y(clipped.top).min(bottom.saturating_sub(1)), size.cx, bottom.max(1));
                let next_props = (clipped, source, fade);
                let same = entry.thumb_visible && entry.last_props.is_some_and(|(pc, ps, pf)| {
                    pc.left == next_props.0.left && pc.top == next_props.0.top
                        && pc.right == next_props.0.right && pc.bottom == next_props.0.bottom
                        && ps.left == next_props.1.left && ps.top == next_props.1.top
                        && ps.right == next_props.1.right && ps.bottom == next_props.1.bottom
                        && pf == next_props.2
                });
                if !same {
                    DwmUpdateThumbnailProperties(thumb, &DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY,
                        rcDestination: clipped, rcSource: source, opacity: fade, fVisible: 1, ..std::mem::zeroed()
                    });
                    entry.thumb_visible = true;
                    entry.last_props = Some(next_props);
                }
            }
        }
    }));
}

unsafe fn refresh(window: HWND) {
    place(window, with(|state| state.fade), true);
    InvalidateRect(window, null(), 0);
    // Commit card borders in the same frame as DwmUpdateThumbnailProperties so thumbnails never outrun chrome.
    UpdateWindow(window);
}

pub(super) unsafe fn paint(dc: HDC) {
    BROWSER.with_borrow(|state| {
        let Some(state) = state else { return };
        let colors = pal();
        let (font, glyph) = desk_fonts();
        let top = state.top();
        let label = match state.view() {
            View::Desk(index) => format!("Desktop {}", index + 1),
            _ => "All windows".to_string(),
        };
        for (view, rect) in state.tiles() {
            let hot = state.hover == Some(view) || state.focus == Some(view);
            let selected = state.selected == view;
            draw::round(dc, rect, if selected { colors.active } else { colors.hover }, sc(5));
            match view {
                View::Desk(index) => {
                    draw::text(dc, "\u{E7F4}", rc(rect.left, rect.top + sc(3), rect.right, rect.top + sc(26)), colors.text, glyph, DT_CENTER);
                    draw::text(dc, &(index + 1).to_string(), rc(rect.left, rect.top + sc(24), rect.right, rect.bottom - sc(2)), colors.text, font, DT_CENTER);
                }
                View::All => draw::text(dc, &label, rect, colors.text, font, DT_CENTER | DT_END_ELLIPSIS),
                View::Add => draw::text(dc, "+", rect, colors.text, font, DT_CENTER),
            }
            if hot { draw::fill(dc, rc(rect.left + sc(5), rect.bottom - 2, rect.right - sc(5), rect.bottom), colors.text); }
        }
        let saved = SaveDC(dc);
        if saved != 0 {
            IntersectClipRect(dc, 0, top, state.width, state.height);
            if state.loaded && state.cards.is_empty() {
                draw::text(dc, "No open windows", rc(sc(11), top, state.width - sc(11), top + sc(40)), colors.dim, font, DT_CENTER);
            }
            for &(index, y) in &state.headings {
                let y = y - state.scroll;
                if y + sc(20) < top || y >= state.height { continue; }
                draw::text(dc, &state.entries[index].label, rc(sc(11), y, state.width - sc(11), y + sc(20)), colors.text, font, DT_LEFT | DT_END_ELLIPSIS);
            }
            let first = state.cards.partition_point(|(_, rect)| rect.bottom <= state.scroll + top);
            for &(index, mut rect) in &state.cards[first..] {
                rect.top -= state.scroll;
                if rect.top >= state.height { break; }
                rect.bottom -= state.scroll;
                let entry = &state.entries[index];
                draw::round(dc, rect, if state.active == Some(index) { colors.active } else { colors.hover }, sc(6));
                #[cfg(test)]
                if entry.window.is_null() {
                    screenshot::sample_card(dc, index, rc(rect.left + sc(3), rect.top + sc(CARD_BAND + 3), rect.right - sc(3), rect.bottom - sc(19)));
                }
                if entry.thumb.is_none_or(|(thumb, _)| thumb == 0) && IsIconic(entry.window) != 0 {
                    draw::text(dc, "Preview unavailable", rc(rect.left, rect.top + sc(CARD_BAND), rect.right, rect.bottom - sc(18)),
                        colors.dim, font, DT_CENTER | DT_END_ELLIPSIS);
                } else if !entry.window.is_null() && entry.thumb.is_none_or(|(thumb, _)| thumb == 0) {
                    let size = sc(25);
                    let icon = if entry.icon.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { entry.icon };
                    DrawIconEx(dc, (rect.left + rect.right - size) / 2,
                        (rect.top + sc(CARD_BAND) + rect.bottom - size - sc(18)) / 2, icon, size, size, 0, null_mut(), DI_NORMAL);
                }
                let cr = card_close_rect(rect);
                draw::text(dc, &entry.label, rc(rect.left + sc(8), rect.top, cr.left - sc(4), rect.top + sc(CARD_BAND)),
                    colors.dim, font, DT_LEFT | DT_END_ELLIPSIS);
                draw::round(dc, cr, if state.active == Some(index) { colors.bg } else { colors.hover }, sc(4));
                draw::text(dc, "×", cr, colors.text, font, DT_CENTER);
                draw::fill(dc, rc(rect.left + sc(6), rect.top + sc(CARD_BAND), rect.right - sc(6), rect.top + sc(CARD_BAND) + 1), colors.line);
                let mut title_right = rect.right - sc(4);
                if state.view() == View::All {
                    let badge = rc(rect.right - sc(32), rect.bottom - sc(17), rect.right - sc(4), rect.bottom - sc(2));
                    draw::round(dc, badge, colors.bg, sc(4));
                    draw::text(dc, &state.badge(entry), badge, colors.text, font, DT_CENTER | DT_END_ELLIPSIS);
                    title_right = badge.left - sc(4);
                }
                draw::text(dc, &entry.title, rc(rect.left + sc(4), rect.bottom - sc(18), title_right, rect.bottom),
                    colors.text, font, DT_LEFT | DT_END_ELLIPSIS);
            }
            RestoreDC(dc, saved);
        }
        // fonts come from DESK_FONTS cache and are reused next paint
    });
}

fn selection(window: HWND, target: Option<View>, pin: bool) {
    BROWSER.with_borrow_mut(|state| if let Some(state) = state {
        let old = state.view();
        if pin {
            if let Some(target) = target { state.selected = target; }
            state.preview = None;
        } else {
            state.preview = target;
        }
        if old != state.view() {
            state.scroll = 0;
            state.scroll_target = 0;
            state.active = None;
            state.layout();
        }
    });
    unsafe { refresh(window); }
}

unsafe fn activate(window: HWND, entry: usize) {
    let Some((target, pid, desk, current)) = BROWSER.with_borrow(|state| {
        let state = state.as_ref()?;
        let entry = state.entries.get(entry)?;
        Some((entry.window, entry.pid, entry.desk, state.current))
    }) else { return; };
    if !same_window(target, pid) { return; }
    finish_alt_capture();
    if let Some(desk) = desk {
        if manager().and_then(|manager| manager.IsWindowOnCurrentVirtualDesktop(ComWindow(target)).ok())
            .map_or(Some(desk) != current, |on_current| !on_current.as_bool()) {
            queue(window, desk, Goal::Activate(target, pid));
            return;
        }
    }
    close();
    (super::super::host().bring)(target);
}

unsafe fn same_window(window: HWND, pid: u32) -> bool {
    let mut actual = 0;
    GetWindowThreadProcessId(window, &mut actual);
    actual != 0 && actual == pid
}

/// Closes one app window and removes its card right away (so the next tap cannot hit a closing window); LOAD re-syncs.
unsafe fn close_card(window: HWND, index: usize) {
    let target = BROWSER.with_borrow(|state| state.as_ref().and_then(|state| state.entries.get(index)).map(|entry| (entry.window, entry.pid)));
    let Some((hwnd, pid)) = target else { return };
    if hwnd.is_null() || (pid != 0 && !same_window(hwnd, pid)) { return; }
    crate::close_window(hwnd);
    if let Some(removed) = BROWSER.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        if index >= state.entries.len() { return None; }
        let removed = state.entries.remove(index);
        state.active = None;
        state.alt_order = None;
        state.layout();
        Some(removed)
    }) {
        if let Some((thumb, _)) = removed.thumb.filter(|(thumb, _)| *thumb != 0) {
            DwmUnregisterThumbnail(thumb);
        }
    }
    SetTimer(window, LOAD, 900, None);
    refresh(window);
}

/// Opens the topbar-style app menu for one card at client `(x, y)` and keeps the switcher open afterwards.
unsafe fn open_card_menu(window: HWND, index: usize, x: i32, y: i32) {
    KillTimer(window, HOLD_MENU);
    HOLD_TARGET.set(None);
    KillTimer(window, PREVIEW);
    let target = BROWSER.with_borrow(|state| state.as_ref().and_then(|state| state.entries.get(index)).map(|entry| (entry.window, entry.pid)));
    let Some((hwnd, pid)) = target else { return };
    if hwnd.is_null() || (pid != 0 && !same_window(hwnd, pid)) { return; }
    BROWSER.with_borrow_mut(|state| if let Some(state) = state {
        state.press = None; // a later finger-up after the modal menu must not activate the card
        state.modal = true;
    });
    if GetCapture() == window { ReleaseCapture(); }
    let mut pt = POINT { x, y };
    ClientToScreen(window, &mut pt);
    LAST_MENU_AT.set(Some(Instant::now()));
    crate::switcher_app_menu(window, hwnd, pt.x, pt.y);
    LAST_MENU_AT.set(Some(Instant::now()));
    BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.modal = false; });
    SetTimer(window, LOAD, 500, None);
    refresh(window);
}

/// Menu of one desktop button (right-click, touch-hold, or Shift+F10/menu key). Closing a desktop's window-less shell
/// lives here instead of a tiny corner `x` that is hard to hit with a finger.
pub(super) fn desktop_menu(index: usize, multiple: bool, is_current: bool, showing_this: bool) -> winrust_common::menu::Menu {
    use winrust_common::menu as wm;
    let mut m = wm::Menu::new();
    m.head(wm::Icon::None, &format!("Desktop {}", index + 1), if is_current {
        winrust_common::t!("Текущий рабочий стол", "Current desktop")
    } else {
        winrust_common::t!("Рабочий стол Windows", "Virtual desktop")
    });
    m.item(MENU_ID_SWITCH, "\u{E7F4}", winrust_common::t!("Перейти на рабочий стол", "Switch to this desktop")).disabled(is_current);
    if showing_this {
        m.item(MENU_ID_SHOW_ALL, "\u{E71D}", winrust_common::t!("Показать окна всех столов", "Show windows from all desktops"));
    } else {
        m.item(MENU_ID_SHOW_DESK, "\u{E71D}", winrust_common::t!("Показать только окна этого стола", "Show only this desktop's windows"));
    }
    m.sep();
    if multiple {
        m.item(MENU_ID_CLOSE_KEEP, "\u{E8BB}", winrust_common::t!("Закрыть стол, оставить окна", "Close desktop, keep windows"))
            .hint(winrust_common::t!("переедут", "move to neighbour"));
    }
    m.item(MENU_ID_CLOSE_OPTIONS, "\u{E74D}", if multiple {
        winrust_common::t!("Закрыть окна / стол…", "More close options…")
    } else {
        winrust_common::t!("Закрыть окна стола…", "Close this desktop's windows…")
    }).danger();
    m
}

unsafe fn open_desktop_menu(window: HWND, index: usize, x: i32, y: i32) {
    use winrust_common::menu as wm;
    KillTimer(window, HOLD_MENU);
    HOLD_TARGET.set(None);
    KillTimer(window, PREVIEW);
    let Some((target, multiple, is_current, showing_this)) = BROWSER.with_borrow(|state| {
        let state = state.as_ref()?;
        let target = *state.ids.get(index)?;
        Some((target, state.ids.len() > 1, state.current == Some(target), state.selected == View::Desk(index)))
    }) else { return };
    BROWSER.with_borrow_mut(|state| if let Some(state) = state {
        state.press = None; // a finger-up after the menu closed must not also switch desktops
        state.modal = true;
        state.hover = None;
        state.preview = None;
    });
    if GetCapture() == window { ReleaseCapture(); }
    InvalidateRect(window, null(), 0);
    let mut pt = POINT { x, y };
    ClientToScreen(window, &mut pt);
    LAST_MENU_AT.set(Some(Instant::now()));
    let pick = wm::popup(window, desktop_menu(index, multiple, is_current, showing_this), wm::At::Point(pt.x, pt.y));
    LAST_MENU_AT.set(Some(Instant::now()));
    BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.modal = false; });
    match pick {
        wm::Pick::Item(MENU_ID_SWITCH) if !is_current => switch_desktop(window, index),
        wm::Pick::Item(MENU_ID_SHOW_DESK) if !showing_this => selection(window, Some(View::Desk(index)), true),
        wm::Pick::Item(MENU_ID_SHOW_ALL) if showing_this => selection(window, Some(View::All), true),
        wm::Pick::Item(MENU_ID_CLOSE_KEEP) if multiple => queue(window, target, Goal::Close(false)),
        wm::Pick::Item(MENU_ID_CLOSE_OPTIONS) => confirm(window, index),
        _ => refresh(window),
    }
}

unsafe fn queue(window: HWND, target: GUID, goal: Goal) {
    PENDING.set(Some(Pending { target, goal, deadline: Instant::now() + Duration::from_secs(8), last_step: None, close_sent: false }));
    finish_alt_capture();
    close();
    SetTimer(window, ACTION, 125, None);
}

unsafe fn desktop_keys(key: u16) -> bool {
    let keys = [(VK_CONTROL, 0), (VK_LWIN, KEYEVENTF_EXTENDEDKEY),
        (key, if matches!(key, VK_LEFT | VK_RIGHT) { KEYEVENTF_EXTENDEDKEY } else { 0 })];
    let mut inputs = [INPUT::default(); 6];
    for (index, (vk, flags)) in keys.into_iter().enumerate() {
        for (slot, extra) in [(index, 0), (5 - index, KEYEVENTF_KEYUP)] {
            inputs[slot].r#type = INPUT_KEYBOARD;
            inputs[slot].Anonymous.ki = KEYBDINPUT { wVk: vk, dwFlags: flags | extra, ..KEYBDINPUT::default() };
        }
    }
    SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) == inputs.len() as u32
}

unsafe fn add_desktop() {
    finish_alt_capture();
    close();
    if let Ok(service) = Desktops::open() {
        let result = service.create().and_then(|id| service.switch(id));
        winrust_common::trace::log("switcher", &format!("desktop create: {result:08X?}"));
    } else {
        desktop_keys(b'D' as u16);
    }
}

unsafe fn switch_desktop(window: HWND, index: usize) {
    let Some(target) = BROWSER.with_borrow(|state| state.as_ref()?.ids.get(index).copied()) else { return; };
    queue(window, target, Goal::Switch);
}

unsafe fn poll(window: HWND) {
    let Some(mut pending) = PENDING.take() else { KillTimer(window, ACTION); return; };
    let service = Desktops::open().ok();
    let ids = desktop_ids(service.as_ref());
    if pending.close_sent && !ids.is_empty() && !ids.contains(&pending.target) {
        winrust_common::trace::log("switcher", "desktop removal confirmed");
        KillTimer(window, ACTION);
        if is_open() { load(window); }
        return;
    }
    let now = Instant::now();
    if now >= pending.deadline {
        winrust_common::trace::log("switcher", if pending.close_sent {
            "desktop close was sent but removal was not confirmed"
        } else { "desktop action timed out; current desktop or destination not confirmed" });
        KillTimer(window, ACTION);
        return;
    }
    if pending.close_sent { PENDING.set(Some(pending)); return; }
    let Some(target) = ids.iter().position(|id| *id == pending.target) else { PENDING.set(Some(pending)); return; };
    let manager = manager();
    if let Goal::Activate(hwnd, pid) = pending.goal {
        if !same_window(hwnd, pid) || manager.as_ref().and_then(|manager| desktop_of(manager, hwnd)) != Some(pending.target) {
            KillTimer(window, ACTION);
            return;
        }
    }
    if matches!(pending.goal, Goal::Close(true)) && manager.as_ref().is_none_or(|manager|
        windows().into_iter().any(|hwnd| desktop_of(manager, hwnd) == Some(pending.target))) {
        PENDING.set(Some(pending));
        return;
    }
    if let Some(service) = service {
        let current = service.current();
        if let Goal::Activate(hwnd, _) = pending.goal {
            if current == Ok(pending.target.to_u128()) {
                KillTimer(window, ACTION);
                (super::super::host().bring)(hwnd);
                return;
            }
            if pending.last_step.is_some() { PENDING.set(Some(pending)); return; }
        }
        let result = if matches!(pending.goal, Goal::Close(_)) {
            let Some(fallback) = target.checked_sub(1).and_then(|index| ids.get(index)).or_else(|| ids.get(1)) else {
                KillTimer(window, ACTION);
                return;
            };
            service.remove(pending.target.to_u128(), fallback.to_u128())
        } else if current == Ok(pending.target.to_u128()) {
            Ok(())
        } else {
            service.switch(pending.target.to_u128())
        };
        winrust_common::trace::log("switcher", &format!("native desktop action: {result:08X?}"));
        if result.is_ok() {
            match pending.goal {
                Goal::Close(_) => {
                    pending.close_sent = true;
                    PENDING.set(Some(pending));
                    return;
                }
                Goal::Activate(_, _) => {
                    pending.last_step = Some((pending.target, now));
                    PENDING.set(Some(pending));
                    return;
                }
                Goal::Switch => {}
            }
        }
        KillTimer(window, ACTION);
        if is_open() { load(window); }
        return;
    }
    if let Some(current) = current_id(manager.as_ref(), &ids) {
        let Some(index) = ids.iter().position(|id| *id == current) else { PENDING.set(Some(pending)); return; };
        if target == index {
            match pending.goal {
                Goal::Activate(hwnd, _) => (super::super::host().bring)(hwnd),
                Goal::Switch => winrust_common::trace::log("switcher", &format!("switched to desktop {}", index + 1)),
                Goal::Close(_) if ids.len() > 1 => {
                    if desktop_keys(VK_F4) {
                        pending.close_sent = true;
                        winrust_common::trace::log("switcher", &format!("sent close for desktop {}", index + 1));
                    }
                    PENDING.set(Some(pending));
                    return;
                }
                _ => {}
            }
            KillTimer(window, ACTION);
            return;
        }
        if pending.last_step.is_none_or(|(last, at)| last != current || now.duration_since(at) >= Duration::from_millis(750)) {
            let sent = desktop_keys(if target < index { VK_LEFT } else { VK_RIGHT });
            pending.last_step = Some((current, now));
            winrust_common::trace::log("switcher", &format!("desktop navigation {} -> {} sent={sent}", index + 1, target + 1));
        }
    }
    PENDING.set(Some(pending));
}

unsafe fn confirm(window: HWND, index: usize) {
    let Some((target, multiple)) = BROWSER.with_borrow(|state| {
        let state = state.as_ref()?;
        Some((*state.ids.get(index)?, state.ids.len() > 1))
    }) else { return; };
    let labels: &[&str] = if multiple {
        &["Close desktop, keep its windows", "Close its windows, keep desktop", "Close windows and desktop", "Cancel"]
    } else { &["Close its windows, keep desktop", "Cancel"] };
    BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.modal = true; });
    let choice = winrust_common::confirm::choose(window, &format!("Desktop {}", index + 1),
        if multiple {
            "Windows keeps open windows on a neighbouring desktop when you remove this one. Closing windows may ask you to save your work."
        } else { "Windows keeps at least one desktop. Closing its windows may ask you to save your work." },
        labels, true, labels.len() - 1, true, |_| {});
    BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.modal = false; });
    let Some(choice) = choice.filter(|&choice| choice + 1 < labels.len()) else { return; };
    let ids = desktop_ids(Desktops::open().as_ref().ok());
    if !ids.contains(&target) { return; }
    let close_windows = !multiple || choice != 0;
    let close_desktop = multiple && choice != 1 && ids.len() > 1;
    winrust_common::trace::log("switcher", &format!(
        "desktop close choice: desktop={} windows={close_windows} remove={close_desktop}", index + 1
    ));
    if close_windows {
        let Some(manager) = manager() else { return; };
        for hwnd in windows() {
            if desktop_of(&manager, hwnd) == Some(target) { PostMessageW(hwnd, WM_CLOSE, 0, 0); }
        }
    }
    if close_desktop { queue(window, target, Goal::Close(close_windows)); } else { close(); }
}

pub(super) unsafe fn message(window: HWND, message: u32, wp: WPARAM, x: i32, y: i32) -> Option<LRESULT> {
    match message {
        WM_TIMER if wp == SCROLL => {
            let (moving, changed) = BROWSER.with_borrow_mut(|state| {
                let Some(state) = state.as_mut() else { return (false, false); };
                let previous = state.scroll;
                let moving =
                if let Some((pos, last)) = SCROLL_WHEEL_POS.get() {
                    let dt = (last.elapsed().as_secs_f32() * 1000.0).clamp(1.0, 64.0);
                    let n = winrust_common::scroll::chase_step(pos, state.scroll_target as f32, dt, winrust_common::scroll::WHEEL_CHASE_TAU_MS);
                    let done = (n - state.scroll_target as f32).abs() < 0.01;
                    SCROLL_WHEEL_POS.set(if done { None } else { Some((n, std::time::Instant::now())) });
                    state.scroll = if done { state.scroll_target } else { n.round() as i32 };
                    state.clamp();
                    state.scrolling = !done;
                    !done
                } else {
                    let remaining = state.scroll_target - state.scroll;
                    state.scroll += if remaining.abs() <= 3 { remaining } else { remaining / 3 };
                    state.scrolling = state.scroll != state.scroll_target;
                    state.scrolling
                };
                (moving, state.scroll != previous)
            });
            if !moving { KillTimer(window, SCROLL); }
            if changed { refresh(window); }
        }
        WM_TIMER if wp == LOAD => { KillTimer(window, LOAD); load(window); }
        WM_TIMER if wp == HOLD_MENU => {
            KillTimer(window, HOLD_MENU);
            match HOLD_TARGET.take() {
                Some((HoldWhat::Card(card), hx, hy)) => open_card_menu(window, card, hx, hy),
                Some((HoldWhat::Desktop(desk), hx, hy)) => open_desktop_menu(window, desk, hx, hy),
                None => {}
            }
        }
        WM_TIMER if wp == PREVIEW => {
            KillTimer(window, PREVIEW);
            let view = BROWSER.with_borrow(|state| state.as_ref().and_then(|state| state.hover));
            if view.is_some_and(|view| view != View::Add) { selection(window, view, false); }
        }
        WM_MOUSEMOVE => {
            let (hover_changed, drag_changed) = BROWSER.with_borrow_mut(|state| {
                let state = state.as_mut().unwrap();
                if let Some((origin, start, moved)) = state.press {
                    if moved || (y - origin).abs() >= sc(12) {
                        KillTimer(window, HOLD_MENU);
                        HOLD_TARGET.set(None);
                        state.press = Some((origin, start, true));
                        SCROLL_WHEEL_POS.set(None);
                        let now = std::time::Instant::now();
                        match DRAG_VEL.get() {
                            Some((ly, lt, lv)) => {
                                let dt = lt.elapsed().as_secs_f32();
                                if dt >= 0.25 {
                                    DRAG_VEL.set(Some((y, now, 0.0)));
                                } else if dt >= 0.002 {
                                    let inst = (ly - y) as f32 / dt; // px/s in scroll direction
                                    DRAG_VEL.set(Some((y, now, lv * 0.45 + inst * 0.55)));
                                }
                            }
                            None => DRAG_VEL.set(Some((y, now, 0.0))),
                        }
                        let prev = state.scroll;
                        state.scroll = start + origin - y;
                        state.scroll_target = state.scroll;
                        state.clamp();
                        return (false, state.scroll != prev);
                    }
                }
                let hover = state.tiles().into_iter().find(|(_, rect)| draw::inside(rect, x, y)).map(|(view, _)| view);
                let changed = state.hover != hover;
                state.hover = hover;
                state.focus = None;
                let active = state.card(x, y);
                let changed = changed || state.active != active;
                state.active = active;
                (changed, false)
            });
            if hover_changed {
                KillTimer(window, PREVIEW);
                if BROWSER.with_borrow(|state| state.as_ref().is_some_and(|state| state.hover.is_some())) {
                    SetTimer(window, PREVIEW, 180, None);
                }
            }
            if drag_changed { refresh(window); } else if hover_changed { InvalidateRect(window, null(), 0); }
            // Finger jitter while holding still: cancel only outside a generous box, not on tiny drift.
            if let Some((_, hx, hy)) = HOLD_TARGET.get() {
                if (x - hx).abs() > sc(16) || (y - hy).abs() > sc(16) {
                    KillTimer(window, HOLD_MENU);
                    HOLD_TARGET.set(None);
                }
            }
            TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 });
        }
        0x02A3 => {
            KillTimer(window, PREVIEW);
            let had_preview = BROWSER.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.hover = None;
                    state.active = None;
                    return state.preview.is_some();
                }
                false
            });
            if had_preview {
                selection(window, None, false);
            } else {
                InvalidateRect(window, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            DRAG_VEL.set(None);
            BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.press = Some((y, state.scroll, false)); });
            SetCapture(window);
            KillTimer(window, PREVIEW); // a press-and-hold is not a hover preview
            let holdable = BROWSER.with_borrow(|state| {
                let state = state.as_ref()?;
                if let Some(desk) = desktop_tile_at(state, x, y) {
                    return Some(HoldWhat::Desktop(desk));
                }
                if state.card_close(x, y).is_some() { None } else { state.card(x, y).map(HoldWhat::Card) }
            });
            if let Some(target) = holdable {
                HOLD_TARGET.set(Some((target, x, y)));
                SetTimer(window, HOLD_MENU, 500, None);
            } else {
                KillTimer(window, HOLD_MENU);
                HOLD_TARGET.set(None);
            }
        }
        WM_CAPTURECHANGED => {
            KillTimer(window, HOLD_MENU);
            HOLD_TARGET.set(None);
            DRAG_VEL.set(None);
            BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.press = None; });
        }
        WM_CONTEXTMENU => {
            if !menu_cooldown_ok(LAST_MENU_AT.get(), Instant::now()) { return Some(0); }
            KillTimer(window, HOLD_MENU);
            HOLD_TARGET.set(None);
            KillTimer(window, PREVIEW);
            BROWSER.with_borrow_mut(|state| if let Some(state) = state { state.press = None; });
            // WM_CONTEXTMENU carries SCREEN coords (or -1,-1 from the keyboard menu key / Shift+F10).
            let client: Option<(i32, i32)> = if x == -1 && y == -1 {
                BROWSER.with_borrow(|state| {
                    let state = state.as_ref()?;
                    let view = state.focus.or(Some(state.selected));
                    let tile_rect = view.and_then(|v| state.tiles().into_iter().find(|(tv, _)| *tv == v).map(|(_, r)| r));
                    if let Some(r) = tile_rect { return Some(((r.left + r.right) / 2, (r.top + r.bottom) / 2)); }
                    let card_rect = state.cards.iter().find(|(i, _)| Some(*i) == state.active).map(|(_, r)| *r);
                    Some(card_rect.map_or((state.width / 2, state.top() + sc(20)),
                        |r| ((r.left + r.right) / 2, (r.top + r.bottom) / 2 - state.scroll)))
                })
            } else {
                let mut pt = POINT { x, y };
                ScreenToClient(window, &mut pt);
                Some((pt.x, pt.y))
            };
            let Some((cx, cy)) = client else { return Some(0) };
            let (tile, card) = BROWSER.with_borrow(|state| {
                let Some(state) = state.as_ref() else { return (None, None) };
                let tile = state.tiles().into_iter().find(|(_, r)| draw::inside(r, cx, cy)).map(|(v, _)| v);
                let card = if state.card_close(cx, cy).is_some() { None } else { state.card(cx, cy) };
                (tile, card)
            });
            match tile {
                Some(View::Desk(index)) => open_desktop_menu(window, index, cx, cy),
                Some(_) => return Some(0),
                None => match card {
                    Some(card) => open_card_menu(window, card, cx, cy),
                    None => return Some(0),
                },
            }
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            KillTimer(window, HOLD_MENU);
            HOLD_TARGET.set(None);
            let (pressed, tile, card, close_hit) = BROWSER.with_borrow_mut(|state| {
                let state = state.as_mut().unwrap();
                let tile = state.tiles().into_iter().find(|(_, rect)| draw::inside(rect, x, y)).map(|(view, _)| view);
                (state.press.take(), tile, state.card(x, y), state.card_close(x, y))
            });
            if message == WM_LBUTTONUP {
                ReleaseCapture();
                if pressed.is_some_and(|(_, _, moved)| moved) {
                    if let Some((_, lt, vel)) = DRAG_VEL.take() {
                        if lt.elapsed().as_millis() < 120 && vel.abs() > 140.0 {
                            let start_fling = BROWSER.with_borrow_mut(|state| {
                                let Some(state) = state.as_mut() else { return false; };
                                let max = (state.end - state.height).max(0) as f32;
                                let dest = (state.scroll as f32 + vel * 0.28).clamp(0.0, max);
                                state.scroll_target = dest.round() as i32;
                                state.clamp();
                                if state.scroll_target != state.scroll {
                                    SCROLL_WHEEL_POS.set(Some((state.scroll as f32, std::time::Instant::now())));
                                    return true;
                                }
                                false
                            });
                            if start_fling { schedule_scroll(window); }
                        }
                    }
                    return Some(0);
                }
                DRAG_VEL.set(None);
                if !pressed.is_some_and(|(_, _, moved)| !moved) { return Some(0); }
            }
            match tile {
                Some(View::Desk(index)) if message == WM_RBUTTONUP => {
                    if menu_cooldown_ok(LAST_MENU_AT.get(), Instant::now()) { open_desktop_menu(window, index, x, y); }
                }
                Some(View::Desk(index)) if message == WM_LBUTTONUP => switch_desktop(window, index),
                Some(View::Add) if message == WM_LBUTTONUP => add_desktop(),
                Some(view) if message == WM_LBUTTONUP => selection(window, Some(view), true),
                None if message == WM_RBUTTONUP => {
                    if menu_cooldown_ok(LAST_MENU_AT.get(), Instant::now()) {
                        if let Some(card) = card { open_card_menu(window, card, x, y); }
                    }
                }
                None if message == WM_LBUTTONUP => {
                    if let Some(ci) = close_hit {
                        close_card(window, ci);
                    } else if let Some(card) = card {
                        activate(window, card);
                    }
                },
                _ => {}
            }
        }
        WM_MOUSEWHEEL => {
            let delta = winrust_common::scroll::wheel_delta(wp);
            BROWSER.with_borrow_mut(|state| if let Some(state) = state {
                let mut frac = SCROLL_WHEEL_FRAC.get();
                let step = winrust_common::scroll::wheel_scroll_px(&mut frac, delta, sc(144) as f32);
                SCROLL_WHEEL_FRAC.set(frac);
                let (pos, ts) = SCROLL_WHEEL_POS.get().unwrap_or_else(|| (state.scroll as f32, std::time::Instant::now()));
                SCROLL_WHEEL_POS.set(Some((pos, ts)));
                state.scroll_target = state.scroll_target.saturating_add(step);
                state.clamp();
            });
            schedule_scroll(window);
        }
        WM_KEYDOWN => match wp as u16 {
            VK_ESCAPE => close(),
            VK_DELETE => {
                if let Some(View::Desk(index)) = BROWSER.with_borrow(|state| state.as_ref().map(|state| state.focus.unwrap_or(state.selected))) {
                    confirm(window, index);
                }
            }
            VK_TAB | VK_LEFT | VK_RIGHT => {
                let view = BROWSER.with_borrow_mut(|state| {
                    let state = state.as_mut()?;
                    let views: Vec<_> = state.tiles().into_iter().map(|(view, _)| view).collect();
                    let index = views.iter().position(|view| *view == state.focus.unwrap_or(state.selected)).unwrap_or(0);
                    state.focus = Some(views[next_hot(index as i32, views.len() as i32, wp as u16 == VK_LEFT) as usize]);
                    state.focus.filter(|view| *view != View::Add)
                });
                selection(window, view, false);
            }
            VK_UP | VK_DOWN => {
                BROWSER.with_borrow_mut(|state| if let Some(state) = state {
                    state.focus = None;
                    if state.cards.is_empty() { return; }
                    let old = state.cards.iter().position(|(index, _)| Some(*index) == state.active);
                    let count = state.cards.len() as i32;
                    let index = old.map_or(if wp as u16 == VK_UP { count - 1 } else { 0 },
                        |index| next_hot(index as i32, count, wp as u16 == VK_UP));
                    let (entry, rect) = state.cards[index as usize];
                    state.active = Some(entry);
                    let _ = rect;
                    state.reveal(entry);
                });
                refresh(window);
            }
            VK_RETURN => match BROWSER.with_borrow(|state| state.as_ref().map(|state| (state.focus, state.active))) {
                Some((Some(View::Add), _)) => add_desktop(),
                Some((Some(View::Desk(index)), _)) => switch_desktop(window, index),
                Some((Some(view), _)) => selection(window, Some(view), true),
                Some((None, Some(index))) => activate(window, index),
                _ => {}
            },
            _ => {}
        },
        _ => return None,
    }
    Some(0)
}

thread_local! {
    static SCROLL_WHEEL_FRAC: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static SCROLL_WHEEL_POS: std::cell::Cell<Option<(f32, std::time::Instant)>> = const { std::cell::Cell::new(None) };
    static DRAG_VEL: std::cell::Cell<Option<(i32, std::time::Instant, f32)>> = const { std::cell::Cell::new(None) };
}

unsafe fn scroll_interval_ms(window: HWND) -> u32 {
    let mon = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let mut dm: DEVMODEW = std::mem::zeroed();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if !mon.is_null()
        && GetMonitorInfoW(mon, &mut mi.monitorInfo) != 0
        && EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) != 0
        && dm.dmDisplayFrequency >= 30
        && dm.dmDisplayFrequency <= 1000
    {
        return (1000 / dm.dmDisplayFrequency).clamp(10, 16);
    }
    16
}

unsafe fn schedule_scroll(window: HWND) {
    let pending = BROWSER.with_borrow_mut(|state| state.as_mut().is_some_and(|state|
        std::mem::replace(&mut state.scrolling, true)));
    if !pending { SetTimer(window, SCROLL, scroll_interval_ms(window), None); }
}

unsafe fn finish_alt_capture() {
    if crate::SWITCHING.swap(false, Relaxed) && GetAsyncKeyState(VK_MENU as i32) < 0 { crate::keys(&[0xE8]); }
}

pub(super) unsafe fn cycle_alt(window: HWND, foreground: HWND, back: bool) {
    if BROWSER.with_borrow(|state| state.as_ref().is_some_and(|state| !state.loaded)) {
        KillTimer(window, LOAD);
        load(window);
    }
    KillTimer(window, PREVIEW);
    BROWSER.with_borrow_mut(|state| if let Some(state) = state {
        let entry = if let Some((order, position)) = &mut state.alt_order {
            if order.is_empty() { return; }
            *position = next_hot(*position as i32, order.len() as i32, back) as usize;
            order[*position]
        } else {
            let manager = manager();
            let order: Vec<_> = state.entries.iter().enumerate().filter_map(|(index, entry)| {
                let local = if let Some(manager) = &manager {
                    manager.IsWindowOnCurrentVirtualDesktop(ComWindow(entry.window)).ok().map(|result| result.as_bool())
                } else { None };
                let local = local.unwrap_or_else(|| match (entry.desk, state.current) {
                    (Some(desk), Some(current)) => desk == current,
                    _ => listable(entry.window),
                });
                local.then_some(index)
            }).collect();
            if order.is_empty() { return; }
            let position = order.iter().position(|&index| state.entries[index].window == foreground)
                .map_or(if back { order.len() - 1 } else { 0 }, |index| next_hot(index as i32, order.len() as i32, back) as usize);
            let entry = order[position];
            state.alt_order = Some((order, position));
            state.selected = state.ids.iter().position(|id| Some(*id) == state.current).map_or(View::All, View::Desk);
            state.hover = None;
            state.focus = None;
            state.preview = None;
            state.layout();
            entry
        };
        state.active = Some(entry);
        state.reveal(entry);
    });
    refresh(window);
}

pub(super) unsafe fn finish_alt(window: HWND, cancel: bool) {
    let entry = BROWSER.with_borrow(|state| {
        let state = state.as_ref()?;
        let (order, position) = state.alt_order.as_ref()?;
        order.get(*position).copied()
    });
    if let Some(entry) = entry.filter(|_| !cancel) { activate(window, entry); } else { close(); }
}

pub(super) unsafe fn close_highlighted(window: HWND) {
    let closed = BROWSER.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let (order, position) = state.alt_order.as_mut()?;
        let entry = *order.get(*position)?;
        order.remove(*position);
        *position = (*position).min(order.len().saturating_sub(1));
        state.active = order.get(*position).copied();
        if let Some(active) = state.active { state.reveal(active); }
        let entry = &state.entries[entry];
        Some((entry.window, entry.pid))
    });
    if let Some((hwnd, _)) = closed.filter(|(hwnd, pid)| same_window(*hwnd, *pid)) {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        refresh(window);
    }
}

pub(super) unsafe fn action_tick(window: HWND) { poll(window); }

#[cfg(test)]
pub(super) fn sample_mode(width: i32, height: i32, selected_desk: Option<usize>, desktop_count: usize) {
    let ids = (1..=desktop_count.max(1)).map(|i| GUID::from_u128(i as u128)).collect::<Vec<_>>();
    let entries = [
        (1, "Rust Explorer", "Downloads"),
        (1, "Finestra", "Build log"),
        (1, "Finestra", "ARM32 terminal"),
        (1, "Finestra", "Surface diagnostics"),
        (1, "Finestra", "Project shell"),
        (4, "Finestra", "Workspace"),
        (4, "WinRust Settings", "Appearance"),
    ].into_iter().filter(|(desktop, _, _)| *desktop <= desktop_count).map(|(desktop, app, title)| Entry {
        window: null_mut(), pid: 0, desk: Some(ids[desktop - 1]), app: app.into(),
        label: app.into(), title: title.into(), icon: null_mut(), thumb: None, thumb_visible: false, last_props: None,
    }).collect();
    let selected = selected_desk.map(View::Desk).unwrap_or(View::All);
    let mut state = Browser { current: Some(ids[0]), ids, entries, selected, hover: None,
        focus: None, preview: None, cards: Vec::new(), headings: Vec::new(),
        active: None, scroll: 0, scroll_target: 0, scrolling: false, loaded: true, alt_order: None,
        end: 0, width, height, press: None, modal: false };
    state.layout();
    assert!(state.cards.iter().all(|(_, rect)| rect.top >= state.top()));
    BROWSER.set(Some(state));
}

#[cfg(test)]
pub(super) fn sample(width: i32, height: i32, all: bool) {
    sample_mode(width, height, if all { None } else { Some(3) }, 5);
    let count = BROWSER.with_borrow(|state| state.as_ref().map_or(0, |s| s.cards.len()));
    assert_eq!(count, if all { 7 } else { 2 });
    assert_eq!(BROWSER.with_borrow(|s| s.as_ref().map(|s| s.badge(&s.entries[5]).to_string())), Some("D4".to_string()));
}

#[cfg(test)]
mod card_close_tests {
    use super::*;

    #[test]
    fn selected_view_survives_refresh_by_guid_and_alt_order_kept() {
        let old = vec![GUID::from_u128(10), GUID::from_u128(20), GUID::from_u128(30)];
        let new = vec![GUID::from_u128(30), GUID::from_u128(10), GUID::from_u128(20)]; // reorder + resize
        assert_eq!(resolve_selected_view(true, View::Desk(2), &old, &new, Some(GUID::from_u128(10))), View::Desk(0)); // desktop 30 moved to index 0
        assert_eq!(resolve_selected_view(true, View::All, &old, &new, Some(GUID::from_u128(10))), View::All);
        // selected desktop closed: fall back to current desktop's index
        assert_eq!(resolve_selected_view(true, View::Desk(2), &old, &new[1..], Some(GUID::from_u128(10))), View::Desk(0));
        // first load uses current desktop, not previous selection
        assert_eq!(resolve_selected_view(false, View::All, &old, &new, Some(GUID::from_u128(20))), View::Desk(2));
        assert_eq!(resolve_selected_view(false, View::All, &old, &new, None), View::All);
    }

    #[test]
    fn app_cards_have_a_close_button_above_the_thumbnail() {
        sample(600, 1100, true);
        let ok = BROWSER.with_borrow(|state| {
            let state = state.as_ref().unwrap();
            let all_cards_ok = state.cards.iter().all(|&(index, rect)| {
                let cr = card_close_rect(rect);
                let mx = (cr.left + cr.right) / 2;
                let my = (cr.top + cr.bottom) / 2 - state.scroll;
                state.card(mx, my) == Some(index)
                    && state.card_close(mx, my) == Some(index)
                    && cr.left >= rect.left && cr.right <= rect.right && cr.bottom <= rect.top + sc(CARD_BAND)
            });
            let first = state.cards[0].1;
            let thumb_y = (first.top + first.bottom) / 2 - state.scroll;
            all_cards_ok && state.card_close(first.left + sc(40), thumb_y).is_none()
        });
        BROWSER.take();
        assert!(ok);
    }

    #[test]
    fn desktop_buttons_start_in_one_row_and_wrap_only_when_more_are_added() {
        // 1-3 desktops fit in ONE row of 3 square buttons; the 4th desktop adds row 2
        let r3 = tile_rects(3, sc(184));
        assert_eq!(r3.len(), 3);
        assert!(r3.iter().all(|r| r.top == r3[0].top && r.top == sc(8)), "three desktops stay in one top row");
        assert_eq!(grid_last_bottom(3), Some(r3[0].bottom));
        let r5 = tile_rects(5, sc(184));
        assert_eq!(r5[2].top, r5[0].top);
        assert_eq!(r5[3].top, r5[4].top);
        assert!(r5[3].top > r5[0].bottom, "fourth desktop wraps onto a second row");

        for rects in [r3.clone(), r5.clone(), tile_rects(8, sc(184))] {
            for pair in &rects {
                assert!(pair.left >= sc(8) && pair.right <= sc(184) - sc(8));
                assert!(pair.right - pair.left >= sc(48) && pair.bottom - pair.top >= sc(48));
            }
            for i in 0..rects.len() {
                for j in i + 1..rects.len() {
                    let (a, b) = (rects[i], rects[j]);
                    assert!(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top, "tiles never overlap");
                }
            }
        }

        for count in [3usize, 5] {
            sample_mode(sc(184), sc(535), None, count);
            let ok = BROWSER.with_borrow(|state| {
                let state = state.as_ref().unwrap();
                let tiles = state.tiles();
                let rows_top = state.top();
                tiles.last().map(|(v, _)| *v) == Some(View::Add)
                    && tiles.iter().any(|(v, _)| *v == View::All)
                    && tiles.iter().filter(|(v, _)| matches!(v, View::Desk(_))).count() == count
                    // All and + buttons live on the bar below every desktop button, inside the strip
                    && tiles.iter().filter(|(v, _)| *v != View::All && *v != View::Add).all(|(_, r)| r.bottom <= rows_top)
                    && tiles.iter().filter(|(v, _)| *v == View::All || *v == View::Add).all(|(_, r)| r.top >= rows_top - sc(26) && r.bottom < rows_top && r.right <= state.width - sc(8))
            });
            BROWSER.take();
            assert!(ok, "bar buttons and grid consistent for {count} desktops");
        }
        sample_mode(sc(184), sc(535), None, 3);
        assert!(BROWSER.with_borrow(|s| s.as_ref().unwrap().top() < sc(110)), "one row leaves high start for app cards");
        BROWSER.take();
    }

    #[test]
    fn context_menu_cooldown_blocks_immediate_duplicates() {
        let t0 = Instant::now();
        assert!(menu_cooldown_ok(None, t0));
        assert!(!menu_cooldown_ok(Some(t0), t0 + Duration::from_millis(200)));
        assert!(!menu_cooldown_ok(Some(t0), t0 + Duration::from_millis(799)));
        assert!(menu_cooldown_ok(Some(t0), t0 + Duration::from_millis(800)));
    }
}
