//! topbar: the Start menu's four models, the shared core (Hamed 12-07: "the start menu models, one windows 11 model, one
//! windows 10 tile model and one windows 8.1 full screen start screen, each selectable by user, also windows 7 model
//! should be included"). fly.rs keeps the panel window (`Kind::Start`) and its input; this module holds what the models
//! share: the chosen model and the per-open state, one snapshot of the app data per paint, icons at any size, tile sizes,
//! the places, the power choices drawn inside the panel, and common drawing pieces. Each model (start11.rs, start10.rs,
//! start81.rs, start7.rs) paints itself and returns its hit rects: the paint is the one source of the layout, and the
//! rects of the last paint answer the mouse and the keys until the next one.
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::*;
use crate::*;
use i18n::style::StartMenu;
use super::start_profile::{self, Phase};
use std::rc::Rc;
use std::sync::atomic::AtomicU8;
use windows_sys::Win32::Graphics::GdiPlus::GdipAddPathRectangle;
use windows_sys::Win32::UI::Shell::SHDefExtractIconW;

/// What a model shows: its home page, or every app (A to Z). Typing shows the search results in every model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum View {
    Home,
    AllApps,
}

/// The lists an `Act::Item(list, i)` points into (see `Data`).
pub(super) const LIST_ALL: u8 = 0; // every app, A to Z: `Data::apps`
pub(super) const LIST_PINNED: u8 = 1; // pinned, in pin order: `Data::pinned`
pub(super) const LIST_USED: u8 = 2; // most launched: `Data::used`
pub(super) const LIST_RESULTS: u8 = 3; // search results, best first: `Data::results`
pub(super) const LIST_ADDED: u8 = 4; // installed in the last week, newest first: `Data::added`
pub(super) const LIST_DESKTOP: u8 = 250; // the 8.1 desktop entry, always available in Apps
/// winrust-rt: the Desktop tile is stored in the Start pin list with this sentinel path.
pub(super) const DESKTOP_PIN_PATH: &str = "winrust://desktop";
pub(super) const DESKTOP_PIN_IDX: usize = usize::MAX;

fn desktop_app() -> &'static (String, Vec<u16>) {
    static APP: std::sync::OnceLock<(String, Vec<u16>)> = std::sync::OnceLock::new();
    APP.get_or_init(|| (t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面").to_string(), wide("desktop")))
}

/// Act::Model codes the core answers itself, in every model (model_act): the user card's rows, the place a lifted tile
/// is dropped to start a new group, a tile group's caption (a tap renames it).
pub(super) const M_USER: u16 = 60000; // + row
pub(super) const M_GROUP_PICK_DONE: u16 = 60150;
pub(super) const M_GROUP_PICK_CANCEL: u16 = 60151;
pub(super) const M_EMPTY_SPACE: u16 = 60152; // right-click / touch-hold on empty Home background (never a painted rect)
pub(super) const M_GROUP: u16 = 61000; // + group index (tap = rename)
pub(super) const A_GRID_OFF: u16 = 99;
pub(super) const A_LETTER: u16 = 100;
pub(super) const A_HEAD: u16 = 1000;

/// `--preview start:win10` and the like (main.rs): the model to show instead of the chosen one (u8::MAX = none).
pub(crate) static PREVIEW_MODEL: AtomicU8 = AtomicU8::new(u8::MAX);
/// `--preview ... --screen 1920x1080` (main.rs): the screen Start lays itself out for, width << 32 | height (0 = the real
/// one).
pub(crate) static PREVIEW_SCREEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    static MODEL: Cell<StartMenu> = const { Cell::new(StartMenu::Win11) };
    static VIEW: Cell<View> = const { Cell::new(View::Home) };
    static VIEW_AT: Cell<u64> = const { Cell::new(0) };
    static POWER: Cell<bool> = const { Cell::new(false) }; // the power choices are open
    static SCROLLS: Cell<[i32; AREAS_MAX as usize]> = const { Cell::new([0; AREAS_MAX as usize]) }; // px per scrolling area
    static PANS: Cell<[Option<Pan>; AREAS_MAX as usize]> = const { Cell::new([None; AREAS_MAX as usize]) };
    static VSWIPE_OFF: Cell<i32> = const { Cell::new(0) }; // live vertical offset of 8.1 content during view-swipe pull/settle
    static VSWIPE_ANIM: Cell<Option<Pan>> = const { Cell::new(None) }; // release settle tween of VSWIPE_OFF back to 0
    static FADE_KEEP: Cell<(u64, Option<RECT>)> = const { Cell::new((0, None)) }; // keeps hover-fade rects alive across partial paints
    static TIME_1MS_HELD: Cell<bool> = const { Cell::new(false) }; // timeBeginPeriod(1) held while 8.1 Start is open
    static WHEEL_REM: Cell<[f32; AREAS_MAX as usize]> = const { Cell::new([0.0; AREAS_MAX as usize]) }; // fractional px per area
    static WHEEL_TO: Cell<[f32; AREAS_MAX as usize]> = const { Cell::new([0.0; AREAS_MAX as usize]) }; // wheel glide target px
    static WHEEL_CUR: Cell<[f32; AREAS_MAX as usize]> = const { Cell::new([0.0; AREAS_MAX as usize]) }; // unrounded glide position px
    static WHEEL_ACTIVE: Cell<[bool; AREAS_MAX as usize]> = const { Cell::new([false; AREAS_MAX as usize]) };
    static WHEEL_T: Cell<u64> = const { Cell::new(0) }; // last wheel-glide advance timestamp (ms)
    static WHEEL_VIEW_ACC: Cell<(i32, u64)> = const { Cell::new((0, 0)) }; // 8.1 vertical wheel view-switch accumulator
    static WHEEL_VIEW_LOCK: Cell<u64> = const { Cell::new(0) }; // post-switch lockout against touchpad inertia bounce
    static AREAS: RefCell<Vec<Area>> = const { RefCell::new(Vec::new()) }; // the last paint's scrolling areas
    static AREAS_NOW: RefCell<Vec<Area>> = const { RefCell::new(Vec::new()) }; // the ones this paint declares
    static FOCUS: Cell<usize> = const { Cell::new(0) }; // index into the model's focus list (arrow keys, Enter)
    static RECTS: RefCell<Vec<(RECT, Act)>> = const { RefCell::new(Vec::new()) }; // the last paint's hit rects
    static FOCUSABLE: RefCell<(Vec<Act>, usize)> = const { RefCell::new((Vec::new(), 1)) }; // the last paint's focus list, columns
    static ALPHABET: RefCell<Option<Alphabet>> = const { RefCell::new(None) };
    static PRESS: Cell<Option<Press>> = const { Cell::new(None) }; // the button or finger is down
    static LIFT: Cell<Option<Lift>> = const { Cell::new(None) }; // a tile is lifted: it follows the pointer
    static USERM: Cell<bool> = const { Cell::new(false) }; // the user card is open
    static GROUPS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) }; // named tile groups: title, first tile's path (lower-case)
    static GROUPS_VER: Cell<u32> = const { Cell::new(0) }; // group membership / captions changed (the 8.1 layout cache)
    static POSITIONS: RefCell<HashMap<String, (usize, i32, i32)>> = RefCell::new(HashMap::new()); // 8.1: path -> group, cell column, cell row
    static POSITIONS_VER: Cell<u32> = const { Cell::new(0) }; // free tile placement changed
    static AUTO: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) }; // the model's own group starts of the last paint (no named groups yet)
    static RENAME: RefCell<Option<(usize, String)>> = const { RefCell::new(None) }; // the group whose caption is typed, the text so far
    static USER_CARD_RC: Cell<Option<RECT>> = const { Cell::new(None) }; // last painted user card rect (outside-click closes it)
    static GROUP_PICK: RefCell<Option<Vec<String>>> = const { RefCell::new(None) }; // Some = picking tiles for a new group (lower-case pin paths)
    static CLIENT: Cell<(i32, i32)> = const { Cell::new((0, 0)) }; // the last paint's client size, px
    static OPTS: RefCell<String> = const { RefCell::new(String::new()) }; // the Start choices (style::start_opts), read as Start opens
    static TILES: RefCell<HashMap<String, TileSize>> = RefCell::new(HashMap::new()); // by lower-case path
    static BUDGET: Cell<u32> = const { Cell::new(0) }; // icons this paint may still load
    static MORE: Cell<bool> = const { Cell::new(false) }; // an icon waited for the next paint
    static KEYED: Cell<bool> = const { Cell::new(false) }; // the focus just moved by a key: scroll it into view
    static SHOWN: Cell<bool> = const { Cell::new(false) }; // the keys were used since Start opened: the focus mark shows
    static MOVED: Cell<bool> = const { Cell::new(false) }; // the arrow keys moved the focus since the query last changed
    static MARK: Cell<bool> = const { Cell::new(false) }; // this paint shows the keyboard mark (set by paint)
    static DATA: RefCell<Option<Rc<Data>>> = const { RefCell::new(None) }; // the last snapshot (Data::now), by its serial
    static PAINTED: RefCell<Option<Rc<Data>>> = const { RefCell::new(None) }; // what the last paint drew (clicks, menus)
    static TILES_VER: Cell<u32> = const { Cell::new(0) }; // moves on when a tile size changes (models' layout caches)
    static SCREEN: Cell<Option<RECT>> = const { Cell::new(None) }; // the monitor of a second bar's Start (fly::move_to_bar)
    static TARGET_MON: Cell<Option<RECT>> = const { Cell::new(None) }; // one-shot monitor of a second bar click
    static SEEN: Cell<(u32, usize, u64)> = const { Cell::new((0, 0, 0)) }; // tick(): app list generation, pins, status line
    static LOG_HANDLE: RefCell<Option<(std::path::PathBuf, std::fs::File)>> = const { RefCell::new(None) };
    static TRACE_FLAG: Cell<(u64, bool)> = const { Cell::new((0, false)) }; // cached start-input-trace.flag check (2 s TTL)
    static DRAG_DIRTY: Cell<Option<RECT>> = const { Cell::new(None) }; // partial dirty rect for the last lifted-tile move only
    static LIFT_LAST_MS: Cell<u64> = const { Cell::new(0) }; // last pointer activity during a tile drag (15 s stuck-drag auto-cancel)
}

// winrust-rt: usize handles are Send, so the existing app-list worker can fill this cache for the UI thread.
type IconKey = (Vec<u16>, i32);
static ICON2: std::sync::LazyLock<std::sync::Mutex<HashMap<i32, HashMap<Vec<u16>, usize>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));
static QUEUED_ICONS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<IconKey>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));
static ICON_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ICON_WORKER: std::sync::LazyLock<Option<std::sync::mpsc::SyncSender<IconKey>>> = std::sync::LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::sync_channel::<IconKey>(256);
    std::thread::Builder::new().name("start-icons".into()).spawn(move || {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        while let Ok((path, px)) = rx.recv() {
            let ready = cached_icon(&path, px).is_some() || {
                let icon = unsafe { load_icon(&path, px) };
                !cache_icon((path.clone(), px), icon).is_null()
            };
            QUEUED_ICONS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(path, px));
            let hwnd = ICON_WINDOW.load(Relaxed) as HWND;
            if ready && !hwnd.is_null() { unsafe { PostMessageW(hwnd, super::WM_START_ICONS, 0, 0) }; }
        }
        if com { unsafe { CoUninitialize() }; }
    }).ok().map(|_| tx)
});

/// The model of the open Start (read once when it opens, so size, rects and paint agree).
pub(super) fn model() -> StartMenu {
    MODEL.get()
}

/// The Settings charm customizes Start itself only while the full-screen 8.1 model is open. Other Start models (and a
/// closed Start) go to WinRust Settings; this keeps the charm's context-sensitive behavior explicit and testable.
pub(super) fn personalizing() -> bool {
    MODEL.get() == StartMenu::Win81 && super::start81::personalizing()
}

/// Personalize opens in the in-window Settings/Personalize charm pane over Start (never a separate modal window), so
/// Start stays open and keeps focus behind the glass pane. Falls back to the legacy in-Start page only if that pane
/// cannot be created.
pub(super) unsafe fn personalize() {
    if MODEL.get() != StartMenu::Win81 {
        return;
    }
    if !crate::charms::open_personalize() {
        super::start81::personalize();
    }
    if !super::FH.get().is_null() {
        InvalidateRect(super::FH.get(), null(), 0);
    }
}

type TimePeriodFn = unsafe extern "system" fn(u32) -> u32;
thread_local! {
    static TIMEBP: Cell<Option<(TimePeriodFn, TimePeriodFn)>> = const { Cell::new(None) };
}

/// Holds the 1 ms multimedia timer period while 8.1 Start is open so 16 ms animation timers step evenly (~16 ms) instead
/// of alternating on the default 15.6 ms tick. Loaded dynamically from winmm.dll; balanced release in `end()`.
fn set_1ms_timer(on: bool) {
    if on {
        if TIME_1MS_HELD.get() {
            return;
        }
        let pair = TIMEBP.get().or_else(|| unsafe {
            use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
            let dll: Vec<u16> = "winmm.dll".encode_utf16().chain([0]).collect();
            let h = LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if h.is_null() {
                return None;
            }
            macro_rules! tsym {
                ($name:literal) => {{
                    match GetProcAddress(h, concat!($name, "\0").as_ptr() as *const u8) {
                        Some(f) => std::mem::transmute::<_, TimePeriodFn>(f),
                        None => return None,
                    }
                }};
            }
            let fns = (tsym!("timeBeginPeriod"), tsym!("timeEndPeriod"));
            TIMEBP.set(Some(fns));
            Some(fns)
        });
        if let Some((b, _)) = pair {
            unsafe {
                if b(1) == 0 {
                    TIME_1MS_HELD.set(true);
                }
            }
        }
    } else if TIME_1MS_HELD.replace(false) {
        if let Some((_, e)) = TIMEBP.get() {
            unsafe { e(1); }
        }
    }
}

pub(super) fn set_view(v: View) {
    VIEW.set(v);
    VIEW_AT.set(unsafe { now_ms() });
    SCROLLS.set([0; AREAS_MAX as usize]);
    PANS.set([None; AREAS_MAX as usize]);
    WHEEL_REM.set([0.0; AREAS_MAX as usize]);
    WHEEL_TO.set([0.0; AREAS_MAX as usize]);
    WHEEL_CUR.set([0.0; AREAS_MAX as usize]);
    WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
    WHEEL_VIEW_ACC.set((0, 0));
    VSWIPE_OFF.set(0);
    VSWIPE_ANIM.set(None);
    FOCUS.set(0);
}

/// The bottom arrow can produce a second click while the new page is arriving. Ignore that bounce and record real transitions.
pub(super) fn switch_view(v: View) {
    if unsafe { now_ms() }.saturating_sub(VIEW_AT.get()) < 250 { return; }
    change_view(v);
}

/// Immediate view switch for explicit command actions (app bar pin feedback / gesture commit), bypassing the footer arrow's
/// accidental double-tap guard so a deliberate switch right after another is never dropped.
pub(super) fn switch_view_now(v: View) {
    change_view(v);
}

/// Small real-device input journal. Unlike the view log this records the press/hold/release transitions that cannot be
/// reproduced reliably by synthetic unit tests (in particular the RT touch driver's mouse-message classification).
fn append_start_log(file_name: &str, line: &str) {
    use std::io::Write as _;
    let Some(base) = std::env::var_os("ProgramData") else { return };
    let path = std::path::PathBuf::from(base).join("WinRust").join(file_name);
    LOG_HANDLE.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|(p, _)| *p != path) {
            let dir = path.parent().map(|d| d.to_path_buf());
            if let Some(d) = dir {
                let _ = std::fs::create_dir_all(d);
            }
            *slot = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok().map(|f| (path.clone(), f));
        }
        if let Some((_, f)) = slot.as_mut() {
            if writeln!(f, "{line}").is_err() {
                *slot = None; // reopen on the next event (log deleted / volume remounted)
            }
        }
    });
}

/// Opt-in verbose input tracing. Off by default: tracing every wheel/pointer/down/up event issued 3-10 unbuffered
/// WriteFile syscalls per message on the UI thread (measured 20-30 wheel events per frame in on-device start-input.log).
pub(super) fn input_trace_enabled() -> bool {
    let now = unsafe { now_ms() };
    let (at, on) = TRACE_FLAG.get();
    if now.saturating_sub(at) < 2000 {
        return on;
    }
    let on = std::env::var_os("ProgramData")
        .map(|p| std::path::PathBuf::from(p).join("WinRust").join("start-input-trace.flag").is_file())
        .unwrap_or(false);
    TRACE_FLAG.set((now, on));
    on
}

pub(super) fn input_trace(event: &str) {
    if !input_trace_enabled() { return; }
    append_start_log("start-input.log", &format!("{} {:?} {event}", unsafe { now_ms() }, MODEL.get()));
}

/// Low-volume open timing milestones (gated by start-input-trace.flag so warm opens do zero disk I/O).
pub(super) fn open_trace(event: &str) {
    if !input_trace_enabled() { return; }
    append_start_log("start-input.log", &format!("{} {:?} {event}", unsafe { now_ms() }, MODEL.get()));
}

fn change_view(v: View) {
    let old = VIEW.get();
    if old == v { return; }
    set_view(v);
    BUSY.set(true);
    if model() == StartMenu::Win81 {
        append_start_log("start81.log", &format!("view {old:?} -> {v:?}"));
    }
}

pub(super) fn power_open() -> bool {
    POWER.get()
}

pub(super) fn set_power_open(on: bool) {
    USERM.set(false);
    POWER.set(on);
}

/// The 8.1 model covers the whole screen (no rounded corners, no rise, opaque).
pub(super) fn fullscreen() -> bool {
    MODEL.get() == StartMenu::Win81
}

/// The panel's corner radius in logical px (0 = square).
pub(super) fn corner() -> i32 {
    match MODEL.get() {
        StartMenu::Win11 => 8,
        StartMenu::Win10 | StartMenu::Win81 => 0,
        StartMenu::Win7 => 6,
    }
}

/// Called by fly::toggle as Start opens: the model, a fresh state, the tile sizes from disk.
pub(super) fn begin() {
    let p = PREVIEW_MODEL.load(Relaxed);
    MODEL.set(if (p as usize) < i18n::style::START_MENUS.len() { i18n::style::START_MENUS[p as usize] } else { i18n::style::start_menu() });
    match model() {
        StartMenu::Win10 => start_profile::begin("win10"),
        StartMenu::Win81 => start_profile::begin("win81"),
        _ => {}
    }
    VIEW.set(View::Home);
    POWER.set(false);
    USERM.set(false);
    cancel_tile_drag();
    LIFT.set(None);
    RENAME.set(None);
    GROUP_PICK.with_borrow_mut(|p| *p = None);
    USER_CARD_RC.set(None);
    OPTS.set(i18n::style::start_opts());
    groups_load();
    positions_load();
    SCROLLS.set([0; AREAS_MAX as usize]);
    PANS.set([None; AREAS_MAX as usize]);
    WHEEL_REM.set([0.0; AREAS_MAX as usize]);
    WHEEL_TO.set([0.0; AREAS_MAX as usize]);
    WHEEL_CUR.set([0.0; AREAS_MAX as usize]);
    WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
    WHEEL_VIEW_ACC.set((0, 0));
    AREAS.with_borrow_mut(|a| a.clear());
    FOCUS.set(0);
    SHOWN.set(false);
    MOVED.set(false);
    // Keep DATA across opens/closes: Data::now() already keys its cache by (APPS_GEN, len, base, PINS_GEN, query).
    PAINTED.set(None);
    SCREEN.set(None);
    for icons in ICON2.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
        icons.retain(|_, ic| *ic != 0); // icons that failed last time are tried again
    }
    PRESS.set(None);
    RECTS.with_borrow_mut(|r| r.clear());
    FOCUSABLE.set((Vec::new(), 1));
    tiles_load();
    // Each model's own state only for the model that actually opens (Win11 folders / Win10 size file reads are flash I/O).
    if model() == StartMenu::Win11 { super::start11::begin(); }
    if model() == StartMenu::Win10 { super::start10::begin(); }
    VSWIPE_OFF.set(0);
    VSWIPE_ANIM.set(None);
    if model() == StartMenu::Win81 { super::start81::begin(); }
    if model() == StartMenu::Win7 { super::start7::begin(); }
    if tile_model() {
        super::livetile::begin();
    }
    if model() == StartMenu::Win81 {
        set_1ms_timer(true);
    } else {
        set_1ms_timer(false);
    }
}

/// The models with tiles (live tiles only run for these).
fn tile_model() -> bool {
    matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win81)
}

/// A model's own action (Act::Model(n): a letter jump, a rail button, a group ...); true = the panel closes.
pub(super) unsafe fn model_act(n: u16) -> bool {
    // The 8.1 pane's commands come first: its imported pattern actions (60000..64200) share the range of the core's
    // user rows, new-group place and group captions, and the pane's hits replace Start's while it is open.
    if MODEL.get() == StartMenu::Win81 && super::start81::personalizing() && super::start81::owns(n) {
        return super::start81::act(n);
    }
    if (M_USER..M_USER + 16).contains(&n) {
        return user_act((n - M_USER) as u8);
    }
    if n == M_GROUP_PICK_DONE {
        group_pick_commit();
        return false;
    }
    if n == M_GROUP_PICK_CANCEL {
        cancel_group_pick();
        return false;
    }
    if n == M_EMPTY_SPACE {
        return false; // context / hold flow handles it, never a direct click action
    }
    if n >= M_GROUP {
        rename_begin((n - M_GROUP) as usize);
        return false;
    }
    match MODEL.get() {
        StartMenu::Win11 => super::start11::act(n),
        StartMenu::Win10 => super::start10::act(n),
        StartMenu::Win81 => super::start81::act(n),
        StartMenu::Win7 => super::start7::act(n),
    }
}

thread_local! {
    static LIVE_TICK_DEFERRED: Cell<bool> = const { Cell::new(false) }; // live tile news arrived during scroll motion
}

/// Once a second while Start is open (fly's timer 1): true = paint it again. The app list arrived, the pins or the status
/// line changed, a live tile turns. Hover, keys and clicks paint by themselves, icons still loading keep the frame timer
/// going (BUSY); nothing else needs a full repaint every second (the 8.1 screen is the whole monitor).
pub(super) fn tick() -> bool {
    start_profile::flush(false);
    // The 8.1 pane covers Start: its live tiles and lists do not repaint the whole screen behind it.
    if personalizing() {
        return false;
    }
    // 15 s stuck-drag auto-cancel (Metrology): if a touch/mouse capture is lost mid-drag, never leave a tile floating forever.
    if LIFT.get().is_some() && drag_timed_out(LIFT_LAST_MS.get(), unsafe { now_ms() }) {
        clear_lift();
        PRESS.set(None);
        super::start81::invalidate_scroll_reuse();
        return true;
    }
    let pins = PINNED.lock().map(|p| p.len()).unwrap_or(0);
    let note = NOTE.with_borrow(|n| n.chars().fold(n.len() as u64, |h, c| h.wrapping_mul(31).wrapping_add(c as u64)));
    let now = (APPS_GEN.load(Relaxed), pins, note);
    let changed = SEEN.replace(now) != now;
    let motion = scroll_motion_active();
    let mut live_changed = tile_model() && super::livetile::tick();
    if live_changed && motion {
        // Mid finger pan / fling / wheel glide: don't clear the blit-reuse chain or full-screen invalidate.
        LIVE_TICK_DEFERRED.set(true);
        live_changed = false;
    } else if !motion && LIVE_TICK_DEFERRED.get() {
        LIVE_TICK_DEFERRED.set(false);
        live_changed = true;
    }
    if live_changed || changed {
        super::start81::invalidate_scroll_reuse();
    }
    live_changed | changed
}

/// The panel size in logical px for the windowed models (the 8.1 screen uses `screen()`). A model's own size shrinks to
/// the screen beside the bar (8 px margins): the Surface 2 at 150 % is 1280 x 720 logical px. Models lay themselves out
/// for the size they are given (`Ctx::w`, `Ctx::h`).
pub(super) fn size() -> (i32, i32) {
    let (w, h) = match MODEL.get() {
        StartMenu::Win11 => super::start11::size(),
        StartMenu::Win10 => super::start10::size(),
        StartMenu::Win81 => {
            let s = unsafe { screen() };
            return ((s.right - s.left) * 100 / sc(100).max(1), (s.bottom - s.top) * 100 / sc(100).max(1));
        }
        StartMenu::Win7 => super::start7::size(),
    };
    let s = unsafe { screen() };
    let (mut aw, mut ah) = (s.right - s.left, s.bottom - s.top); // px
    if vert() {
        aw -= bar_h();
    } else {
        ah -= bar_h() + dock_gap();
    }
    let k = sc(100).max(1);
    (w.min(aw * 100 / k - 16).max(200), h.min(ah * 100 / k - 16).max(200))
}

/// Start opened from a second monitor's bar (fly::move_to_bar): that monitor, until Start opens again.
pub(super) fn set_screen(r: Option<RECT>) {
    SCREEN.set(r);
}

/// Sets the monitor a Start opened from a secondary bar must appear on (until `clear_target_mon`).
pub(crate) fn set_target_mon(r: Option<RECT>) { TARGET_MON.with(|c| c.set(r)); }

/// The monitor the bar is on (the 8.1 screen covers it, the bar included).
pub(super) unsafe fn screen() -> RECT {
    let p = PREVIEW_SCREEN.load(Relaxed);
    if p != 0 {
        return RECT { left: 0, top: 0, right: (p >> 32) as i32, bottom: (p & 0xFFFF_FFFF) as i32 };
    }
    if let Some(r) = TARGET_MON.with(|c| c.get()) {
        return r;
    }
    if let Some(r) = SCREEN.get() {
        return r;
    }
    let bar = BAR.load(Relaxed) as HWND;
    let mon = MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..zeroed() };
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) };
    }
    mi.rcMonitor
}

/// Where the panel opens (screen px) for a panel `w` x `h` px: Windows 11 centred over the bar (left with the left-aligned
/// buttons), Windows 10 centred on its monitor (at the Start button with left-aligned buttons), Windows 7 at the button,
/// and the 8.1 screen over the whole monitor.
pub(super) unsafe fn place(w: i32, h: i32) -> (i32, i32) {
    let s = screen();
    let (sw, bw) = (s.right - s.left, bar_h());
    let bar = BAR.load(Relaxed) as HWND;
    let mut br: RECT = zeroed();
    let bar_here = !bar.is_null() && GetWindowRect(bar, &mut br) != 0 && br.left >= s.left - sc(8) && br.left < s.right && br.right <= s.right + sc(8);
    let py = || if !bar_here { if at_top() { s.top + bw + sc(8) } else if vert() { s.bottom - sc(8) - h } else { s.bottom - bw - sc(8) - h } } else { pop_y(h) };
    let cx = if bar_here { tip_cx(&bar_layout(bar), 0) } else { s.left + sc(24) };
    match MODEL.get() {
        StartMenu::Win81 => (s.left, s.top),
        _ if vert() => (if bar_here { side_x(w) } else if i18n::style::side() == i18n::style::Side::Left { s.left + bw + sc(8) } else { s.right - bw - sc(8) - w }, py()),
        StartMenu::Win11 => (if i18n::style::start_left() || i18n::style::align_left() { s.left + sc(8) } else { (s.left + s.right - w) / 2 }, py()),
        StartMenu::Win10 => {
            let x = if i18n::style::start_left() || i18n::style::align_left() { cx - sc(24) } else { (s.left + s.right - w) / 2 };
            (x.clamp(s.left + sc(4), (s.right - w - sc(4)).max(s.left + sc(4))), py())
        }
        StartMenu::Win7 => ((cx - sc(24)).min(s.right - w - sc(4)).max(s.left + sc(4)), py()),
    }
}

// ---------------------------------------------------------------- one paint's data

/// A snapshot of the app data: indices of the lists point into `apps`.
pub(super) struct Data {
    /// Every app, A to Z: (name, NUL-terminated path: a .lnk, "shell:AppsFolder\<id>", an .exe ...). While a query is
    /// typed, what rust-search found for it follows after Z (only the results point there).
    pub apps: Vec<(String, Vec<u16>)>,
    /// Pinned apps, in pin order.
    pub pinned: Vec<usize>,
    /// Most launched apps (launched at least once), most first, at most 12.
    pub used: Vec<usize>,
    /// Search results for `query`, best first (empty while nothing is typed).
    pub results: Vec<usize>,
    /// Apps whose shortcut was made in the last week, newest first, at most 3 ("Recently added").
    pub added: Vec<usize>,
    /// Files opened lately, newest first (name, NUL-terminated path of the shortcut in the Recent folder).
    pub recent: Vec<(String, Vec<u16>)>,
    pub query: String,
    /// Changes whenever anything above may have changed (a key for the models' layout caches).
    pub serial: u64,
}

impl Data {
    /// The app data now: one snapshot of the app list, taken under one lock (the result indices always fit it), kept and
    /// shared while the list, the pins and the query stay the same (hover repaints no longer copy and rank it). A to Z:
    /// the Start menu's apps (load_apps sorted them) and the pinned programs that are no shortcut, in their place;
    /// rust-search's finds for the query (loose .exe files) only while a query is typed, after Z.
    pub unsafe fn now() -> Rc<Data> {
        let _profile = start_profile::span(Phase::Data);
        let (qlen, qhash) = QUERY.with_borrow(|q| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in q.as_bytes() {
                h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
            }
            (q.len(), h)
        });
        let pgen = super::PINS_GEN.load(Relaxed);
        let (g_len, base) = {
            let g = APPS.lock().unwrap_or_else(|e| e.into_inner());
            (g.len(), APPS_BASE.load(Relaxed).min(g.len()))
        };
        let serial = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (APPS_GEN.load(Relaxed), g_len, base, pgen, qlen, qhash, super::custom::rev()).hash(&mut h);
            h.finish()
        };
        if let Some(d) = DATA.with_borrow(|d| d.as_ref().filter(|d| d.serial == serial).cloned()) {
            return d; // fast path: no PINNED lock, no pin-list or query cloning, no O(N) string hashing per frame
        }
        let _rebuild = start_profile::span(Phase::DataRebuild);
        let query = QUERY.with_borrow(|q| q.clone());
        let pins = PINNED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let g = APPS.lock().unwrap_or_else(|e| e.into_inner());
        let base = APPS_BASE.load(Relaxed).min(g.len());
        let mut apps: Vec<(String, Vec<u16>)> = g[..base].to_vec();
        let found: Vec<(String, Vec<u16>)> = if query.is_empty() { Vec::new() } else { g[base..].to_vec() };
        drop(g);
        let pin_w: Vec<Vec<u16>> = pins.iter().map(|p| wide(p)).collect();
        let desktop_w = wide(DESKTOP_PIN_PATH);
        for (p, w) in pins.iter().zip(&pin_w) {
            if w != &desktop_w && !apps.iter().any(|a| wide_path_eq(&a.1, w)) {
                // pinned but not a Start menu shortcut: joins the A-Z list in its place
                let stem = std::path::Path::new(p).file_stem().unwrap_or_default().to_string_lossy().to_string();
                let name: String = stem.chars().take(1).flat_map(char::to_uppercase).chain(stem.chars().skip(1)).collect();
                let key = name.to_lowercase();
                let at = apps.partition_point(|a| a.0.to_lowercase() <= key);
                apps.insert(at, (name, w.clone()));
            }
        }
        let all = apps.len();
        for a in &mut apps[..all] {
            let p = wstr(&a.1);
            if let Some(custom_name) = super::custom::label_override(&p) {
                a.0 = custom_name;
            }
        }
        let pinned: Vec<usize> = pin_w.iter().filter_map(|w| if w == &desktop_w { Some(DESKTOP_PIN_IDX) } else { apps.iter().position(|a| wide_path_eq(&a.1, w)) }).collect();
        for f in found {
            if !apps.iter().any(|a| a.1 == f.1) {
                apps.push(f); // a rust-search find for the query: after Z
            }
        }
        let mut used: Vec<(u32, usize)> = apps[..all].iter().enumerate().map(|(i, a)| (uses(&a.0.to_lowercase()), i)).filter(|x| x.0 > 0).collect();
        used.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let used = used.into_iter().take(12).map(|x| x.1).collect();
        let results = if query.is_empty() { Vec::new() } else { rank(&apps, &query) };
        let added = ADDED.lock().map(|a| a.iter().filter_map(|w| apps[..all].iter().position(|x| wide_path_eq(&x.1, w))).take(3).collect()).unwrap_or_default();
        let recent = RECENT.lock().map(|r| r.clone()).unwrap_or_default();
        let d = Rc::new(Data { apps, pinned, used, results, added, recent, query, serial });
        DATA.set(Some(d.clone()));
        d
    }

    /// The app at `i` in `list` (LIST_*).
    pub fn item(&self, list: u8, i: usize) -> Option<&(String, Vec<u16>)> {
        match list {
            LIST_ALL => self.apps.get(i),
            LIST_PINNED => self.pinned.get(i).and_then(|&k| if k == DESKTOP_PIN_IDX { Some(desktop_app()) } else { self.apps.get(k) }),
            LIST_USED => self.used.get(i).and_then(|&k| self.apps.get(k)),
            LIST_RESULTS => self.results.get(i).and_then(|&k| self.apps.get(k)),
            LIST_ADDED => self.added.get(i).and_then(|&k| self.apps.get(k)),
            LIST_DESKTOP if i == 0 => Some(desktop_app()),
            _ => None,
        }
    }

    /// The app's path as text (no NUL).
    pub fn path_of(app: &(String, Vec<u16>)) -> String {
        wstr(&app.1)
    }
}

/// The search results for `query` in `apps`, best first: how well the name matches (fly::score), then the most launched,
/// then A to Z; what matches only typed in the other keyboard layout comes after the direct matches.
fn rank(apps: &[(String, Vec<u16>)], query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    let fq = flip_layout(&q);
    let mut v: Vec<(u8, u32, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let n = a.0.to_lowercase();
            let s = score(&n, &q).or_else(|| score(&n, &fq).map(|s| s + 4))?;
            Some((s, u32::MAX - uses(&n), i))
        })
        .collect();
    v.sort_unstable();
    v.into_iter().map(|x| x.2).collect()
}

/// The first letter group of a name: A to Z (other scripts by their own first letter, upper-cased), "#" for digits and
/// symbols.
pub(super) fn letter_of(name: &str) -> char {
    match name.chars().find(|c| !c.is_whitespace()) {
        Some(c) if c.is_alphabetic() => c.to_uppercase().next().unwrap_or(c),
        _ => '#',
    }
}

struct Alphabet {
    letters: Vec<(char, bool)>,
    focus: usize,
    opened_ms: u64,
}

pub(super) fn alphabet_open() -> bool {
    ALPHABET.with_borrow(|state| state.is_some())
}

pub(super) fn open_alphabet() {
    if !alphabet_open() {
        ALPHABET.set(Some(Alphabet { letters: Vec::new(), focus: FOCUS.replace(0), opened_ms: unsafe { now_ms() } }));
    }
}

pub(super) fn close_alphabet() -> bool {
    let Some(state) = ALPHABET.take() else { return false };
    FOCUS.set(state.focus);
    KEYED.set(false);
    true
}

pub(super) fn choose_letter(action: u16) -> Option<char> {
    let letter = ALPHABET.with_borrow(|state| {
        let &(letter, enabled) = state.as_ref()?.letters.get(action.checked_sub(A_LETTER)? as usize)?;
        enabled.then_some(letter)
    })?;
    close_alphabet();
    Some(letter)
}

fn alphabet_letters(available: impl IntoIterator<Item = char>) -> Vec<(char, bool)> {
    let mut letters: Vec<_> = std::iter::once('#').chain('A'..='Z').map(|letter| (letter, false)).collect();
    for letter in available {
        if let Some(entry) = letters.iter_mut().find(|entry| entry.0 == letter) {
            entry.1 = true;
        } else if letters.len() < (A_HEAD - A_LETTER) as usize {
            letters.push((letter, true));
        }
    }
    letters
}

fn alphabet_dimensions(count: i32, width: i32, height: i32, target: i32) -> (i32, i32, i32) {
    let cols = (4..=count.max(4)).find(|&cols| {
        let rows = (count + cols - 1) / cols;
        height / rows.max(1) >= target
    }).unwrap_or(4).min((width / target).max(1));
    let rows = ((count + cols - 1) / cols).max(1);
    (cols, (width / cols).min(sc(64)), (height / rows).min(sc(56)))
}

pub(super) struct AlphabetLayout {
    pub(super) cols: usize,
    pub(super) panel: RECT,
    pub(super) zoom_scale: f32,
    pub(super) cells: Vec<(RECT, char, bool, Act)>,
    pub(super) hover_rect: Option<RECT>,
    pub(super) focus_rect: Option<RECT>,
    pub(super) avail_mask: u64,
}

pub(super) fn alphabet_layout(
    cx: &Ctx,
    area: RECT,
    available: impl IntoIterator<Item = char>,
    hits: &mut Vec<(RECT, Act)>,
    focus: &mut Vec<Act>,
) -> AlphabetLayout {
    let letters = alphabet_letters(available);
    let pad = sc(8);
    let zoom_scale = if i18n::style::reduce_motion() {
        1.0f32
    } else {
        let elapsed = ALPHABET.with_borrow(|s| s.as_ref().map_or(200, |a| unsafe { now_ms() }.saturating_sub(a.opened_ms)));
        if elapsed < 200 {
            BUSY.set(true);
            let t = elapsed as f32 / 200.0;
            let e = 1.0 - (1.0 - t).powi(3);
            1.08 - 0.08 * e
        } else {
            1.0
        }
    };
    let (cols, cell_w, cell_h) = alphabet_dimensions(
        letters.len() as i32,
        (area.right - area.left - 2 * pad).max(1),
        (area.bottom - area.top - 2 * pad).max(1),
        sc(42),
    );
    let rows = (letters.len() as i32 + cols - 1) / cols;
    let left = (area.left + area.right - cols * cell_w) / 2;
    let top = (area.top + area.bottom - rows * cell_h) / 2;
    let panel = RECT { left: left - pad, top: top - pad, right: left + cols * cell_w + pad, bottom: top + rows * cell_h + pad };
    hits.clear();
    focus.clear();
    AREAS_NOW.with_borrow_mut(|areas| areas.clear()); // winrust-rt: the modal grid takes input, not the list below it
    hits.push((RECT { left: 0, top: 0, right: cx.w, bottom: cx.h }, Act::Model(A_GRID_OFF)));
    let mut cells = Vec::with_capacity(letters.len());
    let mut hover_rect = None;
    let mut focus_rect = None;
    let mut avail_mask = 0u64;
    for (index, &(letter, enabled)) in letters.iter().enumerate() {
        if enabled && index < 64 {
            avail_mask |= 1u64 << index;
        }
        let x = left + index as i32 % cols * cell_w;
        let y = top + index as i32 / cols * cell_h;
        let rect = RECT { left: x + 1, top: y + 1, right: x + cell_w - 1, bottom: y + cell_h - 1 };
        let action = if enabled { Act::Model(A_LETTER + index as u16) } else { Act::Nop };
        if enabled {
            if cx.over == Some(action) {
                hover_rect = Some(rect);
            }
            if cx.focus == focus.len() && focus_shown() {
                focus_rect = Some(rect);
            }
            focus.push(action);
        }
        hits.push((rect, action));
        cells.push((rect, letter, enabled, action));
    }
    ALPHABET.with_borrow_mut(|state| {
        if let Some(state) = state { state.letters = letters; }
    });
    AlphabetLayout { cols: cols as usize, panel, zoom_scale, cells, hover_rect, focus_rect, avail_mask }
}

/// Paints the static alphabet jump panel into a local `(0, 0, w, h)` surface (hover/focus/zoom are drawn on GPU).
pub(super) unsafe fn paint_alphabet_static(dc: HDC, f: &Fonts, lay: &AlphabetLayout) {
    let ox = lay.panel.left;
    let oy = lay.panel.top;
    let local_panel = RECT { left: 0, top: 0, right: lay.panel.right - ox, bottom: lay.panel.bottom - oy };
    fill(dc, local_panel, pal().bg, 0);
    let face = mix(pal().bg, pal().text, 0.08);
    let dim_txt = mix(pal().bg, pal().text, 0.34);
    SelectObject(dc, f.head);
    for &(rect, letter, enabled, _) in &lay.cells {
        let lr = RECT { left: rect.left - ox, top: rect.top - oy, right: rect.right - ox, bottom: rect.bottom - oy };
        if enabled {
            fill(dc, lr, face, 0);
        }
        text(dc, &letter.to_string(), lr, if enabled { pal().text } else { dim_txt }, DT_CENTER);
    }
}

pub(super) unsafe fn paint_alphabet(
    dc: HDC, cx: &Ctx, f: &Fonts, area: RECT, available: impl IntoIterator<Item = char>,
    hits: &mut Vec<(RECT, Act)>, focus: &mut Vec<Act>,
) -> usize {
    let lay = alphabet_layout(cx, area, available, hits, focus);
    fill(dc, lay.panel, pal().bg, 0);
    let face = mix(pal().bg, pal().text, 0.08);
    let dim_txt = mix(pal().bg, pal().text, 0.34);
    let mut fi = 0usize;
    for &(rect, letter, enabled, action) in &lay.cells {
        if enabled {
            fill(dc, rect, if cx.over == Some(action) { pal().hover } else { face }, 0);
            focus_ring(dc, cx, fi, rect, 0);
            fi += 1;
        }
        SelectObject(dc, f.head);
        text(dc, &letter.to_string(), rect, if enabled { pal().text } else { dim_txt }, DT_CENTER);
    }
    lay.cols
}

// ---------------------------------------------------------------- what the models draw with

/// The state a model paints and lays out with (`w`, `h`: the client size in px). Scrolling: `scroll_area`.
pub(super) struct Ctx {
    pub w: i32,
    pub h: i32,
    pub view: View,
    pub focus: usize,
    pub power: bool,
    pub user: bool, // the user card is open (user_card)
    pub over: Option<Act>,
    pub confirm: i32, // CONFIRM: restart (2) or shut down (3) waits for its second click
    pub note: String, // the panel's status line ("Added to Start: ...")
}

/// The fonts of this paint (made by fly::paint) and any other size a model asks for (made once per paint).
pub(super) struct Fonts {
    pub txt: HFONT,   // 13 px
    pub small: HFONT, // 12 px
    pub glyph: HFONT, // icon font 16 px
    pub title: HFONT, // 15 px semibold
    #[allow(dead_code)]
    pub big: HFONT, // 34 px semibold (no model uses it yet)
    pub semi: HFONT,  // 13 px semibold
    pub head: HFONT,  // 18 px bold
    #[allow(dead_code)]
    pub label: HFONT, // 12 px semibold (no model uses it yet)
    extra: RefCell<Vec<(i32, i32, bool, HFONT)>>,
}

impl Fonts {
    pub fn new(txt: HFONT, small: HFONT, glyph: HFONT, title: HFONT, big: HFONT, semi: HFONT, head: HFONT, label: HFONT) -> Fonts {
        Fonts { txt, small, glyph, title, big, semi, head, label, extra: RefCell::new(Vec::new()) }
    }
    /// A font of `px` logical px and `weight` (400 regular, 300 light, 600 semibold), the icon font when `glyph`.
    pub unsafe fn get(&self, px: i32, weight: i32, glyph: bool) -> HFONT {
        if let Some(f) = self.extra.borrow().iter().find(|e| e.0 == px && e.1 == weight && e.2 == glyph) {
            return f.3;
        }
        let face = wide(if glyph { winrust_common::style::icon_face() } else { ui_face() });
        let f = CreateFontW(-sc(px), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        self.extra.borrow_mut().push((px, weight, glyph, f));
        f
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for e in self.extra.borrow().iter() {
            unsafe { DeleteObject(e.3 as _) };
        }
    }
}

/// The hover highlight of `a` over `rc` (fades in and out; nothing drawn while not hovered, so glass stays glass).
pub(super) unsafe fn hover(dc: HDC, cx: &Ctx, a: Act, rc: RECT, base: u32, rad: i32) {
    glow(dc, rc.top * 4096 + rc.left + 1_000_000, cx.over == Some(a), rc, base, pal().hover, rad);
}

/// The focus mark shows: the keys were used since Start opened (arrows, or typing a search). Until then the mouse rules
/// and no entry is marked.
pub(super) fn focus_shown() -> bool {
    MARK.get()
}

/// The keyboard focus mark of the focus entry `i` over `rc` (an accent ring), once the keys are used.
pub(super) unsafe fn focus_ring(dc: HDC, cx: &Ctx, i: usize, rc: RECT, rad: i32) {
    if cx.focus == i && MARK.get() && FOCUSABLE.with_borrow(|f| !f.0.is_empty()) {
        fill(dc, rc, mix(pal().bg, pal().accent, 0.18), rad);
        fill(dc, RECT { left: rc.left, top: rc.top + sc(6), right: rc.left + sc(3), bottom: rc.bottom - sc(6) }, pal().accent, sc(2));
    }
}

/// Loads an app's icon at exactly `px` px. The app-list worker and the painter share the cache below.
unsafe fn load_icon(path: &[u16], px: i32) -> HICON {
    let p = wstr(path);
    if let Some(custom_ic) = super::custom::icon_override(&p) {
        let ic = super::custom::load_custom_icon(&custom_ic, px);
        if !ic.is_null() {
            return ic;
        }
    }
    // a shortcut: its own icon (the shell's picture of the .lnk carries the shortcut arrow)
    let mut ic = if p.to_lowercase().ends_with(".lnk") { lnk_own_icon(path, px) } else { null_mut() };
    if ic.is_null() {
        ic = item_icon(&resolve_cmd(&p), px);
    }
    if ic.is_null() && p.to_lowercase().ends_with(".lnk") {
        let target = lnk_target(path);
        if !target.is_empty() {
            let (mut big, mut small): (HICON, HICON) = (null_mut(), null_mut());
            ExtractIconExW(wide(&target).as_ptr(), 0, &mut big, &mut small, 1);
            let (keep, other) = if px > 20 { (big, small) } else { (small, big) };
            if !other.is_null() {
                DestroyIcon(other);
            }
            ic = keep;
        }
    }
    if ic.is_null() {
        let mut sfi: SHFILEINFOW = zeroed();
        SHGetFileInfoW(path.as_ptr(), 0, &mut sfi, size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | if px > 20 { SHGFI_LARGEICON } else { SHGFI_SMALLICON });
        ic = sfi.hIcon;
    }
    ic
}

/// Keeps the first successful handle if the worker and painter loaded the same icon at once.
pub(super) fn cached_icon(path: &[u16], px: i32) -> Option<HICON> {
    ICON2.lock().unwrap_or_else(|e| e.into_inner()).get(&px)?.get(path).copied().map(|ic| ic as HICON)
}

fn cache_icon((key, px): IconKey, ic: HICON) -> HICON {
    if ic.is_null() {
        return ic; // never cache a failed load: a shell icon handler that is not ready yet must get retried
    }
    let mut sizes = ICON2.lock().unwrap_or_else(|e| e.into_inner());
    let icons = sizes.entry(px).or_default();
    if let Some(old) = icons.get(&key).copied().filter(|&old| old != 0) {
        if old != ic as usize {
            unsafe { DestroyIcon(ic) };
        }
        return old as HICON;
    }
    icons.insert(key, ic as usize);
    ic
}

/// The app's icon at `px` px (cached by path and size). A few new icons per paint at most:
/// the rest come with the next paints or the app-list worker (the model leaves the place empty meanwhile).
#[cfg(test)]
pub(super) fn set_icon_budget_for_test(n: u32) {
    BUDGET.set(n);
    MORE.set(false);
}

pub(super) unsafe fn icon(path: &[u16], px: i32) -> HICON {
    if let Some(icon) = cached_icon(path, px) { return icon; }
    let target_hwnd = if !super::FH.get().is_null() { super::FH.get() } else { super::start_desktop_hwnd() };
    if tile_model() && !target_hwnd.is_null() {
        if let Some(worker) = &*ICON_WORKER {
            ICON_WINDOW.store(target_hwnd as isize, Relaxed);
            let key = (path.to_vec(), px);
            let mut pending = QUEUED_ICONS.lock().unwrap_or_else(|e| e.into_inner());
            if !pending.contains(&key) && worker.try_send(key.clone()).is_ok() {
                pending.insert(key);
            }
            return null_mut();
        }
    }
    if BUDGET.get() == 0 {
        MORE.set(true);
        return null_mut();
    }
    BUDGET.set(BUDGET.get() - 1);
    let _profile = start_profile::span(Phase::Icon);
    cache_icon((path.to_vec(), px), load_icon(path, px))
}

/// Evicts all cached icon sizes for `path` (used after changing or resetting a custom tile icon).
pub(super) fn evict_icon(path: &str) {
    let w = wide(path);
    if let Ok(mut sizes) = ICON2.lock() {
        for icons in sizes.values_mut() {
            if let Some(old) = icons.remove(&w) {
                if old != 0 {
                    unsafe { DestroyIcon(old as HICON) };
                }
            }
        }
    }
    DATA.set(None);
}

/// Shared GDI selection overlay (accent border + top-right accent square badge + white checkmark)
/// used by Start 10 and Start 11 multi-selection in both GDI and cached GPU sprites.
pub(super) unsafe fn paint_sel_check(dc: HDC, r: RECT) {
    use windows_sys::Win32::Graphics::Gdi::{CreatePen, CreateSolidBrush, DeleteObject, FillRect, LineTo, MoveToEx, PS_SOLID, SelectObject};
    let acc = pal().accent;
    stroke_a(dc, r, acc, 255, tile_rad(), sc(3).max(2) as f32);
    let b = sc(22).max(16).min((r.right - r.left) * 45 / 100).min((r.bottom - r.top) * 45 / 100);
    let badge = RECT { left: r.right - b, top: r.top, right: r.right, bottom: r.top + b };
    let br = CreateSolidBrush(acc);
    FillRect(dc, &badge, br);
    DeleteObject(br as _);
    let pen = CreatePen(PS_SOLID as i32, (b / 10).max(2), 0x00FF_FFFF);
    let old = SelectObject(dc, pen as _);
    let mx = (badge.left + badge.right) as f32 * 0.5;
    let my = (badge.top + badge.bottom) as f32 * 0.5;
    let cr = b as f32 * 0.36;
    let (x0, y0) = ((mx - cr * 0.85).round() as i32, (my + cr * 0.05).round() as i32);
    let (x1, y1) = ((mx - cr * 0.15).round() as i32, (my + cr * 0.72).round() as i32);
    let (x2, y2) = ((mx + cr * 0.90).round() as i32, (my - cr * 0.65).round() as i32);
    MoveToEx(dc, x0, y0, null_mut());
    LineTo(dc, x1, y1);
    LineTo(dc, x2, y2);
    SelectObject(dc, old);
    DeleteObject(pen as _);
}

/// winrust-rt: extracts list icons on load_apps' COM thread, not one batch at a time inside fullscreen repaints.
pub fn warm_apps(apps: &[(String, Vec<u16>)], px: i32) {
    for (_, path) in apps {
        if cached_icon(path, px).is_some() {
            continue;
        }
        cache_icon((path.clone(), px), unsafe { load_icon(path, px) });
    }
}

/// UI-thread Start pre-warm run once shortly after sign-in: populates `Data::now()` and (for Start 8.1)
/// loads personalization + pattern DLLs and pre-renders the full-screen background cache so the first Start
/// click is instant with all tiles and background ready.
pub(super) unsafe fn prewarm_ui() {
    let _ = Data::now();
    if MODEL.get() == StartMenu::Win81 {
        super::start81::prewarm_background();
    }
}

/// A shortcut's own icon at exactly `px`: its icon location, else its target's (a document or folder target: the icon of
/// its kind). Null when it has neither (the caller asks the shell).
unsafe fn lnk_own_icon(lnk: &[u16], px: i32) -> HICON {
    let found = (|| -> Option<(String, i32)> {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let mut b = [0u16; 520];
        let mut idx = 0;
        if sl.GetIconLocation(&mut b, &mut idx).is_ok() {
            let s = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]);
            if !s.trim().is_empty() {
                return Some((resolve_cmd(s.trim()), idx));
            }
        }
        sl.GetPath(&mut b, null_mut(), 0).ok()?;
        let s = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]);
        (!s.is_empty()).then_some((s, 0))
    })();
    let Some((file, idx)) = found else { return null_mut() };
    let lower = file.to_lowercase();
    if !(lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".ico") || lower.ends_with(".cpl") || lower.ends_with(".msc")) {
        return item_icon(&file, px); // a document or a folder: the icon of its kind
    }
    let (mut big, mut small): (HICON, HICON) = (null_mut(), null_mut());
    let size = (px as u32 & 0xFFFF) | (px as u32 & 0xFFFF) << 16;
    if SHDefExtractIconW(wide(&file).as_ptr(), idx, 0, &mut big, &mut small, size) != 0 {
        return null_mut(); // not S_OK: no icon there
    }
    if !small.is_null() {
        DestroyIcon(small);
    }
    big
}

/// Draws the app's icon (`px` px) with its top-left corner at (x, y).
pub(super) unsafe fn icon_at(dc: HDC, path: &[u16], x: i32, y: i32, px: i32) {
    let ic = icon(path, px);
    if !ic.is_null() {
        DrawIconEx(dc, x, y, ic, px, px, 0, null_mut(), DI_NORMAL);
    }
}

/// A list row: icon (`ipx` px), name, and a dim second text at the right (may be empty); hover and focus marks.
pub(super) unsafe fn item_row(dc: HDC, cx: &Ctx, f: &Fonts, a: Act, focus: Option<usize>, rc: RECT, app: &(String, Vec<u16>), right: &str, ipx: i32) {
    hover(dc, cx, a, rc, pal().bg, sc(6));
    if let Some(i) = focus {
        focus_ring(dc, cx, i, rc, sc(6));
    }
    let iy = (rc.top + rc.bottom - ipx) / 2;
    icon_at(dc, &app.1, rc.left + sc(10), iy, ipx);
    let tx = rc.left + sc(10) + ipx + sc(12);
    let rw = if right.is_empty() { 0 } else { sc(110) };
    SelectObject(dc, f.txt);
    text(dc, &app.0, RECT { left: tx, top: rc.top, right: rc.right - sc(8) - rw, bottom: rc.bottom }, pal().text, DT_LEFT);
    if !right.is_empty() {
        SelectObject(dc, f.small);
        text(dc, right, RECT { left: rc.right - sc(8) - rw, top: rc.top, right: rc.right - sc(10), bottom: rc.bottom }, pal().dim, DT_RIGHT);
    }
}

/// Tile sizes (Windows 10 and 8.1 models): in grid cells of `cell` px with `gap` px between them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TileSize {
    Small,
    Medium,
    Wide,
    Large,
}

pub(super) const TILE_SIZES: [TileSize; 4] = [TileSize::Small, TileSize::Medium, TileSize::Wide, TileSize::Large];

impl TileSize {
    /// Width and height in grid cells (a small tile is one cell).
    pub fn cells(self) -> (i32, i32) {
        match self {
            TileSize::Small => (1, 1),
            TileSize::Medium => (2, 2),
            TileSize::Wide => (4, 2),
            TileSize::Large => (4, 4),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            TileSize::Small => "small",
            TileSize::Medium => "medium",
            TileSize::Wide => "wide",
            TileSize::Large => "large",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TileSize::Small => t!("Мелкий", "Small", ja: "小", pt: "Pequeno", zh: "小"),
            TileSize::Medium => t!("Средний", "Medium", ja: "中", pt: "Médio", zh: "中"),
            TileSize::Wide => t!("Широкий", "Wide", ja: "横長", pt: "Largo", zh: "宽"),
            TileSize::Large => t!("Крупный", "Large", ja: "大", pt: "Grande", zh: "大"),
        }
    }
}

fn tiles_file() -> PathBuf {
    appdata_file("topbar-start-tiles.txt")
}

/// Tile sizes from disk ("size<TAB>path" lines; the pin order stays in topbar-start.txt, shared with the search card).
fn tiles_load() {
    let m = std::fs::read_to_string(tiles_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(s, p)| TILE_SIZES.into_iter().find(|t| t.name() == s).map(|t| (p.to_lowercase(), t)))
        .collect();
    let changed = TILES.with_borrow(|cur| *cur != m);
    TILES.set(m);
    if changed {
        TILES_VER.set(TILES_VER.get().wrapping_add(1));
    }
}

/// Moves on whenever a tile size may have changed (a key for the models' layout caches).
pub(super) fn tiles_ver() -> u32 {
    TILES_VER.get()
}

/// A pinned app's tile size (medium unless the user changed it).
pub(super) fn tile_size(path: &str) -> TileSize {
    TILES.with_borrow(|m| m.get(&path.to_lowercase()).copied()).unwrap_or(TileSize::Medium)
}

/// Like `tile_size`, with a caller-chosen default for tiles whose stock size is not Medium (Desktop is Wide in 8.1).
pub(super) fn tile_size_or(path: &str, def: TileSize) -> TileSize {
    TILES.with_borrow(|m| m.get(&path.to_lowercase()).copied()).unwrap_or(def)
}

pub(super) fn set_tile_size(path: &str, s: TileSize) {
    TILES.with_borrow_mut(|m| {
        m.insert(path.to_lowercase(), s);
        let _ = std::fs::write(tiles_file(), m.iter().map(|(p, t)| format!("{}\t{p}\n", t.name())).collect::<String>());
    });
    TILES_VER.set(TILES_VER.get().wrapping_add(1));
}

/// The tile look (Settings > Start menu; the Windows 10 and 8.1 models): see-through tiles that let the blur behind them
/// show (the panel's glass, the 8.1 screen's blurred wallpaper).
pub(super) fn tile_glass() -> bool {
    i18n::style::start_tile_glass()
}

/// The tile corner diameter for fill() / fill_a(): rounded when chosen, else square like Windows 10 and 8.1.
pub(super) fn tile_rad() -> i32 {
    if i18n::style::start_tile_round() { sc(12) } else { 0 }
}

/// Fills `r` in colour `c` at `alpha` (0-255) over what is drawn there already: GDI+, corners of diameter `rad` (0 =
/// square) anti-aliased. Without GDI+ a solid mix with the theme background. Uses the paint pass's shared `GpGraphics`.
pub(super) unsafe fn fill_a(dc: HDC, r: RECT, c: u32, alpha: u8, rad: i32) {
    let rad = if style().square() { 0 } else { rad };
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if w <= 0.0 || h <= 0.0 || alpha == 0 {
        return;
    }
    let shared = crate::paint_g_for(dc);
    let mut own: *mut GpGraphics = null_mut();
    let g = if !shared.is_null() {
        shared
    } else if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() {
        return fill(dc, r, mix(pal().bg, c, alpha as f32 / 255.0), rad);
    } else {
        own
    };
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let (x, y, d) = (r.left as f32, r.top as f32, (rad as f32).min(w).min(h));
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    if d >= 1.0 {
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    } else {
        GdipAddPathRectangle(path, x, y, w, h);
    }
    let mut br: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill((alpha as u32) << 24 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), &mut br); // COLORREF -> ARGB
    GdipFillPath(g, br as *mut GpBrush, path);
    GdipDeleteBrush(br as *mut GpBrush);
    GdipDeletePath(path);
    if !own.is_null() {
        GdipDeleteGraphics(own);
    }
}

/// Outline of `r` (corner diameter `rad`) in colour `c` at `alpha`, `w` px wide, drawn inside the rect (anti-aliased).
pub(super) unsafe fn stroke_a(dc: HDC, r: RECT, c: u32, alpha: u8, rad: i32, w: f32) {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipCreatePen1, GdipDeletePen, GdipDrawPath, GpPen, UnitPixel};
    let rad = if style().square() { 0 } else { rad };
    let (x, y) = (r.left as f32 + w / 2.0, r.top as f32 + w / 2.0);
    let (bw, bh) = ((r.right - r.left) as f32 - w, (r.bottom - r.top) as f32 - w);
    if bw <= 0.0 || bh <= 0.0 || alpha == 0 {
        return;
    }
    let shared = crate::paint_g_for(dc);
    let mut own: *mut GpGraphics = null_mut();
    let g = if !shared.is_null() {
        shared
    } else if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() {
        return;
    } else {
        own
    };
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let d = (rad as f32 - w).max(0.0).min(bw).min(bh);
    let mut path: *mut GpPath = null_mut();
    GdipCreatePath(FillModeAlternate, &mut path);
    if d >= 1.0 {
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + bw - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + bw - d, y + bh - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + bh - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    } else {
        GdipAddPathRectangle(path, x, y, bw, bh);
    }
    let mut pen: *mut GpPen = null_mut();
    GdipCreatePen1((alpha as u32) << 24 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255), w, UnitPixel, &mut pen);
    GdipDrawPath(g, pen, path);
    GdipDeletePen(pen);
    GdipDeletePath(path);
    if !own.is_null() {
        GdipDeleteGraphics(own);
    }
}

/// Alpha of a glass tile (0-255).
const GLASS_TILE_ALPHA: u8 = 150;

thread_local! {
    /// The glass tiles of this paint: (rect, accent colour, alpha). `host::paint` drains this list before `matte_with_tiles`
    /// on per-pixel glass windows so the tile fills stay see-through over the DWM blur.
    static GLASS_TILES: RefCell<Vec<(RECT, u32, u8)>> = const { RefCell::new(Vec::new()) };
    static PER_PIXEL_TILES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// On a per-pixel canvas `tile` only records tile rects (host's matte paints their translucent fill); on an opaque DC it
/// still fills them with GDI+ itself.
pub(super) fn per_pixel_tiles() -> bool {
    PER_PIXEL_TILES.get()
}

pub(super) fn set_per_pixel_tiles(on: bool) {
    PER_PIXEL_TILES.set(on);
    if !on {
        GLASS_TILES.take();
    }
}

pub(super) fn glass_tile_rad() -> i32 {
    tile_rad()
}

/// Takes the glass tiles painted since the last call.
pub(super) fn take_glass_tiles() -> Vec<(RECT, u32, u8)> {
    GLASS_TILES.take()
}

/// The 8.1 screen owns its accent and background independently of the taskbar theme. The other Start models retain the
/// shared palette; the cached personalization lives in start81, so painting a grid never rereads its file per tile.
fn tile_accent() -> u32 {
    if model() == StartMenu::Win81 { super::start81::accent() } else { pal().accent }
}

fn tile_background() -> u32 {
    if model() == StartMenu::Win81 { super::start81::personalization_background() } else { pal().bg }
}

/// A tile: the accent colour (see-through over the blur with glass tiles, with a fine light edge), then what the tile
/// shows: the live face of the app (livetile.rs: Windows' tile notifications, the feed folder, the calendar and clock
/// faces) or the icon in the middle (bigger on large tiles) and the name at the bottom left (not on small tiles); the
/// badge; the hover glow and the keyboard mark follow the tile's rounded corners.
pub(super) fn tile_icon_px(size: TileSize) -> i32 {
    sc(match size {
        TileSize::Small => 34,
        TileSize::Medium | TileSize::Wide => 48,
        TileSize::Large => 64,
    })
}

/// Dominant saturated color extracted from an app's icon (0x00BBGGRR), cached per path, for optional
/// "Tile color from app icon" mode (classic Windows 8.1 look). Zero per-frame cost once cached.
unsafe fn icon_accent_color(path: &[u16], size: TileSize) -> Option<u32> {
    thread_local! {
        static CACHE: RefCell<HashMap<Vec<u16>, Option<u32>>> = RefCell::new(HashMap::new());
    }
    if let Some(hit) = CACHE.with_borrow(|m| m.get(path).copied()) {
        return hit;
    }
    let ic = icon(path, tile_icon_px(size));
    if ic.is_null() {
        return None; // icon not decoded yet — retry once ready
    }
    let mut out = None;
    let scr = GetDC(null_mut());
    if !scr.is_null() {
        let mem = CreateCompatibleDC(scr);
        ReleaseDC(null_mut(), scr);
        if !mem.is_null() {
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = 16;
            bi.bmiHeader.biHeight = -16;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = null_mut();
            let dib = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !dib.is_null() && !bits.is_null() {
                let old = SelectObject(mem, dib as _);
                let _ = DrawIconEx(mem, 0, 0, ic, 16, 16, 0, null_mut(), DI_NORMAL);
                GdiFlush();
                let px = std::slice::from_raw_parts(bits as *const u32, 256);
                let (mut sr, mut sg, mut sb, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                for &p in px {
                    let a_raw = (p >> 24) & 0xFF;
                    let rgb = p & 0x00FF_FFFF;
                    // Transparent pixel (either alpha==0 & black background, or low-alpha fringe)
                    if (a_raw == 0 && rgb == 0) || (a_raw > 0 && a_raw < 64) { continue; }
                    let a_eff = if a_raw == 0 { 255.0 } else { a_raw as f32 };
                    let (r, g, b) = (((p >> 16) & 0xFF) as f32, ((p >> 8) & 0xFF) as f32, (p & 0xFF) as f32);
                    let max = r.max(g).max(b);
                    let min = r.min(g).min(b);
                    let sat = if max > 1.0 { (max - min) / max } else { 0.0 };
                    // Skip near-white, near-black, and neutral greys so colorful accents win.
                    if sat < 0.22 || max < 36.0 || min > 235.0 { continue; }
                    let w = sat * sat * (a_eff / 255.0);
                    sr += r * w;
                    sg += g * w;
                    sb += b * w;
                    sw += w;
                }
                if sw > 1.0 {
                    // Rich Metro tile luminance: gently darken overly bright colors so white text reads crisply.
                    let (mut r, mut g, mut b) = (sr / sw, sg / sw, sb / sw);
                    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                    if lum > 145.0 {
                        let k = 145.0 / lum;
                        r *= k; g *= k; b *= k;
                    }
                    let (ri, gi, bi) = (r.clamp(18.0, 220.0) as u32, g.clamp(18.0, 220.0) as u32, b.clamp(18.0, 220.0) as u32);
                    out = Some((bi << 16) | (gi << 8) | ri);
                }
                SelectObject(mem, old);
            }
            if !dib.is_null() { DeleteObject(dib as _); }
            DeleteDC(mem);
        }
    }
    CACHE.with_borrow_mut(|m| {
        if m.len() >= 512 { m.clear(); }
        m.insert(path.to_vec(), out);
    });
    out
}

pub(super) unsafe fn tile(dc: HDC, cx: &Ctx, f: &Fonts, a: Act, focus: Option<usize>, rc: RECT, app: &(String, Vec<u16>), size: TileSize) {
    let on = cx.over == Some(a);
    let rad = tile_rad();
    let look = super::livetile::lookup(app);
    let live = look.shows(app, size);
    let (mut accent, background) = (tile_accent(), tile_background());
    if crate::opt(crate::Opt::StartTileIconColor) != 0 {
        if let Some(c) = icon_accent_color(&app.1, size) {
            accent = c;
        }
    }
    let base = if tile_glass() {
        // one glass strength for every tile (strong enough for text over a bright wallpaper)
        let alpha = GLASS_TILE_ALPHA;
        if !PER_PIXEL_TILES.get() {
            fill_a(dc, rc, accent, alpha, rad);
            stroke_a(dc, rc, pal().text, 46, rad, 1.0);
        }
        GLASS_TILES.with_borrow_mut(|g| {
            if g.len() >= 512 {
                g.clear(); // (nobody drains it: the core does not use per-pixel glass here)
            }
            g.push((rc, accent, alpha));
        });
        mix(background, accent, alpha as f32 / 255.0) // about what shows: for the text colour
    } else {
        let base = mix(accent, background, 0.18);
        fill(dc, rc, base, rad);
        base
    };
    let ink = ink_on(base);
    let faced = live && super::livetile::face(dc, f, rc, app, &look, size, base, ink, rad);
    if !faced {
        // Store (UWP) apps without a live face: crisp native brand logo filling the tile (like original Win10 / 8.1).
        // Until the worker's first decode completes, draw the classic fallback below (one cached async round, then cached).
        let logo_drawn = match look.uwp_aumid() {
            Some(aumid) if super::custom::icon_override(&Data::path_of(app)).is_none() => {
                super::uwptile::draw_uwp_logo(dc, aumid, rc, rad)
            }
            _ => false,
        };
        if !logo_drawn {
            let ipx = tile_icon_px(size);
            let iy = if size == TileSize::Small {
                rc.top + (rc.bottom - rc.top - ipx) / 2
            } else {
                rc.top + (rc.bottom - rc.top - ipx) / 2 - sc(8)
            };
            icon_at(dc, &app.1, (rc.left + rc.right - ipx) / 2, iy, ipx);
        }
        if size != TileSize::Small && crate::opt(crate::Opt::TileNames) != 0 {
            // App name overlaid on top of the bottom-left of the logo / icon art (switchable in Settings and Tiles pane).
            let reserve = super::livetile::badge_reserve(dc, rc, &look, size); // the name stops before the badge
            SelectObject(dc, f.small);
            let lr = RECT { left: rc.left + sc(8), top: rc.bottom - sc(26), right: rc.right - sc(6) - reserve, bottom: rc.bottom - sc(6) };
            if logo_drawn {
                let sr = RECT { left: lr.left + sc(1), top: lr.top + sc(1), right: lr.right + sc(1), bottom: lr.bottom + sc(1) };
                text(dc, &app.0, sr, 0x0014_1414, DT_LEFT); // soft drop shadow so the name reads over bright logo art
            }
            text(dc, &app.0, lr, ink, DT_LEFT);
        }
    }
    super::livetile::badge(dc, f, rc, &look, size, base, ink, faced);
    // hover: a light veil that fades in and out (the glass shows through), rounded like the tile
    let t = hv_tracked(rc.top * 4096 + rc.left + 2_000_000, on, rc);
    if t > 0.01 {
        fill_a(dc, rc, pal().text, (t * 36.0) as u8, rad);
    }
    if let Some(i) = focus {
        if cx.focus == i && MARK.get() && FOCUSABLE.with_borrow(|f| !f.0.is_empty()) {
            stroke_a(dc, rc, pal().text, 255, rad, sc(2) as f32);
        }
    }
}

/// Text colour that reads on background `c` (0x00BBGGRR): white on dark, near black on light.
pub(crate) fn ink_on(c: u32) -> u32 {
    let (r, g, b) = ((c & 255) as f32, ((c >> 8) & 255) as f32, ((c >> 16) & 255) as f32);
    if 0.299 * r + 0.587 * g + 0.114 * b > 150.0 { 0x0020_2020 } else { 0x00FF_FFFF }
}

/// A round picture with the user's initial (there is no account picture to read without the shell).
pub(super) unsafe fn avatar(dc: HDC, f: &Fonts, rc: RECT) {
    let d = (rc.right - rc.left).min(rc.bottom - rc.top);
    fill(dc, rc, mix(pal().accent, pal().bg, 0.35), d);
    let initial: String = user_name().chars().take(1).flat_map(char::to_uppercase).collect();
    SelectObject(dc, f.get(d * 100 / sc(100).max(1) / 2, 600, false));
    text(dc, &initial, rc, ink_on(mix(pal().accent, pal().bg, 0.35)), DT_CENTER);
}

/// The signed-in user's name (USERNAME).
pub(super) fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

/// The search field: magnifier, what is typed (or the placeholder) with a caret, and the touch keyboard button at its right
/// end. Returns the small manual keyboard button's rect; the surrounding field is Act::SearchField.
pub(super) unsafe fn search_box(dc: HDC, cx: &Ctx, f: &Fonts, rc: RECT, d: &Data, placeholder: &str, rad: i32) -> RECT {
    surface(dc, rc, card(), rad);
    let h = rc.bottom - rc.top;
    SelectObject(dc, f.glyph);
    text(dc, "\u{E721}", RECT { left: rc.left + sc(6), top: rc.top, right: rc.left + h, bottom: rc.bottom }, pal().dim, DT_CENTER);
    let kb = RECT { left: rc.right - h, top: rc.top + sc(4), right: rc.right - sc(6), bottom: rc.bottom - sc(4) };
    let tr = RECT { left: rc.left + h + sc(2), top: rc.top, right: kb.left - sc(4), bottom: rc.bottom };
    SelectObject(dc, f.txt);
    if d.query.is_empty() {
        text(dc, placeholder, tr, pal().dim, DT_LEFT);
    } else {
        text(dc, &d.query, tr, if SELALL.get() { pal().accent } else { pal().text }, DT_LEFT);
        let mut m = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let wq = wide(&d.query);
        DrawTextW(dc, wq.as_ptr(), -1, &mut m, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        let x = (tr.left + m.right).min(tr.right) + sc(1);
        fill(dc, RECT { left: x, top: rc.top + h / 4, right: x + sc(1).max(1), bottom: rc.bottom - h / 4 }, pal().accent, 0);
    }
    hover(dc, cx, Act::Keyboard, kb, card(), sc(6));
    SelectObject(dc, f.glyph);
    text(dc, "\u{E765}", kb, pal().dim, DT_CENTER);
    kb
}

/// A section caption ("Pinned", "Recommended", a letter...).
pub(super) unsafe fn caption(dc: HDC, f: &Fonts, rc: RECT, s: &str) {
    SelectObject(dc, f.semi);
    text(dc, s, rc, pal().text, DT_LEFT);
}

// ---------------------------------------------------------------- places

/// The places a model can show (Windows 7's right column, Windows 10's left rail, ...): Act::Place(i).
pub(super) const PLACE_USER: u8 = 0;
pub(super) const PLACE_DOCS: u8 = 1;
pub(super) const PLACE_PICS: u8 = 2;
pub(super) const PLACE_MUSIC: u8 = 3;
pub(super) const PLACE_DOWNLOADS: u8 = 4;
pub(super) const PLACE_PC: u8 = 5;
pub(super) const PLACE_SETTINGS: u8 = 6;
pub(super) const PLACE_CONTROL: u8 = 7;
pub(super) const PLACE_VIDEOS: u8 = 8;
pub(super) const PLACE_NETWORK: u8 = 9;
pub(super) const PLACE_EXPLORER: u8 = 10;
pub(super) const PLACE_DEVICES: u8 = 11;
pub(super) const PLACE_RUN: u8 = 12;
pub(super) const PLACE_RECENT: u8 = 13;

pub(super) fn place_label(p: u8) -> String {
    match p {
        PLACE_USER => user_name(),
        PLACE_DOCS => t!("Документы", "Documents", ja: "ドキュメント", pt: "Documentos", zh: "文档").into(),
        PLACE_PICS => t!("Изображения", "Pictures", ja: "ピクチャ", pt: "Imagens", zh: "图片").into(),
        PLACE_MUSIC => t!("Музыка", "Music", ja: "ミュージック", pt: "Músicas", zh: "音乐").into(),
        PLACE_DOWNLOADS => t!("Загрузки", "Downloads", ja: "ダウンロード", pt: "Downloads", zh: "下载").into(),
        PLACE_PC => t!("Этот компьютер", "This PC", ja: "PC", pt: "Este Computador", zh: "此电脑").into(),
        PLACE_SETTINGS => t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置").into(),
        PLACE_CONTROL => t!("Панель управления", "Control Panel", ja: "コントロール パネル", pt: "Painel de Controle", zh: "控制面板").into(),
        PLACE_VIDEOS => t!("Видео", "Videos", ja: "ビデオ", pt: "Vídeos", zh: "视频").into(),
        PLACE_NETWORK => t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络").into(),
        PLACE_EXPLORER => t!("Проводник", "File Explorer", ja: "エクスプローラー", pt: "Explorador de Arquivos", zh: "文件资源管理器").into(),
        PLACE_DEVICES => t!("Устройства и принтеры", "Devices and Printers", ja: "デバイスとプリンター", pt: "Dispositivos e Impressoras", zh: "设备和打印机").into(),
        PLACE_RUN => t!("Выполнить...", "Run...", ja: "ファイル名を指定して実行...", pt: "Executar...", zh: "运行...").into(),
        PLACE_RECENT => t!("Недавние документы", "Recent Items", ja: "最近使った項目", pt: "Itens Recentes", zh: "最近使用的项目").into(),
        _ => String::new(),
    }
}

pub(super) fn place_glyph(p: u8) -> &'static str {
    match p {
        PLACE_USER => "\u{E77B}",
        PLACE_DOCS => "\u{E8A5}",
        PLACE_PICS => "\u{E91B}",
        PLACE_MUSIC => "\u{EC4F}",
        PLACE_DOWNLOADS => "\u{E896}",
        PLACE_PC => "\u{E7F4}",
        PLACE_SETTINGS => "\u{E713}",
        PLACE_CONTROL => "\u{E912}",
        PLACE_VIDEOS => "\u{E714}",
        PLACE_NETWORK => "\u{E968}",
        PLACE_EXPLORER => "\u{EC50}",
        PLACE_DEVICES => "\u{E749}",
        PLACE_RUN => "\u{E756}",
        PLACE_RECENT => "\u{E823}",
        _ => "",
    }
}

/// Opens place `p`; false = nothing opened (the panel stays).
pub(super) unsafe fn open_place(p: u8) -> bool {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let target = match p {
        PLACE_USER => home,
        PLACE_DOCS => format!("{home}\\Documents"),
        PLACE_PICS => format!("{home}\\Pictures"),
        PLACE_MUSIC => format!("{home}\\Music"),
        PLACE_DOWNLOADS => format!("{home}\\Downloads"),
        PLACE_PC => "shell:MyComputerFolder".into(),
        PLACE_SETTINGS => "ms-settings:".into(),
        PLACE_CONTROL => "control.exe".into(),
        PLACE_VIDEOS => format!(r"{home}\Videos"),
        PLACE_NETWORK => "shell:NetworkPlacesFolder".into(),
        PLACE_EXPLORER => "shell:MyComputerFolder".into(),
        PLACE_DEVICES => "shell:::{A8A91A66-3A7D-4424-8D24-04E180695C7A}".into(),
        PLACE_RECENT => format!(r"{}\Microsoft\Windows\Recent", std::env::var("APPDATA").unwrap_or_default()),
        PLACE_RUN => {
            crate::run::run_box();
            return true;
        }
        _ => return false,
    };
    open(&wide(&target));
    true
}

// ---------------------------------------------------------------- power, drawn inside the panel

/// The power choices as a small card inside the panel (no new window): lock, sleep, restart, shut down. It opens above
/// `anchor` (below it when `down`), kept inside the panel. Restart and shut down ask for a second click (CONFIRM).
/// Returns the rects (Act::Power(0..3)); push them last so they sit on top of everything.
pub(super) unsafe fn power_card(dc: HDC, cx: &Ctx, f: &Fonts, anchor: RECT, down: bool) -> Vec<(RECT, Act)> {
    let lock = (0u8, "\u{E72E}", t!("Заблокировать", "Lock", ja: "ロック", pt: "Bloquear", zh: "锁定"));
    let sleep = (1u8, "\u{E708}", t!("Спящий режим", "Sleep", ja: "スリープ", pt: "Suspender", zh: "睡眠"));
    let restart = (2u8, "\u{E777}", t!("Перезагрузка", "Restart", ja: "再起動", pt: "Reiniciar", zh: "重启"));
    let rows: Vec<(u8, &str, &str)> = if MODEL.get() == StartMenu::Win7 {
        // Windows 7's arrow menu (Shut down is the button beside it)
        vec![
            (5, "\u{E748}", t!("Сменить пользователя", "Switch user", ja: "ユーザーの切り替え", pt: "Trocar usuário", zh: "切换用户")),
            (4, "\u{E72B}", t!("Выйти из системы", "Log off", ja: "ログオフ", pt: "Fazer logoff", zh: "注销")),
            lock,
            restart,
            sleep,
        ]
    } else {
        vec![lock, sleep, restart, (3, "\u{E7E8}", t!("Завершение работы", "Shut down", ja: "シャットダウン", pt: "Desligar", zh: "关机"))]
    };
    let (w, rh, pad) = (sc(220), sc(40), sc(6));
    let h = rh * rows.len() as i32 + pad * 2;
    let left = (anchor.right - w).max(sc(4)).min(cx.w - w - sc(4)).max(0);
    let top = if down { anchor.bottom + sc(4) } else { anchor.top - h - sc(4) }.max(sc(4)).min(cx.h - h - sc(4));
    let card_rc = RECT { left, top, right: left + w, bottom: top + h };
    surface(dc, card_rc, card(), sc(8));
    let mut v = vec![(card_rc, Act::Nop)]; // the padding takes the click: nothing under the card opens
    for (i, (code, g, label)) in rows.iter().enumerate() {
        let rc = RECT { left: left + pad, top: top + pad + rh * i as i32, right: left + w - pad, bottom: top + pad + rh * (i as i32 + 1) };
        let a = Act::Power(*code);
        let armed = cx.confirm == *code as i32;
        if armed {
            fill(dc, rc, BAD, sc(6));
        } else {
            hover(dc, cx, a, rc, card(), sc(6));
        }
        let col = if armed { ink_on(BAD) } else { pal().text };
        SelectObject(dc, f.glyph);
        text(dc, g, RECT { left: rc.left + sc(6), right: rc.left + sc(38), ..rc }, col, DT_CENTER);
        SelectObject(dc, f.txt);
        let s = if armed { t!("Нажмите ещё раз", "Click again", ja: "もう一度クリック", pt: "Clique de novo", zh: "再次单击") } else { label };
        text(dc, s, RECT { left: rc.left + sc(44), right: rc.right - sc(6), ..rc }, col, DT_LEFT);
        v.push((rc, a));
    }
    v
}

// ---------------------------------------------------------------- the model's paint, hit rects, scroll and keys

/// Paints the open Start (fly::paint's Start arm): one data snapshot, the model's paint, its rects kept for the mouse.
pub(super) unsafe fn paint(dc: HDC, cr: RECT, f: &Fonts) {
    advance_pans(now_ms());
    let _profile = start_profile::span(Phase::Paint);
    BUDGET.set(8);
    MORE.set(false);
    if tile_model() {
        super::livetile::paint_begin(); // what turns / ticks is what this paint draws
    }
    let d = Data::now();
    // the keyboard mark shows where Enter acts: once the keys were used; while a query is typed, on a result (the first
    // when there are results) or where the arrows took the focus (focused() follows the same rule)
    MARK.set(SHOWN.get() && (MOVED.get() || d.query.is_empty() || !d.results.is_empty()));
    AREAS_NOW.with_borrow_mut(|a| a.clear());
    CLIENT.set((cr.right, cr.bottom));
    let cx = Ctx {
        w: cr.right,
        h: cr.bottom,
        view: VIEW.get(),
        focus: FOCUS.get(),
        power: POWER.get(),
        user: USERM.get(),
        over: OVER.get(),
        confirm: CONFIRM.get(),
        note: NOTE.with_borrow(|n| n.clone()),
    };
    super::begin_fade_capture();
    let (rects, focus, cols) = match MODEL.get() {
        StartMenu::Win11 => super::start11::paint(dc, &cx, &d, f),
        StartMenu::Win10 => super::start10::paint(dc, &cx, &d, f),
        StartMenu::Win81 => super::start81::paint(dc, &cx, &d, f),
        StartMenu::Win7 => super::start7::paint(dc, &cx, &d, f),
    };
    {
        let nf = super::end_fade_capture();
        let now = now_ms();
        let (kt, keep) = FADE_KEEP.get();
        let keep = if now.saturating_sub(kt) < 400 { keep } else { None };
        FADE_DIRTY.set(merge_opt_rect(keep, nf));
        FADE_KEEP.set((if nf.is_some() { now } else { kt }, FADE_DIRTY.get()));
    }
    RECTS.set(rects);
    PAINTED.set(Some(d));
    AREAS.set(AREAS_NOW.take());
    KEYED.set(false);
    if FOCUS.get() >= focus.len() {
        FOCUS.set(focus.len().saturating_sub(1));
    }
    FOCUSABLE.set((focus, cols.max(1)));
    if MORE.get() {
        BUSY.set(true); // more icons to load: the next frame brings them
    }
}

/// The last paint's hit rects (fly::rects for Start).
pub(super) fn hit_rects() -> Vec<(RECT, Act)> {
    RECTS.with_borrow(|r| r.clone())
}

// ---------------------------------------------------------------- scrolling areas

/// How many scrolling areas a model may have (ids 0 .. AREAS_MAX - 1).
pub(super) const AREAS_MAX: u8 = 4;

/// A scrolling area of a paint: where it is, how far it scrolls (px), which way.
#[derive(Clone, Copy)]
struct Area {
    id: u8,
    rc: RECT,
    max: i32,
    horizontal: bool,
}

/// Case-insensitive UTF-16 path equality (pin paths saved from older builds / app bar keys are lowercased, while
/// Start-menu enumeration keeps the real on-disk casing; exact `==` failed to match and duplicated tiles).
pub(super) fn wide_path_eq(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(&x, &y)| {
        x == y || (x < 128 && y < 128 && (x as u8).eq_ignore_ascii_case(&(y as u8))) || {
            match (char::from_u32(x as u32), char::from_u32(y as u32)) {
                (Some(cx), Some(cy)) => cx.to_lowercase().eq(cy.to_lowercase()),
                _ => false,
            }
        }
    })
}

fn inside(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

thread_local! {
    /// True when finger pan/view-swipe moved pixels since the last timer-2 frame (coalesces raw touch report bursts).
    static TOUCH_FRAME_DIRTY: Cell<bool> = const { Cell::new(false) };
}

/// True when a finger pan/view-swipe moved pixels since timer 2 last scheduled a touch frame.
pub(super) fn touch_frame_pending() -> bool {
    TOUCH_FRAME_DIRTY.get()
}

/// Clears the finger-motion paint flag when timer 2 schedules a paint for it.
pub(super) fn clear_touch_frame_dirty() {
    TOUCH_FRAME_DIRTY.set(false);
}

/// True while a finger pan, fling/spring-back, wheel glide or view-swipe motion is running.
pub(super) fn scroll_motion_active() -> bool {
    PRESS.get().is_some_and(|p| p.dragging)
        || PANS.get().iter().any(Option::is_some)
        || WHEEL_ACTIVE.get().iter().any(|&b| b)
        || view_swipe_visual_active()
}

fn set_scroll(id: u8, v: i32) {
    let mut pans = PANS.get();
    pans[id as usize] = None;
    PANS.set(pans);
    let mut s = SCROLLS.get();
    s[id as usize] = v;
    SCROLLS.set(s);
}

#[derive(Clone, Copy)]
struct Pan { from: i32, to: i32, began: u64, dur: f32, v0: f32 } // v0 != 0: velocity-matched fling (px/ms at lift)

/// Pure cubic ease-out scroll pan offset at `elapsed_ms` within `dur_ms` (>= 1 ms); settles exactly on `to`.
fn pan_offset_at(from: i32, to: i32, elapsed_ms: u64, dur_ms: f32) -> i32 {
    let t = (elapsed_ms as f32 / dur_ms.max(1.0)).min(1.0);
    (from as f32 + (to - from) as f32 * (1.0 - (1.0 - t).powi(3))).round() as i32
}

impl Pan {
    fn offset(self, now: u64) -> i32 {
        if self.v0 != 0.0 {
            winrust_common::scroll::fling_offset_at(self.from, self.to, now.saturating_sub(self.began), self.dur, self.v0)
        } else {
            pan_offset_at(self.from, self.to, now.saturating_sub(self.began), self.dur)
        }
    }
}

#[cfg(test)]
mod pan_tests {
    use super::Pan;

    #[test]
    fn elapsed_time_scrolls_in_either_direction_and_settles() {
        for (from, to) in [(0, 160), (220, 50)] {
            let pan = Pan { from, to, began: 100, dur: 150.0, v0: 0.0 };
            assert_eq!(pan.offset(100), from);
            let next = pan.offset(116);
            assert!(next > from.min(to) && next < from.max(to));
            assert_eq!(pan.offset(260), to);
        }
    }
}

/// Smooth exponential chase toward an accumulating wheel target (time constant ~58 ms). Unlike restarting a cubic
/// ease-out tween on every touchpad micro-delta, adding target px never resets position origin or slope, so velocity
/// stays continuous and position never jumps backwards. Never overshoots; snaps within 0.5 px.
fn wheel_glide_step(cur: f32, target: f32, dt_ms: f32, tau_ms: f32) -> f32 {
    winrust_common::scroll::chase_step(cur, target, dt_ms, tau_ms)
}

/// Pure quiet-window rule for the 8.1 vertical wheel view-switch lock: returns the new lock end timestamp while wheel
/// events are still arriving, or `None` when the wheel has been quiet long enough to accept another view switch.
fn wheel_view_still_locked(lock_until: u64, now: u64, quiet_ms: u64) -> Option<u64> {
    if now < lock_until { Some(now.saturating_add(quiet_ms)) } else { None }
}

fn advance_pans(now: u64) {
    let prev_t = WHEEL_T.get();
    let dt_ms = if prev_t == 0 { 16.0 } else { now.saturating_sub(prev_t).min(64) as f32 };
    WHEEL_T.set(now);
    let mut pans = PANS.get();
    let mut offsets = SCROLLS.get();
    for (id, pending) in pans.iter_mut().enumerate() {
        let Some(pan) = *pending else { continue };
        offsets[id] = pan.offset(now);
        if offsets[id] == pan.to {
            *pending = None;
        } else {
            BUSY.set(true);
        }
    }
    let mut w_active = WHEEL_ACTIVE.get();
    let mut w_cur = WHEEL_CUR.get();
    let w_to = WHEEL_TO.get();
    for id in 0..w_active.len() {
        if !w_active[id] {
            w_cur[id] = offsets[id] as f32;
            continue;
        }
        let nc = wheel_glide_step(w_cur[id], w_to[id], dt_ms, 58.0);
        w_cur[id] = nc;
        offsets[id] = nc.round() as i32;
        if (w_to[id] - nc).abs() < 0.75 && offsets[id] == w_to[id].round() as i32 {
            w_active[id] = false;
            w_cur[id] = w_to[id];
            offsets[id] = w_to[id].round() as i32;
        } else {
            BUSY.set(true);
        }
    }
    SCROLLS.set(offsets);
    WHEEL_CUR.set(w_cur);
    WHEEL_ACTIVE.set(w_active);
    PANS.set(pans);
    if let Some(anim) = VSWIPE_ANIM.get() {
        let off = anim.offset(now);
        if off == anim.to {
            VSWIPE_OFF.set(anim.to);
            VSWIPE_ANIM.set(None);
        } else {
            VSWIPE_OFF.set(off);
            BUSY.set(true);
        }
    }
}

/// Current vertical content translation (px) for the 8.1 view-swipe finger pull and release settle.
pub(super) fn view_slide_offset() -> i32 {
    VSWIPE_OFF.get()
}

/// True while the 8.1 view-swipe is pulling or settling (used by start81 to suppress the Apps horizontal slide-in).
pub(super) fn view_swipe_visual_active() -> bool {
    VSWIPE_OFF.get() != 0 || VSWIPE_ANIM.get().is_some()
}

/// True while a vertical view swipe owns the finger (fly repaints on drag even though `drag()` keeps its bool contract).
pub(super) fn vswiping() -> bool {
    PRESS.get().is_some_and(|p| p.vswipe)
}

/// Declares scrolling area `id` at `rc` for this paint (sideways when `horizontal`, like the 8.1 screen) and returns how
/// far it is scrolled now (px, down or right). The model lays its content out with it, then gives the content's length
/// with `scroll_content`. The mouse wheel and a finger drag scroll the area under the pointer, keys the area that holds
/// the focused entry (`keep_in_view`).
pub(super) fn scroll_area(id: u8, rc: RECT, horizontal: bool) -> i32 {
    let id = id.min(AREAS_MAX - 1);
    // until scroll_content says, the area keeps the last paint's reach
    let max = AREAS.with_borrow(|v| v.iter().find(|a| a.id == id).map_or(0, |a| a.max));
    AREAS_NOW.with_borrow_mut(|v| {
        v.retain(|a| a.id != id);
        v.push(Area { id, rc, max, horizontal });
    });
    SCROLLS.get()[id as usize]
}

/// The length of area `id`'s content in its direction (px): it scrolls up to that length minus what shows. A scroll past
/// the new end comes back at once (painted again).
pub(super) fn scroll_content(id: u8, len: i32) {
    let id = id.min(AREAS_MAX - 1);
    AREAS_NOW.with_borrow_mut(|v| {
        if let Some(a) = v.iter_mut().find(|a| a.id == id) {
            let shown = if a.horizontal { a.rc.right - a.rc.left } else { a.rc.bottom - a.rc.top };
            a.max = (len - shown).max(0);
            let mut pans = PANS.get();
            if let Some(pan) = pans[id as usize].as_mut() {
                pan.to = pan.to.clamp(0, a.max);
                pans[id as usize] = Some(*pan);
            }
            PANS.set(pans);
            let finger_on = PRESS.get().is_some_and(|p| p.dragging && p.area == id);
            if pans[id as usize].is_none() && !finger_on && SCROLLS.get()[id as usize] > a.max {
                set_scroll(id, a.max);
                BUSY.set(true);
            }
            let mut wto = WHEEL_TO.get();
            wto[id as usize] = wto[id as usize].min(a.max.max(0) as f32);
            WHEEL_TO.set(wto);
        }
    });
}

/// Scrolls area `id` to `px` (its next scroll_content keeps it in reach) and paints again at once.
pub(super) fn scroll_to(id: u8, px: i32) {
    set_scroll(id.min(AREAS_MAX - 1), px.max(0));
    BUSY.set(true);
}

/// Start closed (fly::close): the models let their big caches go (the 8.1 screen's background bitmap), the live tiles
/// their pictures; the icon cache is cleared once it holds more than 300 (sizes of several models, search finds).
pub(super) fn end() {
    set_1ms_timer(false);
    VSWIPE_OFF.set(0);
    VSWIPE_ANIM.set(None);
    TOUCH_FRAME_DIRTY.set(false);
    ICON_WINDOW.store(0, Relaxed);
    start_profile::flush(true);
    close_alphabet();
    super::start81::end();
    super::start10::sel_clear();
    super::start11::sel_clear();
    super::livetile::end();
    super::uwptile::end();
    // Keep DATA across opens/closes: Data::now() already keys its cache by (APPS_GEN, len, base, PINS_GEN, query).
    PAINTED.set(None);
    let mut sizes = ICON2.lock().unwrap_or_else(|e| e.into_inner());
    let total: usize = sizes.values().map(HashMap::len).sum();
    if total > 1024 {
        // Trim excess icons by dropping non-active sizes first instead of wiping the entire cache on every close.
        let keep_sizes = [sc(24), sc(26), sc(32), sc(48), sc(64)];
        let drop_keys: Vec<i32> = sizes.keys().copied().filter(|k| !keep_sizes.contains(k)).collect();
        for k in drop_keys {
            if let Some(map) = sizes.remove(&k) {
                for (_, ic) in map {
                    if ic != 0 { unsafe { DestroyIcon(ic as HICON) }; }
                }
            }
        }
        let mut remaining: usize = sizes.values().map(HashMap::len).sum();
        if remaining > 1024 {
            for map in sizes.values_mut() {
                while remaining > 1024 && !map.is_empty() {
                    if let Some(k) = map.keys().next().cloned() {
                        if let Some(ic) = map.remove(&k) {
                            if ic != 0 { unsafe { DestroyIcon(ic as HICON) }; }
                        }
                        remaining -= 1;
                    }
                }
            }
        }
    }
}

/// The mouse wheel at (x, y) (client px; fly's WM_MOUSEWHEEL): 3 lines' worth per notch (finer wheels in step), in the area
/// under the pointer, else the first one.
pub(super) fn wheel_at(delta: i32, horizontal: bool, x: i32, y: i32) -> bool {
    wheel_at_source(delta, horizontal, horizontal || (delta != 0 && delta % 120 != 0), x, y)
}

/// Wheel handler distinguishing physical mouse wheel (`touchpad == false`) from Precision Touchpad (`touchpad == true`).
/// On Windows 8.1 Start, discrete mouse wheels scroll Home tiles and All Apps horizontally only (never switching views;
/// the arrow button opens All Apps), while touchpad two-finger vertical swipes keep switching Home <-> All Apps and
/// touchpad horizontal pans keep gliding columns horizontally.
pub(super) fn wheel_at_source(delta: i32, horizontal: bool, touchpad: bool, x: i32, y: i32) -> bool {
    if delta == 0 || alphabet_open() || item_launching() { return false; }
    // The 8.1 legacy Personalize pane scrolls its own vertical area and nothing else.
    if personalizing() {
        if !horizontal && let Some(a) = AREAS.with_borrow(|v| v.iter().rev().find(|a| a.id == 1).copied()) {
            return wheel_area(&a, delta, false);
        }
        return false;
    }
    // Windows 8.1 touchpad vertical two-finger swipe: swipe DOWN on Home opens All Apps, swipe UP in All Apps returns
    // Home. Discrete mouse wheels (`!touchpad`) skip this and scroll horizontally through `wheel_area` below.
    if MODEL.get() == StartMenu::Win81 && !horizontal && touchpad {
        if !POWER.get() && !USERM.get() && !pressing() && !super::start81::appbar_open() && QUERY.with_borrow(|q| q.is_empty()) {
            let now = unsafe { now_ms() };
            if let Some(next_lock) = wheel_view_still_locked(WHEEL_VIEW_LOCK.get(), now, 200) {
                WHEEL_VIEW_LOCK.set(next_lock);
                WHEEL_VIEW_ACC.set((0, now));
                return false; // only extends the invisible inertia lock: no repaint
            }
            let (mut acc, last_t) = WHEEL_VIEW_ACC.get();
            if now.saturating_sub(last_t) > 240 || (acc != 0 && acc.signum() != delta.signum()) {
                acc = 0;
            }
            acc = (acc + delta).clamp(-4096, 4096);
            if let Some(next) = wheel_view_target(VIEW.get(), acc, 110) {
                WHEEL_VIEW_ACC.set((0, now));
                let before = VIEW.get();
                switch_view(next);
                if VIEW.get() != before {
                    WHEEL_VIEW_LOCK.set(now + 450);
                    return true;
                }
            } else {
                WHEEL_VIEW_ACC.set((acc, now));
            }
            return false; // accumulator moved but view did not switch: nothing on screen changed yet
        }
        return false;
    }
    let a = AREAS.with_borrow(|v| {
        v.iter().rev().find(|a| inside(a.rc, x, y)).or_else(|| {
            if MODEL.get() == StartMenu::Win81 { v.iter().find(|a| a.id == 0).or(v.first()) } else { v.first() }.or(None)
        }).copied()
    });
    if let Some(a) = a {
        wheel_area(&a, delta, horizontal)
    } else {
        false
    }
}

/// Pure wheel step distance in px for one `delta` unit (`WHEEL_DELTA` = 120 = ~1 column/3 rows glide per notch).
#[cfg(test)]
fn wheel_step_px(delta: i32) -> i32 {
    delta * sc(144) / 120
}

/// Pure wheel target accumulation from an in-progress pan's destination or the current offset.
#[cfg(test)]
fn wheel_target(cur: i32, pan_to: Option<i32>, delta: i32, hwheel: bool, max: i32) -> i32 {
    let step = if hwheel { delta } else { -delta };
    (pan_to.unwrap_or(cur) + wheel_step_px(step)).clamp(0, max.max(0))
}

/// Pure fractional wheel accumulation: converts `delta` into px steps (3 rows/column per 120 notch) without losing the
/// sub-pixel remainder between touchpad events. Positive return = further along the scroll direction (down/right).
fn wheel_frac_delta(rem: &mut f32, delta: i32, hwheel: bool, step_per_notch: f32) -> i32 {
    let signed = if hwheel { delta } else { -delta };
    *rem += signed as f32 * (step_per_notch / 120.0);
    let whole = rem.trunc() as i32;
    *rem -= whole as f32;
    whole
}

/// Pure 8.1 wheel view-switch target from accumulated signed delta (`acc` threshold in delta units, 110 ~ one notch).
fn wheel_view_target(view: View, acc: i32, threshold: i32) -> Option<View> {
    if acc == 0 || acc.abs() < threshold {
        return None;
    }
    let next = if acc < 0 { View::AllApps } else { View::Home };
    (next != view).then_some(next)
}

/// One wheel step in area `a`: accumulates onto the glide's target (or current visual offset when idle) and chases it
/// with `advance_pans`' smooth exponential integration. Never switches view; reduced motion steps directly.
fn wheel_area(a: &Area, delta: i32, hwheel: bool) -> bool {
    let id = a.id as usize;
    let step_px = sc(144) as f32;
    let mut rem = WHEEL_REM.get();
    let whole = wheel_frac_delta(&mut rem[id], delta, hwheel, step_px);
    WHEEL_REM.set(rem);
    if whole == 0 { return false; }
    if i18n::style::reduce_motion() {
        let before = SCROLLS.get()[id];
        let to_px = (before + whole).clamp(0, a.max.max(0));
        if to_px == before { return false; }
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        let mut pans = PANS.get();
        pans[id] = None;
        PANS.set(pans);
        set_scroll(a.id, to_px);
        BUSY.set(true);
        return true;
    }
    let mut active = WHEEL_ACTIVE.get();
    let mut to = WHEEL_TO.get();
    let base = if active[id] { to[id] } else { SCROLLS.get()[id] as f32 };
    let new_to = (base + whole as f32).clamp(0.0, a.max.max(0) as f32);
    if active[id] && (new_to - to[id]).abs() < 0.5 {
        return false; // already gliding to this clamped edge: nothing new to animate
    }
    if !active[id] && (new_to - SCROLLS.get()[id] as f32).abs() < 0.5 {
        return false; // already resting at the clamped target
    }
    to[id] = new_to;
    active[id] = true;
    WHEEL_TO.set(to);
    WHEEL_ACTIVE.set(active);
    let mut pans = PANS.get();
    pans[id] = None; // wheel glide owns this area now (a touch fling pan on it is superseded)
    PANS.set(pans);
    BUSY.set(true);
    true
}

#[cfg(test)]
mod wheel_frac_tests {
    use super::{wheel_frac_delta, wheel_view_still_locked};

    #[test]
    fn win81_view_lock_extends_on_inertia_and_releases_after_quiet() {
        let mut lock = 1000 + 450;
        let mut now = 1000;
        for _ in 0..40 {
            now += 30; // inertia arriving every 30 ms for 1.2 s
            let Some(next) = wheel_view_still_locked(lock, now, 200) else { panic!("lock must hold during continuous inertia at {now}"); };
            lock = next;
        }
        assert_eq!(wheel_view_still_locked(lock, lock, 200), None, "quiet gap releases lock at expiry");
    }

    #[test]
    fn wide_path_eq_matches_case_insensitively() {
        let a: Vec<u16> = "C:\\ProgramData\\Start Menu\\App.lnk".encode_utf16().collect();
        let b: Vec<u16> = "c:\\programdata\\start menu\\app.LNK".encode_utf16().collect();
        assert!(super::wide_path_eq(&a, &b));
        assert!(super::wide_path_eq("Документы".encode_utf16().collect::<Vec<_>>().as_slice(), "документы".encode_utf16().collect::<Vec<_>>().as_slice()));
        let c: Vec<u16> = "C:\\Other\\App.lnk".encode_utf16().collect();
        assert!(!super::wide_path_eq(&a, &c));
    }

    #[test]
    fn tiny_touchpad_wheel_deltas_accumulate_instead_of_vanishing() {
        let mut rem = 0.0f32;
        let mut sum = 0;
        // 16 tiny deltas of -15 (16 * -15 = -240 delta = 2 notches): vertical scroll moves content DOWN (+px offset) -> negative signed
        for _ in 0..16 {
            sum += wheel_frac_delta(&mut rem, -15, false, 144.0);
        }
        assert_eq!(sum, 288, "2 notches down = +288 px scroll offset");
        assert!(rem.abs() < 1e-4);
        // Wheel up (+delta, hwheel=false) moves offset negative; hwheel=true moves offset positive.
        assert_eq!(wheel_frac_delta(&mut 0.0, 120, true, 144.0), 144);
        assert!(wheel_frac_delta(&mut 0.0, 120, false, 144.0) < 0);
    }

    #[test]
    fn wheel_glide_is_monotonic_smooth_and_never_overshoots() {
        use super::wheel_glide_step;
        // Single target converges monotonically without overshoot.
        let mut cur = 0.0f32;
        let mut steps = Vec::new();
        for _ in 0..120 {
            let next = wheel_glide_step(cur, 400.0, 16.0, 58.0);
            assert!(next >= cur && next <= 400.0, "monotonic and bounded: cur={cur} next={next}");
            steps.push(next - cur);
            cur = next;
        }
        assert!((cur - 400.0).abs() < 0.001, "converges to target: {cur}");
        // Adding target mid-flight keeps moving in the same direction (no restart sawtooth / backward jump).
        let mut c2 = 0.0f32;
        let mut min_step = f32::MAX;
        for frame in 0..60 {
            let target = if frame < 15 { 180.0 } else { 420.0 }; // touchpad keeps adding deltas mid-glide
            let next = wheel_glide_step(c2, target, 12.0, 58.0);
            let delta = next - c2;
            assert!(delta >= -1e-4, "never steps backwards on new target: {delta}");
            min_step = min_step.min(delta);
            c2 = next;
        }
        assert!(c2 > 400.0, "reaches near extended target: {c2}");
        assert_eq!(wheel_glide_step(123.0, 500.0, 0.0, 58.0), 123.0, "zero dt holds position");
        assert_eq!(wheel_glide_step(200.0, 200.2, 16.0, 58.0), 200.2, "subpixel remainder snaps cleanly");
    }

    #[test]
    fn wheel_view_target_restores_8_1_swipe_and_ignores_same_view() {
        use super::{wheel_view_target, View};
        assert_eq!(wheel_view_target(View::Home, -110, 110), Some(View::AllApps));
        assert_eq!(wheel_view_target(View::Home, -60, 110), None, "touchpad micro-delta alone below threshold");
        assert_eq!(wheel_view_target(View::AllApps, 120, 110), Some(View::Home));
        assert_eq!(wheel_view_target(View::AllApps, -120, 110), None, "down wheel in Apps stays in Apps");
        assert_eq!(wheel_view_target(View::Home, 120, 110), None, "up wheel on Home stays on Home");
        assert_eq!(wheel_view_target(View::Home, 0, 110), None);
    }

    #[test]
    fn view_swipe_pure_rules_separate_vertical_switch_from_horizontal_pan() {
        use super::{view_swipe_commit, view_swipe_dir, View};
        assert!(view_swipe_dir(View::Home, 120, 20, 27));
        assert!(!view_swipe_dir(View::Home, -120, 20, 27), "up swipe on Home is not Apps switch");
        assert!(!view_swipe_dir(View::Home, 40, 180, 27), "horizontal scroll gesture must not lock view swipe");
        assert!(view_swipe_dir(View::AllApps, -140, -15, 27));
        assert!(!view_swipe_dir(View::AllApps, 140, 15, 27), "down swipe in Apps is not Home switch");

        assert_eq!(view_swipe_commit(View::Home, 300, 25, 72), Some(View::AllApps));
        assert_eq!(view_swipe_commit(View::AllApps, -350, -30, 72), Some(View::Home));
        assert_eq!(view_swipe_commit(View::Home, 50, 10, 72), None, "short slip never flips view");
        assert_eq!(view_swipe_commit(View::Home, 300, 400, 72), None, "horizontal-dominant drag never flips view");
        assert_eq!(view_swipe_commit(View::AllApps, -350, 200, 72), Some(View::Home));
    }

    #[test]
    fn stateful_81_swipe_switches_views_for_touch_and_mouse_and_keeps_horizontal_pan() {
        use super::*;
        MODEL.set(StartMenu::Win81);
        QUERY.with_borrow_mut(|q| q.clear());
        LIFT.set(None);
        PRESS.set(None);
        PANS.set([None; AREAS_MAX as usize]);
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        POWER.set(false);
        USERM.set(false);
        ALPHABET.set(None);
        CLIENT.set((1920, 1080));
        AREAS.set(vec![Area { id: 0, rc: RECT { left: 0, top: 150, right: 1920, bottom: 960 }, max: 3000, horizontal: true }]);
        RECTS.set(vec![(RECT { left: 300, top: 400, right: 480, bottom: 580 }, Act::Nop)]);

        // Touch swipe DOWN on Home -> AllApps (never lifts tile, never clicks).
        set_view(View::Home);
        press(390, 470, true);
        assert!(!drag(380, 540)); // enters vertical swipe lock past stray
        assert!(!drag(375, 700));
        assert_eq!(LIFT.get().map(|l| l.k), None, "vertical swipe must never lift a tile");
        assert!(release(375, 700).is_none());
        assert_eq!(VIEW.get(), View::AllApps);

        // Touch swipe UP in Apps -> Home.
        set_view(View::AllApps);
        press(900, 780, true);
        drag(890, 700);
        drag(885, 520);
        assert!(release(885, 520).is_none());
        assert_eq!(VIEW.get(), View::Home);

        // Mouse drag DOWN on Home -> AllApps (also never lifts tile).
        press(390, 470, false);
        drag(392, 545);
        drag(395, 700);
        assert!(LIFT.get().is_none(), "mouse vertical swipe must not lift tile");
        assert!(release(395, 700).is_none());
        assert_eq!(VIEW.get(), View::AllApps);

        // Horizontal drag on Home scrolls area 0 and does NOT change view.
        set_view(View::Home);
        press(390, 470, true);
        drag(180, 478); // dx = -210 -> offset = s0 - d = 210
        let end = release(180, 478);
        assert_eq!(VIEW.get(), View::Home, "horizontal tile pan never flips view");
        assert!(end.is_none());
        assert!(SCROLLS.get()[0] > 100, "horizontal pan scrolled area 0: {}", SCROLLS.get()[0]);

        // Short vertical slip on Home cancels without switching or clicking.
        press(390, 470, true);
        drag(390, 505); // dy = 35: below commit threshold sc(48)
        assert!(release(390, 505).is_none());
        assert_eq!(VIEW.get(), View::Home);

        // Restore clean thread-local state for any later test sharing this worker thread.
        PRESS.set(None);
        PANS.set([None; AREAS_MAX as usize]);
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        AREAS.set(Vec::new());
        RECTS.set(Vec::new());
        SCROLLS.set([0; AREAS_MAX as usize]);
        MODEL.set(StartMenu::Win11);
    }

    #[test]
    fn win81_mouse_wheel_scrolls_horizontally_only_while_touchpad_keeps_vertical_view_swipe() {
        use super::*;
        MODEL.set(StartMenu::Win81);
        QUERY.with_borrow_mut(|q| q.clear());
        LIFT.set(None);
        PRESS.set(None);
        POWER.set(false);
        USERM.set(false);
        ALPHABET.set(None);
        WHEEL_VIEW_ACC.set((0, 0));
        WHEEL_VIEW_LOCK.set(0);
        SCROLLS.set([0; AREAS_MAX as usize]);
        WHEEL_TO.set([0.0; AREAS_MAX as usize]);
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        WHEEL_REM.set([0.0; AREAS_MAX as usize]);
        AREAS.set(vec![Area { id: 0, rc: RECT { left: 0, top: 150, right: 1920, bottom: 960 }, max: 3000, horizontal: true }]);

        // Physical mouse wheel DOWN (-120) on Home scrolls horizontally right, NEVER switches to AllApps.
        set_view(View::Home);
        assert!(wheel_at_source(-120, false, false, 400, 400));
        assert_eq!(VIEW.get(), View::Home, "mouse wheel down on Home must stay on Home");
        let home_target = if WHEEL_ACTIVE.get()[0] { WHEEL_TO.get()[0] } else { SCROLLS.get()[0] as f32 };
        assert!(home_target > 100.0, "mouse wheel down must scroll Home horizontally right: {home_target}");

        // Physical mouse wheel UP (+120) in AllApps scrolls horizontally left, NEVER switches back to Home.
        set_view(View::AllApps);
        SCROLLS.set([600, 0, 0, 0]);
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        assert!(wheel_at_source(120, false, false, 400, 400));
        assert_eq!(VIEW.get(), View::AllApps, "mouse wheel up in AllApps must stay in AllApps");
        let apps_target = if WHEEL_ACTIVE.get()[0] { WHEEL_TO.get()[0] } else { SCROLLS.get()[0] as f32 };
        assert!(apps_target < 600.0, "mouse wheel up must scroll AllApps horizontally left: {apps_target}");

        // Precision Touchpad vertical two-finger swipe (`touchpad = true`) still switches Home -> AllApps -> Home.
        set_view(View::Home);
        VIEW_AT.set(0);
        WHEEL_VIEW_ACC.set((0, 0));
        WHEEL_VIEW_LOCK.set(0);
        assert!(!wheel_at_source(-60, false, true, 400, 400));
        assert!(wheel_at_source(-60, false, true, 400, 400));
        assert_eq!(VIEW.get(), View::AllApps, "touchpad vertical swipe down must still switch to AllApps");
        VIEW_AT.set(0);
        WHEEL_VIEW_LOCK.set(0);
        assert!(!wheel_at_source(60, false, true, 400, 400));
        assert!(wheel_at_source(60, false, true, 400, 400));
        assert_eq!(VIEW.get(), View::Home, "touchpad vertical swipe up must still return Home");

        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        AREAS.set(Vec::new());
        SCROLLS.set([0; AREAS_MAX as usize]);
        MODEL.set(StartMenu::Win11);
    }
}

/// How far area `id` is scrolled now (px).
pub(super) fn scroll_of(id: u8) -> i32 {
    SCROLLS.get()[id.min(AREAS_MAX - 1) as usize]
}

/// The typed query changed (fly's WM_CHAR): back to the top, the first result focused.
pub(super) fn query_changed() {
    close_alphabet();
    SCROLLS.set([0; AREAS_MAX as usize]);
    PANS.set([None; AREAS_MAX as usize]);
    FOCUS.set(0);
    POWER.set(false);
    CONFIRM.set(-1); // an armed Restart / Shut down is disarmed
    SHOWN.set(true); // the best result is marked: Enter runs it
    MOVED.set(false);
}

/// Esc: the power card closes first, then all apps goes back home; false = nothing left (fly clears the query, else
/// closes the panel).
pub(super) fn escape() -> bool {
    if group_pick_active() {
        cancel_group_pick();
        return true;
    }
    if MODEL.get() == StartMenu::Win10 && super::start10::sel_count() > 0 {
        super::start10::sel_clear();
        return true;
    }
    if MODEL.get() == StartMenu::Win11 && super::start11::sel_count() > 0 {
        super::start11::sel_clear();
        return true;
    }
    if MODEL.get() == StartMenu::Win11 && super::start11::escape() {
        return true;
    }
    if RENAME.with_borrow(|r| r.is_some()) {
        rename_end(false);
        return true;
    }
    if USERM.get() {
        USERM.set(false);
        return true;
    }
    if POWER.get() {
        POWER.set(false);
        CONFIRM.set(-1); // an armed Restart / Shut down is disarmed
        return true;
    }
    if close_alphabet()
        || (MODEL.get() == StartMenu::Win10 && super::start10::escape())
        || (MODEL.get() == StartMenu::Win81 && super::start81::escape())
    {
        return true;
    }
    if VIEW.get() == View::AllApps && QUERY.with_borrow(|q| q.is_empty()) {
        set_view(View::Home);
        return true;
    }
    false
}

/// Arrow keys move the focus through the model's focus list (left/right one step, up/down one row of `cols`).
pub(super) fn key(vk: u32) -> bool {
    if item_launching() { return false; }
    let (n, cols) = FOCUSABLE.with_borrow(|f| (f.0.len(), f.1));
    if n == 0 {
        return false;
    }
    let i = FOCUS.get();
    // a model that knows where its entries are moves the focus itself (the 8.1 screen's tile columns)
    let own = if MODEL.get() == StartMenu::Win81 && !alphabet_open() { super::start81::key(vk, i) } else { None };
    let j = match own {
        Some(j) => j.min(n - 1),
        None => match vk {
            0x25 => i.saturating_sub(1),    // left
            0x27 => (i + 1).min(n - 1),     // right
            0x26 => i.saturating_sub(cols), // up
            0x28 => (i + cols).min(n - 1),  // down
            0x24 => 0,                      // home
            0x23 => n - 1,                  // end
            _ => return false,
        },
    };
    FOCUS.set(j);
    KEYED.set(true);
    SHOWN.set(true);
    MOVED.set(true);
    true
}

/// After a key moved the focus: the model calls this for focus entry `i` with its rect `rc` (unclipped, as laid out) in
/// scrolling area `id` (declared before with `scroll_area`); the area scrolls so the entry shows (painted again at once).
/// Mouse wheel and drag are left alone.
pub(super) fn keep_in_view(cx: &Ctx, i: usize, rc: RECT, id: u8) {
    if !KEYED.get() || cx.focus != i {
        return;
    }
    KEYED.set(false);
    let Some(a) = AREAS_NOW.with_borrow(|v| v.iter().find(|a| a.id == id.min(AREAS_MAX - 1)).copied()) else { return };
    let (lo, hi, a0, a1) = if a.horizontal { (rc.left, rc.right, a.rc.left, a.rc.right) } else { (rc.top, rc.bottom, a.rc.top, a.rc.bottom) };
    let d = if lo < a0 { lo - a0 } else if hi > a1 { hi - a1 } else { 0 };
    if d != 0 {
        set_scroll(a.id, (SCROLLS.get()[a.id as usize] + d).max(0)); // scroll_content keeps it in reach
        BUSY.set(true);
    }
}

/// `--preview ... --focus i` (server tests): entry `i` focused and marked, scrolled into view.
pub(super) fn preview_focus(i: usize) {
    FOCUS.set(i);
    SHOWN.set(true);
    KEYED.set(true);
}

/// The focused entry (Enter runs it): none while no mark shows (Start just opened). While a query is typed, a result;
/// another entry only where the arrow keys took the focus (a search with no results leaves the first button focused:
/// Enter must not open a button the user never chose).
pub(super) fn focused() -> Option<Act> {
    if !SHOWN.get() {
        return None;
    }
    let a = FOCUSABLE.with_borrow(|f| f.0.get(FOCUS.get()).copied())?;
    if QUERY.with_borrow(|q| !q.is_empty()) && !matches!(a, Act::Item(..)) && !MOVED.get() {
        return None;
    }
    Some(a)
}

/// A press in Start: where, the pressed area's scroll then, and what became of it.
#[derive(Clone, Copy)]
struct Press {
    x: i32,
    y: i32,
    s0: i32,        // the area's scroll at the press
    dragging: bool, // it scrolls its area
    area: u8,       // u8::MAX: none
    touch: bool,    // a finger (it scrolls by dragging and lifts a tile by holding), not the mouse
    strayed: bool,  // it left the place it went down at
    held: bool,     // a finger held still: the release opens the entry's menu (a right click)
    held_bar: bool, // Win81 hold already selected into the bottom app bar: release must keep it open, never toggle/clear it
    vswipe: bool,   // locked vertical view-switch swipe (8.1: Home down -> Apps, Apps up -> Home); never clicks or scrolls
    edge: u8,       // the Windows 10 panel's edge it resizes: 0 none, 1 its height, 2 its width
    size0: (i32, i32), // the panel's size at the press, logical px
    scr: (i32, i32),   // the pointer on the screen at the press (a resize moves the window under it)
    sample: (u64, i32, f32), // last touch pan movement: time, unbounded raw offset, estimated px/ms
    vsample: (u64, i32, f32), // last view-swipe vertical movement: time, y, estimated px/ms
    t0: u64,       // when it went down: a release after the hold delay is a hold even when the timer never ran
}

/// How long a press rests before it is a hold (fly's timer 7; `release` applies it too when the timer was starved).
pub(super) const HOLD_MS: u64 = 450;

/// How far a press may drift before it is a drag and no longer a hold: a finger rests less precisely than a mouse.
fn stray_px(touch: bool) -> i32 {
    if touch { sc(18) } else { sc(10) }
}

/// Pure 8.1 vertical view-swipe direction lock: only dominant vertical motion in the view's transition direction starts
/// a view swipe (Home: downward -> AllApps; AllApps: upward -> Home). Sideways tile/Apps column pans never qualify.
fn view_swipe_dir(view: View, dy: i32, dx: i32, stray: i32) -> bool {
    dy.abs() >= stray && dy.abs() * 2 >= dx.abs() * 3 && match view {
        View::Home => dy > 0,
        View::AllApps => dy < 0,
    }
}

/// Pure 8.1 vertical swipe completion on release: returns the target view when the swipe travelled at least `min_px`
/// and stayed vertically dominant.
fn view_swipe_commit(view: View, dy: i32, dx: i32, min_px: i32) -> Option<View> {
    if dy.abs() < min_px || dy.abs() * 2 < dx.abs() * 3 {
        return None;
    }
    match view {
        View::Home if dy > 0 => Some(View::AllApps),
        View::AllApps if dy < 0 => Some(View::Home),
        _ => None,
    }
}

/// A lifted tile (Windows 10 and 8.1 models): pinned app `k` follows the pointer, the others make room.
#[derive(Clone, Copy)]
struct Lift {
    k: usize,
    gx: i32, // where in the tile it was taken
    gy: i32,
    x: i32, // the pointer now
    y: i32,
    moved: bool,
}

/// What a release means.
pub(super) enum Released {
    Click(RECT, Act),
    Menu(Act), // held still with a finger: the entry's right-click menu
    BarHoldDone, // hold already selected into the 8.1 bottom app bar: do nothing (and never outside_tap clear) on release
}

/// Pure WM_MOUSEMOVE policy for Start while a press is active:
/// 0 = ignore (a touch press is active: Windows' compatibility WM_MOUSEMOVE must never cancel/drag it),
/// 1 = cancel press (mouse press whose left button is no longer down), 2 = mouse drag.
pub(crate) const fn mouse_move_press_action(start_touch_active: bool, press_is_touch: bool, lbutton_down: bool) -> u8 {
    if start_touch_active || press_is_touch {
        0
    } else if !lbutton_down {
        1
    } else {
        2
    }
}

pub(super) fn press_is_touch() -> bool {
    PRESS.get().is_some_and(|p| p.touch)
}

/// Pure 8.1 hold rule: holding a tile/app on 8.1 selects it into the bottom accent app bar (same destination as
/// right-click via `start_context`), not a tile lift or legacy menu.
pub(crate) const fn win81_hold_opens_bar(model: StartMenu, personalizing: bool, is_item_or_desktop: bool) -> bool {
    (matches!(model, StartMenu::Win81)) && !personalizing && is_item_or_desktop
}

fn cursor() -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    (pt.x, pt.y)
}

thread_local! {
    static FADE_DIRTY: Cell<Option<RECT>> = const { Cell::new(None) };
}

/// Pure policy for hover-fade timer partial repaint: only when no scroll pan, wheel glide, press/drag, view slide or
/// pending icon budget wants a wider repaint.
pub(crate) const fn fade_partial_ok(more: bool, personalizing: bool, pan_busy: bool, wheel_busy: bool, pressing: bool, switching: bool) -> bool {
    !(more || personalizing || pan_busy || wheel_busy || pressing || switching)
}

fn rect_nonempty(r: &RECT) -> bool { r.right > r.left && r.bottom > r.top }

fn union_rect(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn merge_opt_rect(a: Option<RECT>, b: Option<RECT>) -> Option<RECT> {
    match (a.filter(rect_nonempty), b.filter(rect_nonempty)) {
        (Some(a), Some(b)) => Some(union_rect(a, b)),
        (Some(r), None) | (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

fn areas_union_rect() -> Option<RECT> {
    let mut u: Option<RECT> = None;
    AREAS.with_borrow(|v| {
        for a in v.iter() {
            u = merge_opt_rect(u, Some(a.rc));
        }
    });
    u.map(|mut r| {
        let (cw, ch) = CLIENT.get();
        r.left = r.left.max(0);
        r.top = r.top.max(0);
        r.right = r.right.min(cw);
        r.bottom = r.bottom.min(ch);
        r
    }).filter(rect_nonempty)
}

/// Dirty rect covering active scroll/fling/spring-back/wheel glide areas (`None` = full window, e.g. view pull beyond areas).
pub(super) fn active_motion_dirty() -> Option<RECT> {
    let pans = PANS.get();
    let wheel = WHEEL_ACTIVE.get();
    let mut u: Option<RECT> = None;
    AREAS.with_borrow(|v| {
        for a in v.iter() {
            let id = a.id as usize;
            if pans.get(id).is_some_and(Option::is_some) || wheel.get(id).copied().unwrap_or(false) {
                u = merge_opt_rect(u, Some(a.rc));
            }
        }
    });
    if view_swipe_visual_active() {
        u = merge_opt_rect(u, areas_union_rect());
    }
    u.map(|mut r| {
        let (cw, ch) = CLIENT.get();
        r.left = r.left.max(0);
        r.top = r.top.max(0);
        r.right = r.right.min(cw);
        r.bottom = r.bottom.min(ch);
        r
    }).filter(rect_nonempty)
}

/// `Some(rect)` = timer 2 only needs to repaint this union of active rects; `None` = full repaint.
/// Partial for horizontal pans/wheel glides/flings, view-swipe settle and the Apps slide-in (all confined to the body
/// `Area` rects), and for hover fades; full for launch animation, live tile turns, icon-budget fills, press and personalize.
pub(super) fn take_fade_dirty_for_timer() -> Option<RECT> {
    if item_launching() || super::livetile::turning_now() || !fade_partial_ok(MORE.get(), personalizing(), false, false, pressing(), false) {
        FADE_DIRTY.set(None);
        return None;
    }
    let fade = FADE_DIRTY.get();
    if super::start81::switching() {
        return merge_opt_rect(areas_union_rect(), fade);
    }
    merge_opt_rect(active_motion_dirty(), fade)
}

/// Dirty rect for a timer-driven finger-drag frame: union of the scrolling areas, drag rect and fade rects (never
/// full-screen while a finger is merely touching a scroll area). Consumes `DRAG_DIRTY` and `FADE_DIRTY` so neither goes stale.
pub(super) fn touch_motion_dirty() -> Option<RECT> {
    let u = merge_opt_rect(merge_opt_rect(areas_union_rect(), DRAG_DIRTY.take()), FADE_DIRTY.take());
    u.map(|mut r| {
        let (cw, ch) = CLIENT.get();
        r.left = r.left.max(0);
        r.top = r.top.max(0);
        r.right = r.right.min(cw);
        r.bottom = r.bottom.min(ch);
        r
    }).filter(rect_nonempty)
}

/// True while some visible icon still lacks its cached bitmap (`MORE` from the previous paint).
pub(super) fn icons_pending() -> bool {
    MORE.get()
}

pub(super) fn hit(x: i32, y: i32) -> Option<(RECT, Act)> {
    RECTS.with_borrow(|r| r.iter().rev().find(|(rc, _)| inside(*rc, x, y)).copied())
}

/// The rect of `a` in the last paint's hit list without cloning that whole list (hover repaint path).
pub(super) fn rect_for_act(a: Act) -> Option<RECT> {
    RECTS.with_borrow(|r| r.iter().find(|(_, ra)| *ra == a).map(|(rc, _)| *rc))
}

/// The pinned tile `a` can be moved: a tile of the tile models' home page.
fn movable(a: Act) -> Option<usize> {
    if !(tile_model() && VIEW.get() == View::Home && QUERY.with_borrow(|q| q.is_empty())) {
        return None;
    }
    match a {
        Act::Item(LIST_PINNED, k) => Some(k),
        Act::Desktop => super::pin_index(DESKTOP_PIN_PATH),
        _ => None,
    }
}

/// Mouse drag lift: Start 10 / 8.1 movable tiles plus Windows 11 pinned icons (dropped onto icons/folders to group them).
fn drag_liftable(a: Act) -> Option<usize> {
    if movable(a).is_some() {
        return movable(a);
    }
    if MODEL.get() == StartMenu::Win11 && VIEW.get() == View::Home && QUERY.with_borrow(|q| q.is_empty()) {
        if let Act::Item(LIST_PINNED, k) = a {
            return Some(k);
        }
    }
    None
}

fn drag_timed_out(last_ms: u64, now_ms: u64) -> bool {
    last_ms != 0 && now_ms.saturating_sub(last_ms) >= 15_000
}

fn lift_begin(k: usize, rc: RECT, x: i32, y: i32) {
    LIFT_LAST_MS.set(unsafe { now_ms() });
    LIFT.set(Some(Lift { k, gx: x - rc.left, gy: y - rc.top, x, y, moved: false }));
    match MODEL.get() {
        StartMenu::Win81 => super::start81::drag_begin(k),
        StartMenu::Win10 => super::start10::drag_begin(k),
        _ => {}
    }
    POWER.set(false);
    USERM.set(false);
}

/// Drops a drag preview without persisting anything (cancel, unmoved release, menu or view change).
fn cancel_tile_drag() {
    match MODEL.get() {
        StartMenu::Win81 => super::start81::drag_cancel(),
        StartMenu::Win10 => super::start10::drag_cancel(),
        _ => {}
    }
}

/// Commits the drag preview once on drop; the caller still saves pins, groups and positions.
fn commit_tile_drag() {
    match MODEL.get() {
        StartMenu::Win81 => { super::start81::drag_commit(); }
        StartMenu::Win10 => { super::start10::drag_commit(); }
        _ => {}
    }
}

/// Changes a tile's size. On 8.1 and 10 the tile stays in its cell and colliding neighbours cascade along the model's
/// flow; the painted layout is the source of truth, with a plain size change as fallback before the first paint.
pub(super) fn resize_tile(path: &str, s: TileSize) {
    match MODEL.get() {
        StartMenu::Win81 if super::start81::resize_cascade(&[path.to_string()], s) => return,
        StartMenu::Win10 if super::start10::resize_cascade(&[path.to_string()], s) => return,
        _ => {}
    }
    set_tile_size(path, s);
}

/// The lifted tile's place in the pin order (the model leaves its slot empty and calls `lift_draw` last).
pub(super) fn lifted() -> Option<usize> {
    LIFT.get().map(|l| l.k)
}

pub(super) fn clear_lift() {
    cancel_tile_drag();
    LIFT.set(None);
}

pub(super) fn clear_press() {
    PRESS.set(None);
}

/// Draws the lifted tile under the pointer, over everything (`step`, `gap`: the model's tile grid in px).
/// Exact lifted-tile rect (shared with `start81::lift_dirty_rect` so partial blits cover the drawn sprite).
fn lift_rect_at(lx: i32, ly: i32, gx: i32, gy: i32, w: i32, h: i32, cw: i32, ch: i32) -> RECT {
    let (x, y) = ((lx - gx).clamp(-w / 2, cw - w / 2), (ly - gy).clamp(-h / 2, ch - h / 2));
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

pub(crate) fn lift_box(lx: i32, ly: i32, gx: i32, gy: i32, w: i32, h: i32, cw: i32, ch: i32) -> RECT {
    lift_rect_at(lx, ly, gx, gy, w, h, cw, ch)
}

/// Client size of the last painted Start window (for partial drag dirty rects).
pub(super) fn client_wh() -> (i32, i32) {
    CLIENT.get()
}

/// Partial dirty rect for the last `drag` call when only the lifted sprite moved (no cell change / no area scroll).
pub(super) fn take_drag_dirty() -> Option<RECT> {
    DRAG_DIRTY.take()
}

pub(super) fn lift_info(d: &Data, step: i32, gap: i32, cw_px: i32, ch_px: i32) -> Option<(usize, bool, TileSize, RECT)> {
    let l = LIFT.get()?;
    let is_desktop = d.pinned.get(l.k).copied() == Some(DESKTOP_PIN_IDX);
    let size = if is_desktop {
        tile_size_or("desktop", TileSize::Wide)
    } else {
        d.item(LIST_PINNED, l.k).map_or(TileSize::Medium, |a| tile_size(&Data::path_of(a)))
    };
    let (cw, ch) = size.cells();
    let (w, h) = (cw * step - gap, ch * step - gap);
    let rc = lift_rect_at(l.x, l.y, l.gx, l.gy, w, h, cw_px, ch_px);
    Some((l.k, is_desktop, size, rc))
}

pub(super) unsafe fn lift_draw(dc: HDC, cx: &Ctx, f: &Fonts, d: &Data, step: i32, gap: i32) {
    let Some(l) = LIFT.get() else { return };
    let is_desktop = d.pinned.get(l.k).copied() == Some(DESKTOP_PIN_IDX);
    let size = if is_desktop { tile_size_or("desktop", TileSize::Wide) } else { d.item(LIST_PINNED, l.k).map_or(TileSize::Medium, |a| tile_size(&Data::path_of(a))) };
    let (cw, ch) = size.cells();
    let (w, h) = (cw * step - gap, ch * step - gap);
    let rc = lift_rect_at(l.x, l.y, l.gx, l.gy, w, h, cx.w, cx.h);
    let (x, y) = (rc.left, rc.top);
    fill_a(dc, RECT { left: x + sc(3), top: y + sc(5), right: x + w + sc(3), bottom: y + h + sc(5) }, 0, 70, tile_rad()); // its shadow
    if is_desktop {
        super::start81::desktop_tile_lift(dc, f, rc);
    } else if let Some(app) = d.item(LIST_PINNED, l.k) {
        tile(dc, cx, f, Act::Nop, None, rc, app, size);
    }
    stroke_a(dc, rc, pal().text, 220, tile_rad(), sc(2) as f32);
}

/// The empty slot the lifted tile left (a fine outline).
pub(super) unsafe fn lift_slot(dc: HDC, rc: RECT) {
    fill_a(dc, rc, pal().text, 22, tile_rad());
    stroke_a(dc, rc, pal().text, 110, tile_rad(), 1.0);
}

/// While a tile is lifted near an end of scrolling area `id` (call after its scroll_content): the area scrolls on.
pub(super) fn lift_scroll(id: u8) {
    let Some(l) = LIFT.get() else { return };
    let Some(a) = AREAS_NOW.with_borrow(|v| v.iter().find(|a| a.id == id).copied()) else { return };
    let (p, lo, hi) = if a.horizontal { (l.x, a.rc.left, a.rc.right) } else { (l.y, a.rc.top, a.rc.bottom) };
    let d = if p < lo + sc(36) { -sc(12) } else if p > hi - sc(36) { sc(12) } else { 0 };
    let s = SCROLLS.get()[id as usize];
    let n = (s + d).clamp(0, a.max);
    if n != s {
        set_scroll(id, n);
        BUSY.set(true); // the next frame goes on
    }
}

/// Mouse or touch down: a press that may become a drag of the scrolling area under it, a lifted tile, or (on the Windows
/// 10 panel's free edges) a resize.
pub(super) fn press(x: i32, y: i32, touch: bool) {
    if item_launching() {
        return;
    }
    VSWIPE_OFF.set(0);
    VSWIPE_ANIM.set(None);
    TOUCH_FRAME_DIRTY.set(false);
    PANS.set([None; AREAS_MAX as usize]);
    WHEEL_ACTIVE.set([false; AREAS_MAX as usize]); // pointer drag takes over cleanly from the current visual scroll
    // The topmost area wins: the 8.1 pane's own vertical area lies over the Start screen's sideways one.
    let a = AREAS.with_borrow(|v| v.iter().rev().find(|a| inside(a.rc, x, y)).map(|a| a.id));
    let id = a.unwrap_or(u8::MAX);
    let s0 = a.map_or(0, |id| SCROLLS.get()[id as usize]);
    let edge = edge_at(x, y);
    let now = unsafe { now_ms() };
    PRESS.set(Some(Press { x, y, s0, dragging: false, area: id, touch, strayed: false, held: false, held_bar: false, vswipe: false, edge, size0: size(),
        scr: cursor(), sample: (now, s0, 0.0), vsample: (now, y, 0.0), t0: now }));
    if MODEL.get() == StartMenu::Win81 {
        super::start81::color_press(x, y);
    }
    input_trace(&format!("down x={x} y={y} touch={touch} area={id} edge={edge}"));
}

/// The Windows 10 panel's edge at (x, y) that resizes it: 1 the edge away from the bar (its height), 2 the right edge
/// (its width), 0 none.
pub(super) fn edge_at(x: i32, y: i32) -> u8 {
    if MODEL.get() != StartMenu::Win10 || vert() || alphabet_open() {
        return 0;
    }
    let (w, h) = CLIENT.get();
    let grip = sc(8);
    if if at_top() { y >= h - grip } else { y < grip } {
        1
    } else if x >= w - grip {
        2
    } else {
        0
    }
}

/// A finger rested 450 ms where it went down (fly's timer 7): a tile lifts; anything else opens its menu when the finger
/// goes up. true = repaint.
pub(super) fn hold() -> bool {
    if MODEL.get() == StartMenu::Win81 && super::start81::color_active() {
        return false; // dragging an in-pane RGB slider is not an item hold
    }
    if alphabet_open() {
        input_trace("hold ignored=alphabet");
        return false;
    }
    let Some(mut p) = PRESS.get() else {
        input_trace("hold ignored=no-press");
        return false;
    };
    if p.dragging || p.strayed || p.edge != 0 || LIFT.get().is_some() {
        input_trace(&format!("hold ignored dragging={} strayed={} edge={} lift={}", p.dragging, p.strayed, p.edge, LIFT.get().is_some()));
        return false;
    }
    let changed = hold_apply(&mut p);
    PRESS.set(Some(p));
    changed
}

/// The hold itself, for a press that never strayed: a movable tile lifts, any other entry is marked (its menu opens when
/// the finger goes up).
fn hold_apply(p: &mut Press) -> bool {
    match hit(p.x, p.y) {
        Some((rc, a)) => {
            if win81_hold_opens_bar(MODEL.get(), personalizing(), matches!(a, Act::Item(..) | Act::Desktop)) {
                input_trace(&format!("hold select-appbar action={a:?}"));
                super::start81::select_context(a);
                p.held = true;
                p.held_bar = super::start81::appbar_open();
                return true;
            }
            if group_pick_active() {
                return false; // taps add/remove picker tiles; holding never lifts while picking
            }
            if let Some(gi) = group_caption_at(a) {
                input_trace(&format!("hold group-caption gi={gi}"));
                if MODEL.get() == StartMenu::Win81 {
                    super::start81::group_bar_for_caption(gi);
                    p.held = true;
                    p.held_bar = true;
                } else {
                    p.held = true; // menu on release: context menu with group removal choices
                }
                return true;
            }
            match movable(a) {
                Some(k) => {
                    input_trace(&format!("hold lift action={a:?} pin={k}"));
                    lift_begin(k, rc, p.x, p.y);
                }
                None => {
                    input_trace(&format!("hold menu-on-release action={a:?}"));
                    p.held = true;
                }
            }
            true
        }
        None => {
            input_trace(&format!("hold empty-space x={} y={}", p.x, p.y));
            if empty_space_menu_ok() {
                if MODEL.get() == StartMenu::Win81 {
                    super::start81::group_bar_for_empty();
                    p.held = true;
                    p.held_bar = true;
                } else {
                    p.held = true; // menu on release: "New group"
                }
                return true;
            }
            false
        }
    }
}

/// Touch-hold / right-click on empty Start background offers group creation on Home in 8.1 and 10 (not while typing,
/// personalizing, or on the All Apps view).
fn empty_space_context_ok(model: StartMenu, view: View, query_empty: bool, pers: bool) -> bool {
    !pers && query_empty && view == View::Home && matches!(model, StartMenu::Win10 | StartMenu::Win81)
}

fn empty_space_menu_ok() -> bool {
    empty_space_context_ok(MODEL.get(), VIEW.get(), QUERY.with_borrow(|q| q.is_empty()), personalizing())
}

/// Pure touch-fling travel in px from sampled finger velocity (px/ms), clamped to a responsive 320 ms coast.
/// Pure decision: a finger that already selected into the 8.1 bottom app bar via hold can lift and move a movable tile
/// when it drags past the touch stray distance (without needing a second touch gesture).
fn can_drag_lift_after_bar_hold(model: StartMenu, held_bar: bool, touch: bool, dx: i32, dy: i32, stray: i32) -> bool {
    model == StartMenu::Win81 && held_bar && touch && (dx.abs() >= stray || dy.abs() >= stray)
}

/// While pressed: a lifted tile follows the pointer and takes the place of the tile it is over; a mouse drag that starts
/// on a tile lifts it; else past the stray distance the pressed area scrolls with the finger (down, or sideways in a
/// horizontal area). true = repaint.
pub(super) fn drag(x: i32, y: i32) -> bool {
    DRAG_DIRTY.set(None);
    let Some(mut p) = PRESS.get() else { return false };
    if MODEL.get() == StartMenu::Win81 && super::start81::color_drag(x, y) {
        return true;
    }
    if p.edge != 0 {
        let k = sc(100).max(1);
        let c = cursor();
        let grow = if at_top() { c.1 - p.scr.1 } else { p.scr.1 - c.1 };
        return super::start10::resize(p.edge, p.size0, (c.0 - p.scr.0) * 100 / k, grow * 100 / k);
    }
    let stray = stray_px(p.touch);
    if let Some(mut l) = LIFT.get() {
        LIFT_LAST_MS.set(unsafe { now_ms() });
        let old_xy = (l.x, l.y);
        (l.x, l.y) = (x, y);
        if (x - p.x).abs() >= stray || (y - p.y).abs() >= stray {
            l.moved = true;
        }
        // The 8.1 screen places a lifted tile freely (a cell in a group); the other models reorder it by the tile it is over.
        if MODEL.get() == StartMenu::Win81 {
            let lift_path = pin_paths().get(l.k).cloned();
            let changed = super::start81::lift_place(l.k, l.gx, l.gy, x, y);
            // Cross-group placement can reorder PINNED: keep tracking the same tile afterwards.
            if let Some(path) = lift_path {
                if let Some(nk) = super::pin_index(&path) {
                    l.k = nk;
                }
            }
            let moved = l.moved;
            LIFT.set(Some(l));
            if !changed {
                DRAG_DIRTY.set(super::start81::lift_dirty_rect(old_xy.0, old_xy.1, x, y, l.gx, l.gy, l.k));
            }
            return changed || moved; // the lifted preview follows the pointer even while its target cell stays the same
        }
        if MODEL.get() == StartMenu::Win11 {
            // Windows 11 folders: dropping a dragged pinned icon on another icon (or on a folder cell) groups them.
            let over = hit(x, y).and_then(|(_, a)| match a {
                Act::Item(LIST_PINNED, j) => Some((Some(j), None)),
                Act::Model(n) if super::start11::is_folder_open_code(n) => Some((None, Some(super::start11::folder_index_of_code(n)))),
                _ => None,
            });
            if let Some((pin_j, folder_j)) = over {
                if l.moved && (folder_j.is_some() || pin_j.is_some_and(|j| j != l.k)) {
                    let d = unsafe { Data::now() };
                    let from_path = d.item(LIST_PINNED, l.k).map(Data::path_of);
                    let done = match (from_path, folder_j, pin_j) {
                        (Some(fp), Some(fi), _) => super::start11::add_pin_to_folder(fi, &fp),
                        (Some(fp), None, Some(j)) => d.item(LIST_PINNED, j).map(Data::path_of).is_some_and(|tp| !tp.eq_ignore_ascii_case(&fp) && super::start11::create_folder_with(&fp, &tp)),
                        _ => false,
                    };
                    if done {
                        cancel_tile_drag();
                        LIFT.set(None);
                        PRESS.set(None); // the drop already grouped the tile: release must not click or open a menu
                        return true;
                    }
                }
            }
        } else {
            // Windows 10: the preview is solved from the frozen snapshot in start10; nothing is persisted until drop.
            super::start10::lift_place(l.k, l.gx, l.gy, x, y);
        }
        LIFT.set(Some(l));
        return true;
    }
    if can_drag_lift_after_bar_hold(MODEL.get(), p.held_bar, p.touch, x - p.x, y - p.y, stray) {
        if let Some((rc, k)) = hit(p.x, p.y).and_then(|(rc, a)| movable(a).map(|k| (rc, k))) {
            input_trace(&format!("hold-bar drag lifts tile pin={k}"));
            lift_begin(k, rc, p.x, p.y);
            return drag(x, y);
        }
        return false; // non-movable item: hold keeps the selection in the bottom app bar
    }
    if p.held {
        return false; // a held entry is a menu press: it neither scrolls nor stops being a hold
    }
    if p.vswipe {
        // Locked vertical view swipe: content follows the finger's vertical pull (damped by rubber resistance) and
        // settles on release. `false` return preserves the pure drag contract; fly repaints via `vswiping()`.
        let off = winrust_common::scroll::view_swipe_drag_offset(VIEW.get() == View::Home, y - p.y, sc(420));
        let now = unsafe { now_ms() };
        if off != VSWIPE_OFF.get() {
            VSWIPE_OFF.set(off);
            VSWIPE_ANIM.set(None);
            let (tm, prev_y, vy) = p.vsample;
            let dt = now.saturating_sub(tm);
            if dt >= 8 {
                let mv = (y - prev_y) as f32 / dt as f32;
                p.vsample = (now, y, if dt <= 100 { vy * 0.3 + mv * 0.7 } else { mv });
            }
            PRESS.set(Some(p));
            TOUCH_FRAME_DIRTY.set(true);
        }
        let arc = AREAS.with_borrow(|v| v.iter().find(|a| a.id == p.area).or_else(|| v.first()).map(|a| a.rc));
        DRAG_DIRTY.set(arc);
        return false;
    }
    if MODEL.get() == StartMenu::Win81 && !personalizing() && !alphabet_open() && LIFT.get().is_none() && !p.held_bar
        && matches!(VIEW.get(), View::Home | View::AllApps) && QUERY.with_borrow(|q| q.is_empty())
        && !(super::start81::appbar_open() && y > CLIENT.get().1 - sc(170))
        && view_swipe_dir(VIEW.get(), y - p.y, x - p.x, stray)
    {
        p.vswipe = true;
        p.strayed = true; // suppress the hold timer and any click on release
        PRESS.set(Some(p));
        PANS.set([None; AREAS_MAX as usize]);
        WHEEL_ACTIVE.set([false; AREAS_MAX as usize]);
        input_trace("view-swipe begin (vertical)");
        return false;
    }
    if !p.strayed && ((x - p.x).abs() >= stray || (y - p.y).abs() >= stray) {
        p.strayed = true;
        PRESS.set(Some(p));
        if !p.touch {
            if let Some((rc, k)) = hit(p.x, p.y).and_then(|(rc, a)| drag_liftable(a).map(|k| (rc, k))) {
                lift_begin(k, rc, p.x, p.y);
                return drag(x, y);
            }
        }
    }
    let Some(a) = AREAS.with_borrow(|v| v.iter().find(|a| a.id == p.area).copied()) else { return false };
    let d = if a.horizontal { x - p.x } else { y - p.y };
    if !p.dragging && d.abs() < stray {
        return false;
    }
    let span = (if a.horizontal { a.rc.right - a.rc.left } else { a.rc.bottom - a.rc.top }).max(sc(300)) as f32;
    let raw = p.s0 - d; // unbounded finger target: velocity is measured on real px, not rubber-stretched px
    let offset = winrust_common::scroll::rubber_offset(raw as f32, 0.0, a.max.max(0) as f32, span).round() as i32;
    let before = SCROLLS.get()[a.id as usize];
    if p.touch && offset != before {
        let now = unsafe { now_ms() };
        let (time, previous, velocity) = p.sample;
        let elapsed = now.saturating_sub(time);
        if elapsed >= 8 {
            let measured = (raw - previous) as f32 / elapsed.max(4) as f32;
            p.sample = (now, raw, if elapsed <= 100 { velocity * 0.3 + measured * 0.7 } else { measured });
        }
    }
    p.dragging = true;
    PRESS.set(Some(p));
    if offset != before {
        set_scroll(p.area, offset);
        TOUCH_FRAME_DIRTY.set(true); // timer 2 renders at most one frame per vsync with the latest offset
        DRAG_DIRTY.set(Some(a.rc)); // repaint only the scrolling strip, not the whole 1280x720 screen
    }
    offset != before
}

/// Released: what was under the press, unless it became a drag. A lifted tile stays where it was taken to (the pin
/// order is saved); lifted and not moved, or held still elsewhere, the entry's menu opens.
pub(super) fn release(x: i32, y: i32) -> Option<Released> {
    let Some(mut p) = PRESS.take() else {
        input_trace(&format!("up ignored=no-press x={x} y={y}"));
        return None;
    };
    let elapsed = unsafe { now_ms() }.saturating_sub(p.t0);
    input_trace(&format!("up x={x} y={y} touch={} elapsed={elapsed} dragging={} strayed={} held={} lift={}", p.touch, p.dragging, p.strayed, p.held, LIFT.get().is_some()));
    if MODEL.get() == StartMenu::Win81 && super::start81::color_release() {
        return None; // an embedded RGB slider never becomes a click or a context-menu hold
    }
    if p.edge != 0 {
        super::start10::resize_end();
        return None;
    }
    if p.vswipe {
        let dy = y - p.y;
        let dx = x - p.x;
        let now = unsafe { now_ms() };
        let from_off = VSWIPE_OFF.get();
        let home = VIEW.get() == View::Home;
        let next = if view_swipe_commit(VIEW.get(), dy, dx, sc(48)).is_some()
            || winrust_common::scroll::view_swipe_flick_commit(home, dy, p.vsample.2, sc(48))
        {
            if home { Some(View::AllApps) } else { Some(View::Home) }
        } else {
            None
        };
        input_trace(&format!("view-swipe release dy={dy} from={from_off} -> {next:?}"));
        if let Some(v) = next {
            change_view(v); // set_view resets VSWIPE_OFF to 0; restore the settle start below
            if from_off != 0 && !i18n::style::reduce_motion() {
                VSWIPE_OFF.set(from_off);
                VSWIPE_ANIM.set(Some(Pan { from: from_off, to: 0, began: now, dur: 210.0, v0: 0.0 }));
                BUSY.set(true);
            }
        } else if from_off != 0 {
            if i18n::style::reduce_motion() {
                VSWIPE_OFF.set(0);
            } else {
                VSWIPE_ANIM.set(Some(Pan { from: from_off, to: 0, began: now, dur: 190.0, v0: 0.0 }));
                BUSY.set(true);
            }
        }
        return None;
    }
    // A long paint starves the hold timer: the button-up is handled first and used to kill it. A press that stayed put
    // for the hold delay is a hold here as well.
    if !p.held && !p.dragging && !p.strayed && LIFT.get().is_none() && !alphabet_open() && elapsed >= HOLD_MS {
        input_trace("hold at release");
        hold_apply(&mut p);
    }
    if p.held_bar {
        if let Some(l) = LIFT.take() {
            if l.moved {
                input_trace("release after bar-hold tile drag: saving moved position, app bar kept");
                commit_tile_drag();
                super::pins_save();
                groups_save();
                positions_save();
            } else {
                cancel_tile_drag();
                input_trace("release after bar-hold lift without movement");
            }
        }
        input_trace("release after hold app-bar (kept open)");
        return Some(Released::BarHoldDone);
    }
    if let Some(l) = LIFT.take() {
        if !l.moved {
            cancel_tile_drag();
            let a = if super::pin_index(DESKTOP_PIN_PATH) == Some(l.k) { Act::Desktop } else { Act::Item(LIST_PINNED, l.k) };
            input_trace(&format!("release menu-after-lift action={a:?}"));
            return Some(Released::Menu(a));
        }
        commit_tile_drag();
        super::pins_save();
        groups_save();
        positions_save();
        return None;
    }
    // A press that left its place never clicks: it scrolled, moved a tile or was a hold that drifted.
    if p.dragging || p.strayed {
        let now = unsafe { now_ms() };
        if p.touch && p.dragging {
            if let Some(area) = AREAS.with_borrow(|areas| areas.iter().find(|area| area.id == p.area).copied()) {
                let id = area.id as usize;
                let from = SCROLLS.get()[id];
                let max_s = area.max.max(0);
                let mut v0 = 0.0f32;
                let next = if from < 0 || from > max_s {
                    // Overscroll rubber-band always springs back into bounds (instant under reduced motion).
                    Some((from.clamp(0, max_s), 230u32))
                } else if !i18n::style::reduce_motion() {
                    let age = now.saturating_sub(p.sample.0);
                    let decay = (1.0 - age as f32 / 170.0).max(0.0);
                    let dest = winrust_common::scroll::fling_destination(
                        from, p.sample.2, age, 0, max_s, sc(1100) as f32, sc(6) as f32,
                    );
                    if dest.is_some() {
                        v0 = p.sample.2 * decay;
                    }
                    dest
                } else {
                    None
                };
                if let Some((to, dur)) = next {
                    if to != from {
                        if i18n::style::reduce_motion() {
                            set_scroll(area.id, to);
                            BUSY.set(true);
                        } else {
                            if (to - from) as f32 * v0 <= 0.0 {
                                v0 = 0.0;
                            }
                            let mut pans = PANS.get();
                            pans[id] = Some(Pan { from, to, began: now, dur: dur as f32, v0 });
                            PANS.set(pans);
                            let mut wa = WHEEL_ACTIVE.get();
                            wa[id] = false;
                            WHEEL_ACTIVE.set(wa);
                            BUSY.set(true);
                        }
                    }
                } else if from != 0 && (from < 0 || from > max_s) {
                    set_scroll(area.id, from.clamp(0, max_s));
                    BUSY.set(true);
                }
            }
        }
        return None;
    }
    let h = hit(x, y);
    if USERM.get() {
        let on_anchor = matches!(h.map(|(_, a)| a), Some(Act::User));
        if user_card_outside(USERM.get(), x, y, USER_CARD_RC.get(), on_anchor) {
            USERM.set(false);
            return None; // clicking outside the user card closes it and never hits the tile underneath
        }
    }
    if RENAME.with_borrow(|r| r.as_ref().is_some_and(|r| h.map(|h| h.1) != Some(Act::Model(M_GROUP + r.0 as u16)))) {
        rename_end(true); // a tap anywhere else keeps the typed caption
    }
    let (rc, a) = match h {
        Some(v) => v,
        None => {
            if p.held && empty_space_menu_ok() {
                return Some(Released::Menu(Act::Model(M_EMPTY_SPACE)));
            }
            return None;
        }
    };
    input_trace(&format!("release {} action={a:?}", if p.held { "menu" } else { "click" }));
    Some(if p.held { Released::Menu(a) } else { Released::Click(rc, a) })
}

pub(super) fn pressing() -> bool {
    PRESS.get().is_some()
}

/// Active press point `(x, y)` while the user is holding a tile down (not yet dragging/swiping).
pub(super) fn pressed_point() -> Option<(i32, i32)> {
    PRESS.get().filter(|p| !p.dragging && !p.vswipe && !p.strayed).map(|p| (p.x, p.y))
}

/// The press ends without a click (its button-up was lost: a menu took it, the capture went elsewhere). A lifted tile
/// stays where it is now.
pub(super) fn cancel_press() {
    input_trace("cancel-press");
    VSWIPE_OFF.set(0);
    VSWIPE_ANIM.set(None);
    if MODEL.get() == StartMenu::Win81 {
        super::start81::color_release();
    }
    if let Some(p) = PRESS.take() {
        if p.edge != 0 {
            super::start10::resize_end();
        }
    }
    let moved = LIFT.take().is_some_and(|l| l.moved);
    if moved {
        commit_tile_drag();
    } else {
        cancel_tile_drag();
    }
    if moved {
        super::pins_save();
        groups_save();
        positions_save();
    }
}

// ---------------------------------------------------------------- tile groups with names

fn groups_file() -> PathBuf {
    appdata_file("topbar-start-groups.txt")
}

/// The named groups from disk ("title<TAB>path of the group's first tile" lines, in order). No file: the model groups
/// the tiles itself.
fn groups_load() {
    let v: Vec<(String, String)> = std::fs::read_to_string(groups_file()).unwrap_or_default().lines().filter_map(|l| l.split_once('\t')).map(|(t, p)| (t.to_string(), p.to_lowercase())).collect();
    let changed = GROUPS.with_borrow(|cur| *cur != v);
    GROUPS.set(v);
    if changed {
        GROUPS_VER.set(GROUPS_VER.get().wrapping_add(1));
    }
}

fn groups_save() {
    // Also write the empty file when the last named group was removed, or a stale file would resurrect it next open.
    let text = GROUPS.with_borrow(|g| g.iter().map(|(t, p)| format!("{t}\t{p}\n")).collect::<String>());
    let _ = std::fs::write(groups_file(), text);
}

pub(super) fn groups_ver() -> u32 {
    GROUPS_VER.get()
}

fn positions_file() -> PathBuf {
    appdata_file("topbar-start-tile-pos.txt")
}

/// Reads the 8.1 free cells. The version line lets a future layout ignore an old file instead of interpreting it as
/// valid coordinates. Invalid rows and implausibly distant columns are discarded rather than making Start unscrollable.
fn parse_positions(text: &str) -> HashMap<String, (usize, i32, i32)> {
    let mut lines = text.lines();
    let mut map = HashMap::new();
    if lines.next().map(str::trim) == Some("1") {
        for line in lines {
            let mut fields = line.splitn(4, '\t');
            let (Some(group), Some(col), Some(row), Some(path)) = (fields.next(), fields.next(), fields.next(), fields.next()) else { continue };
            let (Ok(group), Ok(col), Ok(row)) = (group.parse::<usize>(), col.parse::<i32>(), row.parse::<i32>()) else { continue };
            if !path.is_empty() && col >= 0 && col <= 1024 && row >= 0 && row < 16 {
                map.insert(path.to_lowercase(), (group, col, row));
            }
        }
    }
    map
}

fn positions_load() {
    let text = std::fs::read_to_string(positions_file()).unwrap_or_default();
    let next = parse_positions(&text);
    let changed = POSITIONS.with_borrow(|cur| *cur != next);
    POSITIONS.set(next);
    if changed {
        POSITIONS_VER.set(POSITIONS_VER.get().wrapping_add(1));
    }
}

fn positions_save() {
    let mut text = String::from("1\n");
    POSITIONS.with_borrow(|positions| {
        let mut entries: Vec<_> = positions.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (path, &(group, col, row)) in entries {
            text.push_str(&format!("{group}\t{col}\t{row}\t{path}\n"));
        }
    });
    let _ = std::fs::write(positions_file(), text);
}

pub(super) fn tile_position(path: &str) -> Option<(usize, i32, i32)> {
    POSITIONS.with_borrow(|positions| positions.get(&path.to_lowercase()).copied())
}

pub(super) fn set_tile_position(path: &str, group: usize, col: i32, row: i32) -> bool {
    let key = path.to_lowercase();
    let changed = POSITIONS.with_borrow_mut(|positions| {
        if positions.get(&key) == Some(&(group, col, row)) {
            false
        } else {
            positions.insert(key, (group, col, row));
            true
        }
    });
    if changed {
        POSITIONS_VER.set(POSITIONS_VER.get().wrapping_add(1));
    }
    changed
}

pub(super) fn forget_tile_position(path: &str) {
    if POSITIONS.with_borrow_mut(|positions| positions.remove(&path.to_lowercase()).is_some()) {
        POSITIONS_VER.set(POSITIONS_VER.get().wrapping_add(1));
    }
}

pub(super) fn positions_ver() -> u32 {
    POSITIONS_VER.get()
}

/// Where the named groups start in the pin order `paths` (lower-case) and their titles; empty = no named groups. A group
/// whose first tile is gone joins the one before it; tiles before the first known start make a group of their own.
fn named(paths: &[String]) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    GROUPS.with_borrow(|g| {
        for (title, first) in g.iter() {
            if let Some(i) = paths.iter().position(|p| p == first) {
                if out.last().map_or(true, |l| l.0 < i) {
                    out.push((i, title.clone()));
                }
            }
        }
    });
    if out.first().is_some_and(|f| f.0 > 0) {
        out.insert(0, (0, String::new()));
    }
    out
}

fn pin_paths() -> Vec<String> {
    super::pins().iter().map(|p| p.to_lowercase()).collect()
}

/// Each tile's group number and the group titles now: the named groups, else the model's own of the last paint.
/// Win10 never paints a pinned Desktop tile, so its ordinals (shared with the Win10 caption/group actions and saved
/// cells) ignore desktop pins: `AUTO` holds positions in the desktop-less list and a desktop pin rides along in the
/// group of the first painted tile instead of becoming a group of its own.
fn gids() -> (Vec<usize>, Vec<String>) {
    let paths = pin_paths();
    let win10 = MODEL.get() == StartMenu::Win10;
    let idx: Vec<usize> = if win10 {
        (0..paths.len()).filter(|&k| !paths[k].eq_ignore_ascii_case(DESKTOP_PIN_PATH)).collect()
    } else {
        (0..paths.len()).collect()
    };
    let mut starts = named(&paths);
    if starts.is_empty() {
        starts = AUTO.with_borrow(|a| a.iter().filter_map(|&s| idx.get(s).map(|&k| (k, String::new()))).collect());
    }
    if starts.first().map_or(true, |s| s.0 != 0) {
        starts.insert(0, (0, String::new()));
    }
    let mut g = vec![0usize; paths.len()];
    for (n, s) in starts.iter().enumerate() {
        for x in g.iter_mut().skip(s.0) {
            *x = n;
        }
    }
    let mut titles: Vec<String> = starts.into_iter().map(|s| s.1).collect();
    if win10 && idx.len() < paths.len() {
        if let Some(&first) = idx.first() {
            let mut remap = vec![usize::MAX; titles.len()];
            let mut compact: Vec<String> = Vec::new();
            for &k in &idx {
                let old = g[k];
                if remap.get(old).copied() == Some(usize::MAX) {
                    remap[old] = compact.len();
                    compact.push(titles.get(old).cloned().unwrap_or_default());
                }
                g[k] = remap[old];
            }
            let ord = g[first];
            for (k, slot) in g.iter_mut().enumerate() {
                if !idx.contains(&k) {
                    *slot = ord;
                }
            }
            titles = compact;
        }
    }
    (g, titles)
}

/// Keeps the groups as `gids` says for the pin order now (each run of one number is a group).
fn gids_store(gids: &[usize], titles: &[String]) {
    let paths = pin_paths();
    let mut v = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let g = gids.get(i).copied().unwrap_or(usize::MAX);
        if i == 0 || gids.get(i - 1).copied() != Some(g) {
            v.push((titles.get(g).cloned().unwrap_or_default(), p.clone()));
        }
    }
    GROUPS.set(v);
    GROUPS_VER.set(GROUPS_VER.get().wrapping_add(1));
}

/// The tile groups of the pinned apps for a model's paint: (first tile, one past the last, title; empty = the model's
/// own word), in `pin_idx` order. `auto`: where the model starts its groups when the user named none (indices into
/// `pin_idx`). Keeps `AUTO` and derives the ranges from `gids`, so the painted captions and `pin_group_ordinal` always
/// agree (Win10's desktop-less `pin_idx` included).
pub(super) fn tile_groups(_d: &Data, auto: &[usize], pin_idx: &[usize]) -> Vec<(usize, usize, String)> {
    if named(&pin_paths()).is_empty() {
        AUTO.with_borrow_mut(|a| {
            a.clear();
            a.extend_from_slice(auto);
        });
    }
    let (g, titles) = gids();
    let mut out: Vec<(usize, usize, String)> = Vec::new();
    let mut start = 0;
    for i in 1..=pin_idx.len() {
        let ended = i == pin_idx.len() || g.get(pin_idx[i]).copied() != g.get(pin_idx[start]).copied();
        if ended {
            let ord = g.get(pin_idx[start]).copied().unwrap_or(0);
            out.push((start, i, titles.get(ord).cloned().unwrap_or_default()));
            start = i;
        }
    }
    out
}

/// Pure plan: pin `k` moves into group `target_gi` at post-removal pin index `j_hint` (clamped to that group's span).
/// Returns `(insert_index_for_pins_order, new_gids_aligned_to_new_pin_order, new_titles_by_compact_group_ordinal)`.
/// Group ordinals in `new_gids` are compact `0..` in run order, matching what `gids_store` then `gids` produce.
fn group_move_plan(g: &[usize], titles: &[String], k: usize, target_gi: usize, j_hint: usize) -> Option<(usize, Vec<usize>, Vec<String>)> {
    if k >= g.len() || !g.iter().any(|&x| x == target_gi) {
        return None;
    }
    let target_count = g.iter().filter(|&&x| x == target_gi).count();
    if g[k] == target_gi && target_count <= 1 {
        return None; // sole member of its group dropped back on its own group
    }
    let mut gs = g.to_vec();
    gs.remove(k);
    let first_old = g.iter().position(|&x| x == target_gi)?;
    let fs = if first_old > k { first_old - 1 } else { first_old };
    let mut fe = fs;
    while fe < gs.len() && gs[fe] == gs[fs] {
        fe += 1;
    }
    if gs.get(fs).copied() != Some(target_gi) {
        return None;
    }
    let j = j_hint.clamp(fs, fe);
    let target_val = gs[fs];
    let mut seq = gs;
    seq.insert(j, target_val);
    let mut ng = vec![0usize; seq.len()];
    let mut nt: Vec<String> = Vec::new();
    for (i, &v) in seq.iter().enumerate() {
        if i == 0 || seq[i - 1] != v {
            nt.push(titles.get(v).cloned().unwrap_or_default());
        }
        ng[i] = nt.len() - 1;
    }
    Some((j, ng, nt))
}

/// Pure removal plan: group `gi` is removed. `remove_tiles` = also unpin its tiles; otherwise its tiles move to the first
/// Pinned group (group 0; or merge into the next group when removing group 0 itself). `keep_old` lists surviving original
/// pin indices in their new order; `new_g` and `new_titles` match `gids_store` conventions.
struct GroupRemovePlan {
    keep_old: Vec<usize>,
    new_g: Vec<usize>,
    new_titles: Vec<String>,
}

fn remove_group_plan(g: &[usize], titles: &[String], gi: usize, remove_tiles: bool) -> Option<GroupRemovePlan> {
    if !g.iter().any(|&x| x == gi) {
        return None;
    }
    let mut items: Vec<(usize, usize)> = Vec::new(); // (old pin index, old group key)
    if remove_tiles {
        for (i, &gv) in g.iter().enumerate() {
            if gv != gi {
                items.push((i, gv));
            }
        }
    } else if gi > 0 {
        for (i, &gv) in g.iter().enumerate() {
            if gv != gi {
                items.push((i, gv));
            }
        }
        let end0 = items.iter().take_while(|(_, key)| *key == 0).count();
        let moved: Vec<(usize, usize)> = g.iter().enumerate().filter_map(|(i, gv)| if *gv == gi { Some((i, 0usize)) } else { None }).collect();
        for (off, item) in moved.into_iter().enumerate() {
            items.insert(end0 + off, item);
        }
    } else {
        let has_one = g.iter().any(|&x| x == 1);
        let target_key = if has_one { 1 } else { 0 };
        for (i, &gv) in g.iter().enumerate() {
            items.push((i, if gv == 0 { target_key } else { gv }));
        }
    }
    let mut new_g = vec![0usize; items.len()];
    let mut new_titles: Vec<String> = Vec::new();
    for (idx, &(_, key)) in items.iter().enumerate() {
        if idx == 0 || items[idx - 1].1 != key {
            new_titles.push(titles.get(key).cloned().unwrap_or_default());
        }
        new_g[idx] = new_titles.len() - 1;
    }
    Some(GroupRemovePlan { keep_old: items.into_iter().map(|x| x.0).collect(), new_g, new_titles })
}

/// Pure `POSITIONS` remap for an arbitrary reorder/filter (`keep_old` = original pin indices in new order): surviving
/// pinned paths keep their `(col, row)` with their `group` field updated to the pin's new group ordinal; unpinned paths go.
fn remap_positions_for_order(positions: &HashMap<String, (usize, i32, i32)>, old_paths_lower: &[String], old_g: &[usize], keep_old: &[usize], new_g: &[usize]) -> HashMap<String, (usize, i32, i32)> {
    let mut old_to_new: HashMap<usize, usize> = HashMap::new();
    for (m, &old_idx) in keep_old.iter().enumerate() {
        if old_idx < old_g.len() && m < new_g.len() {
            old_to_new.entry(old_g[old_idx]).or_insert(new_g[m]);
        }
    }
    let mut out = HashMap::new();
    for (m, &old_idx) in keep_old.iter().enumerate() {
        if old_idx >= old_paths_lower.len() || m >= new_g.len() {
            continue;
        }
        let key = &old_paths_lower[old_idx];
        if let Some(&(_, col, row)) = positions.get(key) {
            let ng = old_g.get(old_idx).and_then(|og| old_to_new.get(og)).copied().unwrap_or(new_g[m]);
            out.insert(key.clone(), (ng, col, row));
        }
    }
    out
}

/// Applies a pin order / group rebuild and persists pins, groups and remapped free-tile positions.
fn apply_group_order(order: &[usize], new_g: &[usize], new_titles: &[String]) {
    let old_paths_lower = pin_paths();
    let (old_g, _) = gids();
    let next_pos = POSITIONS.with_borrow(|pos| remap_positions_for_order(pos, &old_paths_lower, &old_g, order, new_g));
    super::pins_apply_order(order);
    gids_store(new_g, new_titles);
    POSITIONS.set(next_pos);
    POSITIONS_VER.set(POSITIONS_VER.get().wrapping_add(1));
    super::pins_save();
    groups_save();
    positions_save();
}

/// The lifted tile `k` takes place `j`: it joins the group of the tile it finds there, even when groups were only the
/// model's automatic groups (they are materialized into named group boundaries so membership really changes).
fn move_pin(k: usize, j: usize) -> bool {
    let (g, titles) = gids();
    if k >= g.len() || j >= g.len() {
        return false;
    }
    let mut gs = g.to_vec();
    gs.remove(k);
    let Some(target_gi) = gs.get(j).copied().or_else(|| gs.last().copied()) else { return false };
    let Some((j_real, ng, nt)) = group_move_plan(&g, &titles, k, target_gi, j) else { return false };
    let mut order: Vec<usize> = (0..g.len()).collect();
    let x = order.remove(k);
    order.insert(j_real, x);
    apply_group_order(&order, &ng, &nt);
    true
}

/// Moves pin `k` to the end of group `target_gi` (used by cross-group drops on captions and 8.1 cross-group cells).
pub(super) fn move_pin_to_group(k: usize, target_gi: usize) -> bool {
    let (g, titles) = gids();
    let Some((j_real, ng, nt)) = group_move_plan(&g, &titles, k, target_gi, usize::MAX) else { return false };
    let mut order: Vec<usize> = (0..g.len()).collect();
    let x = order.remove(k);
    order.insert(j_real, x);
    apply_group_order(&order, &ng, &nt);
    true
}

/// 8.1 far-outside drop approved from the bottom app bar: tile `k` becomes a new group of its own at the end.
pub(super) fn move_pin_to_new_group(k: usize) {
    let (g, _) = gids();
    if k >= g.len() {
        return;
    }
    new_group(k);
    super::pins_save();
    groups_save();
    positions_save();
}

/// Creates one new group at the end containing all pinned tiles matching `paths` (in selection order).
pub(super) fn move_pins_to_new_group(paths: &[String]) -> bool {
    let mut iter = paths.iter().filter_map(|p| super::pin_index(p).map(|k| (p.as_str(), k)));
    let Some((_, first_k)) = iter.next() else {
        return false;
    };
    let (g, _) = gids();
    if first_k >= g.len() {
        return false;
    }
    new_group(first_k);
    let target_gi = group_count().saturating_sub(1);
    for p in paths.iter().skip(1) {
        if let Some(k_now) = super::pin_index(p) {
            let _ = move_pin_to_group(k_now, target_gi);
        }
    }
    super::pins_save();
    groups_save();
    positions_save();
    true
}

/// A newly pinned app is appended to PINNED by fly::start_toggle; move it from the end into the first Pinned group.
pub(super) fn new_pin_added() {
    let (g, titles) = gids();
    if g.len() < 2 {
        return;
    }
    let k = g.len() - 1;
    if let Some((j_real, ng, nt)) = group_move_plan(&g, &titles, k, 0, usize::MAX) {
        let mut order: Vec<usize> = (0..g.len()).collect();
        let x = order.remove(k);
        order.insert(j_real, x);
        apply_group_order(&order, &ng, &nt);
    }
}

pub(super) fn group_count() -> usize {
    gids().1.len()
}

/// The ordinal group (0..) pin `k` currently belongs to.
pub(super) fn pin_group_ordinal(k: usize) -> Option<usize> {
    gids().0.get(k).copied()
}

/// Removes group `gi` from Start groups: `remove_tiles` unpins its tiles from Start too, otherwise they move to Pinned.
pub(super) fn remove_group(gi: usize, remove_tiles: bool) {
    let (g, titles) = gids();
    if let Some(plan) = remove_group_plan(&g, &titles, gi, remove_tiles) {
        apply_group_order(&plan.keep_old, &plan.new_g, &plan.new_titles);
    }
}

/// Group index when `a` is a painted group caption hit (`Act::Model(M_GROUP + gi)`).
pub(super) fn group_caption_at(a: Act) -> Option<usize> {
    if let Act::Model(n) = a {
        if n >= M_GROUP {
            let gi = (n - M_GROUP) as usize;
            if gi < gids().1.len() {
                return Some(gi);
            }
        }
    }
    None
}

/// The lifted tile `k` was dropped on the "new group" place: it goes to the end as a group of its own.
fn new_group(k: usize) {
    let (mut g, mut titles) = gids();
    if k >= g.len() {
        return;
    }
    if let Some(path) = super::pins().get(k).cloned() {
        forget_tile_position(&path); // its old group/cell must not follow it into the new group
    }
    super::pins_move(k, g.len() - 1);
    g.remove(k);
    g.push(titles.len());
    titles.push(String::new());
    gids_store(&g, &titles);
}

/// A pinned app is about to leave Start (unpin): the groups keep their tiles.
pub(super) fn group_forget(path: &str) {
    if GROUPS.with_borrow(|x| x.is_empty()) {
        forget_tile_position(path);
        return;
    }
    let (mut g, titles) = gids();
    let paths = pin_paths();
    let Some(k) = paths.iter().position(|p| *p == path.to_lowercase()) else { return };
    g.remove(k);
    // (the pin list still has the app: store against the list without it)
    let rest: Vec<&String> = paths.iter().enumerate().filter(|x| x.0 != k).map(|x| x.1).collect();
    let mut v = Vec::new();
    for (i, p) in rest.iter().enumerate() {
        if i == 0 || g[i - 1] != g[i] {
            v.push((titles.get(g[i]).cloned().unwrap_or_default(), (*p).clone()));
        }
    }
    GROUPS.set(v);
    GROUPS_VER.set(GROUPS_VER.get().wrapping_add(1));
    forget_tile_position(path);
    groups_save();
}

/// A tap on group `gi`'s caption: its name is typed in place (Enter or a tap elsewhere keeps it, Esc does not).
pub(super) fn rename_begin(gi: usize) {
    if RENAME.with_borrow(|r| r.as_ref().is_some_and(|r| r.0 == gi)) {
        return;
    }
    rename_end(true);
    let (g, titles) = gids();
    if gi >= titles.len() {
        return; // not a group of this Start (an action code that only looked like a caption)
    }
    if GROUPS.with_borrow(|x| x.is_empty()) {
        gids_store(&g, &titles); // the model's own groups become the user's
    }
    RENAME.set(Some((gi, titles.get(gi).cloned().unwrap_or_default())));
    winrust_common::touch::field_focus();
}

fn rename_end(keep: bool) {
    let Some((gi, text)) = RENAME.take() else { return };
    if !keep {
        return;
    }
    let (g, mut titles) = gids();
    if let Some(t) = titles.get_mut(gi) {
        *t = text.trim().to_string();
        gids_store(&g, &titles);
        groups_save();
    }
}

/// The caption being typed for group `gi` (the model draws it as a field).
pub(super) fn renaming(gi: usize) -> Option<String> {
    RENAME.with_borrow(|r| r.as_ref().filter(|r| r.0 == gi).map(|r| r.1.clone()))
}

/// A typed character while a caption is renamed (fly's WM_CHAR); false = no rename is on.
pub(super) fn rename_char(c: u32) -> bool {
    if MODEL.get() == StartMenu::Win11 && super::start11::folder_rename_char(c) {
        return true;
    }
    if RENAME.with_borrow(|r| r.is_none()) {
        return false;
    }
    match c {
        27 => rename_end(false),
        13 => rename_end(true),
        8 => RENAME.with_borrow_mut(|r| _ = r.as_mut().map(|r| r.1.pop())),
        _ => {
            if let Some(ch) = char::from_u32(c).filter(|ch| c >= 32 && *ch != '\t') {
                RENAME.with_borrow_mut(|r| {
                    if let Some(r) = r.as_mut().filter(|r| r.1.chars().count() < 40) {
                        r.1.push(ch);
                    }
                });
            }
        }
    }
    true
}

/// A group caption: its title (`default` when the user gave none), a field with a caret while it is typed. Push the
/// rect as `Act::Model(M_GROUP + gi)`.
pub(super) unsafe fn group_caption(dc: HDC, cx: &Ctx, f: HFONT, rc: RECT, gi: usize, title: &str, default: &str, col: u32) {
    let a = Act::Model(M_GROUP + gi as u16);
    SelectObject(dc, f);
    if let Some(t) = renaming(gi) {
        fill_a(dc, rc, col, 40, sc(4));
        stroke_a(dc, rc, pal().accent, 255, sc(4), sc(2) as f32);
        let tr = RECT { left: rc.left + sc(6), right: rc.right - sc(6), ..rc };
        text(dc, &t, tr, col, DT_LEFT);
        let x = (tr.left + text_size(dc, f, &t).0).min(tr.right) + sc(1);
        fill(dc, RECT { left: x, top: rc.top + sc(5), right: x + sc(1).max(1), bottom: rc.bottom - sc(5) }, col, 0);
    } else {
        let t = hv(rc.top * 4096 + rc.left + 3_000_000, cx.over == Some(a));
        if t > 0.01 {
            fill_a(dc, rc, col, (t * 30.0) as u8, sc(4));
        }
        text(dc, if title.is_empty() { default } else { title }, RECT { left: rc.left + sc(2), ..rc }, col, DT_LEFT);
    }
}

// ---------------------------------------------------------------- new-group tile picker & group context menus

pub(super) fn group_pick_active() -> bool {
    GROUP_PICK.with_borrow(|p| p.is_some())
}

pub(super) fn group_pick_count() -> usize {
    GROUP_PICK.with_borrow(|p| p.as_ref().map_or(0, Vec::len))
}

pub(super) fn group_pick_has(path: &str) -> bool {
    let l = path.to_lowercase();
    GROUP_PICK.with_borrow(|p| p.as_ref().is_some_and(|v| v.iter().any(|x| *x == l)))
}

pub(super) fn begin_group_pick() {
    cancel_tile_drag();
    LIFT.set(None);
    PRESS.set(None);
    RENAME.set(None);
    USERM.set(false);
    POWER.set(false);
    GROUP_PICK.with_borrow_mut(|p| *p = Some(Vec::new()));
}

pub(super) fn cancel_group_pick() {
    GROUP_PICK.with_borrow_mut(|p| *p = None);
}

fn group_pick_toggle_path(path: &str) {
    let key = path.to_lowercase();
    GROUP_PICK.with_borrow_mut(|p| {
        if let Some(v) = p.as_mut() {
            if let Some(i) = v.iter().position(|x| *x == key) {
                v.remove(i);
            } else {
                v.push(key);
            }
        }
    });
}

fn group_pick_toggle_index(i: usize) {
    let d = unsafe { Data::now() };
    let path = if d.pinned.get(i).copied() == Some(DESKTOP_PIN_IDX) {
        Some(DESKTOP_PIN_PATH.to_string())
    } else {
        d.item(LIST_PINNED, i).map(Data::path_of)
    };
    if let Some(p) = path {
        group_pick_toggle_path(&p);
    }
}

pub(super) fn group_pick_toggle_desktop() {
    group_pick_toggle_path(DESKTOP_PIN_PATH);
}

/// Pure plan: gather the picked pins (matched case-insensitively, deduplicated, in their original pin order) together at
/// the END of the pin list as a brand-new last group. Returns `(order of old indices, new_g, new_titles)`.
fn group_pick_plan(paths: &[String], g: &[usize], titles: &[String], picked_lower: &[String]) -> Option<(Vec<usize>, Vec<usize>, Vec<String>)> {
    let set: std::collections::HashSet<String> = picked_lower.iter().map(|k| k.to_lowercase()).collect();
    let sel: Vec<usize> = (0..paths.len()).filter(|&i| set.contains(paths[i].as_str())).collect();
    if sel.is_empty() || paths.len() != g.len() {
        return None;
    }
    let mut order: Vec<usize> = (0..paths.len()).filter(|&i| !set.contains(paths[i].as_str())).collect();
    let mut keys: Vec<usize> = order.iter().map(|&i| g[i]).collect();
    order.extend_from_slice(&sel);
    keys.extend(std::iter::repeat(usize::MAX).take(sel.len()));
    let mut new_g = vec![0usize; keys.len()];
    let mut new_titles: Vec<String> = Vec::new();
    for (idx, &key) in keys.iter().enumerate() {
        if idx == 0 || keys[idx - 1] != key {
            new_titles.push(if key == usize::MAX { String::new() } else { titles.get(key).cloned().unwrap_or_default() });
        }
        new_g[idx] = new_titles.len() - 1;
    }
    Some((order, new_g, new_titles))
}

pub(super) fn group_pick_commit() {
    let picked = GROUP_PICK.with_borrow(|p| p.clone());
    cancel_group_pick();
    if let Some(picked) = picked.filter(|p| !p.is_empty()) {
        let paths = pin_paths();
        let (g, titles) = gids();
        if let Some((order, ng, nt)) = group_pick_plan(&paths, &g, &titles, &picked) {
            apply_group_order(&order, &ng, &nt);
        }
    }
}

/// Floating "New group" prompt card for Start 10 while the tile picker is armed (push rects last).
pub(super) unsafe fn group_pick_card(dc: HDC, cx: &Ctx, f: &Fonts) -> Vec<(RECT, Act)> {
    let n = group_pick_count();
    let label = format!("{} ({})", t!("Новая группа — выберите плитки", "New group: tap tiles to add", ja: "新しいグループ — タイルをタップ", pt: "Novo grupo: toque nos mosaicos", zh: "新建组：点击磁贴添加"), n);
    let (bw, bh) = (sc(92), sc(32));
    let pad = sc(10);
    SelectObject(dc, f.small);
    let tw = text_size(dc, f.small, &label).0;
    let w = (tw + 2 * bw + 4 * pad).min(cx.w - sc(16));
    let h = sc(48);
    let left = ((cx.w - w) / 2).max(sc(8));
    let top = (cx.h - h - sc(28)).max(sc(8));
    let rc_card = RECT { left, top, right: left + w, bottom: top + h };
    surface(dc, rc_card, card(), sc(8));
    stroke_a(dc, rc_card, pal().accent, 220, sc(8), 1.5);
    let mut out = vec![(rc_card, Act::Nop)];
    text(dc, &label, RECT { left: left + pad, top, right: left + tw + 2 * pad, bottom: top + h }, pal().text, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    let by0 = top + (h - bh) / 2;
    let done = RECT { left: rc_card.right - 2 * bw - 3 * pad, top: by0, right: rc_card.right - bw - 3 * pad, bottom: by0 + bh };
    let cancel = RECT { left: rc_card.right - bw - 2 * pad, top: by0, right: rc_card.right - 2 * pad, bottom: by0 + bh };
    for (rc, code, lbl) in [(done, M_GROUP_PICK_DONE, t!("Готово", "Done", ja: "完了", pt: "Concluir", zh: "完成")), (cancel, M_GROUP_PICK_CANCEL, t!("Отмена", "Cancel", ja: "キャンセル", pt: "Cancelar", zh: "取消"))] {
        fill_a(dc, rc, pal().accent, 200, sc(6));
        text(dc, lbl, rc, pal().text, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        out.push((rc, Act::Model(code)));
    }
    out
}

/// Context menu on a group caption in Start 10 / 11 / 7: rename, remove only (tiles to Pinned), remove with tiles.
/// Always returns false so Start stays open and repaints.
pub(super) unsafe fn group_menu(hw: HWND, gi: usize, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, At, Pick}; use crate::xstart::ctx_popup as popup;
    if gi >= gids().1.len() {
        return false;
    }
    PRESS.set(None);
    cancel_tile_drag();
    LIFT.set(None);
    USERM.set(false);
    let mut m = Menu::new();
    m.item(1, "", t!("Переименовать группу", "Rename group", ja: "グループ名を変更", pt: "Renomear grupo", zh: "重命名组"));
    m.item(2, "", t!("Удалить только группу (плитки в Закреплённые)", "Remove group only (tiles move to Pinned)", ja: "グループのみ削除 (タイルはピン留めのまま)", pt: "Remover só o grupo (mosaicos em Fixado)", zh: "仅删除组（磁贴移到已固定）"));
    m.item(3, "", t!("Удалить группу вместе с плитками", "Remove group with tiles", ja: "グループとタイルを削除", pt: "Remover grupo com mosaicos", zh: "删除组和磁贴"));
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, 16, None);
    match picked {
        Pick::Item(1) => rename_begin(gi),
        Pick::Item(2) => remove_group(gi, false),
        Pick::Item(3) => remove_group(gi, true),
        _ => {}
    }
    false
}

/// Context menu on empty Start 10 background with a "New group" command that arms the tile picker.
pub(super) unsafe fn empty_space_menu(hw: HWND, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, At, Pick}; use crate::xstart::ctx_popup as popup;
    if !empty_space_menu_ok() || MODEL.get() != StartMenu::Win10 {
        return false;
    }
    PRESS.set(None);
    cancel_tile_drag();
    LIFT.set(None);
    let mut m = Menu::new();
    m.item(1, "", t!("Новая группа", "New group", ja: "新しいグループ", pt: "Novo grupo", zh: "新建组"));
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, 16, None);
    if let Pick::Item(1) = picked {
        begin_group_pick();
    }
    false
}

// ---------------------------------------------------------------- the Start choices, recent files, new apps

/// A Start choice (Settings > Start; style::start_opts, read as Start opens).
pub(super) fn start_opt(key: &str) -> bool {
    let d = i18n::style::START_OPTS.iter().find(|o| o.0 == key).is_some_and(|o| o.1);
    OPTS.with_borrow(|s| i18n::style::start_opt_in(s, key, d))
}

/// Files opened lately (the Recent folder's shortcuts) and the shortcuts made in the last week: read on the thread that
/// loads the app list, never while painting.
pub(crate) static RECENT: std::sync::Mutex<Vec<(String, Vec<u16>)>> = std::sync::Mutex::new(Vec::new());
pub(crate) static ADDED: std::sync::Mutex<Vec<Vec<u16>>> = std::sync::Mutex::new(Vec::new());

/// Reads both lists (fly::load_apps calls it with the Start menu's shortcuts).
pub(crate) fn load_recent(apps: &[(String, Vec<u16>)]) {
    let now = std::time::SystemTime::now();
    let age = |p: &std::path::Path, made: bool| {
        let m = std::fs::metadata(p).ok()?;
        now.duration_since(if made { m.created().ok()? } else { m.modified().ok()? }).ok()
    };
    // documents only: a name with an extension before ".lnk" (folders and drives have none)
    let mut files: Vec<(std::time::Duration, String, Vec<u16>)> = Vec::new();
    if let Some(dir) = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Recent")) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                continue;
            }
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let ext = std::path::Path::new(&name).extension().map(|x| x.len()).unwrap_or(0);
            if !(1..=5).contains(&ext) {
                continue;
            }
            if let Some(t) = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok()) {
                files.push((t, name, wide(&p.to_string_lossy())));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.truncate(8);
    *RECENT.lock().unwrap_or_else(|e| e.into_inner()) = files.into_iter().map(|f| (f.1, f.2)).collect();
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    let mut new: Vec<(std::time::Duration, Vec<u16>)> = apps
        .iter()
        .filter(|a| wstr(&a.1).to_lowercase().ends_with(".lnk"))
        .filter_map(|a| age(std::path::Path::new(&wstr(&a.1)), true).filter(|t| *t < week).map(|t| (t, a.1.clone())))
        .collect();
    new.sort_by(|a, b| a.0.cmp(&b.0));
    // a fresh Windows makes every shortcut at once: that is no news
    let list = if new.len() > 12 { Vec::new() } else { new.into_iter().take(3).map(|x| x.1).collect() };
    *ADDED.lock().unwrap_or_else(|e| e.into_inner()) = list;
}

/// Opens recent file `i` as the last paint drew it; false = no such file.
pub(super) unsafe fn open_recent(i: usize) -> bool {
    let d = drawn();
    let Some(f) = d.recent.get(i) else { return false };
    open(&f.1);
    true
}

// ---------------------------------------------------------------- the user card

/// The user card's rows: (code, glyph, label). Windows 7 has "Switch user" and "Log off" in its shut-down menu instead.
fn user_rows() -> Vec<(u8, &'static str, &'static str)> {
    vec![
        (0, "\u{E713}", t!("Изменить параметры учётной записи", "Change account settings", ja: "アカウント設定の変更", pt: "Alterar configurações da conta", zh: "更改帐户设置")),
        (1, "\u{E72E}", t!("Заблокировать", "Lock", ja: "ロック", pt: "Bloquear", zh: "锁定")),
        (3, "\u{E748}", t!("Сменить пользователя", "Switch user", ja: "ユーザーの切り替え", pt: "Trocar usuário", zh: "切换用户")),
        (2, "\u{E72B}", t!("Выход", "Sign out", ja: "サインアウト", pt: "Sair", zh: "注销")),
    ]
}

pub(super) fn toggle_user() {
    USERM.set(!USERM.get());
    POWER.set(false);
}

/// Pure decision: while the user card is open, a press point outside the card and not on its user anchor closes it and
/// swallows the release so nothing underneath (tiles, buttons) is triggered by that same click.
fn user_card_outside(open: bool, x: i32, y: i32, card: Option<RECT>, on_anchor: bool) -> bool {
    open && !on_anchor && card.is_none_or(|rc| !inside(rc, x, y))
}

/// Right-click outside the open user card closes it too (fly::start_context).
pub(super) fn dismiss_user_card_outside(x: i32, y: i32) {
    if user_card_outside(USERM.get(), x, y, USER_CARD_RC.get(), false) {
        USERM.set(false);
    }
}

/// The user card inside the panel, like the power card: account settings, lock, switch user, sign out. Opens above
/// `anchor` (below it when `down`). Push its rects last.
pub(super) unsafe fn user_card(dc: HDC, cx: &Ctx, f: &Fonts, anchor: RECT, down: bool) -> Vec<(RECT, Act)> {
    let rows = user_rows();
    let (rh, pad) = (sc(40), sc(6));
    SelectObject(dc, f.txt);
    let w = rows.iter().map(|r| text_size(dc, f.txt, r.2).0).max().unwrap_or(0) + sc(44 + 20) + pad * 2;
    let w = w.max(sc(220)).min(cx.w - sc(8));
    let h = rh * rows.len() as i32 + pad * 2;
    let left = anchor.left.min(cx.w - w - sc(4)).max(sc(4));
    let top = if down { anchor.bottom + sc(4) } else { anchor.top - h - sc(4) }.max(sc(4)).min(cx.h - h - sc(4));
    let card_rc = RECT { left, top, right: left + w, bottom: top + h };
    USER_CARD_RC.set(Some(card_rc));
    surface(dc, card_rc, card(), sc(8));
    let mut v = vec![(card_rc, Act::Nop)];
    for (i, (code, g, label)) in rows.iter().enumerate() {
        let rc = RECT { left: left + pad, top: top + pad + rh * i as i32, right: left + w - pad, bottom: top + pad + rh * (i as i32 + 1) };
        let a = Act::Model(M_USER + *code as u16);
        hover(dc, cx, a, rc, card(), sc(6));
        SelectObject(dc, f.glyph);
        text(dc, g, RECT { left: rc.left + sc(6), right: rc.left + sc(38), ..rc }, pal().text, DT_CENTER);
        SelectObject(dc, f.txt);
        text(dc, label, RECT { left: rc.left + sc(44), right: rc.right - sc(6), ..rc }, pal().text, DT_LEFT);
        v.push((rc, a));
    }
    v
}

/// A row of the user card; true = the panel closes.
unsafe fn user_act(code: u8) -> bool {
    USERM.set(false);
    match code {
        0 => open(&wide("ms-settings:yourinfo")),
        1 => {
            let _ = Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).creation_flags(NO_WINDOW).spawn();
        }
        2 => sign_out(),
        _ => switch_user(),
    }
    true
}

/// Signs the user out (Windows asks the open apps to close, as from its own Start).
pub(super) unsafe fn sign_out() {
    let _ = Command::new("shutdown.exe").args(["/l"]).creation_flags(NO_WINDOW).spawn();
}

/// The sign-in screen with this session kept (tsdiscon: not on every edition; then the lock screen, which offers the
/// other users too).
pub(super) unsafe fn switch_user() {
    if Command::new("tsdiscon.exe").creation_flags(NO_WINDOW).spawn().is_err() {
        let _ = Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).creation_flags(NO_WINDOW).spawn();
    }
}

// ---------------------------------------------------------------- opening and the item menu

/// What the last paint drew (a click opens what was on screen, even if the list changed since), else the data now.
unsafe fn drawn() -> Rc<Data> {
    PAINTED.with_borrow(|p| p.clone()).unwrap_or_else(|| Data::now())
}

unsafe fn open_app(app: &(String, Vec<u16>)) {
    if Data::path_of(app).starts_with("shell:") {
        bump_name(&app.0); // open_start_app() counts only .lnk files
    }
    crate::open_start_app(&app.1);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ItemOpen {
    Missing,
    Opened,
    Animating,
}

/// Opens the app `i` of `list` as the last paint drew it. Only a home-screen tile in the 8.1 model can defer that same
/// launch for its expand / vertical-turn animation; search results and Apps rows always open immediately.
pub(super) unsafe fn request_item(list: u8, i: usize, rect: RECT) -> ItemOpen {
    if item_launching() {
        return ItemOpen::Missing; // a tap during the 8.1 launch transition never launches a second app
    }
    if group_pick_active() {
        if list == LIST_PINNED {
            group_pick_toggle_index(i);
        }
        return ItemOpen::Missing; // picker consumes the tap: never launch the app
    }
    if list == LIST_PINNED && matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) {
        let ctrl = GetKeyState(0x11) < 0; // VK_CONTROL
        let sel_active = if MODEL.get() == StartMenu::Win10 { super::start10::sel_count() > 0 } else { super::start11::sel_count() > 0 };
        if ctrl || sel_active {
            let d = drawn();
            if let Some(app) = d.item(list, i) {
                let p = Data::path_of(app);
                if MODEL.get() == StartMenu::Win10 {
                    super::start10::sel_toggle(&p);
                } else {
                    super::start11::sel_toggle(&p);
                }
            }
            return ItemOpen::Missing;
        }
    }
    let d = drawn();
    let Some(app) = d.item(list, i).cloned() else { return ItemOpen::Missing };
    if model() == StartMenu::Win81
        && VIEW.get() == View::Home
        && d.query.is_empty()
        && matches!(list, LIST_PINNED | LIST_USED)
        && start_opt("launch-animation")
        && crate::charms::settings::tiles_flags().launch_anim
        && !i18n::style::reduce_motion()
        && super::start81::animate_item(&app, Act::Item(list, i), rect)
    {
        return ItemOpen::Animating;
    }
    open_app(&app);
    ItemOpen::Opened
}

/// True once the 8.1 animation has completed and its app has been handed to the ordinary Start launcher.
pub(super) unsafe fn finish_animated_item() -> bool {
    let Some(app) = super::start81::take_finished_item() else { return false };
    open_app(&app);
    true
}

pub(super) fn item_launching() -> bool {
    model() == StartMenu::Win81 && super::start81::item_launching()
}

/// Right-click menu of a Start app: open, open as administrator, file location, pin / unpin, and for a pinned app in the
/// tile models its tile size. true = the panel should close.
pub(super) unsafe fn item_menu(hw: HWND, list: u8, i: usize, x: i32, y: i32) -> bool {
    use winrust_common::menu::{Menu, At, Pick}; use crate::xstart::ctx_popup as popup;
    PRESS.set(None); // the menu takes the button-up of any press
    cancel_tile_drag();
    LIFT.set(None);
    let d = drawn();
    let Some(app) = d.item(list, i).cloned() else { return false };
    let path = Data::path_of(&app);
    let desktop = list == LIST_DESKTOP;
    let pin_path = if desktop { DESKTOP_PIN_PATH } else { &path };
    let file = !desktop && !path.starts_with("shell:") && !path.starts_with("winrust:"); // Store/internal apps have no file to run elevated or to show in a folder
    let tb_ok = file && {
        let l = path.to_ascii_lowercase();
        l.ends_with(".exe") || l.ends_with(".lnk")
    };
    let tb_pinned = tb_ok && crate::taskbar_pin_active(&path);
    let can_uninstall = !desktop && !path.starts_with("winrust:");
    let pinned = start_pinned(pin_path);
    let tiles = matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win81) && pinned;
    let mut m = Menu::new();
    m.item(1, "", t!("Открыть", "Open", ja: "開く", pt: "Abrir", zh: "打开"));
    if file {
        m.item(2, "", t!("Запуск от имени администратора", "Run as administrator", ja: "管理者として実行", pt: "Executar como administrador", zh: "以管理员身份运行"));
        m.item(3, "", t!("Расположение файла", "Open file location", ja: "ファイルの場所を開く", pt: "Abrir local do arquivo", zh: "打开文件所在位置"));
    }
    let pin_label = if pinned { t!("Открепить от начального экрана", "Unpin from Start", ja: "スタートからピン留めを外す", pt: "Desafixar do Iniciar", zh: "从“开始”屏幕取消固定") } else { t!("Закрепить на начальном экране", "Pin to Start", ja: "スタートにピン留めする", pt: "Fixar no Iniciar", zh: "固定到“开始”屏幕") };
    m.item(4, "", pin_label);
    if tb_ok {
        let tb_label = if tb_pinned { t!("Открепить от панели задач", "Unpin from taskbar", ja: "タスク バーからピン留めを外す", pt: "Desafixar da barra de tarefas", zh: "从任务栏取消固定") } else { t!("Закрепить на панели задач", "Pin to taskbar", ja: "タスク バーにピン留めする", pt: "Fixar na barra de tarefas", zh: "固定到任务栏") };
        m.item(5, "", tb_label);
    }
    if can_uninstall {
        m.item(6, "", t!("Удалить", "Uninstall", ja: "アンインストール", pt: "Desinstalar", zh: "卸载"));
    }
    if tiles {
        let mut sub = Menu::new();
        let now = tile_size(&path);
        for (k, s) in TILE_SIZES.iter().enumerate() {
            sub.item(10 + k as u32, "", s.label()).radio(*s == now);
        }
        m.submenu("", t!("Изменить размер", "Resize", ja: "サイズ変更", pt: "Redimensionar", zh: "调整大小"), sub);
        if !desktop {
            if let Some(label) = super::livetile::menu_label(&app) {
                m.item(20, "", label); // live tile off / on (only for apps that have live content)
            }
            let mut csub = Menu::new();
            csub.item(22, "", t!("Сейчас играет (Now Playing)", "Now Playing", ja: "再生中", pt: "Reproduzindo agora", zh: "正在播放"));
            csub.item(23, "", t!("Галерея изображений (Pictures)", "Pictures gallery", ja: "ピクチャ ギャラリー", pt: "Galeria de imagens", zh: "图片库"));
            csub.item(240, "", t!("Часы и дата", "Clock & Date", ja: "時計と日付", pt: "Relógio e Data", zh: "时钟与日期"));
            csub.item(241, "", t!("Календарь", "Calendar", ja: "カレンダー", pt: "Calendário", zh: "日历"));
            csub.item(242, "", t!("Монитор системы (CPU / RAM)", "System Monitor (CPU / RAM)", ja: "システム モニター", pt: "Monitor do Sistema", zh: "系统监视器"));
            csub.item(243, "", t!("Батарея и питание", "Battery & Power", ja: "バッテリーと電源", pt: "Bateria e Energia", zh: "电池与电源"));
            csub.item(244, "", t!("Место на диске (C:)", "Storage Space (C:)", ja: "ストレージ容量 (C:)", pt: "Espaço em Disco (C:)", zh: "存储空间 (C:)"));
            csub.item(245, "", t!("Заметка / список…", "Quick Note / Checklist...", ja: "クイック メモ...", pt: "Nota Rápida...", zh: "快速笔记..."));
            csub.item(246, "", t!("Сеть / Wi-Fi", "Network / Wi-Fi", ja: "ネットワーク / Wi-Fi", pt: "Rede / Wi-Fi", zh: "网络 / Wi-Fi"));
            if super::livetile::has_custom_feed(&path) {
                csub.item(24, "", t!("Сбросить пользовательскую плитку", "Clear custom live tile", ja: "カスタム ライブ タイルを解除", pt: "Limpar bloco dinâmico", zh: "清除自定义动态磁贴"));
            }
            m.submenu("", t!("Своя динамическая плитка", "Custom live tile", ja: "カスタム ライブ タイル", pt: "Bloco dinâmico personalizado", zh: "自定义动态磁贴"), csub);
        }
    }
    if !desktop {
        m.item(230, "", t!("Изменить значок плитки…", "Change tile icon...", ja: "タイル アイコンを変更...", pt: "Alterar ícone do bloco...", zh: "更改磁贴图标..."));
        if super::custom::has_override(&path) {
            m.item(231, "", t!("Сбросить значок плитки", "Reset tile icon", ja: "タイル アイコンをリセット", pt: "Redefinir ícone do bloco", zh: "重置磁贴图标"));
        }
    }
    if list == LIST_PINNED && matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) {
        let is10 = MODEL.get() == StartMenu::Win10;
        let is_sel = if is10 { super::start10::sel_has(&path) } else { super::start11::sel_has(&path) };
        let sel_n = if is10 { super::start10::sel_count() } else { super::start11::sel_count() };
        m.item(25, "", if is_sel { t!("Снять выделение плитки", "Deselect tile") } else { t!("Выбрать плитку", "Select tile") });
        if sel_n >= 2 {
            if is10 {
                m.item(26, "", &format!("{} ({sel_n})", t!("Новая группа из выбранных", "New group from selected")));
            }
            m.item(27, "", &format!("{} ({sel_n})", t!("Открепить выбранные", "Unpin selected")));
            m.item(28, "", &format!("{} ({sel_n})", t!("Закрепить выбранные на панели задач", "Pin selected to taskbar")));
            m.item(29, "", t!("Снять выделение", "Clear selection"));
        }
    }
    if MODEL.get() == StartMenu::Win11 && list == LIST_PINNED {
        let folders = super::start11::folder_names();
        if !folders.is_empty() {
            let mut sub = Menu::new();
            for (fi, fname) in folders.iter().enumerate().take(200) {
                sub.item(30 + fi as u32, "", fname);
            }
            m.submenu("", t!("Добавить в папку", "Add to folder", ja: "フォルダーに追加", pt: "Adicionar à pasta", zh: "添加到文件夹"), sub);
        }
        if super::start11::in_folder(&pin_path) {
            m.item(21, "", t!("Убрать из папки", "Remove from folder", ja: "フォルダーから削除", pt: "Remover da pasta", zh: "从文件夹中移除"));
        }
    }
    let mut pt = POINT { x, y };
    ClientToScreen(hw, &mut pt);
    // The full-screen Start must not repaint over its owned context menu while the popup's nested loop runs.
    KillTimer(hw, 1);
    KillTimer(hw, 3);
    let picked = popup(hw, m, At::Point(pt.x, pt.y));
    SetTimer(hw, 1, 1000, None);
    SetTimer(hw, 3, 16, None);
    match picked {
        Pick::Item(1) => {
            if desktop {
                super::start81::desktop_open();
                true
            } else {
                open_app(&app); // the app the menu was for (the list may have changed while it was open)
                true
            }
        }
        Pick::Item(2) if file => {
            let _ = winrust_common::launch::run_as_admin(null_mut(), std::path::Path::new(&path), None, None);
            true
        }
        Pick::Item(3) if file => {
            winrust_common::reveal(&path);
            true
        }
        Pick::Item(4) => {
            if pinned {
                group_forget(&path);
                if super::start10::sel_has(&path) { super::start10::sel_toggle(&path); }
                if super::start11::sel_has(&path) { super::start11::sel_toggle(&path); }
            }
            start_toggle(pin_path);
            false // stay open: the list just changed
        }
        Pick::Item(5) if tb_ok => {
            if tb_pinned {
                crate::taskbar_unpin_path(&path);
            } else {
                crate::taskbar_pin_path(&path);
            }
            false
        }
        Pick::Item(6) if can_uninstall => {
            if path.to_ascii_lowercase().starts_with("shell:") {
                winrust_common::settings::open("ms-settings:appsfeatures");
            } else {
                let _ = winrust_common::launch::program("appwiz.cpl");
            }
            true
        }
        Pick::Item(id) if (10..=13).contains(&id) => {
            resize_tile(&path, TILE_SIZES[(id - 10) as usize]);
            false
        }
        Pick::Item(20) if !desktop => {
            super::livetile::toggle(&path);
            false
        }
        Pick::Item(22) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=nowplaying"));
            false
        }
        Pick::Item(240) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=clock"));
            false
        }
        Pick::Item(241) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=calendar"));
            false
        }
        Pick::Item(242) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=sysmon"));
            false
        }
        Pick::Item(243) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=battery"));
            false
        }
        Pick::Item(244) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=storage"));
            false
        }
        Pick::Item(245) if !desktop => {
            if let winrust_common::pick::Picked::File(p) = winrust_common::pick::open_file(hw, "Note / Checklist", &[("Text & Markdown", "*.txt;*.md"), ("All files", "*.*")]) {
                super::livetile::set_custom_feed(&path, Some(&format!("notes={}", p.display())));
            }
            false
        }
        Pick::Item(246) if !desktop => {
            super::livetile::set_custom_feed(&path, Some("builtin=network"));
            false
        }
        Pick::Item(23) if !desktop => {
            let pics = std::env::var_os("USERPROFILE")
                .map(|u| std::path::PathBuf::from(u).join("Pictures").to_string_lossy().into_owned())
                .unwrap_or_default();
            if !pics.is_empty() {
                super::livetile::set_custom_feed(&path, Some(&format!("gallery={pics}")));
            }
            false
        }
        Pick::Item(24) if !desktop => {
            super::livetile::set_custom_feed(&path, None);
            false
        }
        Pick::Item(21) if MODEL.get() == StartMenu::Win11 => {
            super::start11::remove_path_from_folder(&pin_path);
            false
        }
        Pick::Item(id) if MODEL.get() == StartMenu::Win11 && (30..230).contains(&id) => {
            super::start11::add_pin_to_folder((id - 30) as usize, &pin_path);
            false
        }
        Pick::Item(230) if !desktop => {
            let types = [("Icons & Images (*.ico;*.png;*.jpg;*.bmp;*.exe)", "*.ico;*.png;*.jpg;*.bmp;*.exe"), ("All files (*.*)", "*.*")];
            if let winrust_common::pick::Picked::File(p) = winrust_common::pick::open_file(hw, t!("Значок плитки", "Tile icon"), &types) {
                super::custom::set_icon(&path, Some(&p.to_string_lossy()));
                evict_icon(&path);
            }
            false
        }
        Pick::Item(231) if !desktop => {
            super::custom::clear(&path);
            evict_icon(&path);
            false
        }
        Pick::Item(25) if list == LIST_PINNED && matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) => {
            if MODEL.get() == StartMenu::Win10 { super::start10::sel_toggle(&path); } else { super::start11::sel_toggle(&path); }
            false
        }
        Pick::Item(26) if MODEL.get() == StartMenu::Win10 => {
            let sel = super::start10::sel_list();
            if !sel.is_empty() {
                let _ = move_pins_to_new_group(&sel);
                super::start10::sel_clear();
            }
            false
        }
        Pick::Item(27) if matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) => {
            let sel = if MODEL.get() == StartMenu::Win10 { super::start10::sel_list() } else { super::start11::sel_list() };
            for p in sel {
                group_forget(&p);
                if start_pinned(&p) {
                    start_toggle(&p);
                }
            }
            if MODEL.get() == StartMenu::Win10 { super::start10::sel_clear(); } else { super::start11::sel_clear(); }
            false
        }
        Pick::Item(28) if matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) => {
            let sel = if MODEL.get() == StartMenu::Win10 { super::start10::sel_list() } else { super::start11::sel_list() };
            for p in sel {
                let l = p.to_ascii_lowercase();
                if !l.starts_with("shell:") && !l.starts_with("winrust:") && (l.ends_with(".exe") || l.ends_with(".lnk")) {
                    crate::taskbar_pin_path(&p);
                }
            }
            if MODEL.get() == StartMenu::Win10 { super::start10::sel_clear(); } else { super::start11::sel_clear(); }
            false
        }
        Pick::Item(29) if matches!(MODEL.get(), StartMenu::Win10 | StartMenu::Win11) => {
            if MODEL.get() == StartMenu::Win10 { super::start10::sel_clear(); } else { super::start11::sel_clear(); }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn hover_fade_partial_repaint_waits_for_all_other_motion_and_work() {
        assert!(fade_partial_ok(false, false, false, false, false, false));
        for which in 0..6 {
            let (a, b, c, d, e, f) = match which {
                0 => (true, false, false, false, false, false),
                1 => (false, true, false, false, false, false),
                2 => (false, false, true, false, false, false),
                3 => (false, false, false, true, false, false),
                4 => (false, false, false, false, true, false),
                _ => (false, false, false, false, false, true),
            };
            assert!(!fade_partial_ok(a, b, c, d, e, f), "case {which}");
        }
    }
    use super::*;

    #[test]
    fn letters() {
        assert_eq!(letter_of("notepad"), 'N');
        assert_eq!(letter_of("  7-Zip"), '#');
        assert_eq!(letter_of("Блокнот"), 'Б');
        assert_eq!(letter_of(""), '#');
    }


    #[test]
    fn alphabet_uses_painted_letters_and_ignores_disabled_cells() {
        let letters = alphabet_letters(['#', 'A', 'A', '界', '界']);
        assert_eq!(letters.len(), 28);
        assert_eq!(letters[0..3], [('#', true), ('A', true), ('B', false)]);
        assert_eq!(letters[27], ('界', true));

        FOCUS.set(17);
        open_alphabet();
        ALPHABET.with_borrow_mut(|state| state.as_mut().unwrap().letters = letters);
        assert_eq!(choose_letter(A_LETTER + 2), None);
        assert!(alphabet_open());
        assert_eq!(choose_letter(A_LETTER + 27), Some('界'));
        assert!(!alphabet_open());
        assert_eq!(FOCUS.get(), 17);

        open_alphabet();
        assert!(escape());
        assert!(!alphabet_open());
    }

    fn held_release(model: StartMenu, action: Act) -> Option<Released> {
        MODEL.set(model);
        VIEW.set(View::Home);
        QUERY.with_borrow_mut(|query| query.clear());
        ALPHABET.set(None);
        AREAS.with_borrow_mut(|areas| areas.clear());
        RECTS.set(vec![(RECT { left: 10, top: 10, right: 110, bottom: 110 }, action)]);
        CLIENT.set((800, 600));
        PRESS.set(None);
        LIFT.set(None);
        press(40, 40, true);
        assert!(hold());
        release(40, 40)
    }

    #[test]
    fn touch_hold_opens_every_app_list_menu() {
        for list in [LIST_ALL, LIST_PINNED, LIST_USED, LIST_RESULTS, LIST_ADDED] {
            let action = Act::Item(list, 0);
            match held_release(StartMenu::Win11, action) {
                Some(Released::Menu(Act::Item(got, 0))) => assert_eq!(got, list),
                _ => panic!("list {list} did not turn a stationary touch hold into its menu"),
            }
        }
    }

    #[test]
    fn touch_hold_and_release_opens_an_unmoved_pinned_tile_menu() {
        match held_release(StartMenu::Win10, Act::Item(LIST_PINNED, 0)) {
            Some(Released::Menu(Act::Item(LIST_PINNED, 0))) => {}
            _ => panic!("Win10: an unmoved pinned tile did not open its menu"),
        }
    }

    #[test]
    fn win81_touch_hold_selects_into_bottom_appbar_and_release_keeps_it_open() {
        assert!(win81_hold_opens_bar(StartMenu::Win81, false, true));
        assert!(!win81_hold_opens_bar(StartMenu::Win81, true, true), "Personalize pane never opens the item app bar");
        assert!(!win81_hold_opens_bar(StartMenu::Win10, false, true), "Win10 keeps its legacy hold menu");
        assert!(win81_hold_opens_bar(StartMenu::Win81, false, false) == false, "non-item actions are excluded by caller");

        MODEL.set(StartMenu::Win81);
        VIEW.set(View::Home);
        QUERY.with_borrow_mut(|q| q.clear());
        ALPHABET.set(None);
        AREAS.with_borrow_mut(|areas| areas.clear());
        RECTS.set(vec![(RECT { left: 10, top: 10, right: 110, bottom: 110 }, Act::Desktop)]);
        CLIENT.set((800, 600));
        PRESS.set(None);
        LIFT.set(None);
        press(40, 40, true);
        assert!(press_is_touch());
        // Compatibility mouse-move without MK_LBUTTON (the on-device failure) never cancels a touch press.
        assert_eq!(mouse_move_press_action(true, press_is_touch(), false), 0);
        assert_eq!(mouse_move_press_action(false, true, false), 0);
        assert_eq!(mouse_move_press_action(false, false, false), 1, "mouse press missing button-up still cancels");
        assert_eq!(mouse_move_press_action(false, false, true), 2, "mouse press with button held still drags");

        assert!(hold());
        assert!(super::start81::appbar_open(), "hold opens the bottom app bar immediately while finger is down");
        match release(40, 40) {
            Some(Released::BarHoldDone) => {}
            _ => panic!("release after 8.1 bar-hold must return BarHoldDone (no toggle, no outside-tap clear)"),
        }
        assert!(super::start81::appbar_open(), "bottom app bar stays open after finger release");
        assert!(super::start81::escape(), "escape clears selection/app bar cleanly after test");
        assert!(!super::start81::appbar_open());
        PRESS.set(None);
        MODEL.set(StartMenu::Win11);
    }

    #[test]
    fn wheel_scrolls_areas_never_view_and_flings_scale() {
        use winrust_common::scroll::fling_destination;
        assert_eq!(pan_offset_at(0, 200, 0, 170.0), 0);
        assert_eq!(pan_offset_at(0, 200, 170, 170.0), 200);
        assert_eq!(pan_offset_at(0, 200, 999, 170.0), 200);
        assert_eq!(wheel_target(0, None, -120, false, 1000), wheel_step_px(120));
        assert_eq!(wheel_target(0, None, 120, false, 1000), 0, "clamped at start");
        assert_eq!(wheel_target(500, None, 120, true, 1000), 500 + wheel_step_px(120), "hwheel right increases offset");
        // Fling: fresh brisk velocity glides 1.2*360 px; sample-age decay reduces it; >140 ms rest never flings.
        let f = fling_destination(100, 1.2, 0, 0, 2000, 1000.0, 6.0).unwrap();
        let a = fling_destination(100, 1.2, 100, 0, 2000, 1000.0, 6.0).unwrap();
        assert!(f.0 - 100 > 0 && f.0 - 100 < 1000);
        assert!(a.0 > 100 && a.0 < f.0);
        assert!(fling_destination(100, 2.0, 200, 0, 2000, 1000.0, 6.0).is_none());
        assert_eq!(fling_destination(50, -20.0, 0, 0, 2000, 1000.0, 6.0).unwrap().0, 0);
        assert!(can_drag_lift_after_bar_hold(StartMenu::Win81, true, true, 30, 0, 20));
        assert!(!can_drag_lift_after_bar_hold(StartMenu::Win81, true, true, 10, 0, 20));
        assert!(!can_drag_lift_after_bar_hold(StartMenu::Win10, true, true, 50, 0, 20));
        assert!(!can_drag_lift_after_bar_hold(StartMenu::Win81, false, true, 50, 0, 20));
    }

    #[test]
    fn win81_bar_hold_drag_lifts_and_release_keeps_appbar_without_menu() {
        MODEL.set(StartMenu::Win81);
        VIEW.set(View::Home);
        QUERY.with_borrow_mut(|q| q.clear());
        ALPHABET.set(None);
        PANS.set([None; AREAS_MAX as usize]);
        AREAS.with_borrow_mut(|areas| areas.clear());
        AREAS.with_borrow_mut(|areas| areas.push(Area { id: 0, rc: RECT { left: 0, top: 0, right: 800, bottom: 600 }, max: 1200, horizontal: true }));
        RECTS.set(vec![(RECT { left: 10, top: 10, right: 130, bottom: 130 }, Act::Desktop)]);
        CLIENT.set((800, 600));
        PRESS.set(None);
        LIFT.set(None);
        press(40, 40, true);
        assert!(hold());
        assert!(super::start81::appbar_open());
        // Finger drags a pinned tile that sits under the hold point: hit() now resolves the pinned tile for lifting.
        RECTS.set(vec![(RECT { left: 10, top: 10, right: 130, bottom: 130 }, Act::Item(LIST_PINNED, 0))]);
        assert_eq!(hit(40, 40).map(|(_, a)| a), Some(Act::Item(LIST_PINNED, 0)), "hit() must find pinned tile 0");
        let s = stray_px(true);
        assert!(drag(40 + s + 12, 40), "drag past stray after bar hold must start moving the lifted tile");
        let l = LIFT.get().expect("tile lifted after hold-bar drag");
        assert_eq!(l.k, 0);
        assert!(l.moved, "pointer moved from origin so lift counts as moved");
        // Drop the moved flag in this unit test so release does not persist test pins/positions to ProgramData.
        LIFT.set(Some(Lift { moved: false, ..l }));
        match release(40 + s + 12, 40) {
            Some(Released::BarHoldDone) => {}
            _ => panic!("release after bar-hold tile drag must return BarHoldDone"),
        }
        assert!(LIFT.get().is_none());
        assert!(super::start81::appbar_open(), "app bar still open after moving tile");
        assert!(super::start81::escape());
        assert!(!super::start81::appbar_open());
        PRESS.set(None);
        MODEL.set(StartMenu::Win11);
    }

    #[test]
    fn group_move_plan_moves_across_groups_even_with_unmaterialized_groups() {
        use super::*;
        let titles = vec!["Pinned".to_string(), "Games".to_string(), "Work".to_string()];
        // groups [0,0,1,1,2,2], move pin 0 (group 0) to end of group 2
        let g = vec![0, 0, 1, 1, 2, 2];
        let (j, ng, nt) = group_move_plan(&g, &titles, 0, 2, usize::MAX).unwrap();
        assert_eq!(j, 5);
        assert_eq!(ng, vec![0, 1, 1, 2, 2, 2]);
        assert_eq!(nt, titles);

        // emptying group 0 (k=0 is sole member of group 0) and moving into group 2 compacts ordinals to 0..1
        let g2 = vec![0, 1, 1, 2];
        let (j2, ng2, nt2) = group_move_plan(&g2, &titles, 0, 2, usize::MAX).unwrap();
        assert_eq!(j2, 3);
        assert_eq!(ng2, vec![0, 0, 1, 1]);
        assert_eq!(nt2, vec!["Games".to_string(), "Work".to_string()]);

        // moving the sole member onto its own group is a no-op
        assert!(group_move_plan(&g2, &titles, 0, 0, usize::MAX).is_none());
    }

    #[test]
    fn remove_group_plan_moves_tiles_to_pinned_or_unpins_and_remaps_positions() {
        use super::*;
        let g = vec![0, 0, 1, 1, 2];
        let titles = vec!["Pinned".into(), "Games".into(), "Work".into()];
        // remove group 1 keeping tiles -> group 0 gets them, groups compact to 2 runs
        let p = remove_group_plan(&g, &titles, 1, false).unwrap();
        assert_eq!(p.keep_old, vec![0, 1, 2, 3, 4]);
        assert_eq!(p.new_g, vec![0, 0, 0, 0, 1]);
        assert_eq!(p.new_titles, vec!["Pinned".to_string(), "Work".to_string()]);

        // remove group 1 with tiles -> its two pins are unpinned, others keep order and group 2 compacts to 1
        let p2 = remove_group_plan(&g, &titles, 1, true).unwrap();
        assert_eq!(p2.keep_old, vec![0, 1, 4]);
        assert_eq!(p2.new_g, vec![0, 0, 1]);
        assert_eq!(p2.new_titles, vec!["Pinned".to_string(), "Work".to_string()]);

        // remove group 0 keeping tiles -> tiles merge into the next group (new first group)
        let p0 = remove_group_plan(&g, &titles, 0, false).unwrap();
        assert_eq!(p0.keep_old.len(), 5);
        assert_eq!(p0.new_g, vec![0, 0, 0, 0, 1]);
        assert_eq!(p0.new_titles, vec!["Games".to_string(), "Work".to_string()]);

        // POSITIONS remapping drops unpinned paths and shifts group ordinals of survivors
        let mut pos = HashMap::new();
        pos.insert("a".to_string(), (0usize, 2, 2));
        pos.insert("c".to_string(), (1usize, 4, 0));
        pos.insert("e".to_string(), (2usize, 6, 4));
        let paths: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        let rem = remap_positions_for_order(&pos, &paths, &g, &p2.keep_old, &p2.new_g);
        assert_eq!(rem.len(), 2);
        assert_eq!(rem.get("a"), Some(&(0, 2, 2)));
        assert_eq!(rem.get("e"), Some(&(1, 6, 4)), "group 2 compacted to ordinal 1");
    }

    #[test]
    fn group_pick_plan_groups_selected_pins_at_end_and_user_card_outside_rule() {
        use super::*;
        let paths: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        let g = vec![0, 0, 1, 1, 1];
        let titles = vec!["Pinned".into(), "Games".into()];
        let picked = vec!["E".to_string(), "b".to_string(), "B".to_string()];
        let (order, ng, nt) = group_pick_plan(&paths, &g, &titles, &picked).unwrap();
        assert_eq!(order, vec![0, 2, 3, 1, 4], "dedup, case-insensitive, original order inside group");
        assert_eq!(ng, vec![0, 1, 1, 2, 2]);
        assert_eq!(nt.len(), 3);
        assert_eq!(nt[2], "");

        let card = Some(RECT { left: 10, top: 10, right: 200, bottom: 150 });
        assert!(user_card_outside(true, 500, 500, card, false), "outside click dismisses and is swallowed");
        assert!(!user_card_outside(true, 50, 50, card, false), "inside card keeps it open");
        assert!(!user_card_outside(true, 500, 500, card, true), "anchor toggles itself via toggle_user");
        assert!(!user_card_outside(false, 500, 500, card, false));
    }

    #[test]
    fn empty_space_menu_rule_matches_home_8_1_and_10() {
        use super::*;
        assert!(empty_space_context_ok(StartMenu::Win10, View::Home, true, false));
        assert!(empty_space_context_ok(StartMenu::Win81, View::Home, true, false));
        assert!(!empty_space_context_ok(StartMenu::Win11, View::Home, true, false));
        assert!(!empty_space_context_ok(StartMenu::Win10, View::AllApps, true, false));
        assert!(!empty_space_context_ok(StartMenu::Win10, View::Home, false, false));
        assert!(!empty_space_context_ok(StartMenu::Win81, View::Home, true, true));
    }

    #[test]
    fn free_tile_position_file_is_versioned_bounded_and_case_insensitive() {
        let parsed = parse_positions(concat!(
            "1\n",
            "2\t7\t3\tC:\\Apps\\One.EXE\n",
            "bad\t8\t4\tC:\\Apps\\Bad.exe\n",
            "0\t-1\t0\tC:\\Apps\\Negative.exe\n",
            "0\t1025\t0\tC:\\Apps\\Far.exe\n",
            "0\t0\t16\tC:\\Apps\\Low.exe\n",
            "0\t0\t0\t\n",
        ));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed.get("c:\\apps\\one.exe"), Some(&(2, 7, 3)));
        assert!(parse_positions("0\n0\t1\t1\tC:\\Apps\\Old.exe\n").is_empty(), "an old layout is not reinterpreted");
        assert!(parse_positions("2\n0\t1\t1\tC:\\Apps\\Future.exe\n").is_empty(), "an unknown layout is not reinterpreted");
    }

    #[test]
    fn tile_cells() {
        assert_eq!(TileSize::Medium.cells(), (2, 2));
        assert_eq!(TileSize::Wide.cells(), (4, 2));
    }
}
