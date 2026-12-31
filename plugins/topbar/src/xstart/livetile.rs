//! topbar: live tiles of the Windows 10 and 8.1 Start models (start.rs::tile calls this file; tiledata.rs reads and parses).
//!
//! Where the content comes from, in this order:
//!  1. Windows' own tile and badge notifications (wpndatabase.db, read-only through winsqlite3.dll; see tiledata.rs),
//!  2. the feed folder %APPDATA%\WinRust\tiles\ for mods and scripts (format: top of tiledata.rs),
//!  3. built-in faces: calendar apps show the weekday and the day, alarm / clock apps the time.
//! A read runs on a thread: begin() (Start opened) starts one, tick() (once a second while Start is open) starts the next
//! one at most every 60 s and only when the database, its WAL or the feed folder changed.
//!
//! Turning: tiles with more than one face turn every 6 to 8 s in three waves (every tile of one wave turns on the same
//! tick, so the screen is repainted for a short slide, not all the time). tick() starts a turn (returns true), the paint
//! slides the old face up and the new one in for 350 ms and keeps BUSY set only meanwhile. Nothing moves otherwise.
//! A tile whose live tile the user turned off keeps its icon and name (the badge stays); the off list is
//! topbar-start-live-off.txt (one lower-case path per line).
//! Pictures: only local files (ms-appdata:///local|roaming|temp of a tile notification, any local path of a feed file);
//! http(s) and ms-appx pictures and UNC paths are never fetched, the text of such a face is kept.
//! Per-pixel glass (fly.rs snapshot / matte): glass tiles are listed in start::take_glass_tiles(); the core drains the list
//! before matte() and keeps the tile fill see-through at the tile's alpha (code in the merge notes).
//! Written for WinRust RT (MIT OR Apache-2.0).
use super::start::*;
use super::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipCreateLineBrushFromRectI, GdipFillRectangle as GdipFillRectF, GpLineGradient, LinearGradientModeVertical, Rect as GpRect, WrapModeTileFlipXY,
    GdipCreateBitmapFromFile, GdipCreateBitmapFromHBITMAP, GdipCreateFromHDC, GdipCreateHBITMAPFromBitmap, GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePen, GdipDisposeImage,
    GdipDrawEllipse, GdipDrawImageRectRectI, GdipDrawLine, GdipDrawPolygon, GdipDrawRectangle, GdipFillEllipse, GdipFillPolygon2, GdipFillRectangle, GdipGetImageHeight, GdipGetImageThumbnail, GdipGetImageWidth,
    GdipSetCompositingQuality, GdipSetInterpolationMode, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GpBitmap, GpBrush, GpGraphics, GpImage, GpPen, GpSolidFill, CompositingQualityHighQuality, InterpolationModeHighQualityBicubic, PixelOffsetModeHalf, PointF, SmoothingModeAntiAlias, UnitPixel,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

#[path = "tiledata.rs"]
pub(super) mod tiledata;
use tiledata as td;

const TURN_MS: u64 = 520; // Metrology-inspired smooth slide/turn duration

/// True during the short slide of a live-tile wave turn (timer 2 then repaints fully rather than partial hover rects).
pub(super) fn turning_now() -> bool {
    if super::start::scroll_motion_active() {
        return false; // live faces hold still during finger pan / fling / wheel glide (Home keeps pixel reuse)
    }
    TURN_T0.get() != 0 && unsafe { now_ms() }.saturating_sub(TURN_T0.get()) < TURN_MS
}
const WAVES: usize = 5; // wave w turns every 6 + w seconds (0..4 s stagger when staggered_flips is on)

// ---------------------------------------------------------------- what was read

struct Pic {
    bmp: isize, // HBITMAP, at most 640 px on its long side
    w: i32,
    h: i32,
}

struct Live {
    apps: HashMap<String, Arc<td::AppTiles>>,
    pics: Vec<Pic>,
}

impl Drop for Live {
    fn drop(&mut self) {
        for p in &self.pics {
            unsafe { DeleteObject(p.bmp as _) };
        }
    }
}

static SHARED: Mutex<Option<Arc<Live>>> = Mutex::new(None);
static GEN: AtomicU32 = AtomicU32::new(0);
static READING: AtomicBool = AtomicBool::new(false);
static FRESH: AtomicBool = AtomicBool::new(false); // a read finished: tick() reports it
static LAST_SIG: Mutex<u64> = Mutex::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    None,
    Calendar,
    Clock,
    NowPlaying,
    SysMon,
    Battery,
    Storage,
    Network,
}

/// What one app shows (cached per path until a new read arrives).
pub(super) struct Entry {
    tiles: Option<Arc<td::AppTiles>>,
    kind: Kind,
    path: String, // lower case
    hash: u64,
    uwp: Option<String>, // resolved Store AUMID (live tile match + brand logo fallback); None for classic Win32 apps
}

pub(super) type Look = Arc<Entry>;

thread_local! {
    static LOCAL: RefCell<(u32, Option<Arc<Live>>)> = const { RefCell::new((0, None)) };
    static KEYS: RefCell<HashMap<Vec<u16>, Look>> = RefCell::new(HashMap::new());
    // Persistent across DB re-reads and warm Start opens: resolving .lnk AUMID does COM and must never run per frame.
    static AUMID_CACHE: RefCell<HashMap<(Vec<u16>, String), Option<String>>> = RefCell::new(HashMap::new());
    static APPS_CACHE: RefCell<Option<Vec<(String, String)>>> = RefCell::new(None);
    static SCALED: RefCell<Vec<((usize, i32, i32), isize)>> = const { RefCell::new(Vec::new()) }; // picture fitted to a tile
    static FONTS: RefCell<Vec<(i32, i32, bool, HFONT, i32)>> = const { RefCell::new(Vec::new()) };
    static OFF: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static TICKS: Cell<u32> = const { Cell::new(0) };
    static LAST_READ: Cell<u32> = const { Cell::new(0) };
    static MASK: Cell<u8> = const { Cell::new(0) }; // waves with a tile that has several faces
    static TURN_T0: Cell<u64> = const { Cell::new(0) };
    static BUILTIN: Cell<(bool, u32)> = const { Cell::new((false, 0)) }; // a clock / calendar face was drawn; its minute
    static WRAPS: RefCell<HashMap<(u64, i32, i32), i32>> = RefCell::new(HashMap::new()); // (text, font px, width) -> lines
    static BFACE: RefCell<HashMap<Kind, (u32, Arc<td::Face>)>> = RefCell::new(HashMap::new()); // per-kind dynamic face cache
    static OVER: Cell<bool> = const { Cell::new(false) }; // the last face is a picture (text is white)
    static PREV_CPU: Cell<(u64, u64, u64)> = const { Cell::new((0, 0, 0)) }; // (idle, kernel, user) for SysMon delta
    static CPU_PCT: Cell<u32> = const { Cell::new(0) };
    static TELEMETRY_STAMP: Cell<u32> = const { Cell::new(0) };
}

fn off_file() -> PathBuf {
    appdata_file("topbar-start-live-off.txt")
}

fn feed_dir() -> PathBuf {
    appdata_file("WinRust\\tiles")
}

fn fnv(w: &[u16]) -> u64 {
    w.iter().fold(0xcbf29ce484222325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x100000001b3))
}

/// The live data this thread works with (refreshed when a read finished; the per-path caches go with it).
fn live() -> Option<Arc<Live>> {
    let g = GEN.load(SeqCst);
    LOCAL.with_borrow_mut(|l| {
        if l.0 != g {
            let fresh = SHARED.lock().ok().and_then(|s| s.clone());
            *l = (g, fresh);
            KEYS.with_borrow_mut(|k| k.clear());
            WRAPS.with_borrow_mut(|w| w.clear());
            SCALED.with_borrow_mut(|s| {
                for e in s.drain(..) {
                    unsafe { DeleteObject(e.1 as _) };
                }
            });
        }
        l.1.clone()
    })
}

// ---------------------------------------------------------------- reading (thread)

fn stamp_of(p: &Path, h: &mut u64) {
    if let Ok(m) = std::fs::metadata(p) {
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64).unwrap_or(0);
        *h = (*h ^ t ^ m.len().rotate_left(17)).wrapping_mul(0x100000001b3);
    }
}

/// A number that changes when the database, its WAL or anything in the feed folder changed.
fn sources_sig() -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let db = td::db_path();
    stamp_of(&db, &mut h);
    stamp_of(&PathBuf::from(format!("{}-wal", db.display())), &mut h);
    stamp_of(&PathBuf::from(format!("{}-shm", db.display())), &mut h);
    let dir = feed_dir();
    stamp_of(&dir, &mut h);
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten().take(200) {
            stamp_of(&e.path(), &mut h);
        }
    }
    h
}

unsafe fn load_pic(path: &str) -> Option<Pic> {
    if std::fs::metadata(path).ok()?.len() > 12 << 20 {
        return None;
    }
    let w = wide(path);
    let mut bmp: *mut GpBitmap = null_mut();
    if GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) != 0 || bmp.is_null() {
        return None;
    }
    let (mut pw, mut ph) = (0u32, 0u32);
    GdipGetImageWidth(bmp as *mut GpImage, &mut pw);
    GdipGetImageHeight(bmp as *mut GpImage, &mut ph);
    let mut src = bmp;
    let mut thumb: *mut GpImage = null_mut();
    if pw.max(ph) > 640 && pw > 0 && ph > 0 {
        let s = 640.0 / pw.max(ph) as f32;
        let (tw, th) = (((pw as f32 * s) as u32).max(1), ((ph as f32 * s) as u32).max(1));
        if GdipGetImageThumbnail(bmp as *mut GpImage, tw, th, &mut thumb, 0, null_mut()) == 0 && !thumb.is_null() {
            src = thumb as *mut GpBitmap;
            (pw, ph) = (tw, th);
        }
    }
    let mut hbm: HBITMAP = null_mut();
    let st = GdipCreateHBITMAPFromBitmap(src, &mut hbm, 0xFF20_2020);
    if !thumb.is_null() {
        GdipDisposeImage(thumb);
    }
    GdipDisposeImage(bmp as *mut GpImage);
    if st != 0 || hbm.is_null() || pw == 0 || ph == 0 {
        return None;
    }
    Some(Pic { bmp: hbm as isize, w: pw as i32, h: ph as i32 })
}

fn read_all() {
    // the signature is computed here, on the thread (file metadata of the db, its WAL and the feed folder)
    let sig = sources_sig();
    let have = SHARED.lock().map(|s| s.is_some()).unwrap_or(false);
    if have && LAST_SIG.lock().map(|l| *l == sig).unwrap_or(false) {
        READING.store(false, SeqCst); // nothing changed since the last read: keep what is cached (pictures included)
        return;
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let mut apps: HashMap<String, td::AppTiles> = HashMap::new();
    let mut ok = true;
    // Query tile/badge separately from toast so high-volume toasts never crowd out persistent WinRT 8.1 tiles.
    match td::read_db(&td::db_path(), &["tile", "badge"]) {
        Ok(mut rows) => {
            if let Ok(trows) = td::read_db(&td::db_path(), &["toast"]) {
                rows.extend(trows.into_iter().take(500));
            }
            apps = td::build(&rows, td::now_filetime(), &local.join("Packages"));
        }
        Err(_) => {
            // busy / locked right now: keep what is shown and try again at the next read (the signature stays old)
            if have {
                READING.store(false, SeqCst);
                return;
            }
            ok = false;
        }
    }
    for (k, v) in td::read_feed_dir(&feed_dir()) {
        // Explicit user-configured custom live-tile feeds take precedence over wpndatabase.db.
        apps.insert(k, v);
    }
    let mut pics: Vec<Pic> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for t in apps.values_mut() {
        for faces in t.faces.iter_mut() {
            faces.retain_mut(|f| {
                if let Some(path) = f.image.as_ref().map(|i| i.path.clone()) {
                    let i = match known.get(&path) {
                        Some(&i) => i,
                        None => {
                            let i = match (pics.len() < 128).then(|| unsafe { load_pic(&path) }).flatten() {
                                Some(p) => {
                                    pics.push(p);
                                    pics.len() - 1
                                }
                                None => usize::MAX,
                            };
                            known.insert(path, i);
                            i
                        }
                    };
                    if i == usize::MAX {
                        f.image = None;
                    } else if let Some(im) = f.image.as_mut() {
                        im.idx = i;
                    }
                }
                f.image.is_some() || !f.lines.is_empty()
            });
        }
    }
    let live = Live { apps: apps.into_iter().map(|(k, v)| (k, Arc::new(v))).collect(), pics };
    if let Ok(mut s) = SHARED.lock() {
        *s = Some(Arc::new(live));
    }
    if ok {
        if let Ok(mut l) = LAST_SIG.lock() {
            *l = sig;
        }
    }
    GEN.fetch_add(1, SeqCst);
    FRESH.store(true, SeqCst);
    READING.store(false, SeqCst);
}

fn start_read() {
    if READING.swap(true, SeqCst) {
        return;
    }
    if std::thread::Builder::new().name("livetile".into()).spawn(read_all).is_err() {
        READING.store(false, SeqCst);
    }
}

// ---------------------------------------------------------------- the model's hooks

/// Start opened (tile models only): the off list, and a read on a thread unless nothing changed since the last one.
pub(super) fn begin() {
    let off = std::fs::read_to_string(off_file()).unwrap_or_default().lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
    OFF.set(off);
    LAST_READ.set(TICKS.get());
    MASK.set(0);
    BUILTIN.set((false, 0));
    TURN_T0.set(0);
    sample_telemetry();
    start_read();
}

/// A Start paint begins: the waves to turn and the clock / calendar to tick are the ones this paint draws (a tile
/// scrolled away, in another view or turned off no longer repaints the whole screen every second).
pub(super) fn paint_begin() {
    MASK.set(0);
    BUILTIN.set((false, 0));
}

/// Start closed: keep bounded SCALED (<= 24) and FONTS across warm opens so tiles don't re-decode or flicker.
pub(super) fn end() {
    SCALED.with_borrow_mut(|s| {
        while s.len() > 24 {
            let e = s.remove(0);
            unsafe { DeleteObject(e.1 as _) };
        }
    });
    WRAPS.with_borrow_mut(|w| {
        if w.len() > 256 {
            w.clear();
        }
    });
}

/// Clears cached live-tile faces and decoded data so tiles rebuild from fresh sources (Settings > Tiles > Clear personal
/// info from my tiles). Runtime-only user action; never called from unit tests. Off-list preferences are kept intact.
pub(crate) fn clear_personal_faces() {
    SCALED.with_borrow_mut(|s| {
        for e in s.drain(..) {
            unsafe { DeleteObject(e.1 as _) };
        }
    });
    FONTS.with_borrow_mut(|v| {
        for e in v.drain(..) {
            unsafe { DeleteObject(e.3 as _) };
        }
    });
    LOCAL.set((u32::MAX, None));
    KEYS.with_borrow_mut(|k| k.clear());
    WRAPS.with_borrow_mut(|w| w.clear());
    BFACE.with_borrow_mut(|b| b.clear());
    // This explicit privacy action is stronger than an ordinary close: drop retained pictures and metadata immediately.
    if let Ok(mut s) = SHARED.lock() {
        *s = None;
    }
    LAST_READ.set(0);
    if let Ok(mut s) = LAST_SIG.lock() {
        *s = 0;
    }
    start_read();
    super::invalidate_starts();
}

/// (period, first turn) in ticks of wave `w`; the first turn comes after 5 s at the earliest.
fn wave_cfg(w: usize) -> (u32, u32) {
    (6 + w as u32, 5 + w as u32)
}

/// Number of turns this wave has made at tick `t`, and whether it turns exactly at `t`.
fn turn_state(w: usize, t: u32) -> (usize, bool) {
    let (period, first) = wave_cfg(w);
    if t < first { (0, false) } else { (1 + ((t - first) / period) as usize, (t - first) % period == 0) }
}

/// Global opt-in setting for live tiles (`topbar-start-live.txt`, default ON = 1).
pub(super) fn global_enabled() -> bool {
    crate::options::opt(crate::Opt::StartLiveTiles) != 0
}

/// Once a second while Start is open. true = paint again: new content arrived, a wave of tiles turns, the minute of a
/// clock tile (or the day of a calendar tile) changed.
pub(super) fn tick() -> bool {
    if !global_enabled() {
        return false;
    }
    let t = TICKS.get() + 1;
    TICKS.set(t);
    if t % 5 == 0 {
        sample_telemetry();
    }
    let mut ch = FRESH.swap(false, SeqCst);
    if !READING.load(SeqCst) && t.saturating_sub(LAST_READ.get()) >= 60 {
        LAST_READ.set(t);
        start_read(); // the thread compares the signature and stops at once when nothing changed
    }
    let (seen, stamp) = BUILTIN.get();
    if seen && stamp != builtin_stamp_now() {
        ch = true;
    }
    let mask = MASK.get();
    let paused = super::start::scroll_motion_active();
    for w in 0..WAVES {
        if mask >> w & 1 == 1 && turn_state(w, t).1 {
            if !paused {
                TURN_T0.set(unsafe { now_ms() });
                ch = true;
            }
            break;
        }
    }
    ch
}

// ---------------------------------------------------------------- finding what an app shows

fn kind_of(name: &str) -> Kind {
    const CAL: [&str; 7] = ["calendar", "календар", "カレンダー", "calendário", "日历", "日曆", "calendario"];
    const CLK: [&str; 9] = ["alarms", "clock", "будильник", "часы", "アラーム", "時計", "relógio", "时钟", "闹钟"];
    if CAL.iter().any(|c| name.contains(c)) {
        Kind::Calendar
    } else if CLK.iter().any(|c| name.contains(c)) {
        Kind::Clock
    } else {
        Kind::None
    }
}

/// Canonicalize a candidate AUMID against the cached shell AppsFolder list (exact casing for GetPackagesByPackageFamily),
/// or accept it directly when it is a plausible Store id (used if AppsFolder enumeration was unavailable).
fn canonical_uwp_aumid(cand: &str, apps: &[(String, String)]) -> Option<String> {
    if let Some(c) = super::uwptile::match_apps_folder_aumid(cand, apps) {
        return Some(c);
    }
    super::uwptile::plausible_uwp_aumid(cand).then(|| cand.to_string())
}

fn cached_apps_folder() -> Vec<(String, String)> {
    APPS_CACHE.with_borrow_mut(|c| {
        if c.as_ref().is_none_or(|v| v.is_empty()) {
            let list = super::apps_folder();
            if !list.is_empty() {
                *c = Some(list);
            } else {
                return Vec::new();
            }
        }
        c.clone().unwrap_or_default()
    })
}

fn resolve_uwp_aumid(path_w: &[u16], name: &str) -> Option<String> {
    let end = path_w.iter().position(|&c| c == 0).unwrap_or(path_w.len());
    let path = String::from_utf16_lossy(&path_w[..end]);
    if let Some(a) = super::uwptile::appsfolder_aumid(&path) {
        return Some(a);
    }
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    let apps = cached_apps_folder();
    unsafe {
        let a = crate::lnk_aumid(path_w);
        if !a.is_empty() {
            if let Some(c) = canonical_uwp_aumid(&a, &apps) {
                return Some(c);
            }
        }
        if let Some(pa) = super::uwptile::lnk_aumid_pidl(path_w) {
            if let Some(c) = canonical_uwp_aumid(&pa, &apps) {
                return Some(c);
            }
        }
        if let Some(ma) = crate::msix_app_id(&path) {
            return Some(ma);
        }
    }
    // Last-resort exact name match against the shell's Store app list (same rule fly::load_apps uses to dedupe names).
    super::uwptile::match_apps_folder_name(super::uwptile::lnk_stem(&path), &apps)
        .or_else(|| super::uwptile::match_apps_folder_name(name, &apps))
}

/// Store AUMID for an app entry (see `resolve_uwp_aumid`). Bounded and cached per (path, name) across warm opens.
fn uwp_aumid_of(path_w: &[u16], name: &str) -> Option<String> {
    let key = (path_w.to_vec(), name.to_ascii_lowercase());
    if let Some(cached_aumid) = AUMID_CACHE.with_borrow(|m| m.get(&key).cloned()) {
        return cached_aumid;
    }
    let got = resolve_uwp_aumid(path_w, name);
    AUMID_CACHE.with_borrow_mut(|m| {
        if m.len() >= 512 {
            m.clear();
        }
        m.insert(key, got.clone());
    });
    got
}

/// What `app` shows, cached by path.
pub(super) fn lookup(app: &(String, Vec<u16>)) -> Look {
    let lv = live();
    if let Some(e) = KEYS.with_borrow(|k| k.get(&app.1).cloned()) {
        return e;
    }
    let uwp = uwp_aumid_of(&app.1, &app.0);
    let path = wstr(&app.1).to_lowercase();
    let name = app.0.to_lowercase();
    let mut tiles = None;
    if let Some(lv) = &lv {
        // Check explicit path first so user-assigned custom live tiles override wpndatabase.db for UWP/WinRT apps.
        let mut keys: Vec<String> = Vec::new();
        keys.push(path.clone());
        if let Some(u) = &uwp {
            keys.push(u.to_ascii_lowercase()); // wpndatabase NotificationHandler.PrimaryId is keyed by lower-case AUMID
        }
        if let Some(a) = path.strip_prefix("shell:appsfolder\\") {
            keys.push(a.to_string());
        }
        keys.push(name.clone());
        if let Some(stem) = Path::new(&path).file_stem().and_then(|s| s.to_str()) {
            keys.push(stem.to_string());
        }
        tiles = keys.iter().find_map(|k| lv.apps.get(k)).cloned();
        if tiles.is_none() {
            // WinRT 8.1 apps sometimes register NotificationHandler.PrimaryId under the bare package family
            // or a slightly different "!App" suffix. Match bare family first, or a single unambiguous
            // "family!*" entry (skipping multi-app packages like Mail+Calendar to avoid cross-contamination).
            if let Some(fam) = uwp.as_deref().map(td::family_of).filter(|f| !f.is_empty()) {
                let fam_lc = fam.to_ascii_lowercase();
                if let Some(v) = lv.apps.get(&fam_lc) {
                    tiles = Some(v.clone());
                } else {
                    let prefix = format!("{fam_lc}!");
                    let mut matches = lv.apps.iter().filter(|(k, _)| k.starts_with(&prefix));
                    if let (Some((_, v)), None) = (matches.next(), matches.next()) {
                        tiles = Some(v.clone());
                    }
                }
            }
        }
    }
    let kind = match tiles.as_ref().and_then(|t| t.builtin) {
        Some(td::Builtin::NowPlaying) => Kind::NowPlaying,
        Some(td::Builtin::Clock) => Kind::Clock,
        Some(td::Builtin::Calendar) => Kind::Calendar,
        Some(td::Builtin::SysMon) => Kind::SysMon,
        Some(td::Builtin::Battery) => Kind::Battery,
        Some(td::Builtin::Storage) => Kind::Storage,
        Some(td::Builtin::Network) => Kind::Network,
        None => kind_of(&name),
    };
    let e: Look = Arc::new(Entry { tiles, kind, path, hash: fnv(&app.1), uwp });
    KEYS.with_borrow_mut(|k| {
        if k.len() > 400 {
            k.clear();
        }
        k.insert(app.1.clone(), e.clone());
    });
    e
}

fn is_off(path: &str) -> bool {
    OFF.with_borrow(|o| o.contains(path))
}

fn size_index(sz: TileSize) -> Option<usize> {
    match sz {
        TileSize::Small => None,
        TileSize::Medium => Some(0),
        TileSize::Wide => Some(1),
        TileSize::Large => Some(2),
    }
}

impl Entry {
    pub(super) fn uwp_aumid(&self) -> Option<&str> { self.uwp.as_deref() }

    fn has_live(&self) -> bool {
        self.tiles.as_ref().is_some_and(|t| t.has_faces()) || self.kind != Kind::None
    }
    /// The tile at `size` draws a face (live tile on, the app has content for this size).
    pub(super) fn shows(&self, _app: &(String, Vec<u16>), sz: TileSize) -> bool {
        if !global_enabled() {
            return false;
        }
        let Some(si) = size_index(sz) else { return false };
        if is_off(&self.path) {
            return false;
        }
        match &self.tiles {
            Some(t) if t.has_faces() => !t.faces_for(si).is_empty(),
            _ => match self.kind {
                Kind::None => false,
                Kind::NowPlaying => now_playing_face().is_some(),
                Kind::Calendar | Kind::Clock | Kind::SysMon | Kind::Battery | Kind::Storage | Kind::Network => true,
            },
        }
    }
}

/// Tracks live-tile visibility (`MASK` / `BUILTIN` / `BUSY`) and returns a stable cache-key token
/// for GPU-cached tiles so wave turns, wpndatabase/feed reads, badge updates, and clock/calendar
/// ticks invalidate the cached tile texture while keeping 100% cache hits when idle or scrolling.
pub(super) fn gpu_tile_state(app: &(String, Vec<u16>), sz: TileSize) -> u64 {
    if !global_enabled() {
        return 0;
    }
    let live_gen = GEN.load(SeqCst) as u64;
    let look = lookup(app);
    let off = is_off(&look.path) as u64;
    let has_badge = look.tiles.as_ref().is_some_and(|t| t.badge.is_some()) as u64;
    let Some(si) = size_index(sz) else {
        return (live_gen << 2) | (off << 1) | has_badge;
    };
    if !look.shows(app, sz) {
        return (live_gen << 2) | (off << 1) | has_badge;
    }
    let (n, builtin_stamp) = match &look.tiles {
        Some(t) if t.has_faces() => (t.faces_for(si).len(), 0u32),
        _ => {
            let stamp = builtin_stamp_now();
            BUILTIN.set((true, stamp));
            (1usize, stamp)
        }
    };
    if n == 0 {
        return (live_gen << 2) | (off << 1) | has_badge;
    }
    let wave = if crate::charms::settings::tiles_flags().staggered_flips {
        (look.hash % WAVES as u64) as usize
    } else {
        0
    };
    if n > 1 {
        MASK.set(MASK.get() | (1 << wave));
    }
    let (raw, turned) = turn_state(wave, TICKS.get());
    let cur = (raw % n) as u64;
    let mut anim_step = 0u64;
    if n > 1 && turned && !super::start::scroll_motion_active() {
        let prog = (unsafe { now_ms() }.saturating_sub(TURN_T0.get()) as f32 / TURN_MS as f32).clamp(0.0, 1.0);
        if prog < 1.0 {
            BUSY.set(true);
            anim_step = 1 + (prog * 12.0).round() as u64;
        }
    }
    let flip_3d = crate::charms::settings::tiles_flags().livetile_3d as u64;
    let mut h = live_gen.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (cur << 32) ^ (anim_step << 24) ^ (flip_3d << 23) ^ (builtin_stamp as u64);
    h ^= (off << 1) | has_badge;
    h
}

/// Right-click menu: "Turn live tile off / on" for any UWP/WinRT app or app with live content.
pub(super) fn menu_label(app: &(String, Vec<u16>)) -> Option<&'static str> {
    if !global_enabled() {
        return None;
    }
    let e = lookup(app);
    if !e.has_live() && e.uwp.is_none() {
        return None;
    }
    Some(if is_off(&e.path) {
        t!("Включить динамические плитки", "Turn live tile on", ja: "ライブ タイルをオンにする", pt: "Ativar bloco dinâmico", zh: "打开动态磁贴")
    } else {
        t!("Отключить динамические плитки", "Turn live tile off", ja: "ライブ タイルをオフにする", pt: "Desativar bloco dinâmico", zh: "关闭动态磁贴")
    })
}

/// Flips the live tile of the app at `path` and saves the off list.
pub(super) fn toggle(path: &str) {
    let p = path.to_lowercase();
    OFF.with_borrow_mut(|o| {
        if !o.remove(&p) {
            o.insert(p);
        }
        let mut v: Vec<&String> = o.iter().collect();
        v.sort();
        let _ = std::fs::write(off_file(), v.iter().map(|s| format!("{s}\n")).collect::<String>());
    });
}

fn custom_feed_path(path: &str) -> PathBuf {
    let low = path.to_ascii_lowercase();
    let h = low.bytes().fold(0xcbf29ce484222325u64, |acc, b| (acc ^ b as u64).wrapping_mul(0x100000001b3));
    feed_dir().join(format!("custom-{h:016x}.txt"))
}

pub(super) fn has_custom_feed(path: &str) -> bool {
    custom_feed_path(path).is_file()
}

/// Attaches or clears a Metrology-style custom live-tile feed (`nowplaying` or `gallery`) for any app tile.
pub(super) fn set_custom_feed(path: &str, mode: Option<&str>) {
    let file = custom_feed_path(path);
    match mode {
        Some(directive) => {
            let _ = std::fs::create_dir_all(feed_dir());
            let _ = std::fs::write(&file, format!("app={path}\n{directive}\n"));
            // Make sure this app isn't suppressed in the live-off list.
            let p = path.to_lowercase();
            OFF.with_borrow_mut(|o| {
                if o.remove(&p) {
                    let mut v: Vec<&String> = o.iter().collect();
                    v.sort();
                    let _ = std::fs::write(off_file(), v.iter().map(|s| format!("{s}\n")).collect::<String>());
                }
            });
        }
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
    if let Ok(mut s) = LAST_SIG.lock() {
        *s = 0;
    }
    start_read();
    super::invalidate_starts();
}

// ---------------------------------------------------------------- built-in faces

fn now_playing_face() -> Option<td::Face> {
    let m = crate::quick::MEDIA.lock().ok()?.clone()?;
    let title = m.title.trim();
    if title.is_empty() {
        return None;
    }
    let mut lines = vec![td::Line {
        text: title.to_string(),
        style: td::Style::Base,
        subtle: false,
        wrap: true,
        max_lines: 2,
    }];
    let artist = m.artist.trim();
    if !artist.is_empty() {
        lines.push(td::Line {
            text: artist.to_string(),
            style: td::Style::Caption,
            subtle: true,
            wrap: false,
            max_lines: 1,
        });
    }
    lines.push(td::Line {
        text: if m.playing { "Playing".to_string() } else { "Paused".to_string() },
        style: td::Style::Caption,
        subtle: true,
        wrap: false,
        max_lines: 1,
    });
    Some(td::Face { lines, image: None, brand: true })
}

fn now_playing_stamp() -> u32 {
    let Some(m) = crate::quick::MEDIA.lock().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let mut h = 0x811c9dc5u32;
    for b in m.title.bytes().chain([0]).chain(m.artist.bytes()).chain([m.playing as u8]) {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

fn sample_telemetry() {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    unsafe {
        let (mut idle, mut kern, mut user): (FILETIME, FILETIME, FILETIME) = zeroed();
        if GetSystemTimes(&mut idle, &mut kern, &mut user) != 0 {
            let (i, k, u) = (ft(idle), ft(kern), ft(user));
            let (pi, pk, pu) = PREV_CPU.get();
            PREV_CPU.set((i, k, u));
            if pk != 0 || pu != 0 {
                let di = i.saturating_sub(pi);
                let dt = k.saturating_sub(pk).saturating_add(u.saturating_sub(pu));
                if dt > 0 {
                    CPU_PCT.set(((dt.saturating_sub(di) * 100) / dt).min(100) as u32);
                }
            }
        }
        let mut ms: MEMORYSTATUSEX = zeroed();
        ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ram = if GlobalMemoryStatusEx(&mut ms) != 0 { ms.dwMemoryLoad } else { 0 };
        let bat = crate::BAT.get();
        let net_tag = match crate::net() {
            crate::Link::Wifi(q) => 0x1000u32 | (q as u32),
            crate::Link::Cable => 0x2000,
            crate::Link::NoInternet(q) => 0x3000 | (q as u32),
            crate::Link::Offline => 0x4000,
        };
        let bat_bits = ((bat.0 as u32) << 1) | (bat.1 as u32);
        TELEMETRY_STAMP.set((CPU_PCT.get() << 24) ^ (ram << 16) ^ bat_bits ^ net_tag);
    }
}

fn stamp_for_kind(kind: Kind) -> u32 {
    match kind {
        Kind::Clock | Kind::Calendar => minute_stamp(),
        Kind::NowPlaying => now_playing_stamp(),
        Kind::SysMon | Kind::Battery | Kind::Storage | Kind::Network => TELEMETRY_STAMP.get(),
        Kind::None => 0,
    }
}

fn builtin_stamp_now() -> u32 {
    minute_stamp() ^ now_playing_stamp() ^ TELEMETRY_STAMP.get()
}

fn minute_stamp() -> u32 {
    unsafe {
        let mut st: SYSTEMTIME = zeroed();
        GetLocalTime(&mut st);
        (st.wYear as u32 * 400 + st.wMonth as u32 * 31 + st.wDay as u32) * 1440 + st.wHour as u32 * 60 + st.wMinute as u32
    }
}

unsafe fn date_text(st: &SYSTEMTIME, fmt: Option<&str>, flags: u32) -> String {
    use windows_sys::Win32::Globalization::GetDateFormatEx;
    let mut b = [0u16; 80];
    let f = fmt.map(wide);
    let n = GetDateFormatEx(null(), flags, st, f.as_ref().map_or(null(), |f| f.as_ptr()), b.as_mut_ptr(), 80, null());
    if n <= 1 { String::new() } else { String::from_utf16_lossy(&b[..n as usize - 1]) }
}

/// The dynamic built-in face per `Kind` (rebuilt only when the minute / media / throttled telemetry stamp changes).
fn builtin_cached(kind: Kind) -> Arc<td::Face> {
    let stamp = stamp_for_kind(kind);
    if let Some(f) = BFACE.with_borrow(|m| m.get(&kind).filter(|b| b.0 == stamp).map(|b| b.1.clone())) {
        BUILTIN.set((true, builtin_stamp_now()));
        return f;
    }
    let f = Arc::new(if kind == Kind::NowPlaying {
        BUILTIN.set((true, builtin_stamp_now()));
        now_playing_face().unwrap_or_default()
    } else {
        builtin_face(kind)
    });
    BFACE.with_borrow_mut(|m| {
        m.insert(kind, (stamp, f.clone()));
    });
    f
}

fn builtin_face(kind: Kind) -> td::Face {
    use windows_sys::Win32::Globalization::GetTimeFormatEx;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let ln = |text: String, style: td::Style, subtle: bool| td::Line { text, style, subtle, wrap: false, max_lines: 1 };
    unsafe {
        let mut st: SYSTEMTIME = zeroed();
        GetLocalTime(&mut st);
        BUILTIN.set((true, builtin_stamp_now()));
        let lines = match kind {
            Kind::Calendar => vec![
                ln(date_text(&st, Some("dddd"), 0), td::Style::Subtitle, false),
                ln(st.wDay.to_string(), td::Style::Header, false),
                ln(date_text(&st, Some("MMMM yyyy"), 0), td::Style::Caption, true),
            ],
            Kind::SysMon => {
                let mut ms: MEMORYSTATUSEX = zeroed();
                ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
                let (ram_pct, used_gb, tot_gb) = if GlobalMemoryStatusEx(&mut ms) != 0 && ms.ullTotalPhys > 0 {
                    let tot = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
                    let used = ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys) as f64 / (1024.0 * 1024.0 * 1024.0);
                    (ms.dwMemoryLoad, used, tot)
                } else {
                    (0, 0.0, 0.0)
                };
                let up_mins = GetTickCount64() / 60_000;
                let (uh, um) = (up_mins / 60, up_mins % 60);
                vec![
                    ln(format!("CPU {}%", CPU_PCT.get()), td::Style::Title, false),
                    ln(format!("RAM {ram_pct}% ({used_gb:.1}/{tot_gb:.1} GB)"), td::Style::Body, false),
                    ln(format!("Up {uh}h {um:02}m"), td::Style::Caption, true),
                ]
            }
            Kind::Battery => {
                let mut ps: SYSTEM_POWER_STATUS = zeroed();
                if GetSystemPowerStatus(&mut ps) != 0 && ps.BatteryFlag != 128 && ps.BatteryLifePercent <= 100 {
                    let ac = ps.ACLineStatus == 1;
                    let sub = if ac {
                        t!("От сети", "Plugged in").to_string()
                    } else if ps.BatteryLifeTime != u32::MAX && ps.BatteryLifeTime > 60 {
                        let h = ps.BatteryLifeTime / 3600;
                        let m = (ps.BatteryLifeTime % 3600) / 60;
                        format!("{h}h {m:02}m left")
                    } else {
                        t!("От батареи", "On battery").to_string()
                    };
                    vec![
                        ln(format!("{}%", ps.BatteryLifePercent), td::Style::Header, false),
                        ln(sub, td::Style::Body, true),
                    ]
                } else {
                    vec![
                        ln("AC".to_string(), td::Style::Header, false),
                        ln(t!("Питание от сети", "AC Power").to_string(), td::Style::Body, true),
                    ]
                }
            }
            Kind::Storage => {
                let root = wide("C:\\");
                let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
                if GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) != 0 && total > 0 {
                    let free_gb = avail as f64 / (1024.0 * 1024.0 * 1024.0);
                    let tot_gb = total as f64 / (1024.0 * 1024.0 * 1024.0);
                    let used_pct = ((total.saturating_sub(avail) as f64 / total as f64) * 100.0).round() as u32;
                    vec![
                        ln(format!("{free_gb:.1} GB"), td::Style::Title, false),
                        ln(format!("C:\\ · {used_pct}% used"), td::Style::Body, false),
                        ln(format!("free of {tot_gb:.0} GB"), td::Style::Caption, true),
                    ]
                } else {
                    vec![ln("C:\\".to_string(), td::Style::Title, false)]
                }
            }
            Kind::Network => {
                let (head, sub) = match crate::net() {
                    crate::Link::Wifi(q) => (format!("Wi-Fi {q}%"), t!("Подключено", "Connected").to_string()),
                    crate::Link::Cable => ("Ethernet".to_string(), t!("Подключено", "Connected").to_string()),
                    crate::Link::NoInternet(q) => (format!("Wi-Fi {q}%"), t!("Нет интернета", "No internet").to_string()),
                    crate::Link::Offline => (t!("Не в сети", "Offline").to_string(), t!("Нет подключения", "Disconnected").to_string()),
                };
                vec![ln(head, td::Style::Title, false), ln(sub, td::Style::Body, true)]
            }
            _ => {
                let mut b = [0u16; 40];
                let n = GetTimeFormatEx(null(), 2, &st, null(), b.as_mut_ptr(), 40); // TIME_NOSECONDS
                let time = if n > 1 { String::from_utf16_lossy(&b[..n as usize - 1]) } else { String::new() };
                vec![ln(time, td::Style::Subheader, false), ln(date_text(&st, None, 2), td::Style::Caption, true)]
            }
        };
        td::Face { lines, image: None, brand: true }
    }
}

// ---------------------------------------------------------------- drawing

/// A font of `px` device px (cached for good: a handful) and its line height.
unsafe fn font(dc: HDC, px: i32, weight: i32, glyph: bool) -> (HFONT, i32) {
    if let Some(e) = FONTS.with_borrow(|v| v.iter().find(|e| e.0 == px && e.1 == weight && e.2 == glyph).copied()) {
        return (e.3, e.4);
    }
    let face = wide(if glyph { winrust_common::style::icon_face() } else { ui_face() });
    let f = CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
    let old = SelectObject(dc, f);
    let mut tm: TEXTMETRICW = zeroed();
    GetTextMetricsW(dc, &mut tm);
    SelectObject(dc, old);
    let lh = tm.tmHeight.max(px);
    FONTS.with_borrow_mut(|v| v.push((px, weight, glyph, f, lh)));
    (f, lh)
}

fn argb(c: u32, a: u32) -> u32 {
    a << 24 | (c & 255) << 16 | (c & 0xFF00) | (c >> 16 & 255)
}

/// The picture `idx` scaled to cover `dst` (cropped in the middle), cached per size, then copied to the screen.
unsafe fn blit_cover(dc: HDC, lv: &Live, idx: usize, dst: RECT) {
    let (w, h) = (dst.right - dst.left, dst.bottom - dst.top);
    let Some(p) = lv.pics.get(idx) else { return };
    if w <= 0 || h <= 0 {
        return;
    }
    let key = (idx, w, h);
    let mut hbm = SCALED.with_borrow(|s| s.iter().find(|e| e.0 == key).map(|e| e.1)).unwrap_or(0);
    if hbm == 0 {
        let (src, mem) = (CreateCompatibleDC(dc), CreateCompatibleDC(dc));
        let nb = CreateCompatibleBitmap(dc, w, h);
        if nb.is_null() {
            DeleteDC(src);
            DeleteDC(mem);
            return;
        }
        let o2 = SelectObject(mem, nb as _);
        let s = (w as f32 / p.w as f32).max(h as f32 / p.h as f32);
        let (sw, sh) = (((w as f32 / s) as i32).clamp(1, p.w), ((h as f32 / s) as i32).clamp(1, p.h));
        let (sx, sy) = ((p.w - sw) / 2, (p.h - sh) / 2);
        // Use GDI+ HighQualityBicubic instead of GDI StretchBlt(HALFTONE) to avoid jagged staircase pixels on Large tiles.
        let mut drew_gdip = false;
        let mut g: *mut GpGraphics = null_mut();
        let mut src_bmp: *mut GpBitmap = null_mut();
        if GdipCreateFromHDC(mem, &mut g) == 0 && !g.is_null() {
            if GdipCreateBitmapFromHBITMAP(p.bmp as _, null_mut(), &mut src_bmp) == 0 && !src_bmp.is_null() {
                GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
                GdipSetCompositingQuality(g, CompositingQualityHighQuality);
                GdipDrawImageRectRectI(g, src_bmp as *mut GpImage, 0, 0, w, h, sx, sy, sw, sh, UnitPixel, null(), 0, null_mut());
                GdipDisposeImage(src_bmp as *mut GpImage);
                drew_gdip = true;
            }
            GdipDeleteGraphics(g);
        }
        if !drew_gdip {
            let o1 = SelectObject(src, p.bmp as _);
            SetStretchBltMode(mem, HALFTONE);
            SetBrushOrgEx(mem, 0, 0, null_mut());
            StretchBlt(mem, 0, 0, w, h, src, sx, sy, sw, sh, SRCCOPY);
            SelectObject(src, o1);
        }
        SelectObject(mem, o2);
        DeleteDC(src);
        DeleteDC(mem);
        SCALED.with_borrow_mut(|v| {
            if v.len() >= 24 {
                for e in v.drain(..) {
                    DeleteObject(e.1 as _);
                }
            }
            v.push((key, nb as isize));
        });
        hbm = nb as isize;
    }
    let mem = CreateCompatibleDC(dc);
    let o = SelectObject(mem, hbm as _);
    BitBlt(dc, dst.left, dst.top, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, o);
    DeleteDC(mem);
}

/// The smallest size (logical px) a style may shrink to on a small tile: still readable by touch. A line that does not
/// fit at this size is left out, not made smaller.
fn floor_px(st: td::Style) -> i32 {
    match st {
        td::Style::Caption => 11,
        td::Style::Body | td::Style::Base => 13,
        td::Style::Subtitle => 15,
        td::Style::Title => 17,
        td::Style::Subheader => 22,
        td::Style::Header => 26,
    }
}

/// The text lines of a face from (x, y) down to `bottom`; what does not fit whole is left out.
unsafe fn draw_lines(dc: HDC, ls: &[td::Line], x: i32, y0: i32, w: i32, bottom: i32, k: f32, ink: u32, base: u32) {
    let mut y = y0;
    for l in ls {
        let (px, wt) = l.style.spec();
        let px = ((px as f32 * k).round() as i32).max(sc(floor_px(l.style)));
        let (fnt, lh) = font(dc, px, wt, false);
        SelectObject(dc, fnt);
        SetTextColor(dc, if l.subtle { mix(ink, base, 0.4) } else { ink });
        let t = wide(&l.text);
        if !l.wrap {
            if y + lh > bottom {
                break;
            }
            let mut r = RECT { left: x, top: y, right: x + w, bottom: y + lh };
            DrawTextW(dc, t.as_ptr(), -1, &mut r, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            y += lh;
        } else {
            let key = (fnv(&t), px, w);
            let rows = match WRAPS.with_borrow(|c| c.get(&key).copied()) {
                Some(r) => r,
                None => {
                    let mut m = RECT { left: 0, top: 0, right: w, bottom: 0 };
                    DrawTextW(dc, t.as_ptr(), -1, &mut m, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
                    let r = ((m.bottom + lh - 1) / lh).max(1);
                    WRAPS.with_borrow_mut(|c| {
                        if c.len() > 1500 {
                            c.clear();
                        }
                        c.insert(key, r);
                    });
                    r
                }
            };
            let want = rows;
            let cap = if l.max_lines > 0 { l.max_lines as i32 } else { i32::MAX };
            let n = want.min(cap).min((bottom - y) / lh);
            if n <= 0 {
                break;
            }
            let mut r = RECT { left: x, top: y, right: x + w, bottom: y + n * lh };
            DrawTextW(dc, t.as_ptr(), -1, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
            y += n * lh;
        }
    }
}

/// One face over `rc` (the tile, moved by `dy`): picture, scrim, text.
unsafe fn draw_one(dc: HDC, lv: Option<&Live>, face: &td::Face, rc: RECT, dy: i32, k: f32, ink: u32, base: u32, brand_h: i32) {
    let r = RECT { left: rc.left, top: rc.top + dy, right: rc.right, bottom: rc.bottom + dy };
    let pad = ((10.0 * k).round() as i32).max(sc(5));
    let (mut ink, mut x, w) = (ink, r.left + pad, r.right - r.left - 2 * pad);
    let top = r.top + pad;
    let bottom = r.bottom - pad - if face.brand { brand_h + pad / 2 } else { 0 };
    if let (Some(im), Some(lv)) = (&face.image, lv) {
        match im.place {
            td::Place::Inline => {
                let side = (w * 38 / 100).min(bottom - top).max(0);
                if !face.lines.is_empty() && side > 0 {
                    blit_cover(dc, lv, im.idx, RECT { left: x, top, right: x + side, bottom: top + side });
                    x += side + pad;
                } else {
                    blit_cover(dc, lv, im.idx, r);
                    ink = 0x00FF_FFFF;
                    OVER.set(true);
                }
            }
            _ => {
                blit_cover(dc, lv, im.idx, r);
                let a = (im.overlay as u32 * 255 / 100) as u8;
                if a > 0 {
                    fill_a(dc, r, 0x0000_0000, a, 0);
                }
                // a darker foot, so the name and the text read on any picture
                let foot = RECT { left: r.left, top: r.bottom - pad * 4 - brand_h * 2, right: r.right, bottom: r.bottom };
                shade(dc, foot, 0, 150);
                ink = 0x00FF_FFFF;
                OVER.set(true);
            }
        }
    }
    let tw = (r.right - x - pad).max(0);
    draw_lines(dc, &face.lines, x, top, tw, bottom, k, ink, base);
}

/// A black veil over `r` that grows from alpha `a0` at the top to `a1` at the bottom (a gradient, no hard edge).
unsafe fn shade(dc: HDC, r: RECT, a0: u32, a1: u32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 1 {
        return;
    }
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return fill_a(dc, r, 0, a1 as u8 / 2, 0);
    }
    let gr = GpRect { X: r.left, Y: r.top, Width: w, Height: h };
    let mut lb: *mut GpLineGradient = null_mut();
    // WrapModeTileFlipXY avoids the classic GDI+ 1px wrap-around seam where bottom alpha (a1)
    // bleeds into the top row (r.top) when WrapModeTile is used on GdipCreateLineBrushFromRectI.
    if GdipCreateLineBrushFromRectI(&gr, a0 << 24, a1 << 24, LinearGradientModeVertical, WrapModeTileFlipXY, &mut lb) == 0 && !lb.is_null() {
        GdipFillRectF(g, lb as *mut GpBrush, r.left as f32, r.top as f32, w as f32, h as f32);
        GdipDeleteBrush(lb as *mut GpBrush);
    }
    GdipDeleteGraphics(g);
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// The live face of a tile (and its brand line). false = nothing drawn: the caller draws the icon and the name.
pub(super) unsafe fn face(dc: HDC, _f: &Fonts, rc: RECT, app: &(String, Vec<u16>), look: &Look, sz: TileSize, base: u32, ink: u32, rad: i32) -> bool {
    if !look.shows(app, sz) {
        return false;
    }
    let Some(si) = size_index(sz) else { return false };
    let lv = live();
    let tmp;
    let faces: &[td::Face] = match &look.tiles {
        Some(t) if t.has_faces() => t.faces_for(si),
        _ => {
            tmp = builtin_cached(look.kind);
            std::slice::from_ref(&*tmp)
        }
    };
    let n = faces.len();
    if n == 0 {
        return false;
    }
    let (rw, rh) = (rc.right - rc.left, rc.bottom - rc.top);
    let k = rw as f32 / if sz == TileSize::Medium { 150.0 } else { 310.0 };
    let wave = if crate::charms::settings::tiles_flags().staggered_flips {
        (look.hash % WAVES as u64) as usize
    } else {
        0
    };
    if n > 1 {
        MASK.set(MASK.get() | 1 << wave);
    }
    let (raw, turned) = turn_state(wave, TICKS.get());
    let (cur, mut prog) = (raw % n, 1.0f32);
    if n > 1 && turned {
        prog = (now_ms().saturating_sub(TURN_T0.get()) as f32 / TURN_MS as f32).clamp(0.0, 1.0);
    }
    SetBkMode(dc, TRANSPARENT as i32);
    OVER.set(false);
    let ipx = ((16.0 * k).round() as i32).max(sc(16));
    let pad = ((10.0 * k).round() as i32).max(sc(5));
    let moving = prog < 1.0 && n > 1 && !super::start::scroll_motion_active();
    let image = faces[cur].image.is_some() || (moving && faces[(cur + n - 1) % n].image.is_some());
    let saved = SaveDC(dc);
    if moving || image {
        let rg = if rad > 0 { CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, rad, rad) } else { CreateRectRgn(rc.left, rc.top, rc.right, rc.bottom) };
        ExtSelectClipRgn(dc, rg, RGN_AND);
        DeleteObject(rg as _);
        if moving && !image && faces[cur].brand && !crate::charms::settings::tiles_flags().livetile_3d {
            // sliding text goes under the brand line, not over it
            IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom - pad - ipx - pad / 2);
        }
    }
    let lvr = lv.as_deref();
    if moving {
        BUSY.set(true);
        if crate::charms::settings::tiles_flags().livetile_3d && rw > 0 && rh > 0 {
            // Metrology TurnFaces: 2-half 3D card turn meeting edge-on at t=0.5 (outgoing 0°->90°, incoming -90°->0°).
            let (face, scale_y) = if prog < 0.5 {
                let u = (prog * 2.0).clamp(0.0, 1.0);
                let a = (u * u * (3.0 - 2.0 * u)) * std::f32::consts::FRAC_PI_2;
                (&faces[(cur + n - 1) % n], a.cos().max(0.02))
            } else {
                let v = ((prog - 0.5) * 2.0).clamp(0.0, 1.0);
                let a = (1.0 - (1.0 - (1.0 - v).powi(3))) * std::f32::consts::FRAC_PI_2;
                (&faces[cur], a.cos().max(0.02))
            };
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, rw, rh);
            if !mem.is_null() && !bmp.is_null() {
                let old = SelectObject(mem, bmp);
                let local = RECT { left: 0, top: 0, right: rw, bottom: rh };
                fill(mem, local, base, 0);
                SetBkMode(mem, TRANSPARENT as i32);
                OVER.set(false);
                draw_one(mem, lvr, face, local, 0, k, ink, base, ipx);
                let dh = ((rh as f32 * scale_y).round() as i32).max(1);
                let dy = rc.top + (rh - dh) / 2;
                fill(dc, rc, mix(base, 0, 0.25), 0);
                SetStretchBltMode(dc, HALFTONE);
                StretchBlt(dc, rc.left, dy, rw, dh, mem, 0, 0, rw, rh, SRCCOPY);
                SelectObject(mem, old);
                DeleteObject(bmp as _);
                DeleteDC(mem);
            } else {
                if !mem.is_null() { DeleteDC(mem); }
                if !bmp.is_null() { DeleteObject(bmp as _); }
                draw_one(dc, lvr, face, rc, 0, k, ink, base, ipx);
            }
        } else {
            let e = if prog >= 1.0 { 1.0 } else { 1.0 - 2.0f32.powf(-6.0 * prog) };
            draw_one(dc, lvr, &faces[(cur + n - 1) % n], rc, -(e * rh as f32) as i32, k, ink, base, ipx);
            OVER.set(false);
            draw_one(dc, lvr, &faces[cur], rc, ((1.0 - e) * rh as f32) as i32, k, ink, base, ipx);
        }
    } else {
        draw_one(dc, lvr, &faces[cur], rc, 0, k, ink, base, ipx);
    }
    let over = OVER.get();
    RestoreDC(dc, saved);
    if image && rad > 0 {
        stroke_a(dc, rc, pal().text, 90, rad, 1.0); // smooth the corners the (jagged) clip region left
    }
    // the brand line stays while the faces slide: the small icon and the name
    if faces[cur].brand {
        let col = if over { 0x00FF_FFFF } else { ink };
        let by = rc.bottom - pad - ipx;
        icon_at(dc, &app.1, rc.left + pad, by, ipx);
        let reserve = badge_reserve(dc, rc, &look, sz);
        let (nf, nh) = font(dc, ((13.0 * k).round() as i32).max(sc(12)), 400, false);
        SelectObject(dc, nf);
        let ty = by + (ipx - nh) / 2;
        text(dc, &app.0, RECT { left: rc.left + pad + ipx + pad / 2, top: ty, right: rc.right - pad - reserve, bottom: ty + nh }, col, DT_LEFT);
    }
    true
}

/// The badge: a number or a glyph at the bottom right (on a small tile in a small pill, since the icon fills it).
/// (scale, icon size, padding) of the badge of a tile.
fn badge_k(rc: RECT, sz: TileSize) -> (f32, i32, i32) {
    let small = sz == TileSize::Small;
    let k = if small { 0.7 } else { (rc.right - rc.left) as f32 / if sz == TileSize::Medium { 150.0 } else { 310.0 } };
    let pad = if small { sc(3) } else { ((10.0 * k).round() as i32).max(sc(5)) };
    (k, ((16.0 * k).round() as i32).max(sc(if small { 14 } else { 16 })), pad)
}

fn badge_num(n: u32) -> String {
    if n > 99 { "99+".to_string() } else { n.to_string() }
}

/// Room the badge takes at the right end of the name line (0 without a badge and on small tiles): the name stops before it.
pub(super) unsafe fn badge_reserve(dc: HDC, rc: RECT, look: &Look, sz: TileSize) -> i32 {
    let Some(b) = look.tiles.as_ref().and_then(|t| t.badge) else { return 0 };
    if sz == TileSize::Small {
        return 0;
    }
    let (k, ipx, pad) = badge_k(rc, sz);
    let w = match b {
        td::Badge::Num(n) => {
            let (fnt, _) = font(dc, ((14.0 * k).round() as i32).max(sc(12)), 600, false);
            text_size(dc, fnt, &badge_num(n as u32)).0
        }
        td::Badge::Glyph(_) => ipx,
        td::Badge::None => 0,
    };
    w + pad / 2
}

pub(super) unsafe fn badge(dc: HDC, _f: &Fonts, rc: RECT, look: &Look, sz: TileSize, base: u32, ink: u32, faced: bool) {
    let Some(b) = look.tiles.as_ref().and_then(|t| t.badge) else { return };
    let small = sz == TileSize::Small;
    let (k, ipx, pad) = badge_k(rc, sz);
    let ink = if faced && OVER.get() { 0x00FF_FFFF } else { ink };
    let veil = if ink == 0x00FF_FFFF { 0 } else { 0x00FF_FFFF };
    SetBkMode(dc, TRANSPARENT as i32);
    match b {
        td::Badge::Num(n) => {
            let s = badge_num(n as u32);
            let (fnt, _) = font(dc, ((14.0 * k).round() as i32).max(sc(12)), 600, false);
            let (tw, _) = text_size(dc, fnt, &s);
            let bw = tw + if small { sc(8) } else { 0 };
            let (right, bottom) = (rc.right - pad, rc.bottom - pad);
            let r = RECT { left: right - bw, top: bottom - ipx, right, bottom };
            if small {
                fill_a(dc, r, veil, 120, ipx);
            }
            SelectObject(dc, fnt);
            text(dc, &s, r, ink, DT_CENTER);
        }
        td::Badge::Glyph(g) => {
            let (x, y) = (rc.right - pad - ipx, rc.bottom - pad - ipx);
            if small {
                let e = sc(2);
                fill_a(dc, RECT { left: x - e, top: y - e, right: x + ipx + e, bottom: y + ipx + e }, veil, 120, ipx + 2 * e);
            }
            draw_glyph(dc, g, x, y, ipx, ink, if small { mix(base, veil, 0.3) } else { base });
        }
        td::Badge::None => {}
    }
}

/// The twelve badge glyphs of Windows, drawn as small vector shapes (no font or picture needed). `cut` = the colour of
/// the marks cut out of a filled shape.
unsafe fn draw_glyph(dc: HDC, gl: td::Glyph, x: i32, y: i32, s: i32, ink: u32, cut: u32) {
    let mut g: *mut GpGraphics = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    let (xf, yf, sf) = (x as f32, y as f32, s as f32);
    let (cx, cy, r) = (xf + sf / 2.0, yf + sf / 2.0, sf / 2.0 - 0.7);
    let lw = (sf / 9.0).max(1.4);
    let (mut pen, mut pen_c): (*mut GpPen, *mut GpPen) = (null_mut(), null_mut());
    GdipCreatePen1(argb(ink, 255), lw, UnitPixel, &mut pen);
    GdipCreatePen1(argb(cut, 255), lw, UnitPixel, &mut pen_c);
    let mut solid: *mut GpSolidFill = null_mut();
    GdipCreateSolidFill(argb(ink, 255), &mut solid);
    let br = solid as *mut GpBrush;
    let ring = |p: *mut GpPen| {
        GdipDrawEllipse(g, p, cx - r, cy - r, 2.0 * r, 2.0 * r);
    };
    let disc = || {
        GdipFillEllipse(g, br, cx - r, cy - r, 2.0 * r, 2.0 * r);
    };
    let line = |p: *mut GpPen, a: f32, b: f32, c: f32, d: f32| {
        GdipDrawLine(g, p, a, b, c, d);
    };
    let bang = |p: *mut GpPen, top: f32| {
        GdipDrawLine(g, p, cx, top, cx, yf + sf * 0.66);
        GdipDrawLine(g, p, cx, yf + sf * 0.8, cx, yf + sf * 0.8 + 0.1);
    };
    match gl {
        td::Glyph::Activity => {
            ring(pen);
            GdipFillEllipse(g, br, cx - r * 0.4, cy - r * 0.4, r * 0.8, r * 0.8);
        }
        td::Glyph::Alert => {
            let pts = [PointF { X: cx, Y: yf + 1.0 }, PointF { X: xf + sf - 1.0, Y: yf + sf - 1.5 }, PointF { X: xf + 1.0, Y: yf + sf - 1.5 }];
            GdipDrawPolygon(g, pen, pts.as_ptr(), 3);
            bang(pen, yf + sf * 0.38);
        }
        td::Glyph::Attention => {
            ring(pen);
            bang(pen, yf + sf * 0.25);
        }
        td::Glyph::Error => {
            disc();
            let d = r * 0.42;
            line(pen_c, cx - d, cy - d, cx + d, cy + d);
            line(pen_c, cx - d, cy + d, cx + d, cy - d);
        }
        td::Glyph::Available => {
            disc();
            line(pen_c, cx - r * 0.45, cy, cx - r * 0.1, cy + r * 0.38);
            line(pen_c, cx - r * 0.1, cy + r * 0.38, cx + r * 0.5, cy - r * 0.35);
        }
        td::Glyph::Away => {
            ring(pen);
            line(pen, cx, cy, cx, cy - r * 0.6);
            line(pen, cx, cy, cx + r * 0.45, cy);
        }
        td::Glyph::Busy => disc(),
        td::Glyph::Unavailable => {
            ring(pen);
            line(pen, cx - r * 0.7, cy + r * 0.7, cx + r * 0.7, cy - r * 0.7);
        }
        td::Glyph::NewMessage => {
            GdipDrawRectangle(g, pen, xf + 1.0, yf + sf * 0.2, sf - 2.0, sf * 0.6);
            line(pen, xf + 1.0, yf + sf * 0.2, cx, yf + sf * 0.55);
            line(pen, cx, yf + sf * 0.55, xf + sf - 1.0, yf + sf * 0.2);
        }
        td::Glyph::Paused => {
            GdipFillRectangle(g, br, xf + sf * 0.22, yf + sf * 0.15, sf * 0.2, sf * 0.7);
            GdipFillRectangle(g, br, xf + sf * 0.58, yf + sf * 0.15, sf * 0.2, sf * 0.7);
        }
        td::Glyph::Playing => {
            let pts = [PointF { X: xf + sf * 0.25, Y: yf + sf * 0.1 }, PointF { X: xf + sf * 0.9, Y: cy }, PointF { X: xf + sf * 0.25, Y: yf + sf * 0.9 }];
            GdipFillPolygon2(g, br, pts.as_ptr(), 3);
        }
        td::Glyph::Alarm => {
            GdipDrawEllipse(g, pen, cx - r * 0.78, cy - r * 0.62, r * 1.56, r * 1.56);
            line(pen, cx, cy + r * 0.16, cx, cy - r * 0.3);
            line(pen, cx, cy + r * 0.16, cx + r * 0.35, cy + r * 0.16);
            GdipFillEllipse(g, br, xf, yf, sf * 0.3, sf * 0.3);
            GdipFillEllipse(g, br, xf + sf * 0.7, yf, sf * 0.3, sf * 0.3);
        }
    }
    GdipDeleteBrush(br);
    GdipDeletePen(pen);
    GdipDeletePen(pen_c);
    GdipDeleteGraphics(g);
}

#[cfg(test)]
mod cover_live_tests {
    use super::*;

    #[test]
    fn cover_wpndb_resolves_and_loads_comic_cover_if_installed() {
        let db = td::db_path();
        if !db.is_file() {
            return;
        }
        let Ok(rows) = td::read_db(&db, &["tile", "badge"]) else { return };
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
        let apps = td::build(&rows, td::now_filetime(), &local.join("Packages"));
        let Some((k, t)) = apps.iter().find(|(k, _)| k.contains("frenchfry.cover")) else {
            return; // Cover not installed on this host
        };
        let wide = &t.faces[1];
        assert!(!wide.is_empty(), "Cover ({k}) has no Wide faces");
        let face = &wide[0];
        let im = face.image.as_ref().expect("Cover Wide face should resolve its ms-appdata comic cover image");
        assert!(std::path::Path::new(&im.path).is_file(), "Resolved Cover image missing on disk: {}", im.path);
        unsafe {
            let mut tok = 0usize;
            let mut inp: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = zeroed();
            inp.GdiplusVersion = 1;
            assert_eq!(windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut tok, &inp, null_mut()), 0);
            let pic = load_pic(&im.path).expect("load_pic failed on Cover comic cover JPEG");
            assert!(pic.w > 0 && pic.h > 0, "Cover pic invalid dimensions: {}x{}", pic.w, pic.h);
            // Blit via blit_cover onto a 310x150 DIB and verify non-flat image pixels are rendered.
            let scr = GetDC(null_mut());
            let dc = CreateCompatibleDC(scr);
            ReleaseDC(null_mut(), scr);
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = 310;
            bi.bmiHeader.biHeight = -150;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = null_mut();
            let dib = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!dib.is_null() && !bits.is_null());
            let old = SelectObject(dc, dib as _);
            let lv = Live { apps: HashMap::new(), pics: vec![pic] };
            blit_cover(dc, &lv, 0, RECT { left: 0, top: 0, right: 310, bottom: 150 });
            GdiFlush();
            let px = std::slice::from_raw_parts(bits as *const u32, 310 * 150);
            let first = px[0] & 0x00FF_FFFF;
            let distinct = px.iter().filter(|&&p| (p & 0x00FF_FFFF) != first).count();
            SelectObject(dc, old);
            DeleteObject(dib as _);
            DeleteDC(dc);
            assert!(distinct > 5000, "blit_cover produced a flat/blank image (distinct={distinct})");
        }
    }
}
