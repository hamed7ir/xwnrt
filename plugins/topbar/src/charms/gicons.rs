//! Crisp GDI+ vector line icons for the Windows 8.1 charm bar, Settings quick grid and Share/Devices charms.
//! Drawn from unit-square coordinates (`0..24`) scaled into the target rect, so they stay sharp at 100%/150% DPI and
//! need no Segoe icon font or bitmap decode per paint. Pure coordinate helpers are unit-tested without windows.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeletePen, GdipDrawArc, GdipDrawEllipse, GdipDrawLine,
    GdipDrawRectangle, GdipFillPolygon2, GdipFillRectangle, GpBrush, GpGraphics, GpPen, GpSolidFill, PointF, UnitPixel,
};

pub(crate) fn gpargb(c: u32, a: u32) -> u32 {
    ((a & 255) << 24) | ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

pub(crate) unsafe fn fill_alpha(g: *mut GpGraphics, r: RECT, color: u32, alpha: u32) {
    if g.is_null() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut solid: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(gpargb(color, alpha), &mut solid) == 0 && !solid.is_null() {
        GdipFillRectangle(g, solid as *mut GpBrush, r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        GdipDeleteBrush(solid as *mut GpBrush);
    }
}

pub(crate) unsafe fn fill_poly_alpha(g: *mut GpGraphics, pts: &[(f32, f32)], color: u32, alpha: u32) {
    if g.is_null() || pts.len() < 3 {
        return;
    }
    let mut solid: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(gpargb(color, alpha), &mut solid) != 0 || solid.is_null() {
        return;
    }
    let fp: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
    GdipFillPolygon2(g, solid as *mut GpBrush, fp.as_ptr(), fp.len() as i32);
    GdipDeleteBrush(solid as *mut GpBrush);
}

pub(crate) unsafe fn stroke_alpha(g: *mut GpGraphics, r: RECT, color: u32, alpha: u32, width: f32) {
    if g.is_null() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut pen: *mut GpPen = null_mut();
    if GdipCreatePen1(gpargb(color, alpha), width.max(1.0), UnitPixel, &mut pen) == 0 && !pen.is_null() {
        GdipDrawRectangle(g, pen, r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        GdipDeletePen(pen);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Magnifier,
    Wifi,
    Speaker,
    Screen,
    Notifications,
    Power,
    Keyboard,
    Battery,
}

/// Speaker cone points in 0..24 unit space.
pub(crate) fn speaker_cone() -> [(f32, f32); 6] {
    [(3.0, 9.2), (7.2, 9.2), (13.2, 4.0), (13.2, 20.0), (7.2, 14.8), (3.0, 14.8)]
}

/// Four perspective Windows 8 flag panes in 0..24 unit space (start logo).
/// Inner battery bar width inside a body of inner width `inner_w` for `pct` 0..100.
pub(crate) fn battery_fill_w(inner_w: f32, pct: u8) -> f32 {
    inner_w * pct.min(100) as f32 / 100.0
}

/// Signal quality 0..100 (or negative for disconnected) to lit bar count 0..=4.
pub(crate) fn wifi_lit_bars(quality: i32) -> u32 {
    if quality < 0 {
        0
    } else if quality < 20 {
        1
    } else if quality < 45 {
        2
    } else if quality < 70 {
        3
    } else {
        4
    }
}

struct IconCtx {
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
}

impl IconCtx {
    fn x(&self, u: f32) -> f32 { self.x0 + u / 24.0 * self.w }
    fn y(&self, v: f32) -> f32 { self.y0 + v / 24.0 * self.h }
    fn unit(&self, u: f32) -> f32 { u / 24.0 * self.w.min(self.h) }
    unsafe fn poly(&self, g: *mut GpGraphics, pts: &[(f32, f32)], color: u32, alpha: u32) {
        let p: Vec<(f32, f32)> = pts.iter().map(|&(u, v)| (self.x(u), self.y(v))).collect();
        fill_poly_alpha(g, &p, color, alpha);
    }
    unsafe fn line(&self, g: *mut GpGraphics, p: *mut GpPen, u1: f32, v1: f32, u2: f32, v2: f32) {
        GdipDrawLine(g, p, self.x(u1), self.y(v1), self.x(u2), self.y(v2));
    }
    unsafe fn rect(&self, g: *mut GpGraphics, p: *mut GpPen, u: f32, v: f32, w: f32, h: f32) {
        GdipDrawRectangle(g, p, self.x(u), self.y(v), self.x(u + w) - self.x(u), self.y(v + h) - self.y(v));
    }
}

/// Draws `kind` inside `r` in COLORREF `color` (white line icons). `param`: Wi-Fi lit bars
/// 0..=4; Speaker bit 0 = muted; Battery percent 0..100.
pub(crate) unsafe fn draw(g: *mut GpGraphics, kind: Kind, r: RECT, color: u32, param: u32, _scale: f32) {
    if g.is_null() || r.right - r.left < 4 || r.bottom - r.top < 4 {
        return;
    }
    let c = IconCtx { x0: r.left as f32, y0: r.top as f32, w: (r.right - r.left) as f32, h: (r.bottom - r.top) as f32 };
    let lw = (c.unit(1.65)).max(1.3);
    let mut pen: *mut GpPen = null_mut();
    let mut pen_thick: *mut GpPen = null_mut();
    GdipCreatePen1(gpargb(color, 255), lw, UnitPixel, &mut pen);
    GdipCreatePen1(gpargb(color, 255), (lw * 1.5).max(1.8), UnitPixel, &mut pen_thick);
    if pen.is_null() || pen_thick.is_null() {
        if !pen.is_null() { GdipDeletePen(pen); }
        if !pen_thick.is_null() { GdipDeletePen(pen_thick); }
        return;
    }
    match kind {
        Kind::Magnifier => {
            let (cx, cy, rad) = (c.x(10.3), c.y(10.3), c.unit(6.6));
            GdipDrawEllipse(g, pen, cx - rad, cy - rad, 2.0 * rad, 2.0 * rad);
            c.line(g, pen_thick, 15.4, 15.4, 21.2, 21.2);
        }
        Kind::Wifi => {
            let lit = param.min(4);
            for i in 0..4u32 {
                let u = 2.4 + i as f32 * 5.5;
                let h = 4.6 + i as f32 * 3.8;
                c.poly(g, &[(u, 20.6 - h), (u + 3.0, 20.6 - h), (u + 3.0, 20.6), (u, 20.6)], color, if i < lit { 255 } else { 72 });
            }
        }
        Kind::Speaker => {
            c.poly(g, &speaker_cone(), color, 255);
            if param & 1 == 0 {
                for rad in [4.8f32, 8.4] {
                    let (cx, cy, rr) = (c.x(12.6), c.y(12.0), c.unit(rad));
                    GdipDrawArc(g, pen, cx - rr, cy - rr, 2.0 * rr, 2.0 * rr, -42.0, 84.0);
                }
            } else {
                c.line(g, pen_thick, 16.2, 9.0, 21.4, 14.2);
                c.line(g, pen_thick, 21.4, 9.0, 16.2, 14.2);
            }
        }
        Kind::Screen => {
            c.rect(g, pen, 3.0, 4.4, 18.0, 13.0);
            c.line(g, pen, 12.0, 17.4, 12.0, 20.6);
            c.line(g, pen, 7.8, 20.6, 16.2, 20.6);
        }
        Kind::Notifications => {
            c.rect(g, pen, 3.0, 4.4, 18.0, 15.2);
            c.line(g, pen, 6.6, 8.4, 17.4, 8.4);
            c.line(g, pen, 6.6, 12.0, 17.4, 12.0);
            c.line(g, pen, 6.6, 15.6, 14.4, 15.6);
        }
        Kind::Power => {
            let (cx, cy, rad) = (c.x(12.0), c.y(12.8), c.unit(8.2));
            GdipDrawArc(g, pen_thick, cx - rad, cy - rad, 2.0 * rad, 2.0 * rad, -62.0, 304.0);
            c.line(g, pen_thick, 12.0, 2.2, 12.0, 11.2);
        }
        Kind::Keyboard => {
            c.rect(g, pen, 2.2, 5.2, 19.6, 13.6);
            for row in 0..2 {
                for col in 0..5 {
                    let u = 4.6 + col as f32 * 3.3;
                    let v = 8.2 + row as f32 * 3.2;
                    c.poly(g, &[(u, v), (u + 1.7, v), (u + 1.7, v + 1.4), (u, v + 1.4)], color, 255);
                }
            }
            c.line(g, pen, 7.2, 16.6, 16.8, 16.6);
        }
        Kind::Battery => {
            c.rect(g, pen, 2.6, 6.8, 17.4, 10.4);
            c.poly(g, &[(20.4, 9.4), (21.8, 9.4), (21.8, 14.6), (20.4, 14.6)], color, 255);
            let inner_u = c.x(19.0) - c.x(4.4);
            let fill_w = battery_fill_w(inner_u, param.min(100) as u8);
            if fill_w > 0.5 {
                let fx = c.x(4.4);
                let fy = c.y(8.8);
                let fh = c.y(15.2) - fy;
                let mut solid: *mut GpSolidFill = null_mut();
                if GdipCreateSolidFill(gpargb(color, 255), &mut solid) == 0 && !solid.is_null() {
                    GdipFillRectangle(g, solid as *mut GpBrush, fx, fy, fill_w, fh);
                    GdipDeleteBrush(solid as *mut GpBrush);
                }
            }
        }
    }
    GdipDeletePen(pen);
    GdipDeletePen(pen_thick);
}

/// Small downward chevron (`˅`) with two crisp strokes at `(cx, cy)`.
pub(crate) unsafe fn chevron_down(g: *mut GpGraphics, cx: f32, cy: f32, half: f32, color: u32, scale: f32) {
    if g.is_null() {
        return;
    }
    let mut p: *mut GpPen = null_mut();
    if GdipCreatePen1(gpargb(color, 255), (1.6 * scale).max(1.3), UnitPixel, &mut p) == 0 && !p.is_null() {
        GdipDrawLine(g, p, cx - half, cy - half * 0.6, cx, cy + half * 0.55);
        GdipDrawLine(g, p, cx, cy + half * 0.55, cx + half, cy - half * 0.6);
        GdipDeletePen(p);
    }
}
