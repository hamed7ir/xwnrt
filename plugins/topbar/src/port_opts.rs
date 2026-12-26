//! Side effects and helpers for the opt-in ported shell switches (`Opt` flags in `bar_state`).
//! Every switch defaults to off (absent `.txt` file = upstream 0.9.0 behavior), so upstream users
//! see no change unless a switch is turned on in Settings -> Taskbar -> Shell extras (or by `.txt`).
use crate::{Opt, opt};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use winrust_common::glass as g;

static LAST_BLUR: AtomicU32 = AtomicU32::new(u32::MAX);

/// Brings `glass` part switches and `charms.txt` (gesture/corner gate) in line with the `Opt` switches.
/// Only writes and broadcasts when a value actually differs, so startup does no disk writes once synced.
pub(crate) fn sync_glass_charms() {
    LAST_BLUR.store(opt(Opt::WindowBlur) as u32, Relaxed); // part switches live in glass.txt (Glass & blur card)
    let want_on = opt(Opt::CharmsBar) != 0 || opt(Opt::CharmsSwitcher) != 0;
    let (cur, e, c) = winrust_common::style::charms();
    if cur != want_on || (want_on && (!e || !c)) {
        winrust_common::style::set_charms(want_on, want_on, want_on);
    }
}

/// Called from `reload_bar_opts` after our `Opt` values changed: closes panes that just lost their
/// switch (and everything our glass touches on a blur toggle) so the next open uses clean state.
pub(crate) unsafe fn opts_reloaded() {
    let blur_now = opt(Opt::WindowBlur) as u32;
    let blur_changed = LAST_BLUR.load(Relaxed) != blur_now && LAST_BLUR.load(Relaxed) != u32::MAX;
    sync_glass_charms();
    if blur_changed {
        for p in [g::Part::Panels, g::Part::Menus] {
            if g::part_on(p) != (blur_now != 0) { g::set_part_on(p, blur_now != 0); }
        }
    }
    unsafe {
        if opt(Opt::CharmsBar) == 0 {
            crate::charms::close_with_start();
            crate::charms::close(crate::charms::Pane::Charms);
        }
        if opt(Opt::CharmsSwitcher) == 0 || blur_changed {
            crate::charms::close(crate::charms::Pane::Switcher);
        }
        if blur_changed {
            crate::charms::close_all(None);
        }
        if (opt(Opt::TileStart) == 0 || blur_changed) && crate::xstart::host::is_open() {
            crate::xstart::host::close_now_host();
        }
    }
}
