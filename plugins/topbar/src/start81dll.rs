//! Optional, user-supplied Windows resource DLLs for the 8.1 Start pattern picker.
//!
//! Nothing from the DLL is redistributed or executed: LOAD_LIBRARY_AS_IMAGE_RESOURCE maps its resources as data and
//! suppresses DllMain. Only the documented numeric Start-pattern ranges are exposed. The selected DLL stays a local,
//! user-owned dependency; the WinRust package itself contains only original procedural patterns.
use std::{os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HGLOBAL, HMODULE},
    System::LibraryLoader::{
        EnumResourceNamesW, EnumResourceTypesW, FindResourceW, LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE,
        LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW, LoadResource, LockResource, SizeofResource,
    },
};

pub(super) const MAX_RESOURCES: usize = 1024;
const PNG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Resource {
    pub id: u16,
    pub width: u32,
    pub height: u32,
    kind: ResourceType,
    embedded: Option<Embedded>,
}

/// One independently drawn piece of a Windows 8.1 tattoo. Coordinates and offsets use the 2000x400, 100%-scale canvas;
/// the renderer scales them for the selected DPI. `top` chooses the opposite screen edge when false.
pub(super) struct Part {
    pub id: u16,
    pub x: i32,
    pub top: bool,
    pub offset: i32,
    pub sy: i32,
    pub height: i32,
}

pub(super) struct Catalog {
    module: HMODULE,
    pub resources: Vec<Resource>,
    embedded: Vec<Resource>,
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
    Some((u32::from_be_bytes(bytes[16..20].try_into().ok()?), u32::from_be_bytes(bytes[20..24].try_into().ok()?)))
}

/// Windows 8.1's paired RCDATA is a scale-aware image container, not a PNG itself. Find complete embedded PNG streams,
/// validating every chunk boundary through IEND so a chance signature in compressed data never becomes an allocation.
fn carve_pngs(bytes: &[u8]) -> Vec<(u32, u32, u32, u32)> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while from + 24 <= bytes.len() && out.len() < 64 {
        let Some(found) = bytes[from..].windows(8).position(|w| w == PNG) else { break };
        let at = from + found;
        let Some((width, height)) = png_dimensions(&bytes[at..]) else { from = at + 8; continue };
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            from = at + 8;
            continue;
        }
        let mut p = at + 8;
        let mut end = None;
        while p + 12 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap()) as usize;
            let Some(next) = p.checked_add(12).and_then(|v| v.checked_add(len)) else { break };
            if next > bytes.len() {
                break;
            }
            let kind = &bytes[p + 4..p + 8];
            p = next;
            if kind == b"IEND" {
                end = Some(p);
                break;
            }
        }
        if let Some(end) = end {
            out.push((at as u32, (end - at) as u32, width, height));
            from = end;
        } else {
            from = at + 8;
        }
    }
    out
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

fn whole_part(resource: &Resource, x: i32, top: bool, offset: i32) -> Part {
    Part { id: resource.id, x, top, offset, sy: 0, height: resource.height as i32 }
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
        resources.sort_by(|a, b| (a.id, &a.kind).cmp(&(b.id, &b.kind)));
        // A numeric Start ID is one style even if a PE stores the same PNG under more than one resource type/language.
        resources.dedup_by_key(|r| r.id);
        let mut embedded = Vec::new();
        resources.retain_mut(|r| {
            if let Some(bytes) = png_bytes(module, r)
                && let Some((w, h)) = png_dimensions(&bytes)
            {
                (r.width, r.height) = (w, h);
                return true;
            }
            // In 8.1, 20200 is the image container for picker preview 20201, and likewise for the other motifs.
            if (20_000..=22_100).contains(&r.id) && r.id % 100 == 0
                && let Some(bytes) = raw_bytes(module, r.id, &r.kind)
            {
                let frames = carve_pngs(&bytes);
                for (index, (offset, len, width, height)) in frames.into_iter().enumerate() {
                    let id = 40_000 + ((r.id - 20_000) / 100) * 64 + index as u16;
                    embedded.push(Resource { id, width, height, kind: r.kind.clone(), embedded: Some(Embedded { parent: r.id, offset, len }) });
                }
            }
            false
        });
        if resources.is_empty() {
            FreeLibrary(module);
            return None;
        }
        Some(Self { module, resources, embedded })
    }

    /// One picker entry per Windows 8 motif, not per baked colour preset. IDs 10000, 10010, ... are the same tattoo in
    /// different colours; the next motif starts at the next multiple of 100. The supplied RTM DLL therefore has 20 styles,
    /// not 72. The 8.1 range has one preview per motif and its artwork in the preceding RCDATA ID.
    pub fn preview_ids(&self, scale: i32) -> Vec<u16> {
        self.resources.iter().filter(|r| {
            (r.width, r.height) == (102, 102)
                && (!(10_000..=11_999).contains(&r.id) || r.id % 100 == 0)
                && self.full_id(r.id, scale).is_some()
        }).map(|r| r.id).collect()
    }

    /// Select the nearest available large Windows 8 variant. For 8.1, the paired RCDATA reader supplies the artwork;
    /// 20001 is the solid/blank style and deliberately uses its preview as a solid fill.
    pub fn full_id(&self, preview: u16, scale: i32) -> Option<u16> {
        let mut variants: Vec<&Resource> = self.resources.iter().filter(|r| {
            (1..=3).contains(&r.id.wrapping_sub(preview))
                && ((r.width >= 1000 && r.height >= 300 && (r.width, r.height) != (896, 674))
                    || (preview == 11_900 && (r.width, r.height) == (100, 100))) // the blank/solid style
        }).collect();
        let wanted = if scale < 140 { 1 } else if scale < 180 { 2 } else { 3 };
        variants.sort_by_key(|r| (r.id.wrapping_sub(preview) as i32 - wanted).abs());
        if let Some(found) = variants.first() {
            return Some(found.id);
        }
        if preview == 20_001 {
            return Some(preview);
        }
        ((20_002..=22_101).contains(&preview) && preview % 100 == 1 && !self.parts_81(preview).is_empty()).then_some(preview - 1)
    }

    /// Static layout of the 8.1 container's 100%-scale artwork. High-scale containers split the same composition into
    /// left/right tiles; using the complete 100% pieces avoids guessing how independently animated objects move. The
    /// renderer scales this composition to the current DPI. Large bands retain their top/bottom anchors. For the small
    /// object-only animated tattoos, one representative frame is centered along the bottom for this GDI implementation.
    pub fn parts_81(&self, preview: u16) -> Vec<Part> {
        if preview == 20_001 || preview % 100 != 1 {
            return Vec::new();
        }
        let parent = preview - 1;
        let images: Vec<&Resource> = self.embedded.iter().filter(|r| r.embedded.is_some_and(|e| e.parent == parent)).collect();
        if images.is_empty() {
            return Vec::new();
        }
        // Containers are ordered 200%, 150%, then 100%. The last 1300..1900px-wide half belongs to the 150% group;
        // everything after it is the unsplit 100% composition. This also filters the high-scale animation frames.
        let cutoff = images.iter().rposition(|r| (1300..=1900).contains(&r.width)).map_or(0, |i| i + 1);
        let tail = &images[cutoff.min(images.len())..];
        let large: Vec<&Resource> = tail.iter().copied().filter(|r| r.width >= 700).collect();
        if large.is_empty() {
            let representative = images.iter().max_by_key(|r| r.width * r.height).unwrap();
            return vec![whole_part(representative, (2000 - representative.width as i32) / 2, false, 0)];
        }

        // Adjacent equal-height halves whose widths total about 2000 form one horizontal band.
        let mut groups: Vec<Vec<&Resource>> = Vec::new();
        let mut i = 0;
        while i < large.len() {
            if i + 1 < large.len() && large[i].width < 1800 && large[i + 1].width < 1800
                && (1900..=2050).contains(&(large[i].width + large[i + 1].width)) && large[i].height == large[i + 1].height
            {
                groups.push(vec![large[i], large[i + 1]]);
                i += 2;
            } else {
                groups.push(vec![large[i]]);
                i += 1;
            }
        }

        let mut parts = Vec::new();
        if groups.len() == 1 && groups[0][0].height >= 350 {
            // A single complete 2000x400 (or slightly trimmed) image uses the same two equal bands as Windows 8.
            let half = groups[0][0].height as i32 / 2;
            let mut x = 0;
            for r in &groups[0] {
                parts.push(Part { id: r.id, x, top: true, offset: 0, sy: 0, height: half });
                parts.push(Part { id: r.id, x, top: false, offset: 0, sy: half, height: r.height as i32 - half });
                x += r.width as i32;
            }
        } else {
            let mut x = 0;
            for r in &groups[0] {
                parts.push(whole_part(r, x, true, 0));
                x += r.width as i32;
            }
            let mut offset = 0;
            for group in groups.iter().skip(1).rev() {
                let mut x = 0;
                for r in group {
                    parts.push(whole_part(r, x, false, offset));
                    x += r.width as i32;
                }
                offset += group.iter().map(|r| r.height as i32).max().unwrap_or(0);
            }
        }
        parts
    }

    pub fn is_embedded(&self, id: u16) -> bool {
        self.embedded.iter().any(|r| r.id == id)
    }

    pub fn bytes_id(&self, id: u16) -> Option<Vec<u8>> {
        if let Some(index) = self.resources.iter().position(|r| r.id == id) {
            return unsafe { png_bytes(self.module, self.resources.get(index)?) };
        }
        let index = self.embedded.iter().position(|r| r.id == id)?;
        unsafe { png_bytes(self.module, self.embedded.get(index)?) }
    }

    /// Copies one PNG resource while the data-file mapping is alive. The size cap also keeps a malformed PE from
    /// turning a thumbnail click into an unbounded allocation. The bar reads by id (`bytes_id`); this one is the tests'.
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
    fn distinguishes_integer_resources_from_string_pointers() {
        assert_eq!(super::integer_id(20_001usize as _), Some(20_001));
        assert_eq!(super::integer_id(0x1_0000usize as _), None);
        assert_eq!(super::integer_id(std::ptr::null()), None);
    }

    #[test]
    fn rejects_a_truncated_embedded_png() {
        assert!(super::carve_pngs(b"\x89PNG\r\n\x1a\nnot a complete image").is_empty());
    }

    #[test]
    fn user_supplied_dll_reads_a_real_png_resource() {
        let Ok(path) = std::env::var("WINRUST_TEST_PATTERN_DLL") else { return };
        let catalog = unsafe { super::Catalog::open(std::path::Path::new(&path)) }.expect("Start resource DLL");
        assert!(!catalog.resources.is_empty());
        if let Ok(expected) = std::env::var("WINRUST_TEST_PATTERN_COUNT") {
            assert_eq!(catalog.resources.len(), expected.parse::<usize>().unwrap());
        }
        let styles = catalog.preview_ids(150);
        if let Ok(expected) = std::env::var("WINRUST_TEST_STYLE_COUNT") {
            assert_eq!(styles.len(), expected.parse::<usize>().unwrap(), "embedded={}, resources={:?}", catalog.embedded.len(), catalog.resources.iter().map(|r| r.id).collect::<Vec<_>>());
        }
        if let Some(preview) = styles.iter().find(|id| (10_000..=11_999).contains(*id)) {
            let full = catalog.full_id(*preview, 150).unwrap();
            let art = catalog.bytes_id(full).unwrap();
            let (w, h) = super::png_dimensions(&art).unwrap();
            assert!(w >= 1000 && h >= 300 && (w, h) != (896, 674));
        }
        for preview in styles.iter().filter(|id| (20_002..=22_101).contains(*id)) {
            let parts = catalog.parts_81(*preview);
            assert!(!parts.is_empty(), "no embedded artwork for {preview}");
            for part in parts {
                let bytes = catalog.bytes_id(part.id).expect("embedded PNG");
                assert!(bytes.starts_with(super::PNG));
            }
        }
        if styles.contains(&21_601) {
            let parts = catalog.parts_81(21_601);
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].id, 41_024);
            let bytes = catalog.bytes_id(parts[0].id).unwrap();
            assert_eq!(super::png_dimensions(&bytes), Some((268, 417)));
        }
        let bytes = unsafe { catalog.bytes(0) }.expect("first Start PNG resource");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
