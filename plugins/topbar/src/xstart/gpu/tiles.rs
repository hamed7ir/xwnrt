//! GPU bitmap cache and scratch DIB rasterizer for Stage 2/3 Start scenes.
//!
//! Rasterizes individual tile faces, All Apps rows, captions, and static backgrounds into a
//! reusable scratch top-down BGRA DIB *only* on cache miss, then uploads them once as
//! `ID2D1Bitmap1` textures on the UI thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GdiFlush, RestoreDC, SaveDC, SelectObject, HBITMAP, HDC, HGDIOBJ, PatBlt, BLACKNESS, WHITENESS,
};

fn opaque_bitmap_props() -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    }
}

/// Reusable UI-thread scratch DC + top-down BGRA DIB pool for cache-miss rasterization.
/// Keeps up to `SCRATCH_SLOTS` size-keyed DIBs so alternating between bg, head, foot, rows and
/// tiles within a single frame never recreates GDI DIBs, plus a reusable overlay alpha buffer.
const SCRATCH_SLOTS: usize = 6;

struct ScratchSlot {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: (i32, i32),
    stamp: u64,
}

impl ScratchSlot {
    fn free(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp as _);
                }
                DeleteDC(self.dc);
            }
        }
        self.dc = null_mut();
        self.bmp = null_mut();
        self.old = null_mut();
        self.bits = null_mut();
        self.size = (0, 0);
    }
}

pub(super) struct ScratchDib {
    slots: Vec<ScratchSlot>,
    tick: u64,
    black_buf: Vec<u8>,
}

impl ScratchDib {
    pub(super) fn new() -> Self {
        Self { slots: Vec::with_capacity(SCRATCH_SLOTS), tick: 0, black_buf: Vec::new() }
    }

    pub(super) fn ensure(&mut self, w: i32, h: i32) -> Option<(HDC, *const u8, usize)> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        self.tick = self.tick.wrapping_add(1);
        let stamp = self.tick;
        if let Some(slot) = self.slots.iter_mut().find(|s| s.size == (w, h) && !s.dc.is_null() && !s.bmp.is_null() && !s.bits.is_null()) {
            slot.stamp = stamp;
            return Some((slot.dc, slot.bits as *const u8, len));
        }
        let (dc, bmp, old, bits) = unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let (bmp, bits) = crate::mac::dib(dc, w, h);
            if bmp.is_null() || bits.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp as _);
                }
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp as _);
            (dc, bmp, old, bits as *mut u8)
        };
        if self.slots.len() >= SCRATCH_SLOTS {
            if let Some((victim, _)) = self.slots.iter().enumerate().min_by_key(|(_, s)| s.stamp) {
                self.slots[victim].free();
                self.slots.swap_remove(victim);
            }
        }
        self.slots.push(ScratchSlot { dc, bmp, old, bits, size: (w, h), stamp });
        Some((dc, bits as *const u8, len))
    }

    fn free(&mut self) {
        for slot in &mut self.slots {
            slot.free();
        }
        self.slots.clear();
        self.black_buf.clear();
    }
}

impl Drop for ScratchDib {
    fn drop(&mut self) {
        self.free();
    }
}

struct Entry {
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
    stamp: u64,
}

/// Bounded LRU-stamped `ID2D1Bitmap1` cache on the UI thread.
pub(super) struct BitmapCache {
    map: HashMap<u64, Entry>,
    max_entries: usize,
    tick: u64,
}

impl BitmapCache {
    pub(super) fn new(max_entries: usize) -> Self {
        Self { map: HashMap::with_capacity(max_entries.min(64)), max_entries: max_entries.max(4), tick: 0 }
    }

    pub(super) fn clear(&mut self) {
        self.map.clear();
    }

    pub(super) fn get_or_paint_overlay(
        &mut self,
        d2: &ID2D1DeviceContext,
        scratch: &mut ScratchDib,
        key: u64,
        w: u32,
        h: u32,
        mut paint: impl FnMut(HDC, i32, i32),
    ) -> Result<ID2D1Bitmap1, String> {
        self.get_or_paint_pixels(d2, scratch, key, w, h, Some(&mut paint), |_, _, _| {})
    }

    pub(super) fn get_or_paint(
        &mut self,
        d2: &ID2D1DeviceContext,
        scratch: &mut ScratchDib,
        key: u64,
        w: u32,
        h: u32,
        paint: impl FnOnce(HDC, i32, i32),
    ) -> Result<ID2D1Bitmap1, String> {
        self.get_or_paint_pixels(d2, scratch, key, w, h, None, paint)
    }

    fn get_or_paint_pixels(
        &mut self,
        d2: &ID2D1DeviceContext,
        scratch: &mut ScratchDib,
        key: u64,
        w: u32,
        h: u32,
        overlay: Option<&mut dyn FnMut(HDC, i32, i32)>,
        paint: impl FnOnce(HDC, i32, i32),
    ) -> Result<ID2D1Bitmap1, String> {
        self.tick = self.tick.wrapping_add(1);
        let stamp = self.tick;
        if let Some(e) = self.map.get_mut(&key) {
            if e.w == w && e.h == h {
                e.stamp = stamp;
                return Ok(e.bmp.clone());
            }
        }
        if !super::valid_dims(w, h) {
            return Err(super::failure("cache-invalid-dims", windows::Win32::Foundation::E_INVALIDARG));
        }
        let (dc, ptr, len) = scratch
            .ensure(w as i32, h as i32)
            .ok_or_else(|| super::missing_object("scratch-dib"))?;
        let mut props = opaque_bitmap_props();
        // Save/restore DC state so HFONTs selected by rasterizers are never left stuck in pooled ScratchSlot DCs.
        let saved = unsafe { SaveDC(dc) };
        let ptr = if let Some(draw) = overlay {
            // GDI text and icons do not consistently populate alpha. Recover coverage
            // from their RGB output over black and white using the pooled buffer.
            let (w, h) = (w as i32, h as i32);
            unsafe { PatBlt(dc, 0, 0, w, h, BLACKNESS) };
            draw(dc, w, h);
            unsafe { GdiFlush() };
            scratch.black_buf.clear();
            scratch.black_buf.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr, len) });
            unsafe { PatBlt(dc, 0, 0, w, h, WHITENESS) };
            draw(dc, w, h);
            unsafe { GdiFlush() };
            let white = unsafe { std::slice::from_raw_parts(ptr, len) };
            for (fg, bg) in scratch.black_buf.chunks_exact_mut(4).zip(white.chunks_exact(4)) {
                recover_alpha(fg, bg);
            }
            props.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
            scratch.black_buf.as_ptr()
        } else {
            paint(dc, w as i32, h as i32);
            unsafe { GdiFlush() };
            ptr
        };
        if saved != 0 {
            unsafe { RestoreDC(dc, saved) };
        }
        let pitch = super::pitch_bytes(w).ok_or_else(|| super::missing_object("cache-pitch"))?;
        let bmp = unsafe {
            d2.CreateBitmap(
                D2D_SIZE_U { width: w, height: h },
                Some(ptr as *const c_void),
                pitch,
                &props as *const D2D1_BITMAP_PROPERTIES1,
            )
        }
        .map_err(|e| {
            if super::device::is_device_lost_hr(e.code()) {
                super::device::drop_shared();
            }
            super::failure("d2d-cache-bitmap", e.code())
        })?;
        if self.map.len() >= self.max_entries {
            if let Some(victim) = oldest_key(&self.map) {
                self.map.remove(&victim);
            }
        }
        self.map.insert(key, Entry { bmp: bmp.clone(), w, h, stamp });
        Ok(bmp)
    }
}

fn recover_alpha(black: &mut [u8], white: &[u8]) {
    let transmission = (0..3).map(|i| white[i].saturating_sub(black[i])).min().unwrap_or(255);
    black[3] = 255 - transmission;
}

fn oldest_key<V: Stamp>(map: &HashMap<u64, V>) -> Option<u64> {
    map.iter().min_by_key(|(_, v)| v.stamp()).map(|(&k, _)| k)
}

trait Stamp {
    fn stamp(&self) -> u64;
}

impl Stamp for Entry {
    fn stamp(&self) -> u64 {
        self.stamp
    }
}

/// FNV-1a 64-bit hash helper for building deterministic cache keys.
pub(crate) fn hash_words(words: &[u64]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &w in words {
        h ^= w;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub(crate) fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = if seed == 0 { 0xcbf29ce484222325u64 } else { seed };
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::{hash_bytes, hash_words, oldest_key, Stamp};
    use std::collections::HashMap;

    struct Dummy(u64);
    impl Stamp for Dummy {
        fn stamp(&self) -> u64 { self.0 }
    }

    #[test]
    fn overlay_alpha_preserves_empty_pixels_and_antialiased_content() {
        let mut empty = [0; 4];
        super::recover_alpha(&mut empty, &[255; 4]);
        assert_eq!(empty, [0; 4]);
        let mut edge = [24, 48, 96, 0];
        super::recover_alpha(&mut edge, &[151, 175, 223, 0]);
        assert_eq!(edge, [24, 48, 96, 128]);
        let mut black_icon = [0; 4];
        super::recover_alpha(&mut black_icon, &[0; 4]);
        assert_eq!(black_icon, [0, 0, 0, 255]);
    }

    #[test]
    fn oldest_key_picks_minimum_stamp() {
        let mut m = HashMap::new();
        m.insert(10, Dummy(50));
        m.insert(20, Dummy(12));
        m.insert(30, Dummy(99));
        assert_eq!(oldest_key(&m), Some(20));
    }

    #[test]
    fn hash_helpers_distinguish_inputs() {
        assert_ne!(hash_words(&[1, 2, 3]), hash_words(&[1, 2, 4]));
        assert_ne!(hash_bytes(0, b"calc.exe"), hash_bytes(0, b"notepad.exe"));
    }
}
