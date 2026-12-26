//! Opt-in Stage 1 GPU presenter for the ported `xstart` Start menu (experiment, default OFF).
//!
//! Full-frame upload of the existing CPU-rendered top-down BGRA DIB into a hardware D3D11 / D2D 1.1
//! backbuffer and presentation via an HWND swapchain (`DXGI_SWAP_EFFECT_SEQUENTIAL`, 96 DPI,
//! `D2D1_ALPHA_MODE_IGNORE`, 2 buffers, max frame latency 1). Hardware adapters only (no WARP).
//!
//! Integration in `host.rs`:
//! - Created only for opt-in opaque fullscreen Start without per-pixel glass, on the UI thread.
//! - The existing painters fill a top-down BGRA DIB; any init, staging or present error uses GDI for that pass.
//! - Device loss disables GPU until the next open; close and `WM_NCDESTROY` drop it on the UI thread.
//! - Open traces identify the presenter and the `gpu-present` profile phase aggregates frame timing.

mod device;
mod present;

#[allow(unused_imports)]
pub(crate) use present::Presenter;

/// Upper bound per dimension; rejects nonsense sizes before allocating swapchains/bitmaps.
const MAX_DIM: u32 = 32768;

fn valid_dims(width: u32, height: u32) -> bool {
    width > 0 && height > 0 && width <= MAX_DIM && height <= MAX_DIM
}

fn pitch_bytes(width: u32) -> Option<u32> {
    if width == 0 || width > MAX_DIM {
        return None;
    }
    width.checked_mul(4)
}

fn frame_len(width: u32, height: u32) -> Option<usize> {
    if !valid_dims(width, height) {
        return None;
    }
    let pitch = (width as usize).checked_mul(4)?;
    pitch.checked_mul(height as usize)
}

#[cfg(test)]
mod tests {
    use super::{frame_len, pitch_bytes, valid_dims, MAX_DIM};

    #[test]
    fn typical_sizes_accepted() {
        assert!(valid_dims(1920, 1080));
        assert!(valid_dims(1366, 768));
        assert_eq!(pitch_bytes(1920), Some(7680));
        assert_eq!(frame_len(1920, 1080), Some(8_294_400));
        assert_eq!(frame_len(1, 1), Some(4));
    }

    #[test]
    fn zero_and_extreme_dimensions_rejected_without_overflow() {
        assert!(!valid_dims(0, 100));
        assert!(!valid_dims(100, 0));
        assert!(!valid_dims(0, 0));
        assert!(!valid_dims(u32::MAX, 10));
        assert!(!valid_dims(10, u32::MAX));
        assert!(!valid_dims(MAX_DIM + 1, 10));
        assert_eq!(pitch_bytes(0), None);
        assert_eq!(pitch_bytes(u32::MAX), None);
        assert_eq!(frame_len(u32::MAX, u32::MAX), None);
        assert_eq!(frame_len(0, 0), None);
    }

    #[test]
    fn exact_buffer_length_math_is_strict() {
        let n = frame_len(640, 480).unwrap_or(0);
        assert_eq!(n, 640 * 480 * 4);
        assert_ne!(n.saturating_sub(1), frame_len(640, 480).unwrap_or(0));
        assert_ne!(n.saturating_add(4), frame_len(640, 480).unwrap_or(0));
    }
}
