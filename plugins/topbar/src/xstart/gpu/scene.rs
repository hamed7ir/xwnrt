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
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_ROUNDED_RECT,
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
            chrome: BitmapCache::new(16),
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
    /// Normalized press offset `(nx, ny)` in `-1..=1` for Metrology `AddTilt` 3D press perspective.
    pub(crate) tilt: Option<(f32, f32)>,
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

/// Lightweight GPU-cached floating overlay (Resize / Custom Live / GroupBar hint / Alphabet jump grid)
/// painted once into `c.chrome` and drawn with instant GPU hover/focus rects and optional zoom scaling.
pub(crate) struct SceneOverlay {
    pub(crate) key: u64,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) scale: f32,
    pub(crate) hover_rect: Option<(i32, i32, i32, i32, u32, f32)>,
    pub(crate) focus_rect: Option<(i32, i32, i32, i32, u32)>,
}

pub(super) unsafe fn draw_scene_overlay(
    d2: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    ov: &SceneOverlay,
    bmp: &ID2D1Bitmap1,
    focus_stroke: f32,
) {
    let scaled = (ov.scale - 1.0).abs() > 0.001;
    let rc = if scaled {
        scaled_rect_around(ov.x, ov.y, ov.w, ov.h, ov.scale)
    } else {
        rect_f(ov.x, ov.y, ov.w, ov.h)
    };
    let interp = if scaled { D2D1_INTERPOLATION_MODE_LINEAR } else { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR };
    d2.DrawBitmap(bmp as &ID2D1Bitmap, Some(&rc), 1.0, interp, None, None);
    if !scaled {
        if let Some((hx, hy, hw, hh, col, alpha)) = ov.hover_rect {
            if hw > 0 && hh > 0 && alpha > 0.005 {
                let hr = rect_f(hx, hy, hw, hh);
                brush.SetColor(&colorref_to_d2d(col, alpha));
                d2.FillRectangle(&hr, brush);
            }
        }
        if let Some((fx, fy, fw, fh, col)) = ov.focus_rect {
            if fw > 0 && fh > 0 {
                let fr = rect_f(fx, fy, fw, fh);
                brush.SetColor(&colorref_to_d2d(col, 235.0 / 255.0));
                d2.DrawRectangle(&fr, brush, focus_stroke.max(2.0), None);
            }
        }
    }
}

pub(super) unsafe fn draw_foot_highlights(
    d2: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    foot_hover: Option<(i32, i32, i32, i32, f32)>,
    foot_focus: Option<(i32, i32, i32, i32)>,
    focus_stroke: f32,
) {
    if let Some((hx, hy, hw, hh, rad)) = foot_hover {
        if hw > 0 && hh > 0 {
            let hr = rect_f(hx, hy, hw, hh);
            brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 52.0 / 255.0 });
            if rad > 0.5 {
                let rr = D2D1_ROUNDED_RECT { rect: hr, radiusX: rad, radiusY: rad };
                d2.FillRoundedRectangle(&rr, brush);
            } else {
                d2.FillRectangle(&hr, brush);
            }
        }
    }
    if let Some((fx, fy, fw, fh)) = foot_focus {
        if fw > 0 && fh > 0 {
            let fr = rect_f(fx, fy, fw, fh);
            brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 235.0 / 255.0 });
            d2.DrawRectangle(&fr, brush, focus_stroke.max(2.0), None);
        }
    }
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
    pub(crate) foot_hover: Option<(i32, i32, i32, i32, f32)>,
    pub(crate) foot_focus: Option<(i32, i32, i32, i32)>,
    pub(crate) overlay: Option<SceneOverlay>,
    pub(crate) accent: u32,
    pub(crate) focus_stroke: f32,
    pub(crate) alpha_tiles: bool,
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
    paint_overlay: impl FnMut(HDC, i32, i32),
) -> Result<(), String> {
    let w = scene.screen_w.max(1) as u32;
    let h = scene.screen_h.max(1) as u32;
    presenter.resize(w, h)?;
    let d2 = presenter.d2().clone();

    let alpha_glass = presenter.is_alpha();
    let sel_badge_px = (scene.focus_stroke * 12.0).round().clamp(22.0, 34.0) as u32;
    let (bg_bmp, head_bmp, foot_bmp, ov_bmp, cap_bmps, tile_bmps, lifted_bmp, sel_badge_bmp, brush) =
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
            let ov_bmp = if let Some(ov) = &scene.overlay {
                if ov.w > 0 && ov.h > 0 {
                    Some(c.chrome.get_or_paint_overlay(&d2, &mut c.scratch, ov.key, ov.w as u32, ov.h as u32, paint_overlay)?)
                } else {
                    None
                }
            } else {
                None
            };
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
            let tile_alpha = alpha_glass || scene.alpha_tiles;
            let mut tile_bmps: Vec<(&SceneQuad, Option<ID2D1Bitmap1>)> = Vec::with_capacity(scene.tiles.len());
            for q in &scene.tiles {
                if q.w <= 0 || q.h <= 0 {
                    continue;
                }
                let bmp = if q.placeholder {
                    None
                } else if tile_alpha {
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
                let bmp = if tile_alpha {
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
            let sel_badge_bmp = if scene.tiles.iter().any(|q| q.selected && !q.placeholder) {
                let bkey = super::tiles::hash_words(&[40, sel_badge_px as u64, scene.accent as u64]);
                let accent_c = scene.accent;
                c.chrome.get_or_paint(&d2, &mut c.scratch, bkey, sel_badge_px, sel_badge_px, |sdc, bw, bh| {
                    use windows_sys::Win32::Foundation::RECT;
                    use windows_sys::Win32::Graphics::Gdi::{CreatePen, CreateSolidBrush, DeleteObject, FillRect, LineTo, MoveToEx, PS_SOLID, SelectObject};
                    unsafe {
                        let br = CreateSolidBrush(accent_c);
                        let r = RECT { left: 0, top: 0, right: bw, bottom: bh };
                        FillRect(sdc, &r, br);
                        DeleteObject(br as _);
                        let pen_w = (bw / 10).max(2);
                        let pen = CreatePen(PS_SOLID as i32, pen_w, 0x00FF_FFFF);
                        let old = SelectObject(sdc, pen as _);
                        let mx = bw as f32 * 0.5;
                        let my = bh as f32 * 0.5;
                        let cr = bw as f32 * 0.36;
                        let (x0, y0) = ((mx - cr * 0.85).round() as i32, (my + cr * 0.05).round() as i32);
                        let (x1, y1) = ((mx - cr * 0.15).round() as i32, (my + cr * 0.72).round() as i32);
                        let (x2, y2) = ((mx + cr * 0.90).round() as i32, (my - cr * 0.65).round() as i32);
                        MoveToEx(sdc, x0, y0, std::ptr::null_mut());
                        LineTo(sdc, x1, y1);
                        LineTo(sdc, x2, y2);
                        SelectObject(sdc, old);
                        DeleteObject(pen as _);
                    }
                }).ok()
            } else {
                None
            };
            let brush = c.brush(&d2, colorref_to_d2d(0x00FF_FFFF, 1.0))?;
            Ok((bg_bmp, head_bmp, foot_bmp, ov_bmp, cap_bmps, tile_bmps, lifted_bmp, sel_badge_bmp, brush))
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
            let scaled = (q.scale - 1.0).abs() > 0.001;
            let rc = if scaled { scaled_rect_around(q.x, q.y, q.w, q.h, q.scale) } else { rect_f(q.x, q.y, q.w, q.h) };
            let interp = if scaled || q.tilt.is_some() { D2D1_INTERPOLATION_MODE_LINEAR } else { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR };
            if let Some(b) = bmp {
                if let Some((nx, ny)) = q.tilt {
                    // Metrology AddTilt: perspective m34 = -1/800, maxDeg = clamp(480/max(w,h), 2, 10), scale 0.97.
                    let card_w = rc.right - rc.left;
                    let card_h = rc.bottom - rc.top;
                    let max_deg = (480.0 / card_w.max(card_h).max(1.0)).clamp(2.0, 10.0);
                    let angle = (nx * max_deg).to_radians();
                    let cos_a = angle.cos();
                    let sin_a = angle.sin();
                    let cx = (rc.left + rc.right) * 0.5;
                    let cy = (rc.top + rc.bottom) * 0.5 + ny * 2.0;
                    let half_h = card_h * 0.5;
                    let z_eye = 800.0f32;
                    let (sw, sh) = (q.w.max(1) as f32, q.h.max(1) as f32);
                    const SLICES: usize = 12;
                    for i in 0..SLICES {
                        let u0 = i as f32 / SLICES as f32;
                        let u1 = (i + 1) as f32 / SLICES as f32;
                        let um = (u0 + u1) * 0.5;
                        let lx0 = (u0 - 0.5) * card_w;
                        let lx1 = (u1 - 0.5) * card_w;
                        let lxm = (um - 0.5) * card_w;
                        let p0 = z_eye / (z_eye + lx0 * sin_a).max(200.0);
                        let p1 = z_eye / (z_eye + lx1 * sin_a).max(200.0);
                        let pm = z_eye / (z_eye + lxm * sin_a).max(200.0);
                        let sx0 = cx + lx0 * cos_a * p0;
                        let sx1 = cx + lx1 * cos_a * p1;
                        let dst = D2D_RECT_F {
                            left: sx0.min(sx1),
                            top: cy - half_h * pm,
                            right: sx0.max(sx1) + 0.5,
                            bottom: cy + half_h * pm,
                        };
                        let src = D2D_RECT_F { left: u0 * sw, top: 0.0, right: u1 * sw, bottom: sh };
                        d2.DrawBitmap(b as &ID2D1Bitmap, Some(&dst), q.opacity, D2D1_INTERPOLATION_MODE_LINEAR, Some(&src), None);
                    }
                } else {
                    d2.DrawBitmap(
                        b as &ID2D1Bitmap,
                        Some(&rc),
                        q.opacity,
                        interp,
                        None,
                        None,
                    );
                }
                if q.hover_alpha > 0.01 {
                    brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: q.hover_alpha });
                    d2.FillRectangle(&rc, &brush);
                }
                if q.selected {
                    let frame_w = (scene.focus_stroke * 1.6).max(3.0);
                    brush.SetColor(&colorref_to_d2d(scene.accent, 1.0));
                    d2.DrawRectangle(&rc, &brush, frame_w, None);
                    // Top-right Windows 8.1 selection badge (accent square + white checkmark, matching AppList).
                    // Rendered from a cached bitmap (never D2D DrawLine, whose by-value Vector2 breaks ARM32 HFA ABI).
                    let b = (sel_badge_px as f32)
                        .min((rc.right - rc.left) * 0.45)
                        .min((rc.bottom - rc.top) * 0.45);
                    let badge = D2D_RECT_F {
                        left: rc.right - b,
                        top: rc.top,
                        right: rc.right,
                        bottom: rc.top + b,
                    };
                    if let Some(sb) = &sel_badge_bmp {
                        d2.DrawBitmap(sb as &ID2D1Bitmap, Some(&badge), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                    } else {
                        d2.FillRectangle(&badge, &brush);
                    }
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
        draw_foot_highlights(&d2, &brush, scene.foot_hover, scene.foot_focus, scene.focus_stroke);
        if let (Some(ov), Some(bmp)) = (&scene.overlay, &ov_bmp) {
            draw_scene_overlay(&d2, &brush, ov, bmp, scene.focus_stroke);
        }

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

pub(crate) struct LaunchFlipScene {
    pub(crate) screen_w: i32,
    pub(crate) screen_h: i32,
    pub(crate) bg_key: u64,
    pub(crate) front_key: u64,
    pub(crate) front_w: i32,
    pub(crate) front_h: i32,
    pub(crate) back_key: u64,
    pub(crate) back_w: i32,
    pub(crate) back_h: i32,
    pub(crate) cx: f32,
    pub(crate) cy: f32,
    pub(crate) card_w: f32,
    pub(crate) card_h: f32,
    pub(crate) angle_rad: f32,
    pub(crate) show_back: bool,
}

/// Renders the Windows 8.1 Start tile launch as a true 3D perspective Y-axis card flip on D2D1:
/// pure Start background (no other tiles/header) + front tile rotating 0°->90° then back splash
/// rotating -90°->0° while expanding to 100% fullscreen. Works on D3D11 FL 9_1 (ARM32) and x64.
pub(crate) fn render_launch_flip(
    presenter: &mut Presenter,
    scene: &LaunchFlipScene,
    paint_bg: impl FnOnce(HDC, i32, i32),
    paint_front: impl FnOnce(HDC, i32, i32),
    paint_back: impl FnOnce(HDC, i32, i32),
) -> Result<(), String> {
    let w = scene.screen_w.max(1) as u32;
    let h = scene.screen_h.max(1) as u32;
    presenter.resize(w, h)?;
    let d2 = presenter.d2().clone();
    let alpha_glass = presenter.is_alpha();

    let (bg_bmp, card_bmp, src_w, src_h) = SCENE_CACHE.with_borrow_mut(|c| -> Result<_, String> {
        let bg_bmp = if alpha_glass {
            None
        } else {
            Some(c.bg.get_or_paint(&d2, &mut c.scratch, scene.bg_key, w, h, paint_bg)?)
        };
        let (card_bmp, sw, sh) = if scene.show_back {
            let bw = scene.back_w.max(1) as u32;
            let bh = scene.back_h.max(1) as u32;
            let b = c.faces.get_or_paint(&d2, &mut c.scratch, scene.back_key, bw, bh, paint_back)?;
            (b, bw as f32, bh as f32)
        } else {
            let fw = scene.front_w.max(1) as u32;
            let fh = scene.front_h.max(1) as u32;
            let b = c.faces.get_or_paint(&d2, &mut c.scratch, scene.front_key, fw, fh, paint_front)?;
            (b, fw as f32, fh as f32)
        };
        Ok((bg_bmp, card_bmp, sw, sh))
    })?;

    let screen_rc = rect_f(0, 0, scene.screen_w, scene.screen_h);
    let z_eye = (scene.screen_w.max(scene.screen_h) as f32 * 1.45).max(800.0);
    let cos_a = scene.angle_rad.cos();
    let sin_a = scene.angle_rad.sin();

    unsafe {
        d2.BeginDraw();
        if let Some(bg_bmp) = &bg_bmp {
            d2.DrawBitmap(bg_bmp as &ID2D1Bitmap, Some(&screen_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        } else {
            let tint = glass_clear_color();
            d2.Clear(Some(&tint));
        }

        if cos_a > 0.008 {
            if scene.angle_rad.abs() < 0.004 {
                let dst = D2D_RECT_F {
                    left: scene.cx - scene.card_w * 0.5,
                    top: scene.cy - scene.card_h * 0.5,
                    right: scene.cx + scene.card_w * 0.5,
                    bottom: scene.cy + scene.card_h * 0.5,
                };
                d2.DrawBitmap(&card_bmp as &ID2D1Bitmap, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            } else {
                const SLICES: usize = 36;
                let half_w = scene.card_w * 0.5;
                let half_h = scene.card_h * 0.5;
                for i in 0..SLICES {
                    let u0 = i as f32 / SLICES as f32;
                    let u1 = (i + 1) as f32 / SLICES as f32;
                    let um = (u0 + u1) * 0.5;
                    let lx0 = (u0 - 0.5) * scene.card_w;
                    let lx1 = (u1 - 0.5) * scene.card_w;
                    let lxm = (um - 0.5) * scene.card_w;
                    let p0 = z_eye / (z_eye + lx0 * sin_a).max(z_eye * 0.25);
                    let p1 = z_eye / (z_eye + lx1 * sin_a).max(z_eye * 0.25);
                    let pm = z_eye / (z_eye + lxm * sin_a).max(z_eye * 0.25);
                    let sx0 = scene.cx + lx0 * cos_a * p0;
                    let sx1 = scene.cx + lx1 * cos_a * p1;
                    let (left, right) = if sx0 <= sx1 { (sx0, sx1) } else { (sx1, sx0) };
                    if right - left < 0.15 {
                        continue;
                    }
                    let dst = D2D_RECT_F {
                        left,
                        top: scene.cy - half_h * pm,
                        right: right + 0.6, // 0.6 px overlap eliminates sub-pixel vertical seams
                        bottom: scene.cy + half_h * pm,
                    };
                    let src = D2D_RECT_F {
                        left: u0 * src_w,
                        top: 0.0,
                        right: u1 * src_w,
                        bottom: src_h,
                    };
                    d2.DrawBitmap(&card_bmp as &ID2D1Bitmap, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, Some(&src), None);
                }
            }
        }
    }

    let end = unsafe { d2.EndDraw(None, None) };
    if let Err(e) = end {
        if super::device::is_device_lost_hr(e.code()) {
            super::device::drop_shared();
        }
        return Err(super::failure("d2d-launch-end-draw", e.code()));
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
