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
