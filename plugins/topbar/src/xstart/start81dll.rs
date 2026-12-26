//! Optional, user-supplied Windows resource DLLs for the 8.1 Start pattern picker.
//!
//! Nothing from the DLL is redistributed or executed: LOAD_LIBRARY_AS_IMAGE_RESOURCE maps its resources as data and
//! suppresses DllMain. Only the documented numeric Start-pattern ranges are exposed. The selected DLL stays a local,
//! user-owned dependency; the WinRust package itself contains only original procedural patterns.
use std::{collections::HashMap, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HGLOBAL, HMODULE},
    System::LibraryLoader::{
        EnumResourceNamesW, EnumResourceTypesW, FindResourceW, LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE,
        LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW, LoadResource, LockResource, SizeofResource,
    },
};

pub(super) const MAX_RESOURCES: usize = 8192;
const MAX_EMBEDDED_PER_BUNDLE: usize = 160;
const PNG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const ACCF_MAGIC: u32 = 0x0007_acCF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Embedded {
    parent: u16,
    offset: u32,
    len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ResourceType {
    Id(u16),
    Name(Vec<u16>),

}

impl ResourceType {
    fn as_ptr(&self) -> windows_sys::core::PCWSTR {
        match self {
            Self::Id(id) => *id as usize as _,
            Self::Name(name) => name.as_ptr(),
        }
    }

    fn is_named_png(&self) -> bool {
        matches!(self, Self::Name(n) if n.get(0..4) == Some(&[b'P' as u16, b'N' as u16, b'G' as u16, 0]))
    }

    /// Lower rank wins when one numeric ID is stored under several resource types (type-3 icons must never replace PNGs).
    fn preference(&self) -> u8 {
        if self.is_named_png() {
            0
        } else {
            match self {
                Self::Id(2) => 1,
                Self::Id(10) => 2,
                Self::Id(3) => 4,
                _ => 3,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Resource {
    pub id: u16,
    pub width: u32,
    pub height: u32,
    kind: ResourceType,
    embedded: Option<Embedded>,
}

/// One sprite or band PNG inside a pattern bundle. `bytes_id(id)` returns the exact PNG file bytes.
#[derive(Clone, Copy, Debug)]
pub(super) struct LayerSpec {
    pub id: u16,
    pub width: i32,
    pub height: i32,
    pub cb: u32, // COLORREF accent-linked base color recorded by ACCF
}

/// One 64-byte keyframe node from the primary inner ACCF composition chunk.
/// `layer == -1` marks a group transform; `layer >= 0` indexes `BundlePlan::layers`.
#[derive(Clone, Copy, Debug)]
pub(super) struct NodeSpec {
    pub layer: i32,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub group_tag: u32,
    pub bottom_anchor: bool,
}

pub(super) struct BundlePlan {
    pub preview: u16,
    pub layers: Vec<LayerSpec>,
    pub all_layer_ids: Vec<u16>,
    pub nodes: Vec<NodeSpec>,
    pub root_scale: f32,
    pub has_accf: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LayerTint {
    Keep,
    /// Layer pixels are shaded around `cb` (accent-linked palette color): remap shading to the user's accent.
    AccentCb(u32),
    /// Monochrome alpha-mask artwork tinted to lighter shades of the current background family.
    BgMono,
    /// Geometric tiger artwork: warm tan pixels follow `accent` (gold by default), plum stripes stay deep plum.
    TigerTwoTone,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Placement {
    pub layer_id: u16,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub tint: LayerTint,
    /// Optional source rectangle. `src_w <= 0 || src_h <= 0` selects from `(src_x, src_y)` to the image edge.
    pub src_x: i32,
    pub src_y: i32,
    pub src_w: i32,
    pub src_h: i32,
    /// Optional parallelogram `[top-left, top-left + U, top-left + V]` mapping the full source rectangle.
    pub quad: Option<[(i32, i32); 3]>,
}

impl Placement {
    fn full(layer_id: u16, x: i32, y: i32, w: i32, h: i32, tint: LayerTint) -> Self {
        Self { layer_id, x, y, w, h, tint, src_x: 0, src_y: 0, src_w: 0, src_h: 0, quad: None }
    }
}

/// Builds a parallelogram placement from source (0,0) -> `p0`, (w,0) -> `p0 + u`, (0,h) -> `p0 + v`.
/// `x, y, w, h` carry the bounding box so callers and unit tests can bounds-check and cull uniformly.
fn quad_placement(layer_id: u16, p0: (f32, f32), u: (f32, f32), v: (f32, f32), tint: LayerTint) -> Placement {
    let corners = [p0, (p0.0 + u.0, p0.1 + u.1), (p0.0 + v.0, p0.1 + v.1), (p0.0 + u.0 + v.0, p0.1 + u.1 + v.1)];
    let min_x = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min).round() as i32;
    let max_x = corners.iter().map(|c| c.0).fold(f32::NEG_INFINITY, f32::max).round() as i32;
    let min_y = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min).round() as i32;
    let max_y = corners.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max).round() as i32;
    let mut pl = Placement::full(layer_id, min_x, min_y, (max_x - min_x).max(1), (max_y - min_y).max(1), tint);
    let r = |p: (f32, f32)| (p.0.round() as i32, p.1.round() as i32);
    pl.quad = Some([r(p0), r(corners[1]), r(corners[2])]);
    pl
}

pub(super) struct Catalog {
    module: HMODULE,
    pub resources: Vec<Resource>,
    embedded: Vec<Resource>,
    plans: Vec<BundlePlan>,
}

fn integer_id(p: windows_sys::core::PCWSTR) -> Option<u16> {
    (!p.is_null() && (p as usize) <= u16::MAX as usize).then_some(p as usize as u16)
}

fn pattern_id(id: u16) -> bool {
    (10_000..=11_999).contains(&id) || (20_000..=22_200).contains(&id)
}

fn resource_type(p: windows_sys::core::PCWSTR) -> Option<ResourceType> {
    if p.is_null() {
        return None;
    }
    if let Some(id) = integer_id(p) {
        return Some(ResourceType::Id(id));
    }
    unsafe {
        let len = (0..256).take_while(|i| *p.add(*i) != 0).count();
        (len < 256).then(|| ResourceType::Name(std::slice::from_raw_parts(p, len).iter().copied().chain(Some(0)).collect()))
    }
}

unsafe extern "system" fn enum_name(_module: HMODULE, kind: windows_sys::core::PCWSTR, name: windows_sys::core::PCWSTR, lp: isize) -> i32 {
    let out = &mut *(lp as *mut Vec<Resource>);
    let Some(id) = integer_id(name).filter(|id| pattern_id(*id)) else { return 1 };
    let Some(kind) = resource_type(kind) else { return 1 };
    if !out.iter().any(|r| r.id == id && r.kind == kind) {
        out.push(Resource { id, width: 0, height: 0, kind, embedded: None });
    }
    (out.len() < MAX_RESOURCES) as i32
}

unsafe extern "system" fn enum_type(module: HMODULE, kind: windows_sys::core::PCWSTR, lp: isize) -> i32 {
    if resource_type(kind).is_some() {
        EnumResourceNamesW(module, kind, Some(enum_name), lp);
    }
    let out = &*(lp as *const Vec<Resource>);
    (out.len() < MAX_RESOURCES) as i32
}

unsafe fn raw_bytes(module: HMODULE, id: u16, kind: &ResourceType) -> Option<Vec<u8>> {
    let found = FindResourceW(module, id as usize as _, kind.as_ptr());
    if found.is_null() {
        return None;
    }
    let size = SizeofResource(module, found) as usize;
    if !(8..=16 * 1024 * 1024).contains(&size) {
        return None;
    }
    let loaded: HGLOBAL = LoadResource(module, found);
    let data = LockResource(loaded) as *const u8;
    if data.is_null() {
        return None;
    }
    Some(std::slice::from_raw_parts(data, size).to_vec())
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(PNG) || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let (w, h) = (u32::from_be_bytes(bytes[16..20].try_into().ok()?), u32::from_be_bytes(bytes[20..24].try_into().ok()?));
    (w > 0 && h > 0 && w <= 4096 && h <= 4096).then_some((w, h))
}

/// Validates one complete PNG stream starting at `at`, walking chunk boundaries through IEND within `limit`.
/// Returns `(png_end_offset, width, height)`. Never reads past `limit` or accepts unbounded chunk lengths.
fn png_end_at(bytes: &[u8], at: usize, limit: usize) -> Option<(usize, u32, u32)> {
    let limit = limit.min(bytes.len());
    if at.checked_add(24)? > limit || !bytes.get(at..at + 8)?.eq(PNG) {
        return None;
    }
    let (w, h) = png_dimensions(bytes.get(at..limit)?)?;
    let mut p = at + 8;
    let mut chunks = 0usize;
    while p.checked_add(12)? <= limit {
        let len = u32::from_be_bytes(bytes.get(p..p + 4)?.try_into().ok()?) as usize;
        let next = p.checked_add(12)?.checked_add(len)?;
        if next > limit || len > 32 * 1024 * 1024 {
            return None;
        }
        let kind = bytes.get(p + 4..p + 8)?;
        p = next;
        chunks += 1;
        if kind == b"IEND" {
            return (chunks >= 2).then_some((p, w, h));
        }
        if chunks > 65_536 {
            return None;
        }
    }
    None
}

/// First complete PNG whose signature lies in `[start, search_end)`, bounded by the file itself (an ACCF block's `len`
/// can overlap the next record's range, so PNG validation always uses the IEND walk rather than `start + len`).
fn png_in_range(bytes: &[u8], start: usize, search_end: usize) -> Option<(usize, usize, u32, u32)> {
    if start >= bytes.len() {
        return None;
    }
    let search_end = search_end.min(bytes.len());
    let rel = bytes.get(start..search_end)?.windows(8).position(|w| w == PNG)?;
    let at = start + rel;
    let (end, w, h) = png_end_at(bytes, at, bytes.len())?;
    Some((at, end, w, h))
}

/// Unique complete PNG streams in a whole bundle (by file start offset), in file order, bounded count.
fn carve_pngs(bytes: &[u8]) -> Vec<(u32, u32, u32, u32)> {
    let mut out: Vec<(u32, u32, u32, u32)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut from = 0usize;
    while from + 24 <= bytes.len() && out.len() < MAX_EMBEDDED_PER_BUNDLE {
        let Some(found) = bytes[from..].windows(8).position(|w| w == PNG) else { break };
        let at = from + found;
        match png_end_at(bytes, at, bytes.len()) {
            Some((end, w, h)) => {
                if seen.insert(at) {
                    out.push((at as u32, (end - at) as u32, w, h));
                }
                from = end;
            }
            None => from = at + 8,
        }
    }
    out
}

fn find_magic_u32(bytes: &[u8], from: usize, magic: u32) -> Option<usize> {
    let needle = magic.to_le_bytes();
    bytes.get(from..)?.windows(4).position(|w| w == needle).map(|p| from + p)
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn read_f32(bytes: &[u8], at: usize) -> f32 {
    f32::from_bits(read_u32(bytes, at))
}

fn valid_inner_chunk(bytes: &[u8], off: usize) -> Option<usize> {
    if off.checked_add(32)? > bytes.len() || read_u32(bytes, off) != ACCF_MAGIC {
        return None;
    }
    let canvas_w = read_f32(bytes, off + 4);
    let cnt = read_u32(bytes, off + 8);
    if !(canvas_w.is_finite() && canvas_w > 0.0 && canvas_w < 100_000.0) || !(1..200).contains(&cnt) {
        return None;
    }
    let rec_end = off.checked_add(0x20)?.checked_add(cnt as usize * 32)?;
    (rec_end <= bytes.len()).then_some(rec_end)
}

/// Parses inner chunk 1's 32-byte layer records and 64-byte transform keyframe nodes.
/// Layer `i` is `plan.layers[i]` 1:1 (`w == 0` placeholder when the record has no PNG at its exact pool offset);
/// node sprite `layer` is the raw record index (`r[1]`), `-1` for groups. Pure and unit-testable.
fn parse_inner_plan(bytes: &[u8]) -> Option<(Vec<(usize, usize, u32, u32, u32)>, Vec<(i32, f32, f32, f32, u32, bool)>, f32)> {
    let mut scan = 0usize;
    let mut inner: Option<(usize, usize, usize)> = None;
    while let Some(off) = find_magic_u32(bytes, scan, ACCF_MAGIC) {
        scan = off + 4;
        if let Some(rec_end) = valid_inner_chunk(bytes, off) {
            let cnt = read_u32(bytes, off + 8) as usize;
            inner = Some((off, rec_end, cnt));
            break;
        }
    }
    let (off, rec_end, cnt) = inner?;

    // Layer record `r[1]` is a byte offset relative to the PNG pool base; record 0 normally has `r[1] == 0`,
    // so `pool_base` equals the first valid PNG's byte offset in the bundle. Fall back to a bounded forward
    // search only when the exact pool-relative slot is not a PNG header.
    let all_pngs = carve_pngs(bytes);
    let first_png_at = all_pngs.first().map(|p| p.0 as usize).unwrap_or(0);
    let r0_s = read_u32(bytes, off + 0x20 + 4) as usize;
    let pool_base = first_png_at.checked_sub(r0_s);

    let mut raw_layers: Vec<(usize, usize, u32, u32, u32)> = Vec::with_capacity(cnt);
    for i in 0..cnt {
        let ro = off + 0x20 + i * 32;
        let s = read_u32(bytes, ro + 4) as usize;
        let len = read_u32(bytes, ro + 8) as usize;
        let cb = read_u32(bytes, ro + 16) & 0x00FF_FFFF;
        let exact = pool_base.and_then(|b| b.checked_add(s)).and_then(|p| {
            if p.checked_add(24)? <= bytes.len() && bytes.get(p..p + 8) == Some(PNG.as_slice()) {
                png_end_at(bytes, p, bytes.len()).map(|(end, w, h)| (p, end, w, h, cb))
            } else {
                None
            }
        });
        let found = exact.or_else(|| {
            let search_end = s.saturating_add(len.max(0x600)).min(bytes.len());
            png_in_range(bytes, s, search_end).map(|(p, end, w, h)| (p, end, w, h, cb))
        });
        raw_layers.push(found.unwrap_or((0, 0, 0, 0, cb)));
    }

    let mut nodes = Vec::new();
    let mut bad = 0usize;
    let mut pos = rec_end;
    let mut root_scale = 1.0f32;
    let mut seen_root = false;
    while pos + 64 <= bytes.len() && nodes.len() < 400 {
        let r: [u32; 16] = std::array::from_fn(|k| read_u32(bytes, pos + k * 4));
        let f = |k: usize| f32::from_bits(r[k]);
        let target_ok = r[1] == u32::MAX || (r[1] < cnt as u32);
        let plausible = target_ok
            && (0.05..=4.0).contains(&f(5))
            && (0.0..=1.001).contains(&f(7))
            && f(2).abs() < 8000.0
            && f(3).abs() < 8000.0
            && r[15] < 200;
        if !plausible {
            bad += 1;
            if bad >= 2 {
                break;
            }
            pos += 64;
            continue;
        }
        bad = 0;
        if r[1] == u32::MAX {
            if !seen_root {
                root_scale = if (0.2..=3.0).contains(&f(5)) { f(5) } else { 1.0 };
                seen_root = true;
            }
            nodes.push((-1, f(2), f(3), f(5), r[15], f(7) > 0.5));
        } else {
            nodes.push((r[1] as i32, f(2), f(3), f(5), r[15], f(7) > 0.5));
        }
        pos += 64;
    }
    Some((raw_layers, nodes, root_scale))
}

unsafe fn png_bytes(module: HMODULE, resource: &Resource) -> Option<Vec<u8>> {
    let embedded = resource.embedded;
    let id = embedded.map_or(resource.id, |e| e.parent);
    let bytes = raw_bytes(module, id, &resource.kind)?;
    let slice = if let Some(e) = embedded {
        bytes.get(e.offset as usize..e.offset.checked_add(e.len)? as usize)?
    } else {
        &bytes
    };
    slice.starts_with(PNG).then(|| slice.to_vec())
}

const fn cref(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

/// Measured default (background, accent) COLORREF pair for the 18 Windows 8.1 art styles + solid, from real RT 8.1 shots.
pub(crate) fn default_colors(preview: u16) -> Option<(u32, u32)> {
    Some(match preview {
        20_001 => (cref(0x2f, 0x16, 0x63), cref(0x46, 0x17, 0xb4)),
        20_201 => (cref(0x51, 0x51, 0x51), cref(0x46, 0x17, 0xb4)), // gears on grey
        20_301 => (cref(0x1c, 0x1c, 0x1c), cref(0x00, 0xab, 0x62)), // floral on charcoal
        20_401 => (cref(0x00, 0x3a, 0x82), cref(0x2b, 0x8c, 0xe0)), // night clouds/moon
        20_501 => (cref(0xbd, 0x85, 0x00), cref(0xf5, 0xc8, 0x00)), // geometric tiger gold accent + plum stripes
        20_601 => (cref(0x00, 0x72, 0x75), cref(0x00, 0xaa, 0xaa)), // teal crystals
        20_701 => (cref(0x8c, 0x00, 0x5b), cref(0xd8, 0x8a, 0xb4)), // circles/flowers magenta
        20_801 => (cref(0x7b, 0x9a, 0x34), cref(0x58, 0x9c, 0x3c)), // cartoon world green
        21_001 => (cref(0x00, 0x3c, 0x00), cref(0x24, 0x8c, 0x18)), // green waves
        21_101 => (cref(0x48, 0x00, 0x91), cref(0xc8, 0x2c, 0xf8)), // purple fish
        21_201 => (cref(0xb6, 0x60, 0x2c), cref(0xd4, 0x6a, 0x1a)), // warm swirls burnt-amber accent
        21_301 => (cref(0x49, 0x0c, 0x23), cref(0xd4, 0x3f, 0x8e)), // pink bird on wine
        21_401 => (cref(0x00, 0x9c, 0xf0), cref(0x00, 0x6a, 0xd8)), // cyan/blue swirls
        21_501 => (cref(0x37, 0x00, 0x03), cref(0xe8, 0x4c, 0x30)), // poppies on deep wine
        21_601 => (cref(0x09, 0x1a, 0x46), cref(0x00, 0x8c, 0xe0)), // robot on navy blue accents
        21_701 => (cref(0x86, 0x00, 0x00), cref(0xf0, 0x38, 0x08)), // flame eye red/orange
        21_901 => (cref(0x00, 0x3f, 0x44), cref(0x10, 0x8c, 0x94)), // octopus teal family
        22_001 => (cref(0x2f, 0x16, 0x63), cref(0x46, 0x17, 0xb4)), // purple ribbons
        22_101 => (cref(0x26, 0x00, 0x48), cref(0x78, 0x2a, 0xb4)), // pixel skyline
        _ => return None,
    })
}

/// Explicit band composition recipe: `(inner layer index, is_top, x_frac_of_W, y_frac_of_H, width_frac_of_W)`.
/// Inner-chunk band layers are adjacent 1750px segments of a panning canvas (and pairs of same height are segments,
/// not duplicates to stack). One segment per band position keeps colors clean without double-blended alpha.
fn band_recipe(preview: u16) -> Option<&'static [(usize, bool, f32, f32, f32, i32)]> {
    Some(match preview {
        20_201 => &[(0, false, 0.0, 0.0, 1.0, 0)],
        20_301 => &[(0, true, 0.0, 0.0, 1.0, 0), (2, false, 0.0, 0.0, 1.0, 0)],
        20_401 => &[(0, true, -0.06, 0.0, 1.0, 0), (8, false, 0.0, 0.0, 1.0, 0)],
        20_601 => &[(0, true, 0.0, 0.0, 1.0, 0), (2, false, 0.0, 0.0, 1.0, 0)],
        20_701 => &[(0, true, -0.12, 0.0, 1.0, 0), (2, false, 0.0, 0.0, 1.0, 0)],
        20_801 => &[(0, true, 0.0, 0.0, 1.0, 0), (3, false, 0.0, 0.0, 1.0, 0)],
        21_001 => &[(2, false, 0.0, 0.0, 1.0, 0), (3, false, 0.0, 0.0, 1.0, 0)],
        21_101 => &[(0, true, -0.08, 0.0, 0.95, 0)],
        21_201 => &[(0, false, 0.0, 0.0, 1.0, 0)],
        21_401 => &[(0, false, 0.0, 0.0, 1.0, 0)],
        _ => return None,
    })
}

fn band_tint(preview: u16, layer: &LayerSpec) -> LayerTint {
    match preview {
        21_201 | 21_001 | 21_101 => LayerTint::AccentCb(layer.cb),
        _ => LayerTint::Keep,
    }
}

fn scaled_cover(layer: &LayerSpec, target_w: i32) -> (i32, i32) {
    let w = target_w.max(1);
    let h = ((layer.height.max(1) as i64) * (w as i64) / (layer.width.max(1) as i64)) as i32;
    (w, h.max(1))
}

/// Pure placement plan for an 8.1 pattern at screen pixel size `(W, H)`. No GDI handles involved: unit-testable.
#[allow(non_snake_case)]
pub(super) fn layout_bundle(plan: &BundlePlan, _bg: u32, W: i32, H: i32) -> Vec<Placement> {
    if W <= 0 || H <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    if plan.preview == 20_001 {
        return out; // solid style: plain background fill
    }
    let preview = plan.preview;
    let sx = W as f32 / 1920.0;
    let sy = H as f32 / 1080.0;

    // 12. Flame eye (21701): each flame PNG already contains every concentric ring (dark glow, red, orange, yellow rim).
    // One rotated flame image per droplet, anchored by its yellow dot and aimed toward its measured reference tip
    // (verified against RT 8.1 Shot 11): rising arc from bottom-left plus the overlapping cluster on the middle-right.
    if preview == 21_701 {
        let im_l = plan
            .layers
            .iter()
            .filter(|l| l.id != 0 && l.width >= 50 && l.height >= 50)
            .max_by_key(|l| (l.width as i64) * (l.height as i64));
        let Some(im) = im_l else { return out };
        let iw = im.width as f32;
        let ih = im.height as f32;
        let droplets = [
            (95.0f32, 1115.0f32, 105.0f32, 1035.0f32, 0.50f32),
            (134.0, 917.0, 135.0, 1052.0, 0.50),
            (208.0, 728.0, 140.0, 856.0, 0.47),
            (329.0, 539.0, 202.0, 602.0, 0.53),
            (516.0, 375.0, 338.0, 415.0, 0.53),
            (740.0, 270.0, 522.0, 205.0, 0.61),
            (968.0, 245.0, 798.0, 78.0, 0.68),
            (1174.0, 304.0, 1090.0, 60.0, 0.62),
            (1376.0, 117.0, 1370.0, 60.0, 0.40),
            (1460.0, 32.0, 1525.0, -25.0, 0.46),
            (1285.0, 575.0, 1235.0, 500.0, 0.48),
            (1375.0, 635.0, 1555.0, 595.0, 0.60),
            (1386.0, 559.0, 1468.0, 445.0, 0.64),
            (1338.0, 425.0, 1358.0, 212.0, 0.72),
        ];
        let a0 = -103.62f32.to_radians(); // native dot->tip angle of the 321x576 flame PNG
        let dot_x = 145.1 * (iw / 321.0);
        let dot_y = 429.4 * (ih / 576.0);
        for (dx, dy, tx, ty, sc) in droplets {
            let th = (ty - dy).atan2(tx - dx) - a0;
            let (ct, st) = (th.cos(), th.sin());
            let (px, py) = (dot_x * sc, dot_y * sc);
            let p00 = ((dx - (ct * px - st * py)) * sx, (dy - (st * px + ct * py)) * sy);
            let u = (ct * iw * sc * sx, st * iw * sc * sy);
            let v = (-st * ih * sc * sx, ct * ih * sc * sy);
            out.push(quad_placement(im.id, p00, u, v, LayerTint::Keep));
        }
        return out;
    }

    // Geometric tiger (20501): four inner layers are two panning bands (top 498px tall, bottom 303px tall, 1750/1751px
    // wide segments). Uniform 0.82 scale anchored top-left and bottom-left matches Shot 15's head, paw, and sun discs.
    if preview == 20_501 {
        if plan.layers.len() >= 4 {
            let (l0, l1, l2, l3) = (&plan.layers[0], &plan.layers[1], &plan.layers[2], &plan.layers[3]);
            let s = 0.82;
            let x0 = (156.0 * sx).round() as i32;
            let dw0 = (l0.width as f32 * s * sx).round() as i32;
            let dh0 = (l0.height as f32 * s * sy).round() as i32;
            let dw1 = (l1.width as f32 * s * sx).round() as i32;
            let w2 = (l2.width as f32 * s * sx).round() as i32;
            let h2 = (l2.height as f32 * s * sy).round() as i32;
            let w3 = (l3.width as f32 * s * sx).round() as i32;
            for (l, x, y, w, h) in [
                (l0, x0, 0, dw0, dh0),
                (l1, x0 + dw0, 0, dw1, dh0),
                (l2, 0, H - h2, w2, h2),
                (l3, w2, H - h2, w3, h2),
            ] {
                if l.id != 0 {
                    out.push(Placement::full(l.id, x, y, w, h, LayerTint::TigerTwoTone));
                }
            }
        }
        return out;
    }

    // Bird on branch (21301): L00 and L01 are adjacent 1750px tiles of one 3500px panning canvas (node `k03` has
    // `x = 1750`). Drawing both side by side at the same scale/seam forms the complete bird, branch, and strings.
    if preview == 21_301 {
        if plan.layers.len() >= 2 {
            let l0 = &plan.layers[0];
            let l1 = &plan.layers[1];
            let dw0 = (l0.width as f32 * 0.84 * sx).round() as i32;
            let dh0 = (l0.height as f32 * 0.93 * sy).round() as i32;
            let dw1 = (l1.width as f32 * 0.84 * sx).round() as i32;
            let dh1 = (l1.height as f32 * 0.93 * sy).round() as i32;
            let x0 = (-15.0 * sx).round() as i32;
            let y0 = (-105.0 * sy).round() as i32;
            if l0.id != 0 {
                out.push(Placement::full(l0.id, x0, y0, dw0, dh0, LayerTint::AccentCb(l0.cb)));
            }
            if l1.id != 0 {
                out.push(Placement::full(l1.id, x0 + dw0, y0, dw1, dh1, LayerTint::AccentCb(l1.cb)));
            }
        }
        return out;
    }

    // Purple ribbons (22001): each PNG is a curved tapered blade. Six blades mapped by 2-point similarity from their
    // wide top `(As)` and sharp tip `(Bs)` fan across the top (`Ad`) and converge toward the Shot 2 taper (`Bd`),
    // drawn back-to-front from dark right blades to the lighter lavender band on the left.
    if preview == 22_001 {
        // (layer index, As fraction, Bs fraction, Ad ref px, Bd ref px)
        let spec: [(usize, (f32, f32), (f32, f32), (f32, f32), (f32, f32)); 6] = [
            (3, (219.0 / 282.0, 18.0 / 491.0), (188.3 / 282.0, 481.0 / 491.0), (1250.0, -60.0), (1300.0, 680.0)),
            (2, (138.8 / 314.0, 18.0 / 532.0), (231.6 / 314.0, 522.0 / 532.0), (1140.0, -60.0), (1270.0, 690.0)),
            (0, (139.0 / 392.0, 18.0 / 846.0), (302.4 / 392.0, 579.0 / 846.0), (1030.0, -60.0), (1240.0, 680.0)),
            (3, (219.0 / 282.0, 18.0 / 491.0), (188.3 / 282.0, 481.0 / 491.0), (950.0, -60.0), (1210.0, 680.0)),
            (2, (138.8 / 314.0, 18.0 / 532.0), (231.6 / 314.0, 522.0 / 532.0), (870.0, -60.0), (1180.0, 670.0)),
            (1, (76.8 / 207.0, 18.0 / 587.0), (111.7 / 207.0, 578.0 / 587.0), (790.0, -60.0), (1150.0, 660.0)),
        ];
        for (li, af, bf, ad, bd) in spec {
            let Some(layer) = plan.layers.get(li).filter(|l| l.id != 0 && l.width > 0 && l.height > 0) else { continue };
            let w = layer.width as f32;
            let h = layer.height as f32;
            let (asx, asy) = (af.0 * w, af.1 * h);
            let (bsx, bsy) = (bf.0 * w, bf.1 * h);
            let (vxs, vys) = (bsx - asx, bsy - asy);
            let (vxd, vyd) = (bd.0 - ad.0, bd.1 - ad.1);
            let ss = vxs * vxs + vys * vys;
            if ss <= 0.0 {
                continue;
            }
            let a = (vxd * vxs + vyd * vys) / ss;
            let b = (vyd * vxs - vxd * vys) / ss;
            let p00 = (ad.0 - (a * asx - b * asy), ad.1 - (b * asx + a * asy));
            out.push(quad_placement(
                layer.id,
                (p00.0 * sx, p00.1 * sy),
                (a * w * sx, b * w * sy),
                (-b * h * sx, a * h * sy),
                LayerTint::Keep,
            ));
        }
        return out;
    }

    // Poppies (21501): flowers along top and bottom rows, calm center for tiles.
    if preview == 21_501 {
        let ids: Vec<&LayerSpec> = plan.layers.iter().filter(|l| l.id != 0 && l.width > 0).collect();
        let ids = if ids.is_empty() { plan.all_layer_ids.iter().filter_map(|id| plan_layer_by_id(plan, *id)).collect::<Vec<_>>() } else { ids };
        let k = (W as f32 / 1920.0).min(H as f32 / 1080.0).max(0.2);
        for (si, im) in ids.iter().enumerate() {
            let si = si as i32;
            let top_row = si < 5;
            let px_base = ((si * 370 + (si % 3) * 90) % 1750) as f32;
            let x = (W as f32 * (px_base / 1920.0)) as i32;
            let dw = (im.width as f32 * k) as i32;
            let dh = (im.height as f32 * k) as i32;
            let y = if top_row { ((-20 + (si % 3) * 22) as f32 * sy_ratio(H)) as i32 } else { H - dh - ((10 + (si % 2) * 35) as f32 * sy_ratio(H)) as i32 };
            out.push(Placement::full(im.id, x, y, dw, dh, LayerTint::Keep));
        }
        return out;
    }

    // Wide-band bundles: curated authored horizontal segments placed edge-anchored with true alpha.
    if let Some(recipe) = band_recipe(preview) {
        for &(li, is_top, xf, yf, wf, src_w) in recipe {
            if let Some(layer) = plan.layers.get(li).filter(|l| l.id != 0) {
                let dw = ((W as f32 * wf).round() as i32).max(1);
                let sw_src = if src_w > 0 { src_w.min(layer.width) } else { layer.width };
                let dh = ((layer.height.max(1) as i64 * dw as i64) / sw_src.max(1) as i64).max(1) as i32;
                let x = (W as f32 * xf).round() as i32;
                let y = (if is_top { 0 } else { H - dh }) + (H as f32 * yf).round() as i32;
                let mut p = Placement::full(layer.id, x, y, dw, dh, band_tint(preview, layer));
                p.src_w = src_w;
                out.push(p);
            }
        }
        return out;
    }

    // ACCF sprite-object compositions via group frames (robot 21601, octopus 21901, skyline 22101, etc.).
    // Group tags (`r[15]`) map to group node indices; `bottom_anchor` (`f[7] > 0.5`) pins a sprite to the screen bottom
    // in reference 1080p virtual space before scaling to `(W, H)`. Off-viewport variants below 10% visible are culled.
    if plan.has_accf && !plan.nodes.is_empty() {
        let n = plan.nodes.len();
        let is_grp: Vec<bool> = plan.nodes.iter().map(|nd| nd.layer < 0).collect();
        let root_gi = is_grp.iter().position(|g| *g);
        let mut gox = vec![0.0f32; n];
        let mut goy = vec![0.0f32; n];
        let mut known_g = vec![false; n];
        let mut tag_to_group: HashMap<u32, usize> = HashMap::new();
        let mut anchor_x = 0.0f32;
        let mut anchor_y = 0.0f32;
        let hf = 1080.0f32;
        for i in 0..n {
            if !is_grp[i] {
                continue;
            }
            let nd = &plan.nodes[i];
            tag_to_group.insert(nd.group_tag, i);
            let (ox, oy) = if Some(i) == root_gi {
                anchor_x = 0.0;
                anchor_y = 0.0;
                (0.0, 0.0)
            } else {
                let ox = if nd.x.abs() < 400.0 { anchor_x + nd.x } else { nd.x };
                let oy = if nd.y < 0.0 { hf + nd.y } else if nd.y == 0.0 && nd.x.abs() < 400.0 { anchor_y } else { nd.y };
                if nd.x.abs() >= 400.0 {
                    anchor_x = ox;
                    anchor_y = oy;
                }
                (ox, oy)
            };
            gox[i] = ox;
            goy[i] = oy;
            known_g[i] = true;
        }

        let mono_octopus = preview == 21_901;
        let mut last_g: Option<usize> = None;
        let root_scale = plan.root_scale;
        for i in 0..n {
            let nd = &plan.nodes[i];
            if is_grp[i] {
                last_g = Some(i);
                continue;
            }
            if nd.layer < 0 {
                continue;
            }
            let li = nd.layer as usize;
            let Some(layer) = plan.layers.get(li) else { continue };
            if layer.id == 0 || layer.width <= 0 || layer.height <= 0 {
                continue;
            }
            let mut g = if nd.group_tag == 0 && last_g.is_some() && last_g != root_gi && nd.x < 200.0 {
                last_g.unwrap_or(0)
            } else {
                tag_to_group.get(&nd.group_tag).copied().or(last_g).unwrap_or_else(|| root_gi.unwrap_or(0))
            };
            if g >= n || !known_g[g] {
                g = root_gi.unwrap_or(0);
            }
            let mut eff_sc = nd.scale;
            let (ox, oy) = (gox[g], goy[g]);
            if Some(g) == root_gi {
                eff_sc *= root_scale;
            }
            let lx_virt = nd.x * eff_sc;
            let ly_virt = nd.y * eff_sc;
            let y_virt = if nd.bottom_anchor || (Some(g) == root_gi && nd.y < -400.0) { hf + ly_virt } else { oy + ly_virt };
            let x_virt = ox + lx_virt;
            let dx = (x_virt * sx) as i32;
            let dy = (y_virt * sy) as i32;
            let dw = ((layer.width as f32 * eff_sc) * sx) as i32;
            let dh = ((layer.height as f32 * eff_sc) * sy) as i32;
            if dw <= 0 || dh <= 0 {
                continue;
            }
            let vis_w = (dx + dw).min(W).saturating_sub(dx.max(0)).max(0) as i64;
            let vis_h = (dy + dh).min(H).saturating_sub(dy.max(0)).max(0) as i64;
            let area = (dw as i64) * (dh as i64);
            if vis_w * vis_h * 100 < area * 10 {
                continue;
            }
            let tint = if mono_octopus { LayerTint::BgMono } else { LayerTint::Keep };
            out.push(Placement::full(layer.id, dx, dy, dw, dh, tint));
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Generic fallback (custom bundles without inner ACCF layers or Win 8 style sets): place wide strips or largest art.
    let wide_all: Vec<&LayerSpec> = plan.layers.iter().filter(|l| l.id != 0 && l.width >= 900).collect();
    if !wide_all.is_empty() {
        for layer in wide_all.iter().take(2) {
            let (dw, dh) = scaled_cover(layer, W);
            out.push(Placement::full(layer.id, 0, H - dh, dw, dh, LayerTint::Keep));
        }
        return out;
    }
    let mut fallback: Vec<&LayerSpec> = Vec::new();
    for id in plan.all_layer_ids.iter().take(10) {
        if let Some(l) = plan_layer_by_id(plan, *id).filter(|l| l.id != 0) {
            fallback.push(l);
        }
    }
    if fallback.is_empty() {
        for layer in plan.layers.iter().filter(|l| l.id != 0).take(8) {
            fallback.push(layer);
        }
    }
    for (i, layer) in fallback.iter().enumerate() {
        let k = (W as f32 / 1920.0).min(H as f32 / 1080.0).max(0.2);
        let dw = ((layer.width as f32 * k) as i32).max(1);
        let dh = ((layer.height as f32 * k) as i32).max(1);
        let col = i % 5;
        let row = i / 5;
        let x = (W as f32 * (0.08 + col as f32 * 0.16)) as i32;
        let y = if row % 2 == 0 { (H as f32 * 0.06) as i32 } else { H - dh - (H as f32 * 0.08) as i32 };
        out.push(Placement::full(layer.id, x, y, dw, dh, LayerTint::Keep));
    }
    out
}

fn sy_ratio(h: i32) -> f32 {
    h as f32 / 1080.0
}

fn plan_layer_by_id<'a>(plan: &'a BundlePlan, id: u16) -> Option<&'a LayerSpec> {
    plan.layers.iter().find(|l| l.id == id)
}

impl Catalog {
    /// Maps a PE's resources without running its entry point or resolving code imports.
    pub unsafe fn open(path: &Path) -> Option<Self> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let module = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE | LOAD_LIBRARY_AS_IMAGE_RESOURCE);
        if module.is_null() {
            return None;
        }
        let mut resources: Vec<Resource> = Vec::new();
        EnumResourceTypesW(module, Some(enum_type), &mut resources as *mut Vec<Resource> as isize);
        // Prefer the "PNG" resource type over RT_BITMAP or type-3 icon wrappers sharing the same numeric ID.
        resources.sort_by(|a, b| (a.id, a.kind.preference(), &a.kind).cmp(&(b.id, b.kind.preference(), &b.kind)));
        resources.dedup_by_key(|r| r.id);

        let mut embedded: Vec<Resource> = Vec::new();
        let mut plans: Vec<BundlePlan> = Vec::new();
        let mut next_embed_id: u16 = 40_001;

        resources.retain_mut(|r| {
            if r.kind == ResourceType::Id(10) && (20_000..=22_100).contains(&r.id) && r.id % 100 == 0 {
                return false; // parsed below as bundles, never kept as direct PNG previews
            }
            if let Some(bytes) = png_bytes(module, r) {
                if let Some((w, h)) = png_dimensions(&bytes) {
                    r.width = w;
                    r.height = h;
                    return true;
                }
            }
            false
        });

        // Read type-10 RCDATA bundles by exact resource type (Id(10)); never mixed with type-3 icons or "PNG" swatches.
        for bundle_id in (20_000u16..=22_100).step_by(100) {
            let Some(raw) = raw_bytes(module, bundle_id, &ResourceType::Id(10)) else { continue };
            let preview = bundle_id + 1;
            let all_pngs = carve_pngs(&raw);
            if all_pngs.is_empty() {
                continue;
            }
            let mut by_start: HashMap<usize, u16> = HashMap::new(); // PNG start offset -> embedded id
            let mut all_layer_ids: Vec<u16> = Vec::new();
            let parsed = parse_inner_plan(&raw);
            let (has_accf, mut layers, nodes, root_scale) = if let Some((raw_layers, raw_nodes, rs)) = parsed {
                // Keep inner `layers` 1:1 with inner record order (`0..cnt`) so node `layer` indices and curated
                // recipes address exact records; non-PNG records become `id: 0` placeholders. Duplicate PNG offsets
                // share one embedded `id` via `by_start` while keeping their own slot (and palette `cb`).
                let inner_layers: Vec<LayerSpec> = {
                    let mut reg = |start: usize, end: usize, w: u32, h: u32| -> Option<u16> {
                        if let Some(id) = by_start.get(&start) {
                            return Some(*id);
                        }
                        if by_start.len() >= MAX_EMBEDDED_PER_BUNDLE || next_embed_id >= 62_000 {
                            return None;
                        }
                        let id = next_embed_id;
                        next_embed_id += 1;
                        embedded.push(Resource {
                            id,
                            width: w,
                            height: h,
                            kind: ResourceType::Id(10),
                            embedded: Some(Embedded { parent: bundle_id, offset: start as u32, len: (end - start) as u32 }),
                        });
                        by_start.insert(start, id);
                        Some(id)
                    };
                    raw_layers
                        .iter()
                        .map(|&(s, e, w, h, cb)| {
                            if w == 0 || h == 0 || e <= s {
                                return LayerSpec { id: 0, width: 0, height: 0, cb };
                            }
                            match reg(s, e, w, h) {
                                Some(id) => LayerSpec { id, width: w as i32, height: h as i32, cb },
                                None => LayerSpec { id: 0, width: 0, height: 0, cb },
                            }
                        })
                        .collect()
                };
                let nodes_out: Vec<NodeSpec> = raw_nodes
                    .into_iter()
                    .map(|(l, x, y, sc, tag, bottom_anchor)| NodeSpec { layer: l, x, y, scale: sc, group_tag: tag, bottom_anchor })
                    .collect();
                (true, inner_layers, nodes_out, rs)
            } else {
                (false, Vec::new(), Vec::new(), 1.0f32)
            };

            for (start, len, w, h) in all_pngs {
                let offset_start = start as usize;
                if let Some(id) = by_start.get(&offset_start) {
                    if !all_layer_ids.contains(id) {
                        all_layer_ids.push(*id);
                    }
                    continue;
                }
                if by_start.len() >= MAX_EMBEDDED_PER_BUNDLE || next_embed_id >= 62_000 {
                    break;
                }
                let id = next_embed_id;
                next_embed_id += 1;
                embedded.push(Resource {
                    id,
                    width: w,
                    height: h,
                    kind: ResourceType::Id(10),
                    embedded: Some(Embedded { parent: bundle_id, offset: start, len }),
                });
                by_start.insert(offset_start, id);
                all_layer_ids.push(id);
            }
            // Also make sure inner layer IDs appear in all_layer_ids (fallback uses all_layer_ids for non-ACCF bundles).
            for l in &layers {
                if l.id != 0 && !all_layer_ids.contains(&l.id) {
                    all_layer_ids.push(l.id);
                }
            }
            if !has_accf {
                // Bundles without an inner ACCF canvas (flame, poppies, etc.): unique bundle PNGs as layers.
                let cb_by_id: HashMap<u16, u32> = layers.iter().filter(|l| l.id != 0).map(|l| (l.id, l.cb)).collect();
                layers.clear();
                for id in &all_layer_ids {
                    if let Some(res) = embedded.iter().find(|r| r.id == *id) {
                        let cb = cb_by_id.get(id).copied().unwrap_or(0);
                        layers.push(LayerSpec { id: *id, width: res.width as i32, height: res.height as i32, cb });
                    }
                }
            }
            plans.push(BundlePlan { preview, layers, all_layer_ids, nodes, root_scale, has_accf });
        }

        if resources.is_empty() && plans.is_empty() {
            FreeLibrary(module);
            return None;
        }
        Some(Self { module, resources, embedded, plans })
    }

    /// One picker entry per Windows 8.1 motif, plus Windows 8 motifs by their base 10x00 IDs.
    pub fn preview_ids(&self, scale: i32) -> Vec<u16> {
        self.resources.iter().filter(|r| {
            (r.width, r.height) == (102, 102)
                && (!(10_000..=11_999).contains(&r.id) || r.id % 100 == 0)
                && self.full_id(r.id, scale).is_some()
        }).map(|r| r.id).collect()
    }

    pub fn full_id(&self, preview: u16, scale: i32) -> Option<u16> {
        if (20_002..=22_101).contains(&preview) {
            if preview % 100 != 1 {
                return None;
            }
            return self.plan(preview).filter(|p| !p.layers.is_empty()).map(|_| preview - 1);
        }
        if preview == 20_001 {
            return Some(preview);
        }
        let mut variants: Vec<&Resource> = self.resources.iter().filter(|r| {
            (1..=3).contains(&r.id.wrapping_sub(preview))
                && ((r.width >= 1000 && r.height >= 300 && (r.width, r.height) != (896, 674))
                    || (preview == 11_900 && (r.width, r.height) == (100, 100)))
        }).collect();
        let wanted = if scale < 140 { 1 } else if scale < 180 { 2 } else { 3 };
        variants.sort_by_key(|r| (r.id.wrapping_sub(preview) as i32 - wanted).abs());
        variants.first().map(|r| r.id)
    }

    pub fn plan(&self, preview: u16) -> Option<&BundlePlan> {
        self.plans.iter().find(|p| p.preview == preview)
    }

    pub fn bytes_id(&self, id: u16) -> Option<Vec<u8>> {
        if let Some(index) = self.embedded.iter().position(|r| r.id == id && r.embedded.is_some()) {
            return unsafe { png_bytes(self.module, self.embedded.get(index)?) };
        }
        let index = self.resources.iter().position(|r| r.id == id)?;
        unsafe { png_bytes(self.module, self.resources.get(index)?) }
    }

    #[cfg(test)]
    pub unsafe fn bytes(&self, index: usize) -> Option<Vec<u8>> {
        png_bytes(self.module, self.resources.get(index)?)
    }
}

impl Drop for Catalog {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.module) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_only_the_windows_start_pattern_ranges() {
        assert!(super::pattern_id(10_000));
        assert!(super::pattern_id(11_999));
        assert!(super::pattern_id(20_001));
        assert!(super::pattern_id(22_200));
        assert!(!super::pattern_id(9_999));
        assert!(!super::pattern_id(12_000));
        assert!(!super::pattern_id(22_201));
    }

    #[test]
    fn prefers_png_type_over_icon_type_for_same_numeric_id() {
        assert!(super::ResourceType::Name(vec!['P' as u16, 'N' as u16, 'G' as u16, 0]).preference()
            < super::ResourceType::Id(3).preference());
        assert!(super::ResourceType::Id(2).preference() < super::ResourceType::Id(10).preference());
    }

    #[test]
    fn integer_ids_and_truncated_pngs_are_handled() {
        assert_eq!(super::integer_id(20_001usize as _), Some(20_001));
        assert_eq!(super::integer_id(0x1_0000usize as _), None);
        assert_eq!(super::integer_id(std::ptr::null()), None);
        assert!(super::carve_pngs(b"\x89PNG\r\n\x1a\nnot a complete image").is_empty());
    }

    #[test]
    fn default_colors_cover_all_eighteen_plus_solid() {
        assert!(super::default_colors(20_001).is_some());
        let previews: Vec<u16> = (202..=221).filter(|n| *n != 209 && *n != 218).map(|n| n * 100 + 1).collect();
        assert_eq!(previews.len(), 18);
        for p in previews {
            let (bg, acc) = super::default_colors(p).unwrap();
            assert_ne!(bg, 0x00FF_FFFF, "background is never white");
            assert!(bg <= 0x00FF_FFFF && acc <= 0x00FF_FFFF);
        }
        assert!(super::default_colors(20_101).is_none());
    }

    #[test]
    fn layout_poppies_and_flame_and_ribbons_stay_bounded() {
        for preview in [21_501, 21_701, 22_001] {
            let mut plan = super::BundlePlan {
                preview,
                layers: (0..5).map(|i| super::LayerSpec { id: 50 + i, width: 300 + i as i32 * 20, height: 400, cb: 0x4617b4 }).collect(),
                all_layer_ids: (0..5).map(|i| 50 + i).collect(),
                nodes: Vec::new(),
                root_scale: 1.0,
                has_accf: false,
            };
            let out = super::layout_bundle(&plan, 0x123456, 1920, 1080);
            assert!(!out.is_empty(), "{preview} should place layers");
            for p in &out {
                assert!(p.w > 0 && p.h > 0);
                assert!(p.x + p.w > 0 && p.x < 1920 && p.y + p.h > 0 && p.y < 1080, "{preview} placement off-screen: {p:?}");
            }
            plan.layers.truncate(3);
        }
    }

    #[test]
    fn synthetic_accf_inner_chunk_parses_exact_layers_cb_nodes_and_root_scale() {
        // Build a tiny valid PNG stream in code (IHDR + IEND; parser walks chunk lengths, never touches GDI).
        let mini_png = |w: u32, h: u32| -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(super::PNG);
            b.extend_from_slice(&13u32.to_be_bytes());
            b.extend_from_slice(b"IHDR");
            b.extend_from_slice(&w.to_be_bytes());
            b.extend_from_slice(&h.to_be_bytes());
            b.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth / colour type / compression / filter / interlace
            b.extend_from_slice(&[0; 4]); // CRC (unchecked by png_end_at)
            b.extend_from_slice(&0u32.to_be_bytes());
            b.extend_from_slice(b"IEND");
            b.extend_from_slice(&[0; 4]);
            b
        };
        let png0 = mini_png(120, 60);
        let png1 = mini_png(75, 90);
        // Layout: [32-byte ACCF header][2 x 32-byte layer records][root node 64B][sprite node 64B][2nd sprite node 64B][pool PNGs].
        let pool_off = 32 + 64 + 3 * 64; // 256 bytes: exact multiple of 64, r0_s == 0 so pool_base == pool_off
        let mut buf = vec![0u8; pool_off];
        buf[0..4].copy_from_slice(&super::ACCF_MAGIC.to_le_bytes());
        buf[4..8].copy_from_slice(&1920.0f32.to_bits().to_le_bytes()); // canvas_w
        buf[8..12].copy_from_slice(&2u32.to_le_bytes()); // cnt = 2
        let cb0 = 0xB4_1746u32;
        let cb1 = 0x2F_63A0u32;
        let mut put_rec = |off: usize, s: u32, len: u32, cb_raw: u32, w_rec: u32| {
            buf[off..off + 4].copy_from_slice(&w_rec.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&s.to_le_bytes());
            buf[off + 8..off + 12].copy_from_slice(&len.to_le_bytes());
            buf[off + 16..off + 20].copy_from_slice(&cb_raw.to_le_bytes());
        };
        put_rec(0x20, 0, png0.len() as u32, cb0 | 0xFF00_0000, 120);
        put_rec(0x40, png0.len() as u32, png1.len() as u32, cb1 | 0xAA00_0000, 75);

        let mut put_node = |off: usize, target: u32, x: f32, y: f32, sc: f32, alpha: f32, tag: u32| {
            buf[off + 4..off + 8].copy_from_slice(&target.to_le_bytes());
            buf[off + 8..off + 12].copy_from_slice(&x.to_bits().to_le_bytes());
            buf[off + 12..off + 16].copy_from_slice(&y.to_bits().to_le_bytes());
            buf[off + 20..off + 24].copy_from_slice(&sc.to_bits().to_le_bytes());
            buf[off + 28..off + 32].copy_from_slice(&alpha.to_bits().to_le_bytes());
            buf[off + 60..off + 64].copy_from_slice(&tag.to_le_bytes());
        };
        put_node(0x60, u32::MAX, 0.0, 0.0, 0.85, 1.0, 0); // root node -> root_scale = 0.85
        put_node(0xA0, 0, 40.0, 30.0, 1.0, 1.0, 3);
        put_node(0xE0, 1, 200.0, 120.0, 1.2, 1.0, 3);

        buf.extend_from_slice(&png0);
        buf.extend_from_slice(&png1);

        let (layers, nodes, root_scale) = super::parse_inner_plan(&buf).expect("valid synthetic ACCF inner chunk");
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0], (pool_off, pool_off + png0.len(), 120, 60, cb0), "layer 0 exact pool offset, size and masked cb");
        assert_eq!(layers[1], (pool_off + png0.len(), pool_off + png0.len() + png1.len(), 75, 90, cb1), "layer 1 pool-relative offset and cb");
        assert!((root_scale - 0.85).abs() < 1e-5);
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].0, -1, "root group node");
        assert_eq!((nodes[1].0, nodes[2].0), (0, 1));
        assert_eq!((nodes[1].1.round() as i32, nodes[1].2.round() as i32), (40, 30));
        assert_eq!(nodes[2].3, 1.2);

        // Corrupt magic / implausible canvas width must be rejected cleanly (no panic, None).
        let mut bad = buf.clone();
        bad[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        assert!(super::parse_inner_plan(&bad).is_none());
        let mut bad2 = buf.clone();
        bad2[4..8].copy_from_slice(&(-5.0f32).to_bits().to_le_bytes());
        assert!(super::parse_inner_plan(&bad2).is_none());
    }

    #[test]
    fn user_supplied_dll_reads_bundles_and_layers_without_type_collisions() {
        let Ok(path) = std::env::var("WINRUST_TEST_PATTERN_DLL") else { return };
        let catalog = unsafe { super::Catalog::open(std::path::Path::new(&path)) }.expect("Start resource DLL");
        if let Ok(expected) = std::env::var("WINRUST_TEST_STYLE_COUNT") {
            assert_eq!(catalog.preview_ids(150).len(), expected.parse::<usize>().unwrap(), "styles={:?}", catalog.preview_ids(150));
        }
        for preview in catalog.preview_ids(150).iter().copied().filter(|id| (20_002..=22_101).contains(id)) {
            let plan = catalog.plan(preview).unwrap_or_else(|| panic!("missing plan for {preview}"));
            assert!(!plan.layers.is_empty(), "no embedded artwork for {preview}");
            for layer in &plan.layers {
                if layer.id == 0 {
                    continue; // placeholder for non-PNG inner records; index-only slot
                }
                let bytes = catalog.bytes_id(layer.id).expect("embedded PNG bytes");
                assert!(bytes.starts_with(super::PNG));
                assert_eq!(super::png_dimensions(&bytes), Some((layer.width as u32, layer.height as u32)));
            }
            let placements = super::layout_bundle(plan, 0x00102030, 1920, 1080);
            assert!(!placements.is_empty(), "no placements for {preview}");
        }
        if catalog.preview_ids(150).contains(&21_601) {
            let plan = catalog.plan(21_601).unwrap();
            assert!(plan.layers.len() >= 15, "robot bundle must keep its individual sprites, got {}", plan.layers.len());
            assert!(plan.nodes.iter().filter(|n| n.layer >= 0).count() >= 15);
            assert!(catalog.bytes_id(plan.layers.iter().find(|l| l.id != 0).map(|l| l.id).unwrap_or(0)).is_some());
        }
        let _ = unsafe { catalog.bytes(0) };
    }
}
