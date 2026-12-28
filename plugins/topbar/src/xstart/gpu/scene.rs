//! Stage 2 GPU Home scene renderer (D2D 1.1 on persistent `GpuDevice`).
//!
//! Draws the cached Start background, group captions, placeholder slots, cached tile face
//! bitmaps, hover/selection/focus overlays, lifted-tile transform, and header/footer chrome
//! directly on the GPU without repainting the full-screen CPU DIB on scroll or drag.

use std::cell::RefCell;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows_sys::Win32::Graphics::Gdi::HDC;

use super::present::Presenter;
use super::tiles::{BitmapCache, ScratchDib};

pub(super) struct SceneCache {
    pub(super) scratch: ScratchDib,
    pub(super) bg: BitmapCache,
    pub(super) faces: BitmapCache,
    pub(super) rows: BitmapCache,
    pub(super) chrome: BitmapCache,
    pub(super) brush: Option<ID2D1SolidColorBrush>,
}

impl SceneCache {
    fn new() -> Self {
        Self {
            scratch: ScratchDib::new(),
            bg: BitmapCache::new(4),
            faces: BitmapCache::new(512),
            rows: BitmapCache::new(1024),
            chrome: BitmapCache::new(8),
            brush: None,
        }
    }

    fn clear(&mut self) {
        self.bg.clear();
        self.faces.clear();
        self.rows.clear();
        self.chrome.clear();
        self.brush = None;
    }

    pub(super) fn brush(
        &mut self,
        d2: &ID2D1DeviceContext,
        color: D2D1_COLOR_F,
    ) -> Result<ID2D1SolidColorBrush, String> {
        if let Some(b) = &self.brush {
            unsafe { b.SetColor(&color) };
            return Ok(b.clone());
        }
        let b = unsafe { d2.CreateSolidColorBrush(&color, None) }.map_err(|e| {
            if super::device::is_device_lost_hr(e.code()) {
                super::device::drop_shared();
            }
            super::failure("d2d-solid-brush", e.code())
        })?;
        self.brush = Some(b.clone());
        Ok(b)
    }
}

thread_local! {
    static SCENE_CACHE: RefCell<SceneCache> = RefCell::new(SceneCache::new());
}

pub(crate) fn clear_caches() {
    SCENE_CACHE.with_borrow_mut(|c| c.clear());
}

pub(super) fn with_cache<R>(f: impl FnOnce(&mut SceneCache) -> R) -> R {
    SCENE_CACHE.with_borrow_mut(f)
}

pub(super) fn colorref_to_d2d(c: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (c & 0xff) as f32 / 255.0,
        g: ((c >> 8) & 0xff) as f32 / 255.0,
        b: ((c >> 16) & 0xff) as f32 / 255.0,
        a: alpha,
    }
}

/// Straight-alpha glass tint matching `host.rs` (`card()`) + `Canvas::matte_with_tiles` (`tint_color`).
/// Direct2D `Clear` expects straight (non-premultiplied) RGB+A even on premultiplied targets.
pub(super) fn glass_clear_color() -> D2D1_COLOR_F {
    let tint = winrust_common::glass::tint_color(
        winrust_common::style::card(),
        winrust_common::style::pal().accent,
    );
    colorref_to_d2d(tint, winrust_common::glass::panel_glass_alpha() as f32 / 255.0)
}

pub(super) fn rect_f(x: i32, y: i32, w: i32, h: i32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x as f32,
        top: y as f32,
        right: (x + w) as f32,
        bottom: (y + h) as f32,
    }
}

pub(super) fn scaled_rect_around(x: i32, y: i32, w: i32, h: i32, s: f32) -> D2D_RECT_F {
    let dw = w as f32 * (s - 1.0) * 0.5;
    let dh = h as f32 * (s - 1.0) * 0.5;
    D2D_RECT_F {
        left: x as f32 - dw,
        top: y as f32 - dh,
        right: (x + w) as f32 + dw,
        bottom: (y + h) as f32 + dh,
    }
}

pub(crate) struct SceneQuad {
    pub(crate) key: u64,
    pub(crate) idx: usize,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) scale: f32,
    pub(crate) opacity: f32,
    pub(crate) placeholder: bool,
    pub(crate) focus_ring: bool,
    pub(crate) selected: bool,
    pub(crate) hover_alpha: f32,
}

pub(crate) struct SceneCaption {
    pub(crate) key: u64,
    pub(crate) idx: usize,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) active_bar: bool,
}

pub(crate) struct HomeScene {
    pub(crate) screen_w: i32,
    pub(crate) screen_h: i32,
    pub(crate) body_clip: (i32, i32, i32, i32),
    pub(crate) head_h: i32,
    pub(crate) foot_top: i32,
    pub(crate) bg_key: u64,
    pub(crate) head_key: u64,
    pub(crate) foot_key: u64,
    pub(crate) accent: u32,
    pub(crate) focus_stroke: f32,
    pub(crate) placeholder: Option<(i32, i32, i32, i32)>,
    pub(crate) captions: Vec<SceneCaption>,
    pub(crate) tiles: Vec<SceneQuad>,
    pub(crate) lifted: Option<SceneQuad>,
}

pub(crate) fn render_home(
    presenter: &mut Presenter,
    scene: &HomeScene,
    paint_bg: impl FnOnce(HDC, i32, i32),
    mut paint_caption: impl FnMut(usize, HDC, i32, i32),
    mut paint_tile: impl FnMut(usize, HDC, i32, i32),
    paint_head: impl FnMut(HDC, i32, i32),
    paint_foot: impl FnMut(HDC, i32, i32),
) -> Result<(), String> {
    let w = scene.screen_w.max(1) as u32;
    let h = scene.screen_h.max(1) as u32;
    presenter.resize(w, h)?;
    let d2 = presenter.d2().clone();

    let alpha_glass = presenter.is_alpha();
    let (bg_bmp, head_bmp, foot_bmp, cap_bmps, tile_bmps, lifted_bmp, brush) =
        SCENE_CACHE.with_borrow_mut(|c| -> Result<_, String> {
            let bg_bmp = if alpha_glass {
                None
            } else {
                Some(c.bg.get_or_paint(&d2, &mut c.scratch, scene.bg_key, w, h, paint_bg)?)
            };
            let head_h = scene.head_h.max(1) as u32;
            let foot_h = (scene.screen_h - scene.foot_top).max(1) as u32;
            let head_bmp = c.chrome.get_or_paint_overlay(&d2, &mut c.scratch, scene.head_key, w, head_h, paint_head)?;
            let foot_bmp = c.chrome.get_or_paint_overlay(&d2, &mut c.scratch, scene.foot_key, w, foot_h, paint_foot)?;
            let mut cap_bmps = Vec::with_capacity(scene.captions.len());
            for cap in &scene.captions {
                if cap.w <= 0 || cap.h <= 0 {
                    continue;
                }
                let bmp = c.faces.get_or_paint_overlay(
                    &d2,
                    &mut c.scratch,
                    cap.key,
                    cap.w as u32,
                    cap.h as u32,
                    |dc, cw, ch| paint_caption(cap.idx, dc, cw, ch),
                )?;
                cap_bmps.push((cap, bmp));
            }
            let mut tile_bmps: Vec<(&SceneQuad, Option<ID2D1Bitmap1>)> = Vec::with_capacity(scene.tiles.len());
            for q in &scene.tiles {
                if q.w <= 0 || q.h <= 0 {
                    continue;
                }
                let bmp = if q.placeholder {
                    None
                } else if alpha_glass {
                    Some(c.faces.get_or_paint_overlay(
                        &d2,
                        &mut c.scratch,
                        q.key,
                        q.w as u32,
                        q.h as u32,
                        |dc, tw, th| paint_tile(q.idx, dc, tw, th),
                    )?)
                } else {
                    Some(c.faces.get_or_paint(
                        &d2,
                        &mut c.scratch,
                        q.key,
                        q.w as u32,
                        q.h as u32,
                        |dc, tw, th| paint_tile(q.idx, dc, tw, th),
                    )?)
                };
                tile_bmps.push((q, bmp));
            }
            let lifted_bmp = if let Some(lq) = scene.lifted.as_ref().filter(|q| q.w > 0 && q.h > 0) {
                let bmp = if alpha_glass {
                    c.faces.get_or_paint_overlay(
                        &d2,
                        &mut c.scratch,
                        lq.key,
                        lq.w as u32,
                        lq.h as u32,
                        |dc, tw, th| paint_tile(lq.idx, dc, tw, th),
                    )?
                } else {
                    c.faces.get_or_paint(
                        &d2,
                        &mut c.scratch,
                        lq.key,
                        lq.w as u32,
                        lq.h as u32,
                        |dc, tw, th| paint_tile(lq.idx, dc, tw, th),
                    )?
                };
                Some((lq, bmp))
            } else {
                None
            };
            let brush = c.brush(&d2, colorref_to_d2d(0x00FF_FFFF, 1.0))?;
            Ok((bg_bmp, head_bmp, foot_bmp, cap_bmps, tile_bmps, lifted_bmp, brush))
        })?;

    let screen_rc = rect_f(0, 0, scene.screen_w, scene.screen_h);
    let head_rc = rect_f(0, 0, scene.screen_w, scene.head_h);
    let foot_rc = rect_f(0, scene.foot_top, scene.screen_w, scene.screen_h - scene.foot_top);
    let clip_rc = D2D_RECT_F {
        left: scene.body_clip.0 as f32,
        top: scene.body_clip.1 as f32,
        right: scene.body_clip.2 as f32,
        bottom: scene.body_clip.3 as f32,
    };

    unsafe {
        d2.BeginDraw();
        if let Some(bg_bmp) = &bg_bmp {
            d2.DrawBitmap(
                bg_bmp as &ID2D1Bitmap,
                Some(&screen_rc),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        } else {
            let tint = glass_clear_color();
            d2.Clear(Some(&tint));
        }
        d2.PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_ALIASED);

        for (cap, bmp) in &cap_bmps {
            let rc = rect_f(cap.x, cap.y, cap.w, cap.h);
            d2.DrawBitmap(
                bmp as &ID2D1Bitmap,
                Some(&rc),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            if cap.active_bar {
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 235.0 / 255.0 });
                d2.DrawRectangle(&rc, &brush, scene.focus_stroke.max(1.5), None);
            }
        }

        if let Some((px, py, pw, ph)) = scene.placeholder {
            let rc = rect_f(px, py, pw, ph);
            brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.16 });
            d2.FillRectangle(&rc, &brush);
            brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.45 });
            d2.DrawRectangle(&rc, &brush, 2.0, None);
        }

        for (q, bmp) in &tile_bmps {
            let rc = rect_f(q.x, q.y, q.w, q.h);
            if let Some(b) = bmp {
                d2.DrawBitmap(
                    b as &ID2D1Bitmap,
                    Some(&rc),
                    q.opacity,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
                if q.hover_alpha > 0.01 {
                    brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: q.hover_alpha });
                    d2.FillRectangle(&rc, &brush);
                }
                if q.selected {
                    brush.SetColor(&colorref_to_d2d(scene.accent, 0.28));
                    d2.FillRectangle(&rc, &brush);
                    brush.SetColor(&colorref_to_d2d(scene.accent, 1.0));
                    d2.DrawRectangle(&rc, &brush, scene.focus_stroke.max(2.0), None);
                }
            } else {
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.16 });
                d2.FillRectangle(&rc, &brush);
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.45 });
                d2.DrawRectangle(&rc, &brush, 2.0, None);
            }
            if q.focus_ring {
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 235.0 / 255.0 });
                d2.DrawRectangle(&rc, &brush, scene.focus_stroke.max(2.0), None);
            }
        }

        d2.PopAxisAlignedClip();
        d2.DrawBitmap(&head_bmp as &ID2D1Bitmap, Some(&head_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        d2.DrawBitmap(&foot_bmp as &ID2D1Bitmap, Some(&foot_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);

        if let Some((lq, bmp)) = &lifted_bmp {
            let rc = scaled_rect_around(lq.x, lq.y, lq.w, lq.h, lq.scale);
            d2.DrawBitmap(
                bmp as &ID2D1Bitmap,
                Some(&rc),
                lq.opacity,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }

    let end = unsafe { d2.EndDraw(None, None) };
    if let Err(e) = end {
        if super::device::is_device_lost_hr(e.code()) {
            super::device::drop_shared();
        }
        return Err(super::failure("d2d-home-end-draw", e.code()));
    }
    presenter.present_swapchain()
}

#[cfg(test)]
mod tests {
    use super::{colorref_to_d2d, scaled_rect_around};

    #[test]
    fn colorref_channels_unpack_rgb_correctly() {
        let c = colorref_to_d2d(0x0011_88FF, 0.5);
        assert!((c.r - 1.0).abs() < 1e-4);
        assert!((c.g - (0x88 as f32 / 255.0)).abs() < 1e-4);
        assert!((c.b - (0x11 as f32 / 255.0)).abs() < 1e-4);
        assert!((c.a - 0.5).abs() < 1e-4);
    }

    #[test]
    fn scaled_rect_around_keeps_center_fixed() {
        let r = scaled_rect_around(50, 25, 100, 50, 1.1);
        let cx = (r.left + r.right) * 0.5;
        let cy = (r.top + r.bottom) * 0.5;
        assert!((cx - 100.0).abs() < 1e-3);
        assert!((cy - 50.0).abs() < 1e-3);
        assert!((r.right - r.left - 110.0).abs() < 1e-3);
    }
}
