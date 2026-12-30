//! The bar's general background (every style without a look of its own): the frosted look, a glow fading in under
//! the edge with a hairline and a light catch facing the windows, or, with the Flat bar option, a plain fill.

use super::*;

/// The colour of row `y` of a horizontal bar: `lit` at its first row, fading to `bg` over `ramp` rows; `bg` when flat.
pub(super) fn glow_row(y: i32, ramp: i32, lit: u32, bg: u32, flat: bool) -> u32 {
    if flat {
        return bg;
    }
    mix(lit, bg, (y as f32 / ramp.max(1) as f32).min(1.0))
}

/// Paints the general bar background over `cr`; `flat` leaves out the glow, the hairline and the light catch.
pub(super) unsafe fn frosted_layer(dc: HDC, cr: RECT, flat: bool) {
    let h = cr.bottom;
    let glass_pp = {
        let _part = winrust_common::glass::scope(winrust_common::glass::Part::Taskbar);
        winrust_common::glass::per_pixel_now()
    };
    if glass_pp {
        // Match Settings, File Explorer, Task Manager, Charms, and Start: use the shared glass tint color
        // (respecting accent tint) over Windows Blur / Acrylic / Mica / Clear without Atmosphere paper grain.
        let base = winrust_common::glass::tint_color(pal().bg, pal().accent);
        fill(dc, cr, base, 0);
        if !flat {
            if vert() && !winrust_common::style::caelestia() {
                let x = if i18n::style::side() == i18n::style::Side::Left { cr.right - 1 } else { 0 };
                fill(dc, RECT { left: x, top: 0, right: x + 1, bottom: h }, pal().line, 0);
            } else if !vert() {
                let edge = if at_top() { h - 1 } else { 0 };
                fill(dc, RECT { left: 0, top: edge, right: cr.right, bottom: edge + 1 }, pal().line, 0);
            }
        }
        return;
    }
    let lit = mix(pal().bg, pal().text, 0.045);
    let themed = i18n::style::atmos::current().is_some();
    // The themed backdrop fills every pixel, including at zero grain.
    if !themed && vert() {
        fill(dc, cr, pal().bg, 0);
    } else if !themed {
        for y in 0..h {
            fill(dc, RECT { left: 0, top: y, right: cr.right, bottom: y + 1 }, glow_row(y, sc(18), lit, pal().bg, flat), 0);
        }
    }
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    if flat {
        return;
    }
    // the Caelestia bar runs straight into the screen frame
    if vert() && !winrust_common::style::caelestia() {
        // the hairline faces the windows
        let x = if i18n::style::side() == i18n::style::Side::Left { cr.right - 1 } else { 0 };
        fill(dc, RECT { left: x, top: 0, right: x + 1, bottom: h }, pal().line, 0);
    }
    let edge = if at_top() { h - 1 } else { 0 }; // the hairline faces the windows
    if !vert() {
        fill(dc, RECT { left: 0, top: edge, right: cr.right, bottom: edge + 1 }, pal().line, 0);
    }
    if !at_top() && !vert() && !themed {
        fill(dc, RECT { left: 0, top: 1, right: cr.right, bottom: 2 }, mix(pal().bg, pal().text, 0.08), 0);
    }
}

/// Key and optional own-blur (`Wallpaper`, `Frosted`, `Live`) screen rect for `bg_layer` under `Part::Taskbar`.
pub(super) unsafe fn bar_own_state(hwnd: HWND) -> (u64, Option<RECT>) {
    let _part = winrust_common::glass::scope(winrust_common::glass::Part::Taskbar);
    let eff = winrust_common::glass::effective();
    if style().glass() || !eff.own() || hwnd.is_null() {
        return (0, None);
    }
    let mut wr: RECT = zeroed();
    GetWindowRect(hwnd, &mut wr);
    if wr.right <= wr.left || wr.bottom <= wr.top {
        return (0, None);
    }
    let k = super::surface::key_of((
        eff as u8,
        winrust_common::glass::strength(),
        winrust_common::glass::accent_tint(),
        i18n::style::bar_opacity(),
        winrust_common::glass::live_gen(),
        format!("{:?}", winrust_common::wallpaper::stamp()),
        [wr.left, wr.top, wr.right, wr.bottom],
    ));
    (k, Some(wr))
}

pub(super) unsafe fn paint_bar_own_layer(dc: HDC, cr: RECT, wr: RECT, flat: bool) -> bool {
    let _part = winrust_common::glass::scope(winrust_common::glass::Part::Taskbar);
    let p = pal();
    if !winrust_common::glass::paint_own(dc, wr, p.bg, style().light()) {
        return false;
    }
    if !flat {
        if vert() {
            let x = if i18n::style::side() == i18n::style::Side::Left { cr.right - 1 } else { 0 };
            fill(dc, RECT { left: x, top: 0, right: x + 1, bottom: cr.bottom }, p.line, 0);
        } else {
            let edge = if at_top() { cr.bottom - 1 } else { 0 };
            fill(dc, RECT { left: 0, top: edge, right: cr.right, bottom: edge + 1 }, p.line, 0);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::glow_row;

    const LIT: u32 = 0x002B_2B2B;
    const BG: u32 = 0x0020_2020;

    #[test]
    fn flat_rows_are_the_background() {
        assert!((0..40).all(|y| glow_row(y, 18, LIT, BG, true) == BG));
    }

    #[test]
    fn frosted_top_row_is_lit_and_fades_to_bg() {
        assert_eq!(glow_row(0, 18, LIT, BG, false), LIT);
        assert_eq!(glow_row(18, 18, LIT, BG, false), BG);
        assert_eq!(glow_row(30, 18, LIT, BG, false), BG);
        let mid = glow_row(9, 18, LIT, BG, false);
        assert!(mid != LIT && mid != BG); // still fading half way down the ramp
    }
}
