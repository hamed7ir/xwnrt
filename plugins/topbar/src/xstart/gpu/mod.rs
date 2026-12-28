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

pub(crate) mod applist;
mod composition;
mod device;
pub(crate) mod panel;
mod present;
pub(crate) mod scene;
pub(crate) mod tiles;

use windows::core::HRESULT;

/// Initialization and presentation failures keep their exact API stage and HRESULT for the device collector.
fn failure(stage: &str, hr: HRESULT) -> String {
    format!("stage={stage} hr=0x{:08x}", hr.0 as u32)
}

fn os_failure(stage: &str, error: u32) -> String {
    format!("stage={stage} hr=0x00000000 win32={error}")
}

fn missing_object(stage: &str) -> String {
    format!("{} detail=null-object", failure(stage, windows::Win32::Foundation::E_FAIL))
}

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

    #[test]
    fn swap_modes_never_pair_sequential_bitblt_with_scaling_none() {
        use windows::Win32::Graphics::Dxgi::{
            DXGI_SCALING_NONE, DXGI_SCALING_STRETCH, DXGI_SWAP_EFFECT_FLIP_DISCARD,
            DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SWAP_EFFECT_SEQUENTIAL,
        };
        for (effect, scaling) in super::present::SWAP_MODES {
            if effect == DXGI_SWAP_EFFECT_SEQUENTIAL {
                assert_eq!(scaling, DXGI_SCALING_STRETCH, "DXGI rejects SCALING_NONE on SEQUENTIAL with 0x887a0001");
            } else {
                assert!(
                    effect == DXGI_SWAP_EFFECT_FLIP_DISCARD || effect == DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    "unexpected swap effect: {}",
                    effect.0
                );
                assert_eq!(scaling, DXGI_SCALING_NONE);
            }
        }
    }
}
