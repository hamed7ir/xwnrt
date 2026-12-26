//! Shared smooth-scroll primitives for mouse wheel, precision touchpads and touch flings across WinRust programs.
//!
//! Design goals (Surface 2 / ARM32, low CPU and zero jitter):
//! - Fractional `WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` deltas from precision touchpads (often ±8..±40 instead of ±120) are
//!   NEVER truncated to zero by integer `/ 120` division: callers add `wheel_px(delta, notch_px)` (a `f32` pixel delta)
//!   straight into a `Glide::target` or accumulate through `WheelRemainder` for row-quantized controls.
//! - `Glide` eases toward a moving target without restarting from a stale origin on every wheel tick: repeated ticks
//!   extend the destination while the visible position continues forward smoothly.
//! - `Glide::step` returns `still = false` as soon as it settles on the target so callers KILL their 16 ms timer and
//!   spend zero CPU while idle.

/// Signed high-word wheel delta from `WPARAM`.
#[inline]
pub fn wheel_delta(wp: usize) -> i32 {
    ((wp >> 16) & 0xffff) as u16 as i16 as i32
}

/// Pixel distance for a raw wheel `delta` (WHEEL_DELTA = 120 is one notch), fractional for touchpads.
#[inline]
pub fn wheel_px(delta: i32, px_per_notch: i32) -> f32 {
    delta as f32 * (px_per_notch as f32 / 120.0)
}

/// Critically-smooth target-following glide in floating-point pixels (or rows — caller chooses units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glide {
    pos: f32,
    target: f32,
    min: f32,
    max: f32,
    tau_ms: f32,
}

impl Glide {
    pub fn new(pos: i32, min: i32, max: i32) -> Self {
        let lo = min as f32;
        let hi = max.max(min) as f32;
        let p = (pos as f32).clamp(lo, hi);
        Self { pos: p, target: p, min: lo, max: hi, tau_ms: 28.0 }
    }

    pub fn pos(&self) -> i32 {
        self.pos.round() as i32
    }

    pub fn pos_f(&self) -> f32 {
        self.pos
    }

    pub fn target(&self) -> i32 {
        self.target.round() as i32
    }

    pub fn target_f(&self) -> f32 {
        self.target
    }

    pub fn set_bounds(&mut self, min: i32, max: i32) {
        self.min = min as f32;
        self.max = max.max(min) as f32;
        self.pos = self.pos.clamp(self.min, self.max);
        self.target = self.target.clamp(self.min, self.max);
    }

    /// Instant position (finger drag 1:1, external scroll jump): stops any glide.
    pub fn set_pos(&mut self, pos: f32) {
        let p = pos.clamp(self.min, self.max);
        self.pos = p;
        self.target = p;
    }

    /// Adds a delta (wheel/touchpad or fling impulse) to the destination without moving `pos` backwards.
    pub fn add(&mut self, delta: f32) {
        self.target = (self.target + delta).clamp(self.min, self.max);
    }

    /// Sets destination directly (for target-accumulating touch flings).
    pub fn set_target(&mut self, target: f32) {
        self.target = target.clamp(self.min, self.max);
    }

    /// Jumps straight to `target` (reduced motion).
    pub fn finish_now(&mut self) {
        self.pos = self.target;
    }

    pub fn is_moving(&self) -> bool {
        (self.target - self.pos).abs() > 0.6
    }

    /// Advances one animation frame. Returns `(rounded_position, still_moving)`. Once settled, snaps exactly to
    /// `target` and returns `still_moving = false` (caller must kill its timer).
    pub fn step(&mut self, dt_ms: f32) -> (i32, bool) {
        if !self.is_moving() {
            self.pos = self.target;
            return (self.pos(), false);
        }
        let dt = dt_ms.clamp(1.0, 64.0);
        let tau = self.tau_ms.max(4.0);
        let alpha = 1.0 - (-dt / tau).exp();
        self.pos += (self.target - self.pos) * alpha;
        if (self.target - self.pos).abs() <= 0.75 {
            self.pos = self.target;
            return (self.pos(), false);
        }
        (self.pos(), true)
    }
}

/// Fractional accumulator for row- or line-quantized controls (e.g. ListView rows, drop-down rows) so touchpad micro
/// deltas are never dropped and never double-counted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelRemainder {
    rem: f32,
}

impl WheelRemainder {
    pub const fn new() -> Self {
        Self { rem: 0.0 }
    }

    pub fn reset(&mut self) {
        self.rem = 0.0;
    }

    /// Adds a raw wheel `delta` at `units_per_notch` (e.g. 3.0 rows per 120 notch) and returns whole steps to apply now;
    /// the fractional part stays accumulated for the next tick.
    pub fn take(&mut self, delta: i32, units_per_notch: f32) -> i32 {
        self.rem += delta as f32 * (units_per_notch / 120.0);
        let whole = self.rem.trunc() as i32;
        self.rem -= whole as f32;
        whole
    }
}

/// Accumulates wheel `delta` into integer scroll px (content offset increases on wheel-down `delta < 0`), keeping the
/// fractional remainder in `rem` so precision touchpad micro-deltas never truncate to zero.
pub fn wheel_scroll_px(rem: &mut f32, delta: i32, px_per_notch: f32) -> i32 {
    *rem -= (delta as f32) * (px_per_notch / 120.0);
    let whole = rem.trunc() as i32;
    *rem -= whole as f32;
    whole
}

/// Projects a touch-fling end target from a release velocity (`v_px_per_ms`), bounded by `cap_px` and `[min, max]`.
pub fn fling_target(from: f32, v_px_per_ms: f32, min: f32, max: f32, cap_px: f32) -> f32 {
    (from + (v_px_per_ms * 300.0).clamp(-cap_px, cap_px)).clamp(min, max)
}

/// Time constant (ms) of the 8.1 applist wheel glide: used by Settings/Action/Search panes and SwitchList so touchpad
/// and mouse wheel scrolling feel identical everywhere.
pub const WHEEL_CHASE_TAU_MS: f32 = 58.0;

/// Pure exponential glide step from `cur` toward `target` over `dt_ms` ms with time constant `tau_ms`: never overshoots,
/// snaps within 0.5 px, holds on non-positive `dt_ms`. Identical math to Start's `wheel_glide_step`.
pub fn chase_step(cur: f32, target: f32, dt_ms: f32, tau_ms: f32) -> f32 {
    if dt_ms <= 0.0 {
        return cur;
    }
    let diff = target - cur;
    if diff.abs() < 0.5 {
        return target;
    }
    let next = cur + diff * (1.0 - (-dt_ms / tau_ms.max(1.0)).exp());
    if diff > 0.0 { next.min(target) } else { next.max(target) }
}

/// Asymptotic rubber-band offset for finger pans: linear 1:1 inside `[min, max]`, and outside the bounds the visible
/// offset keeps following the finger with easing resistance (initial slope 0.75, capped at 45% of `span`) instead of
/// stopping dead at the edge. Monotonic and continuous at both edges.
pub fn rubber_offset(raw: f32, min: f32, max: f32, span: f32) -> f32 {
    let hi = max.max(min);
    let span = span.abs().clamp(80.0, 2000.0);
    let excess = |d: f32| (0.45 * span * d) / (d + 0.6 * span);
    if raw < min {
        min - excess(min - raw)
    } else if raw > hi {
        hi + excess(raw - hi)
    } else {
        raw
    }
}

/// Pure touch-fling destination and duration after finger release. Uses the velocity measured on the last finger
/// movement, decayed by how long ago that movement was (`sample_age_ms`), so a brief 30-100 ms pause before lifting
/// still flings naturally while a finger that rested longer than 140 ms never fires a surprise fling. Clamped to
/// `[min, max]`; returns `(target, duration_ms)` or `None` when there is no meaningful movement left.
pub fn fling_destination(
    from: i32,
    v_px_per_ms: f32,
    sample_age_ms: u64,
    min: i32,
    max: i32,
    cap_px: f32,
    min_dist_px: f32,
) -> Option<(i32, u32)> {
    if max <= min || sample_age_ms > 140 {
        return None;
    }
    let decay = (1.0 - sample_age_ms as f32 / 170.0).max(0.0);
    let dist = (v_px_per_ms * decay * 360.0).clamp(-cap_px.max(0.0), cap_px.max(0.0));
    let to = ((from as f32 + dist).round() as i32).clamp(min, max);
    let delta = to - from;
    if delta == 0 || (delta as f32).abs() < min_dist_px.max(0.0) {
        return None;
    }
    let dur = (250.0 + delta.abs() as f32 * 0.15).clamp(260.0, 480.0).round() as u32;
    Some((to, dur))
}

/// Pure vertical pull offset while a finger drags Home down (`home = true`, `dy > 0`) or All Apps up (`home = false`,
/// `dy < 0`): content follows the finger with rubber resistance, returning a signed offset in `-max_offset..=max_offset`
/// in the direction of motion (0 in the opposite direction).
pub fn view_swipe_drag_offset(home: bool, dy: i32, max_offset: i32) -> i32 {
    if !home {
        return -view_swipe_drag_offset(true, -dy, max_offset);
    }
    if dy <= 0 || max_offset <= 0 {
        return 0;
    }
    let cap = max_offset as f32;
    let off = rubber_offset(dy as f32, 0.0, cap * 0.45, cap).clamp(0.0, cap);
    off.round() as i32
}

/// Pure 8.1 view-swipe commit with a flick assist: commits on travel past `min_dist` in the swipe direction, or on a
/// shorter pull (at least 60% of `min_dist`) that is released with brisk directional velocity (`>= 0.45 px/ms`).
pub fn view_swipe_flick_commit(home: bool, dy: i32, vy_px_per_ms: f32, min_dist: i32) -> bool {
    if home != (dy > 0) {
        return false;
    }
    let d = dy.abs() as f32;
    if d >= min_dist.max(0) as f32 {
        return true;
    }
    let dir_v = if home { vy_px_per_ms } else { -vy_px_per_ms };
    d >= min_dist.max(0) as f32 * 0.6 && dir_v >= 0.45
}

#[cfg(test)]
mod chase_tests {
    use super::*;

    #[test]
    fn chase_is_monotonic_never_overshoots_and_settles() {
        let mut cur = 0.0f32;
        let target = 240.0f32;
        let mut prev = cur;
        for _ in 0..200 {
            let next = chase_step(cur, target, 16.0, WHEEL_CHASE_TAU_MS);
            assert!(next >= prev && next <= target);
            cur = next;
            prev = cur;
        }
        assert_eq!(cur, target, "converges exactly to target");
        // Moving target (reverse direction mid-glide) also never overshoots new target.
        let mut down = target;
        for _ in 0..200 {
            down = chase_step(down, 0.0, 16.0, WHEEL_CHASE_TAU_MS);
            assert!((0.0..=target).contains(&down));
        }
        assert_eq!(down, 0.0);
        assert_eq!(chase_step(10.0, 100.0, 0.0, WHEEL_CHASE_TAU_MS), 10.0, "dt<=0 holds position");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_touchpad_wheel_never_truncates_to_zero() {
        // 8 small touchpad ticks of +15 delta at 240 px/notch = 240 px total = 2 full notches.
        let mut g = Glide::new(0, 0, 2000);
        for _ in 0..8 {
            g.add(wheel_px(15, 240));
        }
        assert!((g.target() - 240).abs() <= 1);
        // Negative and positive accumulate without loss.
        g.add(wheel_px(-30, 240));
        assert!((g.target() - 180).abs() <= 1);

        // Remainder helper for integer row controls: 8 x 15 delta = 120 = 1 notch (3 rows).
        let mut r = WheelRemainder::new();
        let mut sum = 0;
        for _ in 0..8 {
            sum += r.take(15, 3.0);
        }
        assert_eq!(sum, 3);
        // Tiny deltas of 5 accumulate into steps over time (never permanently swallowed).
        let mut r2 = WheelRemainder::new();
        let mut s2 = 0;
        for _ in 0..24 {
            s2 += r2.take(5, 3.0); // each 5 delta = 1/8 row -> 24 ticks = 3 rows
        }
        assert_eq!(s2, 3);
    }

    #[test]
    fn glide_moves_monotonically_and_stops_at_target() {
        let mut g = Glide::new(0, 0, 500);
        g.add(240.0);
        assert!(g.is_moving());
        let mut prev = 0;
        let mut steps = 0;
        loop {
            let (p, moving) = g.step(16.0);
            assert!(p >= prev && p <= 240, "glide never moves backwards or overshoots: {prev} -> {p}");
            prev = p;
            steps += 1;
            assert!(steps < 200, "glide settles quickly");
            if !moving {
                break;
            }
        }
        assert_eq!(g.pos(), 240);
        assert!(!g.is_moving());
        let (p, moving) = g.step(16.0);
        assert_eq!((p, moving), (240, false), "settled glide stays put and asks timer to stop");
    }

    #[test]
    fn glide_accumulates_while_already_moving_without_jumping() {
        let mut g = Glide::new(0, 0, 500);
        g.add(120.0);
        for _ in 0..3 {
            g.step(16.0);
        }
        let mid = g.pos();
        assert!(mid > 0 && mid < 120);
        g.add(120.0); // another tick mid-glide: destination grows to 240, visible pos continues from mid
        assert_eq!(g.target(), 240);
        let (next, moving) = g.step(16.0);
        assert!(moving && next >= mid);
    }

    #[test]
    fn wheel_scroll_px_keeps_touchpad_fractions() {
        let mut r = 0.0f32;
        let mut total = 0;
        for _ in 0..10 {
            total += wheel_scroll_px(&mut r, -10, 150.0); // each -10 delta = 12.5 px
        }
        assert_eq!(total, 125);
        assert!(r.abs() < 1e-4);
        // Sign alternation cancels cleanly without drift.
        assert_eq!(wheel_scroll_px(&mut r, 120, 150.0), -150);
        assert!(r.abs() < 1e-4);
    }

    #[test]
    fn glide_bounds_and_fling_clamp() {
        let mut g = Glide::new(10, 0, 100);
        g.add(500.0);
        assert_eq!(g.target(), 100);
        g.set_bounds(20, 80);
        assert_eq!(g.target(), 80);
        assert_eq!(g.pos(), 20);
        assert_eq!(fling_target(50.0, 1.0, 0.0, 500.0, 200.0), 250.0);
        assert_eq!(fling_target(50.0, -10.0, 0.0, 500.0, 200.0), 0.0);
    }
}


#[cfg(test)]
mod touch_physics_tests {
    use super::*;

    #[test]
    fn rubber_band_is_linear_inside_and_resists_and_bounds_outside() {
        for x in [0.0, 50.0, 400.0, 900.0] {
            assert!((rubber_offset(x, 0.0, 900.0, 800.0) - x).abs() < 1e-4);
        }
        // Just past left edge moves in the right direction, never faster than the finger right at the boundary.
        let a = rubber_offset(-10.0, 0.0, 900.0, 800.0);
        let b = rubber_offset(-20.0, 0.0, 900.0, 800.0);
        assert!(a < 0.0 && a > -10.0, "edge starts soft but slower than 1:1: {a}");
        assert!(b < a && b - a < 10.0, "resistance increases with pull distance");
        // Monotonic and bounded far beyond the screen.
        let far = rubber_offset(-100_000.0, 0.0, 900.0, 800.0);
        assert!(far >= -800.0 * 0.45 - 1.0);
        // Same on the far (max) side.
        let hi = rubber_offset(950.0, 0.0, 900.0, 800.0);
        assert!(hi > 900.0 && hi < 950.0);
        // Degenerate non-scrollable area still bounces gently around min.
        assert!(rubber_offset(-30.0, 0.0, 0.0, 400.0) < 0.0);
    }

    #[test]
    fn fling_survives_short_lift_pause_but_rejects_rest_and_clamps_bounds() {
        // Finger moving right (offset increasing at 1.2 px/ms), lifted 20 ms after last sample: positive fling.
        let fresh = fling_destination(200, 1.2, 20, 0, 3000, 1100.0, 6.0).expect("brisk recent movement flings");
        assert!(fresh.0 > 200 && fresh.0 <= 3000);
        // Same movement lifted 90 ms after last sample (normal human finger-lift pause) still flings.
        let paused = fling_destination(200, 1.2, 90, 0, 3000, 1100.0, 6.0).expect("90ms lift pause still flings");
        assert!(paused.0 > 200 && paused.0 < fresh.0, "decayed distance is smaller: {paused:?} vs {fresh:?}");
        // Resting 160 ms before lifting: no fling.
        assert!(fling_destination(200, 1.2, 160, 0, 3000, 1100.0, 6.0).is_none());
        // Clamps inside [min, max] and never returns a target equal to current position.
        let near_end = fling_destination(2998, 5.0, 0, 0, 3000, 1100.0, 6.0);
        assert!(near_end.is_none(), "only 2 px from end is below min_dist and must not fling");
        let far = fling_destination(0, 50.0, 0, 0, 3000, 1100.0, 6.0).unwrap();
        assert_eq!(far.0, 1100);
        assert_eq!(fling_destination(0, 0.0, 0, 0, 0, 1100.0, 6.0), None, "unscrollable area never flings");
        assert!(far.1 >= 260 && far.1 <= 480);
    }

    #[test]
    fn view_swipe_drag_and_flick_commit_track_finger_direction() {
        assert_eq!(view_swipe_drag_offset(true, -50, 400), 0, "up drag on Home is not a Home view pull");
        assert_eq!(view_swipe_drag_offset(true, 0, 400), 0);
        let pull = view_swipe_drag_offset(true, 120, 400);
        assert!(pull > 0 && pull <= 120);
        assert_eq!(view_swipe_drag_offset(false, -120, 400), -pull, "AllApps pull up mirrors Home pull down");
        assert_eq!(view_swipe_drag_offset(false, 60, 400), 0);

        assert!(view_swipe_flick_commit(true, 80, 0.0, 72), "long enough pull commits without flick");
        assert!(!view_swipe_flick_commit(true, -90, -2.0, 72), "wrong direction never commits");
        assert!(view_swipe_flick_commit(true, 50, 1.2, 72), "medium pull plus downward flick commits");
        assert!(!view_swipe_flick_commit(true, 50, 0.1, 72), "medium slow pull without flick does not commit");
        assert!(view_swipe_flick_commit(false, -50, -1.2, 72), "AllApps upward flick commits");
    }
}
