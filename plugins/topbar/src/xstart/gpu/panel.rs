//! Retained D2D 1.1 GPU panel compositor for floating Start menus (Win 11, Win 10, Win 7).
//!
//! Caches the static panel chrome/backdrop once and each visible scrollable item/tile/row as a
//! GPU `ID2D1Bitmap` in `TileCache`. Scrolling translates cached quads with zero per-frame CPU
//! text/icon rasterization and zero per-frame full-window CPU matte/upload — matching Start 8.1's
//! GPU smoothness in both opaque/own-blur and Windows Blur/Acrylic/Mica modes.

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_ROUNDED_RECT,
};
use windows_sys::Win32::Graphics::Gdi::HDC;

use super::present::Presenter;
use super::scene::{colorref_to_d2d, glass_clear_color, rect_f, with_cache};

pub(crate) struct PanelSprite {
    pub(crate) key: u64,
    pub(crate) idx: usize,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// Optional hover fill drawn on GPU behind the cached sprite bitmap (0.0 = none).
    pub(crate) hover_alpha: f32,
    pub(crate) hover_color: u32,
    pub(crate) hover_rad: f32,
    /// Optional focus ring drawn on GPU around the sprite.
    pub(crate) focus_ring: bool,
    /// True when the sprite is an opaque filled tile (uses fast single-pass `get_or_paint`);
    /// false when it is transparent text/icon art over the panel (uses `get_or_paint_overlay`).
    pub(crate) opaque: bool,
}

pub(crate) struct PanelThumb {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) color: u32,
    pub(crate) alpha: f32,
    pub(crate) rad: f32,
}

pub(crate) struct PanelViewport {
    pub(crate) clip: (i32, i32, i32, i32),
    pub(crate) sprites: Vec<PanelSprite>,
    pub(crate) thumb: Option<PanelThumb>,
}

pub(crate) struct PanelScene {
    pub(crate) screen_w: i32,
    pub(crate) screen_h: i32,
    pub(crate) chrome_key: u64,
    pub(crate) focus_color: u32,
    pub(crate) focus_stroke: f32,
    pub(crate) viewports: Vec<PanelViewport>,
}

/// Renders a floating Start menu scene (Win 11 / Win 10 / Win 7) on GPU.
/// - `paint_chrome`: paints the full window's static background + chrome (everything outside the
///   scrollable items). Under `alpha_glass`, it paints onto a transparent overlay canvas so empty
///   areas show real Windows Blur / Acrylic / Mica through `glass_clear_color()`.
/// - `paint_sprite(vp_idx, sprite_idx, dc, w, h)`: paints one sprite on cache miss only.
pub(crate) fn render_panel(
    presenter: &mut Presenter,
    scene: &PanelScene,
    paint_chrome: impl FnMut(HDC, i32, i32),
    paint_sprite: impl FnMut(usize, usize, HDC, i32, i32),
) -> Result<(), String> {
    render_panel_with_overlay(presenter, scene, None, paint_chrome, paint_sprite, |_, _, _| {})
}

pub(crate) fn render_panel_with_overlay(
    presenter: &mut Presenter,
    scene: &PanelScene,
    overlay: Option<&super::scene::SceneOverlay>,
    paint_chrome: impl FnMut(HDC, i32, i32),
    mut paint_sprite: impl FnMut(usize, usize, HDC, i32, i32),
    paint_overlay: impl FnMut(HDC, i32, i32),
) -> Result<(), String> {
    let w = scene.screen_w.max(1) as u32;
    let h = scene.screen_h.max(1) as u32;
    presenter.resize(w, h)?;
    let d2 = presenter.d2().clone();

    let alpha_glass = presenter.is_alpha();
    let (chrome_bmp, ov_bmp, vp_bmps, brush) = with_cache(|c| -> Result<_, String> {
        let chrome_bmp = if alpha_glass {
            c.chrome.get_or_paint_overlay(&d2, &mut c.scratch, scene.chrome_key, w, h, paint_chrome)?
        } else {
            c.bg.get_or_paint(&d2, &mut c.scratch, scene.chrome_key, w, h, paint_chrome)?
        };
        let ov_bmp = if let Some(ov) = overlay {
            if ov.w > 0 && ov.h > 0 {
                Some(c.chrome.get_or_paint_overlay(&d2, &mut c.scratch, ov.key, ov.w as u32, ov.h as u32, paint_overlay)?)
            } else {
                None
            }
        } else {
            None
        };
        let mut vp_bmps = Vec::with_capacity(scene.viewports.len());
        for (vp_i, vp) in scene.viewports.iter().enumerate() {
            let mut list = Vec::with_capacity(vp.sprites.len());
            for sp in &vp.sprites {
                if sp.w <= 0 || sp.h <= 0 {
                    continue;
                }
                let bmp = if sp.opaque {
                    c.rows.get_or_paint(&d2, &mut c.scratch, sp.key, sp.w as u32, sp.h as u32, |dc, sw, sh| {
                        paint_sprite(vp_i, sp.idx, dc, sw, sh);
                    })?
                } else {
                    c.rows.get_or_paint_overlay(&d2, &mut c.scratch, sp.key, sp.w as u32, sp.h as u32, |dc, sw, sh| {
                        paint_sprite(vp_i, sp.idx, dc, sw, sh);
                    })?
                };
                list.push((sp, bmp));
            }
            vp_bmps.push(list);
        }
        let brush = c.brush(&d2, colorref_to_d2d(0x00FF_FFFF, 1.0))?;
        Ok((chrome_bmp, ov_bmp, vp_bmps, brush))
    })?;

    let screen_rc = rect_f(0, 0, scene.screen_w, scene.screen_h);
    let focus_col = colorref_to_d2d(scene.focus_color, 220.0 / 255.0);

    unsafe {
        d2.BeginDraw();
        if alpha_glass {
            let tint = glass_clear_color();
            d2.Clear(Some(&tint));
        }
        d2.DrawBitmap(
            &chrome_bmp as &ID2D1Bitmap,
            Some(&screen_rc),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );

        for (vp, sprites) in scene.viewports.iter().zip(vp_bmps.iter()) {
            let clip_rc = D2D_RECT_F {
                left: vp.clip.0 as f32,
                top: vp.clip.1 as f32,
                right: vp.clip.2 as f32,
                bottom: vp.clip.3 as f32,
            };
            d2.PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_ALIASED);

            for (sp, bmp) in sprites {
                let rc = rect_f(sp.x, sp.y, sp.w, sp.h);
                if sp.hover_alpha > 0.01 {
                    let hc = colorref_to_d2d(sp.hover_color, sp.hover_alpha);
                    brush.SetColor(&hc);
                    if sp.hover_rad > 0.5 {
                        let rr = D2D1_ROUNDED_RECT { rect: rc, radiusX: sp.hover_rad, radiusY: sp.hover_rad };
                        d2.FillRoundedRectangle(&rr, &brush);
                    } else {
                        d2.FillRectangle(&rc, &brush);
                    }
                }
                d2.DrawBitmap(
                    bmp as &ID2D1Bitmap,
                    Some(&rc),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
                if sp.focus_ring {
                    brush.SetColor(&focus_col);
                    let stroke = scene.focus_stroke.max(1.5);
                    if sp.hover_rad > 0.5 {
                        let rr = D2D1_ROUNDED_RECT { rect: rc, radiusX: sp.hover_rad, radiusY: sp.hover_rad };
                        d2.DrawRoundedRectangle(&rr, &brush, stroke, None);
                    } else {
                        d2.DrawRectangle(&rc, &brush, stroke, None);
                    }
                }
            }

            if let Some(th) = &vp.thumb {
                if th.w > 0 && th.h > 0 {
                    let tc = colorref_to_d2d(th.color, th.alpha);
                    brush.SetColor(&tc);
                    let rc = rect_f(th.x, th.y, th.w, th.h);
                    if th.rad > 0.5 {
                        let rr = D2D1_ROUNDED_RECT { rect: rc, radiusX: th.rad, radiusY: th.rad };
                        d2.FillRoundedRectangle(&rr, &brush);
                    } else {
                        d2.FillRectangle(&rc, &brush);
                    }
                }
            }

            d2.PopAxisAlignedClip();
        }

        if let (Some(ov), Some(bmp)) = (overlay, &ov_bmp) {
            super::scene::draw_scene_overlay(&d2, &brush, ov, bmp, scene.focus_stroke);
        }

        if let Err(e) = d2.EndDraw(None, None) {
            return Err(super::failure("d2d-panel-end-draw", e.code()));
        }
    }

    presenter.present_swapchain()
}

#[cfg(test)]
mod tests {
    use super::PanelThumb;

    #[test]
    fn panel_thumb_fields_are_plain_geometry() {
        let t = PanelThumb { x: 10, y: 20, w: 3, h: 40, color: 0x00FF_FFFF, alpha: 0.35, rad: 3.0 };
        assert_eq!((t.x, t.y, t.w, t.h), (10, 20, 3, 40));
    }
}
