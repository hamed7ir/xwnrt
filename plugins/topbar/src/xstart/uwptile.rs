//! Static brand logo tiles for Store (UWP) apps on Start 10 and Start 8.1 (shared `start::tile` fallback when a tile has no
//! live face): uses the app's native `Square150x150Logo` (or `Wide310x150Logo`) PNG asset from AppxManifest at its native
//! `.scale-*` resolution instead of upscaling a 32/44 px icon. Logos are decoded, alpha-bbox trimmed, premultiplied (PARGB)
//! and pre-scaled on a background worker into exact tile-sized bitmaps; Start paints 1:1 from cache and repaints via the
//! existing coalesced `WM_START_ICONS` timer. Pure helpers are unit-tested without touching packages or the screen.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        mpsc::{sync_channel, SyncSender},
        Arc, LazyLock, Mutex,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Gdi::{CreateRectRgn, CreateRoundRectRgn, DeleteObject, ExtSelectClipRgn, HDC, RestoreDC, SaveDC, RGN_AND},
        GdiPlus::{
            BitmapData, CompositingQualityHighQuality, GdipBitmapLockBits, GdipBitmapUnlockBits, GdipCreateBitmapFromFile,
            GdipCreateBitmapFromScan0, GdipCreateFromHDC, GdipDeleteGraphics, GdipDisposeImage, GdipDrawImageRectI,
            GdipDrawImageRectRectI, GdipGetImageGraphicsContext, GdipGetImageHeight, GdipGetImageWidth,
            GdipSetCompositingQuality, GdipSetInterpolationMode, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GpBitmap,
            GpGraphics, GpImage, InterpolationModeHighQualityBicubic, PixelOffsetModeHalf, Rect as GpRect,
            SmoothingModeAntiAlias, UnitPixel,
        },
    },
    Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily},
    UI::WindowsAndMessaging::PostMessageW,
};

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;

// ---------------------------------------------------------------- pure helpers (unit-tested)

/// AUMID from a `shell:AppsFolder\<aumid>` path (rejects folders/other shell URIs and empty ids).
pub(crate) fn appsfolder_aumid(path: &str) -> Option<String> {
    let t = path.trim().trim_end_matches('\0');
    if !t.get(..17)?.eq_ignore_ascii_case(r"shell:appsfolder\") {
        return None;
    }
    let id = t.get(17..)?.trim();
    if id.is_empty() || id.contains(['\\', '/', ':']) {
        return None;
    }
    Some(id.to_string())
}

/// Store UWP AUMID plausibility for PIDL/static candidates: non-empty `Family!App`-style id without path characters.
pub(crate) fn plausible_uwp_aumid(id: &str) -> bool {
    let t = id.trim();
    !t.is_empty()
        && t.contains('!')
        && !t.contains(['\\', '/', ':'])
        && !t.to_ascii_lowercase().ends_with(".lnk")
        && !t.to_ascii_lowercase().ends_with(".exe")
}

/// AUMID from `SHGetNameFromIDList` strings on an `IShellLink` PIDL: FORPARSING (`shell:AppsFolder\...`) preferred,
/// then PARENTRELATIVEPARSING (`Family!App`) when it looks like a Store app id.
pub(crate) fn aumid_from_pidl_strings(for_parsing: Option<&str>, parent_rel: Option<&str>) -> Option<String> {
    if let Some(a) = for_parsing.and_then(appsfolder_aumid) {
        return Some(a);
    }
    parent_rel.and_then(|s| {
        let t = s.trim();
        plausible_uwp_aumid(t).then(|| t.to_string())
    })
}

/// Canonical casing from the shell's `apps_folder()` `(name, id)` list when the candidate AUMID matches a listed app.
pub(crate) fn match_apps_folder_aumid(aumid: &str, apps: &[(String, String)]) -> Option<String> {
    let q = aumid.trim();
    apps.iter().find(|(_, id)| id.eq_ignore_ascii_case(q) && plausible_uwp_aumid(id)).map(|(_, id)| id.clone())
}

/// App AUMID by exact display name (case-insensitive) in `apps_folder()`, only for real Store ids (`Family!App`).
pub(crate) fn match_apps_folder_name(name: &str, apps: &[(String, String)]) -> Option<String> {
    let n = name.trim();
    if n.is_empty() {
        return None;
    }
    apps.iter().find(|(nm, id)| nm.trim().eq_ignore_ascii_case(n) && plausible_uwp_aumid(id)).map(|(_, id)| id.clone())
}

/// Shortcut file stem (`C:\...\abcNotes.lnk` -> `abcNotes`), used for exact name fallback against `apps_folder()`.
pub(crate) fn lnk_stem(path: &str) -> &str {
    let s = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if s.len() > 4 {
        if let Some(stem) = s.get(..s.len() - 4) {
            if s[s.len() - 4..].eq_ignore_ascii_case(".lnk") {
                return stem;
            }
        }
    }
    s
}

/// AUMID from the PIDL (target item ID list) of a Store `.lnk` shortcut — covers Win8/8.1-era Store shortcuts whose
/// static `PKEY_AppUserModel_ID` is empty. Must be called on the UI/COM thread.
pub(crate) unsafe fn lnk_aumid_pidl(lnk: &[u16]) -> Option<String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::{
        System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM},
        UI::Shell::{
            Common::ITEMIDLIST, IShellLinkW, ShellLink, ILFree, SHGetNameFromIDList, SIGDN,
            SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_PARENTRELATIVEPARSING,
        },
    };
    unsafe fn name_of(pidl: *const ITEMIDLIST, kind: SIGDN) -> Option<String> {
        let p = unsafe { SHGetNameFromIDList(pidl, kind) }.ok()?;
        let s = p.to_string().ok();
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s
    }
    unsafe {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(lnk.as_ptr()), STGM(0)).ok()?;
        let pidl = sl.GetIDList().ok()?;
        if pidl.is_null() {
            return None;
        }
        let fp = name_of(pidl, SIGDN_DESKTOPABSOLUTEPARSING);
        let rel = name_of(pidl, SIGDN_PARENTRELATIVEPARSING);
        ILFree(Some(pidl as *const _));
        aumid_from_pidl_strings(fp.as_deref(), rel.as_deref())
    }
}

/// Centered square box for a non-cover logo: 80% of the shorter tile side, full height, with the app name overlaid
/// on top of the bottom-left of the icon / logo art (like Windows 8.1 / 10).
pub(crate) fn logo_box(dst_w: i32, dst_h: i32) -> (i32, i32, i32, i32) {
    let side = (dst_w.min(dst_h).max(4) as f32 * 0.80).round().max(4.0) as i32;
    ((dst_w - side) / 2, (dst_h - side) / 2, side, side)
}

/// Manifest asset path (`Assets\...`, `/Assets/...`, `ms-appx:///...`) as a safe relative PathBuf inside the package root.
/// Rejects `..` segments, drive/colon paths and empty paths.
pub(crate) fn rel_asset(rel: &str) -> Option<PathBuf> {
    let raw = rel.trim();
    let raw = if raw.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("ms-appx:")) { &raw[8..] } else { raw };
    let s = raw.replace('/', "\\");
    let s = s.trim_start_matches('\\');
    if s.is_empty() || s.contains(':') {
        return None;
    }
    let mut out = PathBuf::new();
    for seg in s.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() { None } else { Some(out) }
}

/// Picks the native PNG tile asset: prefers highest-resolution non-contrast `.scale-*` variant (including Win8.1
/// `.scale-180`/`.scale-140` and Win10/11 `.scale-400`/`.scale-200`, qualifier variants like `_scale-200`, and
/// `scale-*` subdirectories), only falling back to the unqualified manifest file if no scaled variant exists.
pub(crate) fn pick_scaled_logo(root: &Path, rel: &str) -> Option<PathBuf> {
    let safe = rel_asset(rel)?;
    let full = root.join(&safe);
    let dir = full.parent()?.to_path_buf();
    let fname = full.file_name()?.to_string_lossy().to_string();
    let stem = Path::new(&fname).file_stem()?.to_string_lossy().to_string();
    let ext = Path::new(&fname).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_else(|| ".png".to_string());
    for suffix in [".scale-400", ".scale-200", ".scale-180", ".scale-150", ".scale-140", ".scale-125", ".scale-100"] {
        let p = dir.join(format!("{stem}{suffix}{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    // Check WinRT 8.1 scale-* qualifier subdirectories (e.g. Assets\scale-180\Logo.png)
    for sub in ["scale-400", "scale-200", "scale-180", "scale-150", "scale-140", "scale-125", "scale-100"] {
        let p = dir.join(sub).join(&fname);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut extra: Vec<(u32, PathBuf)> = Vec::new();
    let stem_l = stem.to_ascii_lowercase();
    let exl = ext.to_ascii_lowercase();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let nl = n.to_ascii_lowercase();
            if nl.len() < stem_l.len() + exl.len() || !nl.starts_with(&stem_l) || !nl.ends_with(&exl) || nl.contains("contrast-") {
                continue;
            }
            let mid = &nl[stem_l.len()..nl.len() - exl.len()];
            if !mid.starts_with('.') && !mid.starts_with('_') {
                continue;
            }
            let Some(pos) = mid.find("scale-") else { continue };
            if pos > 0 && !matches!(mid.as_bytes()[pos - 1], b'.' | b'_') {
                continue;
            }
            if let Ok(md) = e.metadata() {
                if !md.is_file() {
                    continue;
                }
            }
            let num_part = mid[pos + 6..].split(|c: char| !c.is_ascii_digit()).next().unwrap_or("");
            let sc_num = num_part.parse::<u32>().unwrap_or(0);
            extra.push((sc_num, e.path()));
        }
    }
    extra.sort_by(|a, b| b.0.cmp(&a.0));
    if let Some((_, p)) = extra.into_iter().next() {
        return Some(p);
    }
    if full.is_file() {
        return Some(full);
    }
    None
}

/// `BackgroundColor` from VisualElements -> COLORREF (`0x00BBGGRR`). `transparent` / missing / invalid -> None.
pub(crate) fn parse_background_color(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("transparent") {
        return None;
    }
    let h = t.strip_prefix('#').or_else(|| t.strip_prefix("0x")).unwrap_or(t);
    let h = if h.len() == 8 { &h[2..] } else { h }; // #AARRGGBB -> drop alpha for opaque tile plate
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u32::from_str_radix(&h[0..2], 16).ok()?;
    let g = u32::from_str_radix(&h[2..4], 16).ok()?;
    let b = u32::from_str_radix(&h[4..6], 16).ok()?;
    Some((b << 16) | (g << 8) | r)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Visuals {
    pub square: String,
    pub small: Option<String>,
    pub wide: Option<String>,
    pub large: Option<String>,
    pub bg: Option<u32>,
}

fn deep_find<'a>(n: &'a super::livetile::tiledata::Node, name: &str) -> Option<&'a super::livetile::tiledata::Node> {
    if n.name == name {
        return Some(n);
    }
    n.kids.iter().find_map(|k| deep_find(k, name))
}

/// Extracts VisualElements for `app_id` from AppxManifest XML (matching `Application Id` first, else first Application
/// with VisualElements). Supports Windows 8.0 (`Logo`, `WideLogo`, `SmallLogo`), Windows 8.1 (`m2:VisualElements`,
/// `m2:DefaultTile`), and Windows 10/11 (`uap:VisualElements`, `uap:DefaultTile`). Pure XML parse via tiledata's XML parser.
pub(crate) fn parse_visuals(xml: &str, app_id: &str) -> Option<Visuals> {
    let root = super::livetile::tiledata::parse_xml(xml)?;
    let apps = deep_find(&root, "applications")?;
    let wanted = apps
        .kids
        .iter()
        .filter(|k| k.name == "application")
        .find(|k| k.attr("id").is_some_and(|id| id.eq_ignore_ascii_case(app_id)))
        .or_else(|| apps.kids.iter().filter(|k| k.name == "application").find(|k| deep_find(k, "visualelements").is_some()))?;
    let ve = wanted.kids.iter().find(|k| k.name == "visualelements").or_else(|| deep_find(wanted, "visualelements"))?;
    let dt = deep_find(ve, "defaulttile");
    let clean = |s: &str| {
        let t = s.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("transparent") { None } else { Some(t.to_string()) }
    };
    let square = ve.attr("square150x150logo").and_then(clean)
        .or_else(|| ve.attr("logo").and_then(clean))
        .or_else(|| dt.and_then(|d| d.attr("square310x310logo")).and_then(clean))
        .or_else(|| dt.and_then(|d| d.attr("square71x71logo")).and_then(clean))
        .or_else(|| ve.attr("square44x44logo").and_then(clean))
        .or_else(|| ve.attr("smalllogo").and_then(clean))?;
    let small = dt.and_then(|d| d.attr("square71x71logo")).and_then(clean)
        .or_else(|| dt.and_then(|d| d.attr("square70x70logo")).and_then(clean))
        .or_else(|| ve.attr("square70x70logo").and_then(clean))
        .or_else(|| ve.attr("square44x44logo").and_then(clean))
        .or_else(|| ve.attr("smalllogo").and_then(clean));
    let wide = ve.attr("wide310x150logo").and_then(clean)
        .or_else(|| dt.and_then(|d| d.attr("wide310x150logo")).and_then(clean))
        .or_else(|| dt.and_then(|d| d.attr("widelogo")).and_then(clean))
        .or_else(|| ve.attr("widelogo").and_then(clean));
    let large = dt.and_then(|d| d.attr("square310x310logo")).and_then(clean)
        .or_else(|| ve.attr("square310x310logo").and_then(clean));
    let bg = ve.attr("backgroundcolor").and_then(parse_background_color);
    Some(Visuals { square, small, wide, large, bg })
}

/// Source crop rect `(sx, sy, cw, ch)` for cover-fitting `sw x sh` into `dw x dh` with no distortion.
pub(crate) fn cover_crop(sw: i32, sh: i32, dw: i32, dh: i32) -> (i32, i32, i32, i32) {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return (0, 0, sw.max(0), sh.max(0));
    }
    if (sw as i64) * (dh as i64) > (dw as i64) * (sh as i64) {
        // source is proportionally wider than target: crop left/right of source
        let cw = (((sh as i64) * (dw as i64)) / (dh as i64)).max(1) as i32;
        let cw = cw.min(sw);
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        // target is wider: crop top/bottom of source
        let ch = (((sw as i64) * (dh as i64)) / (dw as i64)).max(1) as i32;
        let ch = ch.min(sh);
        (0, (sh - ch) / 2, sw, ch)
    }
}

/// Destination rect `(dx, dy, dw, dh)` fitting a `bw x bh` content box proportionally into a centered square of `box_side`.
pub(crate) fn fit_centered(bw: i32, bh: i32, box_side: i32) -> (i32, i32, i32, i32) {
    if bw <= 0 || bh <= 0 || box_side <= 0 {
        return (0, 0, 0, 0);
    }
    let k = (box_side as f32 / bw as f32).min(box_side as f32 / bh as f32);
    let w = (bw as f32 * k).round().max(1.0) as i32;
    let h = (bh as f32 * k).round().max(1.0) as i32;
    ((box_side - w) / 2, (box_side - h) / 2, w, h)
}

// ---------------------------------------------------------------- worker + bitmap cache

struct OwnedGpBitmap(*mut GpBitmap);
// GDI+ flat bitmaps are not tied to a thread apartment. They are only painted on Start's UI thread; worker threads build
// and never draw them afterwards. Drop disposes on whichever thread releases the last Arc.
unsafe impl Send for OwnedGpBitmap {}
unsafe impl Sync for OwnedGpBitmap {}

impl Drop for OwnedGpBitmap {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDisposeImage(self.0 as *mut GpImage) };
        }
    }
}

struct LogoBmp {
    img: OwnedGpBitmap,
    full_bleed: bool, // true = pixels cover the whole tile rect -> clip to rounded tile corners when painting
    // Keep the backing pixel Vec alive for the entire lifetime of `img` (GdipCreateBitmapFromScan0 does not copy pixels).
    // Field drop order is declaration order after Drop: `img` (GDI+ image) is freed before `_pixels`.
    _pixels: Vec<u32>,
}
unsafe impl Send for LogoBmp {}
unsafe impl Sync for LogoBmp {}

struct Job {
    aumid: String, // lower case
    w: i32,
    h: i32,
    epoch: u64,
    notify: isize,
}

static GEN: AtomicU64 = AtomicU64::new(1);
static CACHE: LazyLock<Mutex<HashMap<(String, i32, i32), Arc<LogoBmp>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static PENDING: LazyLock<Mutex<HashSet<(String, i32, i32)>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static FAILED: LazyLock<Mutex<HashSet<(String, i32, i32)>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static MANIFESTS: LazyLock<Mutex<HashMap<String, Option<Arc<Vec<(PathBuf, String)>>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static TX: LazyLock<Option<SyncSender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = sync_channel::<Job>(256);
    std::thread::Builder::new().name("uwp-tile-logos".into()).spawn(move || {
        while let Ok(job) = rx.recv() {
            run_job(job);
        }
    }).ok().map(|_| tx)
});

/// Called on Start close. Keep the bounded exact-size logo and manifest caches: jobs are already backgrounded and their
/// results remain valid for the next warm open. Discarding them made every open decode the same Store artwork again and
/// caused a second wave of full-screen repaints. Negative results are retried on the next open in case a package was busy.
pub(crate) fn end() {
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

unsafe fn package_roots_for_family(family: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if family.is_empty() || family.contains(['\\', '/', ':']) {
        return out;
    }
    unsafe {
        let fam = crate::wide(family);
        let (mut count, mut len) = (0u32, 0u32);
        GetPackagesByPackageFamily(fam.as_ptr(), &mut count, std::ptr::null_mut(), &mut len, std::ptr::null_mut());
        if count == 0 || count > 64 || len == 0 || len > 1 << 20 {
            return out;
        }
        let mut names = vec![std::ptr::null_mut::<u16>(); count as usize];
        let mut buf = vec![0u16; len as usize];
        if GetPackagesByPackageFamily(fam.as_ptr(), &mut count, names.as_mut_ptr(), &mut len, buf.as_mut_ptr()) != 0 {
            return out;
        }
        for i in 0..(count as usize).min(names.len()) {
            if names[i].is_null() || out.len() >= 16 {
                break;
            }
            let mut path = [0u16; 1024];
            let mut plen = path.len() as u32;
            if GetPackagePathByFullName(names[i], &mut plen, path.as_mut_ptr()) != 0 {
                continue;
            }
            let n = (plen as usize).min(path.len());
            let s = String::from_utf16_lossy(&path[..n]).trim_end_matches('\0').to_string();
            if !s.is_empty() {
                let p = PathBuf::from(s);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Manifests `(root, xml)` of all packages in the family (deduped by root) so asset lookup is never stuck on one package.
fn manifests_for_family(family: &str) -> Option<Arc<Vec<(PathBuf, String)>>> {
    let key = family.to_ascii_lowercase();
    if let Some(hit) = MANIFESTS.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
        return hit;
    }
    let mut list: Vec<(PathBuf, String)> = Vec::new();
    for root in unsafe { package_roots_for_family(family) } {
        if list.len() >= 16 {
            break;
        }
        let mp = root.join("AppxManifest.xml");
        let ok_meta = std::fs::metadata(&mp).ok().is_some_and(|m| m.is_file() && m.len() > 0 && m.len() <= 4 * 1024 * 1024);
        if !ok_meta {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&mp) {
            let xml = super::livetile::tiledata::decode_payload(&bytes);
            if !xml.is_empty() {
                list.push((root, xml));
            }
        }
    }
    let got = if list.is_empty() { None } else { Some(Arc::new(list)) };
    MANIFESTS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, got.clone());
    got
}

/// Alpha>16 bounding box of a 32bpp ARGB source image in source pixels (reads locked pixels on the caller thread).
unsafe fn alpha_bbox(src: *mut GpBitmap, sw: i32, sh: i32) -> (i32, i32, i32, i32) {
    let r = GpRect { X: 0, Y: 0, Width: sw, Height: sh };
    let mut bd: BitmapData = std::mem::zeroed();
    if sw <= 0 || sh <= 0 || GdipBitmapLockBits(src, &r, 1, PIXEL_FORMAT_32BPP_ARGB, &mut bd) != 0 || bd.Scan0.is_null() {
        return (0, 0, sw, sh);
    }
    let (mut minx, mut miny, mut maxx, mut maxy) = (sw, sh, -1, -1);
    for y in 0..sh {
        let row_ptr = (bd.Scan0 as *const u8).offset((y as isize) * bd.Stride as isize);
        let row = std::slice::from_raw_parts(row_ptr, (sw * 4) as usize);
        for x in 0..sw {
            if row[(x as usize) * 4 + 3] > 16 {
                if x < minx { minx = x; }
                if x > maxx { maxx = x; }
                if y < miny { miny = y; }
                if y > maxy { maxy = y; }
            }
        }
    }
    GdipBitmapUnlockBits(src, &mut bd);
    if maxx < minx || maxy < miny { (0, 0, sw, sh) } else { (minx, miny, maxx - minx + 1, maxy - miny + 1) }
}

/// Premultiplied (PARGB) pre-scaled tile logo of exact `(dst_w, dst_h)` device pixels. `cover` draws full canvas cover-fit
/// (rounded-corner clip on paint); otherwise draws the alpha content bbox proportionally in a centered 80% box. Optional
/// manifest brand `bg` (COLORREF) is baked behind the logo on an opaque full-tile plate when set.
unsafe fn compose_from_source(
    src: *mut GpBitmap,
    sw: i32,
    sh: i32,
    bbox: (i32, i32, i32, i32),
    dst_w: i32,
    dst_h: i32,
    cover: bool,
    bg: Option<u32>,
) -> Option<LogoBmp> {
    if src.is_null() || dst_w <= 0 || dst_h <= 0 || dst_w > 4096 || dst_h > 4096 {
        return None;
    }
    let mut pixels = vec![0u32; (dst_w as usize) * (dst_h as usize)];
    if let Some(c) = bg {
        let r = c & 0xFF;
        let g = (c >> 8) & 0xFF;
        let b = (c >> 16) & 0xFF;
        pixels.fill(0xFF00_0000 | (r << 16) | (g << 8) | b);
    }
    let mut dst: *mut GpBitmap = std::ptr::null_mut();
    if GdipCreateBitmapFromScan0(dst_w, dst_h, dst_w * 4, PIXEL_FORMAT_32BPP_PARGB, pixels.as_ptr() as *const u8, &mut dst) != 0 || dst.is_null() {
        return None;
    }
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if GdipGetImageGraphicsContext(dst as *mut GpImage, &mut g) != 0 || g.is_null() {
        GdipDisposeImage(dst as *mut GpImage);
        return None;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    GdipSetCompositingQuality(g, CompositingQualityHighQuality);
    let img = src as *mut GpImage;
    if cover {
        let (sx, sy, cw, ch) = cover_crop(sw, sh, dst_w, dst_h);
        GdipDrawImageRectRectI(g, img, 0, 0, dst_w, dst_h, sx, sy, cw, ch, UnitPixel, std::ptr::null(), 0, std::ptr::null_mut());
    } else {
        let (bx, by, bw, bh) = bbox;
        let (bx0, by0, side, _) = logo_box(dst_w, dst_h);
        // Cap upscaling of small center glyphs to 1.35x so low-res 44-75px icons are never blurred 3-4x.
        let max_side = ((bw.max(bh) as f32) * 1.35).round().max(32.0) as i32;
        let eff_side = side.min(max_side);
        let (fx, fy, fw, fh) = fit_centered(bw, bh, eff_side);
        let base_dx = bx0 + (side - eff_side) / 2 + fx;
        let base_dy = by0 + (side - eff_side) / 2 + fy;
        GdipDrawImageRectRectI(g, img, base_dx, base_dy, fw, fh, bx, by, bw, bh, UnitPixel, std::ptr::null(), 0, std::ptr::null_mut());
    }
    GdipDeleteGraphics(g);
    let full_bleed = cover || bg.is_some();
    Some(LogoBmp { img: OwnedGpBitmap(dst), full_bleed, _pixels: pixels })
}

fn load_and_compose(file: &Path, dst_w: i32, dst_h: i32, force_cover: bool, bg: Option<u32>) -> Option<LogoBmp> {
    let p: Vec<u16> = file.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    unsafe {
        let mut src: *mut GpBitmap = std::ptr::null_mut();
        if GdipCreateBitmapFromFile(p.as_ptr(), &mut src) != 0 || src.is_null() {
            return None;
        }
        let (mut sw, mut sh) = (0u32, 0u32);
        GdipGetImageWidth(src as _, &mut sw);
        GdipGetImageHeight(src as _, &mut sh);
        if sw == 0 || sh == 0 || sw > 4096 || sh > 4096 {
            GdipDisposeImage(src as _);
            return None;
        }
        let bbox = alpha_bbox(src, sw as i32, sh as i32);
        let (_, _, bw, bh) = bbox;
        let full_bleed_src = bw as i64 * 10 >= sw as i64 * 9 && bh as i64 * 10 >= sh as i64 * 9;
        let cover = force_cover || (dst_w <= dst_h * 3 / 2 && full_bleed_src);
        let out = compose_from_source(src, sw as i32, sh as i32, bbox, dst_w, dst_h, cover, bg);
        GdipDisposeImage(src as _);
        out
    }
}

fn run_job(job: Job) {
    let key = (job.aumid.clone(), job.w, job.h);
    let finish = |failed: bool| {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        if failed {
            FAILED.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone());
        }
        if job.notify != 0 {
            unsafe { PostMessageW(job.notify as HWND, super::WM_START_ICONS, 0, 0) };
        }
    };
    if job.epoch != GEN.load(SeqCst) {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        return;
    }
    let is_wide = job.w > job.h * 3 / 2;
    let made: Option<LogoBmp> = (|| -> Option<LogoBmp> {
        let family = job.aumid.split('!').next()?;
        let mfs = manifests_for_family(family)?;
        let app_id = job.aumid.split_once('!').map(|x| x.1).unwrap_or("");
        for mf in mfs.iter() {
            let Some(v) = parse_visuals(&mf.1, app_id) else { continue };
            if let Some(bg) = v.bg {
                BG_CACHE.lock().unwrap_or_else(|e| e.into_inner()).insert(job.aumid.to_ascii_lowercase(), bg);
            }
            let mut roots: Vec<PathBuf> = vec![mf.0.clone()];
            for (r, _) in mfs.iter() {
                if !roots.contains(r) {
                    roots.push(r.clone());
                }
            }
            // Small tiles prefer Square71x71Logo/SmallLogo; Large prefer Square310x310Logo; Wide prefer Wide310x150Logo.
            let is_small = job.w <= 96 && job.h <= 96;
            let is_large = job.w >= 240 && job.h >= 240;
            if is_small {
                if let Some(srel) = &v.small {
                    if let Some(sf) = roots.iter().find_map(|r| pick_scaled_logo(r, srel)) {
                        if let Some(lb) = load_and_compose(&sf, job.w, job.h, false, v.bg) {
                            return Some(lb);
                        }
                    }
                }
            }
            if is_large {
                if let Some(lrel) = &v.large {
                    if let Some(lf) = roots.iter().find_map(|r| pick_scaled_logo(r, lrel)) {
                        if let Some(lb) = load_and_compose(&lf, job.w, job.h, false, v.bg) {
                            return Some(lb);
                        }
                    }
                }
            }
            if is_wide {
                if let Some(wrel) = &v.wide {
                    if let Some(wf) = roots.iter().find_map(|r| pick_scaled_logo(r, wrel)) {
                        if let Some(lb) = load_and_compose(&wf, job.w, job.h, true, v.bg) {
                            return Some(lb);
                        }
                    }
                }
            }
            if let Some(sqf) = roots.iter().find_map(|r| pick_scaled_logo(r, &v.square)) {
                if let Some(lb) = load_and_compose(&sqf, job.w, job.h, false, v.bg) {
                    return Some(lb);
                }
            }
        }
        None
    })();
    match made {
        Some(lb) if job.epoch == GEN.load(SeqCst) => {
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 256 {
                if let Some(old) = cache.keys().next().cloned() {
                    cache.remove(&old); // drops Arc (frees GDI+ bitmap via Drop)
                }
            }
            cache.insert(key.clone(), Arc::new(lb));
            drop(cache);
            finish(false);
        }
        _ => finish(job.epoch == GEN.load(SeqCst)),
    }
}

static BG_CACHE: std::sync::LazyLock<Mutex<HashMap<String, u32>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Fast check for GPU tile cache keys: true when `(aumid, w, h)` is already decoded in `CACHE`.
pub(crate) fn logo_ready(aumid: &str, w: i32, h: i32) -> bool {
    if aumid.is_empty() || w <= 0 || h <= 0 {
        return false;
    }
    let key = (aumid.to_ascii_lowercase(), w, h);
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&key)
}

/// Cached `VisualElements.BackgroundColor` (COLORREF `0x00BBGGRR`) for `aumid`, if known. Zero I/O on UI thread.
pub(crate) fn brand_bg(aumid: &str) -> Option<u32> {
    if aumid.is_empty() {
        return None;
    }
    BG_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&aumid.to_ascii_lowercase()).copied()
}

/// UI-thread tile painter (called from `start::tile` when the UWP app has no live face): true = crisp full-tile brand logo
/// drawn; false = not cached yet (job queued once in background) -> caller paints its existing fallback icon/label for now.
pub(crate) unsafe fn draw_uwp_logo(dc: HDC, aumid: &str, rc: RECT, rad: i32) -> bool {
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    if aumid.is_empty() || w <= 0 || h <= 0 {
        return false;
    }
    let aumid_lc = aumid.to_ascii_lowercase();
    let key = (aumid_lc.clone(), w, h);
    let found = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
    let Some(logo) = found else {
        let already_bad = FAILED.lock().unwrap_or_else(|e| e.into_inner()).contains(&key);
        if !already_bad {
            let mut pend = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            if pend.insert(key.clone()) {
                drop(pend);
                let target_hwnd = if !super::FH.get().is_null() { super::FH.get() } else { super::start_desktop_hwnd() };
                let notify = if target_hwnd.is_null() { 0 } else { target_hwnd as isize };
                let epoch = GEN.load(SeqCst);
                let sent = TX.as_ref().map(|tx| tx.try_send(Job { aumid: aumid_lc, w, h, epoch, notify }).is_ok()).unwrap_or(false);
                if !sent {
                    // Channel transiently full (e.g. toggling "Show more tiles"): remove from PENDING so next paint retries.
                    PENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                }
            }
        }
        return false;
    };
    // GDI+ snapshots the HDC clip region when GdipCreateFromHDC is called, so any rounded/rect clip
    // (as well as scroll-viewport / shift_strip clips already on `dc`) MUST be respected by creating
    // a fresh GpGraphics AFTER applying the clip rather than reusing frame-start `paint_g_for(dc)`.
    let need_clip = rad > 0 || logo.full_bleed;
    let saved = if need_clip {
        let s = SaveDC(dc);
        let rg = if rad > 0 {
            CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, rad, rad)
        } else {
            CreateRectRgn(rc.left, rc.top, rc.right, rc.bottom)
        };
        if !rg.is_null() {
            ExtSelectClipRgn(dc, rg, RGN_AND);
            DeleteObject(rg as _);
        }
        s
    } else {
        0
    };
    let mut own: *mut GpGraphics = std::ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut own) != 0 || own.is_null() {
        if need_clip {
            RestoreDC(dc, saved);
        }
        return false;
    }
    GdipDrawImageRectI(own, logo.img.0 as _, rc.left, rc.top, w, h);
    GdipDeleteGraphics(own);
    if need_clip {
        RestoreDC(dc, saved);
    }
    true
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn appsfolder_aumid_only_accepts_app_ids() {
        assert_eq!(appsfolder_aumid(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string()));
        assert_eq!(appsfolder_aumid(r"SHELL:APPSFOLDER\abc"), Some("abc".to_string()));
        assert_eq!(appsfolder_aumid(r"shell:AppsFolder\"), None);
        assert_eq!(appsfolder_aumid(r"shell:AppsFolder\sub\dir"), None);
        assert_eq!(appsfolder_aumid(r"C:\Apps\app.exe"), None);
        assert_eq!(appsfolder_aumid(r"shell:Apps\foo"), None);
    }

    #[test]
    fn rel_asset_normalizes_and_blocks_traversal() {
        assert_eq!(rel_asset(r"Assets\Square150x150Logo.png"), Some(PathBuf::from(r"Assets\Square150x150Logo.png")));
        assert_eq!(rel_asset("ms-appx:///Assets/Logo.png"), Some(PathBuf::from(r"Assets\Logo.png")));
        assert_eq!(rel_asset("/Images/Tile.png"), Some(PathBuf::from(r"Images\Tile.png")));
        assert_eq!(rel_asset(r"Assets\..\evil.png"), None);
        assert_eq!(rel_asset(r"C:\Windows\evil.png"), None);
        assert_eq!(rel_asset("  "), None);
    }

    #[test]
    fn background_color_hex_and_transparent() {
        assert_eq!(parse_background_color("#0078D7"), Some(0x00D77800)); // COLORREF BGR
        assert_eq!(parse_background_color("#FF2F1663"), Some(0x0063162F));
        assert_eq!(parse_background_color("transparent"), None);
        assert_eq!(parse_background_color("Transparent"), None);
        assert_eq!(parse_background_color("red"), None);
    }

    #[test]
    fn parse_visuals_selects_requested_application_and_handles_namespaces() {
        let xml = r##"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10">
  <Applications>
    <Application Id="OtherApp" Executable="a.exe">
      <uap:VisualElements Square150x150Logo="Assets\Other150.png" BackgroundColor="#111111" />
    </Application>
    <Application Id="App" Executable="b.exe">
      <uap:VisualElements Square150x150Logo="Assets\Main150.png" Wide310x150Logo="Assets\Wide310.png" BackgroundColor="#0078D7" />
    </Application>
  </Applications>
</Package>"##;
        let v = parse_visuals(xml, "app").unwrap();
        assert_eq!(v.square, r"Assets\Main150.png");
        assert_eq!(v.wide.as_deref(), Some(r"Assets\Wide310.png"));
        assert_eq!(v.bg, Some(0x00D77800));
        let v2 = parse_visuals(xml, "NoSuchId").unwrap();
        assert_eq!(v2.square, r"Assets\Other150.png");
        assert_eq!(v2.bg, Some(0x00111111));
        let xml3 = xml.replace(r#"Wide310x150Logo="Assets\Wide310.png""#, r#"Wide310x150Logo="transparent""#);
        assert_eq!(parse_visuals(&xml3, "App").unwrap().wide, None);
        assert_eq!(parse_visuals("<broken", "App"), None);
    }

    #[test]
    fn pick_scaled_logo_prefers_scale200_and_skips_contrast() {
        let dir = std::env::temp_dir().join(format!("winrust-logo-pick-{}", std::process::id()));
        let assets = dir.join("Assets");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&assets).unwrap();
        for n in ["Tile.png", "Tile.scale-100.png", "Tile.scale-150.png", "Tile.scale-200.png", "Tile.scale-400.png", "Tile.scale-200_contrast-black.png"] {
            fs::write(assets.join(n), b"x").unwrap();
        }
        let picked = pick_scaled_logo(&dir, r"Assets\Tile.png").unwrap();
        assert_eq!(picked.file_name().unwrap().to_string_lossy(), "Tile.scale-400.png");
        fs::remove_file(assets.join("Tile.scale-400.png")).unwrap();
        assert_eq!(pick_scaled_logo(&dir, r"Assets\Tile.png").unwrap().file_name().unwrap().to_string_lossy(), "Tile.scale-200.png");
        fs::remove_file(assets.join("Tile.scale-200.png")).unwrap();
        assert_eq!(pick_scaled_logo(&dir, r"Assets\Tile.png").unwrap().file_name().unwrap().to_string_lossy(), "Tile.scale-150.png");
        fs::remove_file(assets.join("Tile.scale-150.png")).unwrap();
        assert_eq!(pick_scaled_logo(&dir, r"Assets\Tile.png").unwrap().file_name().unwrap().to_string_lossy(), "Tile.scale-100.png");
        fs::remove_file(assets.join("Tile.scale-100.png")).unwrap();
        assert_eq!(pick_scaled_logo(&dir, r"Assets\Tile.png").unwrap().file_name().unwrap().to_string_lossy(), "Tile.png");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pidl_and_name_aumid_matching_and_stem() {
        assert_eq!(aumid_from_pidl_strings(Some(r"shell:AppsFolder\AbC_1!App"), None), Some("AbC_1!App".into()));
        assert_eq!(aumid_from_pidl_strings(Some(r"C:\Windows\notepad.exe"), Some("Family_123!App")), Some("Family_123!App".into()));
        assert_eq!(aumid_from_pidl_strings(None, Some(r"sub\dir")), None);
        assert_eq!(aumid_from_pidl_strings(None, Some("foo.exe")), None);
        assert!(!plausible_uwp_aumid("PlainWin32AppId")); // no `!` publisher separator -> treated as Win32
        assert!(plausible_uwp_aumid("Family_8wekyb3d8bbwe!App"));

        let apps = vec![
            ("abcNotes".to_string(), "AbCNotesFamily_publisher!App".to_string()),
            ("ACG Player".to_string(), "ACGPlayerFamily_pub!App".to_string()),
            ("Plain".to_string(), "SomeDoc.pdf".to_string()), // non-UWP AppsFolder entry ignored by name
        ];
        assert_eq!(match_apps_folder_aumid("abcnotesfamily_publisher!app", &apps), Some("AbCNotesFamily_publisher!App".into()));
        assert_eq!(match_apps_folder_name("abcnotes", &apps), Some("AbCNotesFamily_publisher!App".into()));
        assert_eq!(match_apps_folder_name("Plain", &apps), None);
        assert_eq!(lnk_stem(r"C:\Users\X\Start Menu\abcNotes.lnk"), "abcNotes");
        assert_eq!(lnk_stem("abcNotes.LNK"), "abcNotes");
        assert_eq!(lnk_stem("plain"), "plain");
    }

    #[test]
    fn logo_box_is_centered_80_percent_full_tile() {
        let (x, y, side, side_h) = logo_box(180, 180);
        assert_eq!(side, 144);
        assert_eq!(side_h, 144);
        assert!((x - 18).abs() <= 1 && (y - 18).abs() <= 1);
        let (wx, wy, wside, _) = logo_box(445, 210);
        assert_eq!(wside, 168); // 80% of shorter side (210), centered vertically on full tile height
        assert!((wy - 21).abs() <= 1 && wx >= 0);
    }

    #[test]
    fn cover_crop_and_fit_centered_preserve_aspect() {
        // 300x300 source into 465x225 wide target: crop top/bottom -> cw=300, ch=(300*225)/465=145, sy=(300-145)/2=77
        assert_eq!(cover_crop(300, 300, 465, 225), (0, 77, 300, 145));
        // 465x225 wide source into 300x300 square target: crop sides -> cw=(225*300)/300=225, ch=225, sx=(465-225)/2=120
        assert_eq!(cover_crop(465, 225, 300, 300), (120, 0, 225, 225));
        assert_eq!(cover_crop(300, 300, 300, 300), (0, 0, 300, 300));
        assert_eq!(fit_centered(100, 50, 100), (0, 25, 100, 50));
        assert_eq!(fit_centered(50, 100, 100), (25, 0, 50, 100));
    }
}


#[cfg(test)]
mod preview_tests {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};

    fn put_px(buf: &mut [u32], w: i32, h: i32, x: i32, y: i32, argb: u32) {
        if x < 0 || y < 0 || x >= w || y >= h { return; }
        let a = (argb >> 24) & 0xFF;
        if a == 0 { return; }
        if a == 255 { buf[(y * w + x) as usize] = argb; return; }
        let i = (y * w + x) as usize;
        let dst = buf[i];
        let inv = 255 - a;
        let ch = |sh: u32| -> u32 {
            let s = (argb >> sh) & 0xFF;
            let d = (dst >> sh) & 0xFF;
            let v = (s * a + d * inv) / 255;
            v.min(255)
        };
        buf[i] = 0xFF00_0000 | (ch(16) << 16) | (ch(8) << 8) | ch(0);
    }

    fn rounded_fill(buf: &mut [u32], w: i32, h: i32, x0: i32, y0: i32, rw: i32, rh: i32, rad: i32, argb: u32) {
        for y in y0..(y0 + rh).min(h) {
            for x in x0..(x0 + rw).min(w) {
                let dx = (x0 + rad - x).max(x - (x0 + rw - rad - 1)).max(0);
                let dy = (y0 + rad - y).max(y - (y0 + rh - rad - 1)).max(0);
                let d2 = dx * dx + dy * dy;
                let inside = if rad > 0 { d2 <= rad * rad } else { true };
                if inside { put_px(buf, w, h, x, y, argb); }
            }
        }
    }

    fn circle_glyph(rad_px: i32, bg_col: u32, ring_col: u32, ring_r: i32) -> (Vec<u32>, *mut GpBitmap) {
        let s = 300i32;
        let mut px = vec![0u32; (s * s) as usize];
        for y in 0..s {
            for x in 0..s {
                let dx = x - s / 2;
                let dy = y - s / 2;
                let d2 = dx * dx + dy * dy;
                if d2 <= rad_px * rad_px {
                    px[(y * s + x) as usize] = bg_col;
                }
                let r2 = (d2 as f32).sqrt();
                if (r2 - ring_r as f32).abs() < 8.0 {
                    px[(y * s + x) as usize] = ring_col;
                }
            }
        }
        let mut bmp: *mut GpBitmap = std::ptr::null_mut();
        unsafe {
            GdipCreateBitmapFromScan0(s, s, s * 4, PIXEL_FORMAT_32BPP_PARGB, px.as_ptr() as *const u8, &mut bmp);
        }
        (px, bmp)
    }

    fn full_bleed_tile() -> (Vec<u32>, *mut GpBitmap) {
        let (w, h) = (300i32, 300i32);
        let mut px = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                px[(y * w + x) as usize] = 0xFF26_2340;
            }
        }
        // Pink mountain peaks polygon-ish triangles (premultiplied opaque).
        for y in 70i32..240i32 {
            for x in 45i32..255i32 {
                let line_y = 75 + (x - 120).abs();
                if y >= line_y && y <= 235 {
                    px[(y * w + x) as usize] = 0xFFD8_80F0;
                }
                let line_y2 = 95 + (x - 195).abs();
                if x >= 125 && x < 265 && y >= line_y2 && y <= 235 {
                    px[(y * w + x) as usize] = 0xFFC0_68D8;
                }
            }
        }
        let mut bmp: *mut GpBitmap = std::ptr::null_mut();
        unsafe { GdipCreateBitmapFromScan0(w, h, w * 4, PIXEL_FORMAT_32BPP_PARGB, px.as_ptr() as *const u8, &mut bmp); }
        (px, bmp)
    }

    fn wide_banner() -> (Vec<u32>, *mut GpBitmap) {
        let (w, h) = (620i32, 300i32);
        let mut px = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let t = x as f32 / w as f32;
                let r = (0x3B as f32 + 40.0 * t) as u32;
                let g = (0x24 as f32 + 20.0 * t) as u32;
                let b = (0x80 as f32 + 40.0 * t) as u32;
                px[(y * w + x) as usize] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
        rounded_fill(&mut px, w, h, 40, 85, 140, 130, 24, 0xFFF0_FFFF);
        for i in 0..5 {
            rounded_fill(&mut px, w, h, 230, 75 + i * 32, 260 - i * 32, 16, 6, 0xFFD8_C8FF);
        }
        let mut bmp: *mut GpBitmap = std::ptr::null_mut();
        unsafe { GdipCreateBitmapFromScan0(w, h, w * 4, PIXEL_FORMAT_32BPP_PARGB, px.as_ptr() as *const u8, &mut bmp); }
        (px, bmp)
    }

    #[test]
    fn capture_uwp_tile_logo_preview() {
        let Ok(dir) = std::env::var("WINRUST_K89C_SHOT_DIR") else { return };
        unsafe {
            let (mut tok, mut inp): (usize, windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput) = (0, std::mem::zeroed());
            inp.GdiplusVersion = 1;
            windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut tok, &inp, std::ptr::null_mut());
        }
        end();
        let (w, h) = (1400i32, 940i32);
        let mut base = vec![0xFF1E_1434u32; (w * h) as usize];
        // Accent tile bases for 4 medium tiles + 1 wide row + 2 wide tiles (all drawn through real draw_uwp_logo).
        let s = 210i32;
        let gap = 18i32;
        let x0 = 40i32;
        let y_sq = 80i32;
        let y_wide = 410i32;
        let wide_w = 445i32;
        let accent = 0xFF9B_7BD8u32; // BGRA little-endian u32 for violet tile (#8D73D6-ish)
        for i in 0..4 {
            rounded_fill(&mut base, w, h, x0 + i * (s + gap), y_sq, s, s, 14, accent);
        }
        rounded_fill(&mut base, w, h, x0, y_wide, wide_w, s, 14, accent);
        rounded_fill(&mut base, w, h, x0 + wide_w + gap, y_wide, wide_w, s, 14, accent);
        rounded_fill(&mut base, w, h, x0 + 2 * (wide_w + gap), y_sq, s, 330, 14, accent); // Large square tile base

        let screen = unsafe { GetDC(std::ptr::null_mut()) };
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = unsafe { CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
        let dc = unsafe { CreateCompatibleDC(screen) };
        unsafe {
            SelectObject(dc, hbmp as _);
            SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, base.as_ptr() as *const c_void, &bmi, DIB_RGB_COLORS);
        }
        let (px1, b1) = circle_glyph(95, 0xFF2B_7DE9, 0xFFF4_F8FF, 46);
        let (px2, b2) = full_bleed_tile();
        let (px3, b3) = circle_glyph(105, 0xFFD9_5B26, 0xFFFFF0E0, 58);
        let (px4, b4) = circle_glyph(88, 0xFF1B_9E8A, 0xFFEA_FFFF, 40);
        let (px5, b5) = wide_banner();

        let mk_src_bbox = |b: *mut GpBitmap, sw: i32, sh: i32| unsafe { alpha_bbox(b, sw, sh) };
        // Build real LogoBmp objects through compose_from_source and place them in CACHE under test AUMIDs.
        let entries: Vec<(&str, i32, i32, Arc<LogoBmp>)> = unsafe {
            vec![
                ("p1!app", s, s, Arc::new(compose_from_source(b1, 300, 300, mk_src_bbox(b1, 300, 300), s, s, false, None).unwrap())),
                ("p2!app", s, s, Arc::new(compose_from_source(b2, 300, 300, mk_src_bbox(b2, 300, 300), s, s, true, None).unwrap())),
                ("p3!app", s, s, Arc::new(compose_from_source(b3, 300, 300, mk_src_bbox(b3, 300, 300), s, s, false, None).unwrap())),
                ("p4!app", s, s, Arc::new(compose_from_source(b4, 300, 300, mk_src_bbox(b4, 300, 300), s, s, false, None).unwrap())),
                // Wide tile 1 uses wide banner (cover); wide tile 2 uses square icon fallback (centered big icon).
                ("p5!app", wide_w, s, Arc::new(compose_from_source(b5, 620, 300, mk_src_bbox(b5, 620, 300), wide_w, s, true, None).unwrap())),
                ("p3!app-w", wide_w, s, Arc::new(compose_from_source(b3, 300, 300, mk_src_bbox(b3, 300, 300), wide_w, s, false, None).unwrap())),
                // Large square uses unplated icon (80% fill) with brand bg plate to show brand-color tile plate:
                ("p1lg!app", 330, 330, Arc::new(compose_from_source(b1, 300, 300, mk_src_bbox(b1, 300, 300), 330, 330, false, Some(0x00D77800)).unwrap())),
            ]
        };
        for (id, tw, th, lb) in &entries {
            CACHE.lock().unwrap_or_else(|e| e.into_inner()).insert((id.to_ascii_lowercase(), *tw, *th), lb.clone());
        }
        unsafe {
            for i in 0..4 {
                let ids = ["p1!app", "p2!app", "p3!app", "p4!app"];
                let aum = ids[i];
                let rc = RECT { left: x0 + i as i32 * (s + gap), top: y_sq, right: x0 + i as i32 * (s + gap) + s, bottom: y_sq + s };
                draw_uwp_logo(dc, aum, rc, 14);
            }
            draw_uwp_logo(dc, "p5!app", RECT { left: x0, top: y_wide, right: x0 + wide_w, bottom: y_wide + s }, 14);
            draw_uwp_logo(dc, "p3!app-w", RECT { left: x0 + wide_w + gap, top: y_wide, right: x0 + 2 * wide_w + gap, bottom: y_wide + s }, 14);
            draw_uwp_logo(dc, "p1lg!app", RECT { left: x0 + 2 * (wide_w + gap), top: y_sq, right: x0 + 2 * (wide_w + gap) + 330, bottom: y_sq + 330 }, 14);
            // Labels
            let f = crate::charms::draw::font(20, 400, "Segoe UI");
            crate::charms::draw::text(dc, "Native Square150x150Logo fills the tile (no live tile notifications -> big brand logo)", RECT { left: x0, top: 18, right: 980, bottom: 52 }, 0x00FF_FFFF, f, 0x20);
            crate::charms::draw::text(dc, "Wide tile with Wide logo (cover)   |   Wide tile with square icon fallback (centered)", RECT { left: x0, top: y_wide - 42, right: 1000, bottom: y_wide - 8 }, 0x00FF_FFFF, f, 0x20);
            crate::charms::draw::text(dc, "Large tile + brand plate", RECT { left: x0 + 2 * (wide_w + gap), top: 18, right: w - 10, bottom: 52 }, 0x00FF_FFFF, f, 0x20);
            crate::charms::draw::text(dc, "When app HAS tile notifications (or badge / calendar / clock), the live face above draws instead of this fallback.", RECT { left: x0, top: 680, right: w - 20, bottom: 715 }, 0x00D8_D8D8, f, 0x20 | 0x04 | 0x01);
            crate::charms::draw::text(dc, "Premultiplied ARGB assets -> smooth anti-aliased icon borders, no white halo.", RECT { left: x0, top: 716, right: w - 20, bottom: 750 }, 0x00D8_D8D8, f, 0x20 | 0x04 | 0x01);
            let f_lbl = crate::charms::draw::font(18, 400, "Segoe UI");
            let lbl_over = |nm: &str, x: i32, y: i32, wbox: i32| {
                let sh_r = RECT { left: x + 2, top: y + 2, right: x + wbox + 2, bottom: y + 34 };
                crate::charms::draw::text(dc, nm, sh_r, 0x0018_1818, f_lbl, 0x20);
                let r = RECT { left: x, top: y, right: x + wbox, bottom: y + 32 };
                crate::charms::draw::text(dc, nm, r, 0x00FF_FFFF, f_lbl, 0x20);
            };
            for (i, nm) in ["Notes App", "Photo Tile", "Orange Player", "Teal App"].iter().enumerate() {
                let l = x0 + i as i32 * (s + gap) + 12;
                lbl_over(nm, l, y_sq + s - 38, s - 16);
            }
            lbl_over("Wide App", x0 + 12, y_wide + s - 38, wide_w - 20);
            lbl_over("Name over icon", x0 + wide_w + gap + 12, y_wide + s - 38, wide_w - 20);
            DeleteObject(f_lbl as _);
            DeleteObject(f as _);

            // Save BMP
            let mut raw = vec![0u8; (w * h * 4) as usize];
            GetDIBits(dc, hbmp as _, 0, h as u32, raw.as_mut_ptr() as *mut c_void, &mut bmi, DIB_RGB_COLORS);
            for px in raw.chunks_exact_mut(4) { px[3] = 255; }
            let mut hdr = Vec::with_capacity(54 + raw.len());
            hdr.extend_from_slice(b"BM");
            hdr.extend_from_slice(&((54 + raw.len()) as u32).to_le_bytes());
            hdr.extend_from_slice(&[0u8; 4]);
            hdr.extend_from_slice(&54u32.to_le_bytes());
            hdr.extend_from_slice(&40u32.to_le_bytes());
            hdr.extend_from_slice(&w.to_le_bytes());
            hdr.extend_from_slice(&(-h).to_le_bytes());
            hdr.extend_from_slice(&1u16.to_le_bytes());
            hdr.extend_from_slice(&32u16.to_le_bytes());
            hdr.extend_from_slice(&0u32.to_le_bytes());
            hdr.extend_from_slice(&raw.len().to_le_bytes());
            hdr.extend_from_slice(&[0u8; 16]);
            hdr.extend_from_slice(&raw);
            std::fs::write(std::path::Path::new(&dir).join("09-uwp-tiles.bmp"), hdr).unwrap();

            drop(entries);
            CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
            for b in [b1, b2, b3, b4, b5] { GdipDisposeImage(b as *mut GpImage); }
            drop((px1, px2, px3, px4, px5));
            DeleteObject(hbmp as _);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
        end();
    }
}
