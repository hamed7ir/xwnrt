//! Loop-free accent sync between Windows (Personalize / DWM accent), Start 8.1 Personalize and the WinRust topbar
//! palette. Pure format/guard logic at the top is unit-tested on the host. Everything that touches the registry, files,
//! or broadcasts is runtime-only (`pub` device entry points) and is NEVER called from unit tests.

use std::{
    ptr::null_mut,
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::LPARAM,
    Graphics::Dwm::DwmGetColorizationColor,
    System::Registry::{HKEY_CURRENT_USER, REG_BINARY, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW},
    UI::WindowsAndMessaging::{
        HWND_BROADCAST, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE,
    },
};
use winrust_common::style;

const EXPLORER_ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";
const COLORS_KEY: &str = r"Control Panel\Colors";
const RS_SHELL_KEY: &str = r"Software\rs-shell";
const LOCAL_ECHO_MS: u64 = 1500;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// COLORREF (`0x00BBGGRR`) -> `Explorer\Accent`/`DWM` `AccentColor` DWORD (`0xAABBGGRR`, opaque alpha).
pub const fn to_abgr(colorref: u32) -> u32 {
    0xFF00_0000 | (colorref & 0x00FF_FFFF)
}

/// `AccentColor` DWORD (`0xAABBGGRR`) -> COLORREF (`0x00BBGGRR`).
pub const fn from_abgr(v: u32) -> u32 {
    v & 0x00FF_FFFF
}

/// COLORREF (`0x00BBGGRR`) -> `StartColor` ARGB DWORD (`0xAARRGGBB`).
pub const fn to_argb(colorref: u32) -> u32 {
    0xFF00_0000 | ((colorref & 0xFF) << 16) | (colorref & 0xFF00) | ((colorref >> 16) & 0xFF)
}

/// ARGB DWORD (`0xAARRGGBB`) -> COLORREF (`0x00BBGGRR`).
pub const fn from_argb(v: u32) -> u32 {
    ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}

/// Keeps an existing `ColorizationColor` alpha byte (or opaque when it was 0).
pub const fn with_alpha(argb: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (argb & 0x00FF_FFFF)
}

/// `HKCU\Control Panel\Colors` `AccentColor` REG_SZ text (`"R G B"`).
pub fn accent_rgb_text(colorref: u32) -> String {
    format!("{} {} {}", colorref & 255, (colorref >> 8) & 255, (colorref >> 16) & 255)
}

fn lerp_u8(a: u32, b: u32, t: f32) -> u32 {
    ((a as f32) + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u32
}

fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    lerp_u8(a & 255, b & 255, t) | (lerp_u8((a >> 8) & 255, (b >> 8) & 255, t) << 8) | (lerp_u8((a >> 16) & 255, (b >> 16) & 255, t) << 16)
}

/// Pure hue complement (hue + 0.5 in HSL, same saturation/lightness) for the palette's 8th accent slot.
fn hue_complement(colorref: u32) -> u32 {
    let (r, g, b) = ((colorref & 255) as f32 / 255.0, ((colorref >> 8) & 255) as f32 / 255.0, ((colorref >> 16) & 255) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 0.0001 {
        return colorref & 0x00FF_FFFF;
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let mut h = if max == r { (g - b) / d } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    h = (h / 6.0 + 0.5).rem_euclid(1.0);
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let ch = |mut t: f32| {
        if t < 0.0 { t += 1.0; }
        if t > 1.0 { t -= 1.0; }
        let v = if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p };
        (v.clamp(0.0, 1.0) * 255.0).round() as u32
    };
    ch(h + 1.0 / 3.0) | (ch(h) << 8) | (ch(h - 1.0 / 3.0) << 16)
}

/// 32-byte `Explorer\Accent` `AccentPalette` (8 COLORREFs in memory little-endian order, `R G B 0`):
/// Light3, Light2, Light1, base, Dark1, Dark2, Dark3, complement — matching Windows' own slot order. UWP/XAML apps read
/// this table for accent light/dark brushes; updating it makes app accent variants follow the global accent.
pub fn accent_palette_bytes(colorref: u32) -> [u8; 32] {
    let base = colorref & 0x00FF_FFFF;
    let slots = [
        mix_rgb(base, 0x00FF_FFFF, 0.60),
        mix_rgb(base, 0x00FF_FFFF, 0.42),
        mix_rgb(base, 0x00FF_FFFF, 0.22),
        base,
        dark_accent_surface(base, 0.74),
        dark_accent_surface(base, 0.54),
        dark_accent_surface(base, 0.31),
        hue_complement(base),
    ];
    let mut out = [0u8; 32];
    for (i, s) in slots.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&s.to_le_bytes());
    }
    out
}

/// Darkens an accent (HSL lightness scaled by `l_mul`) for glass / non-blur surfaces, never returning white.
pub fn dark_accent_surface(colorref: u32, l_mul: f32) -> u32 {
    let (r, g, b) = ((colorref & 255) as f32 / 255.0, ((colorref >> 8) & 255) as f32 / 255.0, ((colorref >> 16) & 255) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 0.0001 {
        let v = (l * l_mul).clamp(0.0, 0.94);
        let q = (v * 255.0).round() as u8;
        return style::rgb(q, q, q);
    }
    let s = d / if l < 0.5 { max + min } else { 2.0 - max - min };
    let mut h = if max == r { (g - b) / d } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    h /= 6.0;
    let nl = (l * l_mul).clamp(0.0, 0.94);
    let q = if nl < 0.5 { nl * (1.0 + s) } else { nl + s - nl * s };
    let p = 2.0 * nl - q;
    let hue = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let v = if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p };
        v.clamp(0.0, 1.0)
    };
    style::rgb((hue(h + 1.0 / 3.0) * 255.0).round() as u8, (hue(h) * 255.0).round() as u8, (hue(h - 1.0 / 3.0) * 255.0).round() as u8)
}

/// Pure state machine suppressing the Windows -> WinRust echo of our own accent write (and stale echoes of the old value).
#[derive(Debug, Clone)]
pub struct AccentGuard {
    last_applied: u32,
    prev: u32,
    written_at_ms: u64,
}

impl AccentGuard {
    pub const fn new(initial: u32, now_ms: u64) -> Self {
        Self { last_applied: initial, prev: initial, written_at_ms: now_ms }
    }

    pub fn note_local_write(&mut self, new_colorref: u32, now_ms: u64) {
        let c = new_colorref & 0x00FF_FFFF;
        if self.last_applied != c {
            self.prev = self.last_applied;
        }
        self.last_applied = c;
        self.written_at_ms = now_ms;
    }

    /// True once for an external color WinRust should adopt (and only when it differs from what we already applied).
    pub fn should_apply_external(&mut self, registry_colorref: u32, now_ms: u64) -> bool {
        let c = registry_colorref & 0x00FF_FFFF;
        if c == self.last_applied {
            return false;
        }
        if c == self.prev && now_ms.saturating_sub(self.written_at_ms) < LOCAL_ECHO_MS {
            return false;
        }
        self.prev = self.last_applied;
        self.last_applied = c;
        self.written_at_ms = now_ms;
        true
    }
}

static GUARD: Mutex<Option<AccentGuard>> = Mutex::new(None);

unsafe fn reg_read_dword(subkey: &str, value: &str) -> Option<u32> {
    let (sk, vn) = (wide(subkey), wide(value));
    let (mut v, mut cb) = (0u32, 4u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, sk.as_ptr(), vn.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut cb) };
    (r == 0).then_some(v)
}

unsafe fn reg_write_dword(subkey: &str, value: &str, v: u32) {
    let (sk, vn) = (wide(subkey), wide(value));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, sk.as_ptr(), vn.as_ptr(), REG_DWORD, (&v as *const u32).cast(), 4) };
}

unsafe fn reg_write_bytes(subkey: &str, value: &str, data: &[u8]) {
    let (sk, vn) = (wide(subkey), wide(value));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, sk.as_ptr(), vn.as_ptr(), REG_BINARY, data.as_ptr().cast(), data.len() as u32) };
}

unsafe fn reg_write_sz(subkey: &str, value: &str, text: &str) {
    let (sk, vn, vt) = (wide(subkey), wide(value), wide(text));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, sk.as_ptr(), vn.as_ptr(), REG_SZ, vt.as_ptr().cast(), (vt.len() * 2) as u32) };
}

/// Global accent preference (HKCU `Software\rs-shell` `GlobalAccent` DWORD; default ON). Read only on Personalize open
/// or accent commit — never per paint.
pub fn global_accent_enabled() -> bool {
    unsafe { reg_read_dword(RS_SHELL_KEY, "GlobalAccent").unwrap_or(1) != 0 }
}

/// Current Windows accent as a COLORREF: Explorer `AccentColor` first, DWM `AccentColor`, then DWM colorization.
pub fn read_windows_accent() -> Option<u32> {
    unsafe {
        if let Some(v) = reg_read_dword(EXPLORER_ACCENT, "AccentColor") {
            return Some(from_abgr(v));
        }
        if let Some(v) = reg_read_dword(DWM_KEY, "AccentColor") {
            return Some(from_abgr(v));
        }
        let mut c = 0u32;
        if DwmGetColorizationColor(&mut c, null_mut()) == 0 {
            return Some(from_argb(c));
        }
    }
    None
}

/// Runtime-only: writes Windows' accent values (preserving `ColorizationColor` alpha, never touching `ColorPrevalence`)
/// and broadcasts ImmersiveColorSet / WM_SYSCOLORCHANGE / WM_SETTINGCHANGE so Explorer and DWM follow.
pub unsafe fn write_system_accent(colorref: u32) {
    write_system_accent_ex(colorref, global_accent_enabled());
}

/// `(wParam, lParam)` for `WM_DWMCOLORIZATIONCOLORCHANGED`: `wParam` is `0xAARRGGBB`, `lParam` is blend/opaque flag.
pub const fn dwm_colorization_msg_args(colorref: u32, alpha: u8) -> (usize, isize) {
    (with_alpha(to_argb(colorref), alpha) as usize, 1)
}

/// Writes Windows accent everywhere it is consumed:
/// - Explorer `Accent` (`AccentColor`, `AccentColorMenu`, `StartColor`, `StartColorMenu`, 32-byte `AccentPalette` for
///   Win11/UWP/WinUI3 light/dark accent brushes),
/// - DWM (`AccentColor`, `ColorizationColor`, `ColorizationAfterglow`, `AccentColorInactive`, `ColorPrevalence` for
///   title bars / window borders when `global`),
/// - `Control Panel\Colors` (`AccentColor` `"R G B"` REG_SZ string used by Win32/Settings consumers),
/// and broadcasts ImmersiveColorSet, Control Panel\Colors, WM_SYSCOLORCHANGE, WM_THEMECHANGED,
/// WM_DWMCOLORIZATIONCOLORCHANGED and WM_SETTINGCHANGE so running apps repaint without restart. Never touches `ColorPrevalence`
/// under `Themes\Personalize` (taskbar/Start prevalence left to Explorer's own policy).
unsafe fn write_system_accent_ex(colorref: u32, global: bool) {
    let colorref = colorref & 0x00FF_FFFF;
    if let Ok(mut g) = GUARD.lock() {
        let mut guard = g.take().unwrap_or_else(|| AccentGuard::new(read_windows_accent().unwrap_or(colorref), now_ms()));
        guard.note_local_write(colorref, now_ms());
        *g = Some(guard);
    }
    unsafe {
        let prev_alpha = reg_read_dword(DWM_KEY, "ColorizationColor").map_or(0xFF, |v| (v >> 24) as u8).max(1);
        let argb = to_argb(colorref);
        let abgr = to_abgr(colorref);
        reg_write_dword(EXPLORER_ACCENT, "AccentColor", abgr);
        reg_write_dword(EXPLORER_ACCENT, "AccentColorMenu", abgr); // Windows 11 Settings / WinUI3 accent
        reg_write_dword(EXPLORER_ACCENT, "StartColor", argb);
        reg_write_dword(EXPLORER_ACCENT, "StartColorMenu", abgr); // Windows 11 Start/Shell accent menu color
        reg_write_bytes(EXPLORER_ACCENT, "AccentPalette", &accent_palette_bytes(colorref));
        reg_write_dword(DWM_KEY, "AccentColor", abgr);
        reg_write_dword(DWM_KEY, "ColorizationColor", with_alpha(argb, prev_alpha));
        reg_write_dword(DWM_KEY, "ColorizationAfterglow", with_alpha(argb, prev_alpha));
        reg_write_dword(DWM_KEY, "ColorizationColorBalance", 0x59);
        reg_write_dword(DWM_KEY, "AccentColorInactive", to_abgr(dark_accent_surface(colorref, 0.55)));
        reg_write_dword(DWM_KEY, "ColorPrevalence", u32::from(global));
        reg_write_sz(COLORS_KEY, "AccentColor", &accent_rgb_text(colorref));

        let mut res: usize = 0;
        for section in ["ImmersiveColorSet", r"Control Panel\Colors"] {
            let sec = wide(section);
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, sec.as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 500, &mut res);
        }
        let (dwm_wp, dwm_lp) = dwm_colorization_msg_args(colorref, prev_alpha);
        PostMessageW(HWND_BROADCAST, WM_SYSCOLORCHANGE, 0, 0);
        PostMessageW(HWND_BROADCAST, 0x031A /* WM_THEMECHANGED */, 0, 0);
        PostMessageW(HWND_BROADCAST, 0x0320 /* WM_DWMCOLORIZATIONCOLORCHANGED */, dwm_wp, dwm_lp);
        PostMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, 0);
    }
}

/// Pure topbar custom-palette slot updates for Global accent theme sync.
/// Slots: 0 = `bg`, 2 = `hover`, 3 = `active`, 4 = `accent` (`Pal` in `common::style`).
/// - Global accent ON: topbar glass background follows the 8.1 background hue (deepened slightly for contrast) and
///   `hover` / `active` blend that background with the theme accent, while `accent` stays the exact theme accent.
/// - Global accent OFF: only slot 4 (accent) is updated; `reset_when_off` also clears 0/2/3 back to style defaults
///   (used on the explicit OFF toggle so turning Global accent off restores the classic bar surface).
pub(crate) fn theme_topbar_color_updates(accent: u32, bg: u32, global: bool, reset_when_off: bool) -> Vec<(usize, Option<u32>)> {
    let acc = accent & 0x00FF_FFFF;
    if global {
        let bar_bg = style::mix(bg, 0x0000_0000, 0.18);
        let hover = style::mix(bg, acc, 0.32);
        let active = style::mix(bg, acc, 0.62);
        vec![(0, Some(bar_bg)), (2, Some(hover)), (3, Some(active)), (4, Some(acc))]
    } else if reset_when_off {
        vec![(0, None), (2, None), (3, None), (4, Some(acc))]
    } else {
        vec![(4, Some(acc))]
    }
}

fn theme_topbar_live_updates(accent: u32, bg: u32) -> Vec<(usize, Option<u32>)> {
    let acc = accent & 0x00FF_FFFF;
    let bar_bg = style::mix(bg, 0x0000_0000, 0.18);
    let hover = style::mix(bg, acc, 0.32);
    let active = style::mix(bg, acc, 0.62);
    vec![(0, Some(bar_bg)), (2, Some(hover)), (3, Some(active)), (4, Some(acc))]
}

/// Syncs only WinRust's topbar custom colors (never Windows registry) with the current 8.1 background + accent when
/// Global accent is on. Used after a background-only change or commit.
pub fn sync_topbar_theme_colors(accent: u32, bg: u32) {
    let global = global_accent_enabled();
    let updates = theme_topbar_color_updates(accent, bg, global, false);
    style::set_custom_colors_batch(&updates);
}

/// Toggles the persisted Global accent switch: syncs topbar accent (and theme surface colors when ON) immediately and
/// applies current accent globally (with title-bar accent on when ON, off when OFF). Runtime only.
pub unsafe fn apply_global_accent_setting(on: bool, colorref: u32) {
    reg_write_dword(RS_SHELL_KEY, "GlobalAccent", u32::from(on));
    let bg = crate::xstart::start81::person_snapshot().background;
    style::set_custom_colors_batch(&theme_topbar_color_updates(colorref, bg, on, true));
    write_system_accent_ex(colorref, on);
}

/// User picked an accent in Start Personalize (or a style's default accent): sync topbar accent (and theme surface
/// colors when Global accent is on) and (when `write_windows`) Windows' accent. The caller updates and persists Start's
/// own `PERSON` so no duplicate personalization write happens.
pub fn apply_accent_partners(colorref: u32, write_windows: bool) {
    let colorref = colorref & 0x00FF_FFFF;
    let bg = crate::xstart::start81::person_snapshot().background;
    let global = global_accent_enabled();
    style::set_custom_colors_batch(&theme_topbar_color_updates(colorref, bg, global, false));
    if write_windows {
        unsafe { write_system_accent(colorref) };
    }
}

/// Live slider drag partner update: in-memory topbar colors only (file & Windows commit happen on release).
pub fn preview_accent_partners(colorref: u32) {
    let colorref = colorref & 0x00FF_FFFF;
    if global_accent_enabled() {
        let bg = crate::xstart::start81::person_snapshot().background;
        style::set_custom_colors_live_batch(&theme_topbar_live_updates(colorref, bg));
    } else {
        style::set_custom_color_live(4, Some(colorref));
    }
}

/// Live background slider preview: in-memory topbar surface colors when Global accent is on.
pub fn preview_background_partners(bg: u32, accent: u32) {
    if global_accent_enabled() {
        style::set_custom_colors_live_batch(&theme_topbar_live_updates(accent, bg));
    }
}

/// External Windows accent change (ImmersiveColorSet, WM_SYSCOLORCHANGE, WM_THEMECHANGED): adopt into WinRust without
/// ever writing Windows' registry back (so no ping-pong loop is possible).
pub fn on_external_system_color_event() {
    let Some(c) = read_windows_accent() else { return };
    let apply = {
        let Ok(mut g) = GUARD.lock() else { return };
        let mut guard = match g.take() {
            Some(g0) => g0,
            None => {
                // First notification after startup: follow Windows if it differs from WinRust's current accent.
                let cur = crate::xstart::start81::person_snapshot().accent;
                AccentGuard::new(cur, 0)
            }
        };
        let go = guard.should_apply_external(c, now_ms());
        *g = Some(guard);
        go
    };
    if apply {
        crate::xstart::start81::apply_external_accent(c);
        let p = crate::xstart::start81::person_snapshot();
        let global = global_accent_enabled();
        style::set_custom_colors_batch(&theme_topbar_color_updates(c, p.background, global, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_dword_formats_round_trip_and_match_known_purple() {
        // #4617B4 purple accent -> COLORREF 0x00B41746 -> ABGR 0xFFB41746, ARGB 0xFF4617B4 (memory bytes R,G,B,FF for ABGR).
        let cref = style::rgb(0x46, 0x17, 0xB4);
        assert_eq!(cref, 0x00B4_1746);
        assert_eq!(to_abgr(cref), 0xFFB4_1746);
        assert_eq!(from_abgr(to_abgr(cref)), cref);
        assert_eq!(to_argb(cref), 0xFF46_17B4);
        assert_eq!(from_argb(to_argb(cref)), cref);
        assert_eq!(with_alpha(0xFF46_17B4, 0x99), 0x9946_17B4);
        assert_eq!(from_abgr(0xFF00_0000 | 0x00C0_FF00) & 0xFF, 0x00);
        assert_eq!(accent_rgb_text(cref), "70 23 180");
        assert_eq!(dwm_colorization_msg_args(cref, 0xC4), (0xC446_17B4, 1));
    }

    #[test]
    fn accent_palette_slots_have_base_exact_and_monotonic_light_dark_ladder() {
        let base = crate::xstart::start81_swatches::colorref_of_hex(0x46_17B4);
        let pal = accent_palette_bytes(base);
        let slot = |i: usize| u32::from_le_bytes([pal[i * 4], pal[i * 4 + 1], pal[i * 4 + 2], pal[i * 4 + 3]]);
        assert_eq!(slot(3), base, "slot 3 is the exact base accent COLORREF");
        assert_eq!(slot(3).to_le_bytes()[3], 0, "COLORREF alpha byte is zero");
        let lum = |c: u32| (c & 255) + ((c >> 8) & 255) + ((c >> 16) & 255);
        for pair in [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6)] {
            assert!(lum(slot(pair.0)) > lum(slot(pair.1)), "luminance strictly descends {} -> {}", pair.0, pair.1);
        }
        assert_ne!(slot(7), slot(3), "complement slot differs from base for chromatic accent");
        assert_eq!(accent_palette_bytes(base), pal, "palette generation is deterministic and pure");
    }

    #[test]
    fn guard_suppresses_echo_and_applies_external_change_once() {
        let a = 0x0012_3456;
        let b = 0x0065_4321;
        let mut g = AccentGuard::new(a, 100);
        assert!(!g.should_apply_external(a, 200), "unchanged Windows accent is ignored");
        g.note_local_write(b, 1000);
        assert!(!g.should_apply_external(b, 1010), "own write echo is not re-applied");
        assert!(!g.should_apply_external(b, 5000), "duplicate notifications of current value are ignored");
        // A delayed echo of the previous color within the suppression window is ignored...
        assert!(!g.should_apply_external(a, 1500));
        assert_eq!(g.last_applied, b);
        // ...but a genuinely different external Windows accent is adopted exactly once.
        let c = 0x00FF_8800;
        assert!(g.should_apply_external(c, 1600));
        assert!(!g.should_apply_external(c, 1610));
        assert_eq!(g.last_applied, c);
    }

    #[test]
    fn global_accent_topbar_updates_follow_background_and_accent() {
        let violet_bg = style::Start81Personalization::DEFAULT_BG_VIOLET;
        let violet_acc = style::Start81Personalization::DEFAULT_ACCENT_VIOLET;
        let on = theme_topbar_color_updates(violet_acc, violet_bg, true, false);
        assert_eq!(on.len(), 4);
        assert_eq!(on[3], (4, Some(violet_acc)), "slot 4 accent stays exact");
        assert_eq!(on[0].0, 0);
        assert_eq!(on[1].0, 2);
        assert_eq!(on[2].0, 3);
        let bg_slot = on[0].1.unwrap();
        // Topbar bg follows violet background hue (blue channel highest, red above green).
        assert!(bg_slot & 255 == violet_bg & 255 || (bg_slot >> 16 & 255) > (bg_slot >> 8 & 255));
        assert!((bg_slot >> 16) & 255 > (bg_slot >> 8) & 255, "blue-violet hue preserved");
        let hover = on[1].1.unwrap();
        let active = on[2].1.unwrap();
        let lum = |c: u32| (c & 255) + ((c >> 8) & 255) + ((c >> 16) & 255);
        assert!(lum(active) > lum(hover) && lum(hover) > lum(bg_slot), "bg < hover < active lightness ladder");
        // OFF keeps user's other slots untouched except explicit toggle reset.
        let off = theme_topbar_color_updates(violet_acc, violet_bg, false, false);
        assert_eq!(off, vec![(4, Some(violet_acc))]);
        let off_reset = theme_topbar_color_updates(violet_acc, violet_bg, false, true);
        assert_eq!(off_reset, vec![(0, None), (2, None), (3, None), (4, Some(violet_acc))]);
    }

    #[test]
    fn dark_accent_surface_is_darker_and_never_white() {
        for hex in [0x46_17B4u32, 0xFF_8000, 0xFF_FFFF, 0x00_AB62] {
            let cref = crate::xstart::start81_swatches::colorref_of_hex(hex);
            let dark = dark_accent_surface(cref, 0.42);
            assert_ne!(dark, 0x00FF_FFFF);
            let lum = |c: u32| (c & 255) + (c >> 8 & 255) + (c >> 16 & 255);
            assert!(lum(dark) < lum(cref), "surface {dark:06x} not darker than accent {cref:06x}");
        }
    }
}
