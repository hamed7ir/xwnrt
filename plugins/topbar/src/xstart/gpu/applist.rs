//! Stage 3 GPU All Apps (`applist`) renderer (D2D 1.1 on persistent `GpuDevice`).
//!
//! Virtualizes visible columns/rows/alphabet headers, caches individual row and header bitmaps
//! on miss only, and animates horizontal scroll and vertical Home <-> Apps transitions on GPU.

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows_sys::Win32::Graphics::Gdi::HDC;

use super::present::Presenter;
use super::scene::{colorref_to_d2d, glass_clear_color, rect_f, with_cache};

pub(crate) struct AppRowQuad {
    pub(crate) key: u64,
    pub(crate) idx: usize,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) selected: bool,
    pub(crate) hover_alpha: f32,
    pub(crate) focus_ring: bool,
}

pub(crate) struct AppHeadQuad {
    pub(crate) key: u64,
    pub(crate) idx: usize,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) hover_alpha: f32,
}

pub(crate) struct AppsScene {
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
    pub(crate) overlay: Option<super::scene::SceneOverlay>,
    pub(crate) accent: u32,
    pub(crate) focus_stroke: f32,
    pub(crate) rows: Vec<AppRowQuad>,
    pub(crate) heads: Vec<AppHeadQuad>,
    pub(crate) empty_hint: Option<(u64, i32, i32, i32, i32)>,
}

/// Pure visible column window `[lo, hi]` for All Apps virtualization.
#[allow(dead_code)]
pub(crate) fn visible_col_range(scroll: i32, lm: i32, colw: i32, screen_w: i32) -> (i32, i32) {
    if colw <= 0 {
        return (0, 0);
    }
    let lo = ((scroll - lm) / colw - 1).max(0);
    let hi = ((scroll + screen_w - lm) / colw + 1).max(lo);
    (lo, hi)
}

pub(crate) fn render_apps(
    presenter: &mut Presenter,
    scene: &AppsScene,
    paint_bg: impl FnOnce(HDC, i32, i32),
    mut paint_row: impl FnMut(usize, HDC, i32, i32),
    mut paint_head_letter: impl FnMut(usize, HDC, i32, i32),
    paint_empty: impl FnMut(HDC, i32, i32),
    paint_head: impl FnMut(HDC, i32, i32),
    paint_foot: impl FnMut(HDC, i32, i32),
    paint_overlay: impl FnMut(HDC, i32, i32),
) -> Result<(), String> {
    let w = scene.screen_w.max(1) as u32;
    let h = scene.screen_h.max(1) as u32;
    presenter.resize(w, h)?;
    let d2 = presenter.d2().clone();

    let alpha_glass = presenter.is_alpha();
    let (bg_bmp, head_bmp, foot_bmp, ov_bmp, row_bmps, head_bmps, empty_bmp, brush) =
        with_cache(|c| -> Result<_, String> {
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
            let mut row_bmps = Vec::with_capacity(scene.rows.len());
            for r in &scene.rows {
                if r.w <= 0 || r.h <= 0 {
                    continue;
                }
                let bmp = c.rows.get_or_paint_overlay(
                    &d2,
                    &mut c.scratch,
                    r.key,
                    r.w as u32,
                    r.h as u32,
                    |dc, rw, rh| paint_row(r.idx, dc, rw, rh),
                )?;
                row_bmps.push((r, bmp));
            }
            let mut head_bmps = Vec::with_capacity(scene.heads.len());
            for hd in &scene.heads {
                if hd.w <= 0 || hd.h <= 0 {
                    continue;
                }
                let bmp = c.rows.get_or_paint_overlay(
                    &d2,
                    &mut c.scratch,
                    hd.key,
                    hd.w as u32,
                    hd.h as u32,
                    |dc, hw, hh| paint_head_letter(hd.idx, dc, hw, hh),
                )?;
                head_bmps.push((hd, bmp));
            }
            let empty_bmp = if let Some((ek, ex, ey, ew, eh)) = scene.empty_hint {
                if ew > 0 && eh > 0 {
                    Some(((ex, ey, ew, eh), c.rows.get_or_paint_overlay(&d2, &mut c.scratch, ek, ew as u32, eh as u32, paint_empty)?))
                } else {
                    None
                }
            } else {
                None
            };
            let brush = c.brush(&d2, colorref_to_d2d(0x00FF_FFFF, 1.0))?;
            Ok((bg_bmp, head_bmp, foot_bmp, ov_bmp, row_bmps, head_bmps, empty_bmp, brush))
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
            d2.DrawBitmap(bg_bmp as &ID2D1Bitmap, Some(&screen_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        } else {
            let tint = glass_clear_color();
            d2.Clear(Some(&tint));
        }
        d2.PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_ALIASED);

        for (r, bmp) in &row_bmps {
            let rc = rect_f(r.x, r.y, r.w, r.h);
            if r.selected || r.hover_alpha > 0.01 {
                let color = if r.selected {
                    colorref_to_d2d(scene.accent, 1.0)
                } else {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: r.hover_alpha }
                };
                brush.SetColor(&color);
                d2.FillRectangle(&rc, &brush);
            }
            d2.DrawBitmap(bmp as &ID2D1Bitmap, Some(&rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            if r.focus_ring {
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 220.0 / 255.0 });
                d2.DrawRectangle(&rc, &brush, scene.focus_stroke.max(2.0), None);
            }
        }

        for (hd, bmp) in &head_bmps {
            let rc = rect_f(hd.x, hd.y, hd.w, hd.h);
            d2.DrawBitmap(bmp as &ID2D1Bitmap, Some(&rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            if hd.hover_alpha > 0.01 {
                brush.SetColor(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: hd.hover_alpha });
                d2.FillRectangle(&rc, &brush);
            }
        }

        if let Some(((ex, ey, ew, eh), bmp)) = &empty_bmp {
            let rc = rect_f(*ex, *ey, *ew, *eh);
            d2.DrawBitmap(bmp as &ID2D1Bitmap, Some(&rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        }

        d2.PopAxisAlignedClip();
        d2.DrawBitmap(&head_bmp as &ID2D1Bitmap, Some(&head_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        d2.DrawBitmap(&foot_bmp as &ID2D1Bitmap, Some(&foot_rc), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        super::scene::draw_foot_highlights(&d2, &brush, scene.foot_hover, scene.foot_focus, scene.focus_stroke);
        if let (Some(ov), Some(bmp)) = (&scene.overlay, &ov_bmp) {
            super::scene::draw_scene_overlay(&d2, &brush, ov, bmp, scene.focus_stroke);
        }
    }

    let end = unsafe { d2.EndDraw(None, None) };
    if let Err(e) = end {
        if super::device::is_device_lost_hr(e.code()) {
            super::device::drop_shared();
        }
        return Err(super::failure("d2d-apps-end-draw", e.code()));
    }
    presenter.present_swapchain()
}

#[cfg(test)]
mod tests {
    use super::visible_col_range;

    #[test]
    fn visible_col_range_virtualizes_to_viewport() {
        assert_eq!(visible_col_range(0, 120, 280, 1920), (0, 7));
        assert_eq!(visible_col_range(1400, 120, 280, 1920), (3, 12));
        assert_eq!(visible_col_range(0, 120, 0, 1920), (0, 0));
    }
}
