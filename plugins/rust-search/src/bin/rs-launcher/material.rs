//! Material selection and the resting capture rectangle for the Search card.
use crate::*;

/// Per-pixel for Windows' transparent kinds, a layered window otherwise. On every open and style/settings change.
pub(crate) unsafe fn reglass(h: HWND) {
    let pp = winrust_common::glass::per_pixel_now();
    winrust_common::glass::per_pixel(h, pp);
    let own = if pp {
        winrust_common::glass::apply(h, pal().bg);
        false
    } else {
        winrust_common::glass::popup(h, pal().bg)
    };
    let peak = winrust_common::glass::panel_alpha();
    st(|s| (s.own, s.peak) = (own, peak));
}

/// Where the card rests on screen, tall enough for every result page and the purge panel.
pub(crate) fn rest_rect(s: &St) -> RECT {
    let p = |v: i32| (v as f32 * s.scale).round() as i32;
    let tall = p(INPUT_H + PAD + MAX_ROWS as i32 * ROW_H + FOOT_H).max(p(INPUT_H + PAD + PANEL_H)).max(s.th.ceil() as i32).max(s.height.ceil() as i32);
    RECT { left: s.x, top: s.y, right: s.x + (W as f32 * s.scale) as i32, bottom: s.y + tall }
}
