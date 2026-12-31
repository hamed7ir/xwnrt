//! Swapchain, bitmap upload and 1:1 presentation for `Presenter`.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::rc::Rc;
// Errors retain the API stage and HRESULT as text for low-volume open tracing.
use windows::Win32::Foundation::{HWND, E_INVALIDARG};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2, DXGI_PRESENT, DXGI_SCALING, DXGI_SCALING_NONE,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SWAP_EFFECT_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use super::device::GpuDevice;
use super::{frame_len, pitch_bytes, valid_dims};

const BUFFER_COUNT: u32 = 2;

fn target_props(alpha: bool) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: if alpha { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE },
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS(
            D2D1_BITMAP_OPTIONS_TARGET.0 | D2D1_BITMAP_OPTIONS_CANNOT_DRAW.0,
        ),
        ..Default::default()
    }
}

fn source_props(alpha: bool) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..target_props(alpha)
    }
}

fn make_target(
    d2: &ID2D1DeviceContext,
    swap: &IDXGISwapChain1,
    alpha: bool,
) -> Result<ID2D1Bitmap1, String> {
    let props = target_props(alpha);
    unsafe {
        let surface: IDXGISurface = swap.GetBuffer(0).map_err(|e| {
            if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
            super::failure("swapchain-get-buffer", e.code())
        })?;
        d2.CreateBitmapFromDxgiSurface(&surface, Some(&props as *const D2D1_BITMAP_PROPERTIES1)).map_err(|e| {
            if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
            super::failure("d2d-create-target-bitmap", e.code())
        })
    }
}

/// UI-thread GPU presenter with opaque HWND and premultiplied composition targets.
///
/// `!Send` / `!Sync` so the borrow checker enforces UI-thread creation, presentation and drop.
/// Drop `Presenter` on the UI thread (or call `shutdown` explicitly on the UI thread) outside loader lock.
pub(crate) struct Presenter {
    // Bitmaps dropped before `core.d2` even without `Drop`; `Drop` calls `shutdown` first anyway.
    target: Option<ID2D1Bitmap1>,
    source: Option<ID2D1Bitmap1>,
    source_size: (u32, u32),
    size: (u32, u32),
    flags: u32,
    swap_effect: i32,
    device_created: bool,
    hwnd: isize,
    core: Rc<GpuDevice>,
    swap: IDXGISwapChain1,
    composition: Option<super::composition::Composition>,
    frame_waitable: isize,
    attached: bool,
    _not_send: PhantomData<*mut ()>,
}

/// Valid `(SwapEffect, Scaling)` pairs in preference order. DXGI rejects `DXGI_SCALING_NONE` on bitblt
/// `DXGI_SWAP_EFFECT_SEQUENTIAL` with `DXGI_ERROR_INVALID_CALL` (`0x887a0001`); `DXGI_SCALING_NONE` is valid only for
/// flip-model swapchains (`FLIP_DISCARD` on Win10+, `FLIP_SEQUENTIAL` on Win8.1+), while `SEQUENTIAL` requires `STRETCH`.
pub(super) const SWAP_MODES: [(DXGI_SWAP_EFFECT, DXGI_SCALING); 3] = [
    (DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SCALING_NONE),
    (DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SCALING_NONE),
    (DXGI_SWAP_EFFECT_SEQUENTIAL, DXGI_SCALING_STRETCH),
];

impl Presenter {
    pub(crate) fn new(hwnd: isize, width: u32, height: u32, alpha: bool) -> Result<Self, String> {
        if hwnd == 0 || !valid_dims(width, height) {
            return Err(format!("stage=validate-presenter-args hr=0x{:08x} hwnd=0x{hwnd:x} size={width}x{height}", E_INVALIDARG.0 as u32));
        }
        let (core, device_created) = super::device::shared(hwnd)?;
        let (swap, flags, swap_effect, composition) = if alpha {
            let (swap, composition) = super::composition::Composition::create(&core, hwnd, width, height)?;
            (swap, 0, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL.0, Some(composition))
        } else {
            // NOTE for integration: target HWND must not carry WS_EX_LAYERED (caller removes it on open).
            let mut last_err = None;
            let mut created = None;
            for (effect, scaling) in SWAP_MODES {
                let is_flip = matches!(effect, DXGI_SWAP_EFFECT_FLIP_DISCARD | DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL);
                let flag_tries: &[u32] = if is_flip {
                    &[DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32, 0]
                } else {
                    &[0]
                };
                for &try_flags in flag_tries {
                    let desc = DXGI_SWAP_CHAIN_DESC1 {
                        Width: width,
                        Height: height,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: BUFFER_COUNT,
                        Scaling: scaling,
                        SwapEffect: effect,
                        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: try_flags,
                        ..Default::default()
                    };
                    match unsafe {
                        core.factory.CreateSwapChainForHwnd(
                            &core.d3d,
                            HWND(hwnd as *mut c_void),
                            &desc as *const DXGI_SWAP_CHAIN_DESC1,
                            None,
                            None::<&IDXGIOutput>,
                        )
                    } {
                        Ok(s) => {
                            created = Some((s, desc.Flags, effect.0));
                            break;
                        }
                        Err(e) => last_err = Some(e.code()),
                    }
                }
                if created.is_some() {
                    break;
                }
            }
            let Some((swap, flags, swap_effect)) = created else {
                let hr = last_err.unwrap_or(E_INVALIDARG);
                if super::device::is_device_lost_hr(hr) {
                    super::device::drop_shared();
                }
                return Err(super::failure("create-hwnd-swapchain", hr));
            };
            (swap, flags, swap_effect, None)
        };
        let target = make_target(&core.d2, &swap, alpha)?;
        unsafe { core.d2.SetTarget(&target) };
        let frame_waitable = if (flags & DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32) != 0 {
            if let Ok(sc2) = swap.cast::<IDXGISwapChain2>() {
                unsafe {
                    let _ = sc2.SetMaximumFrameLatency(1);
                    let h = sc2.GetFrameLatencyWaitableObject();
                    if !h.is_invalid() { h.0 as isize } else { 0 }
                }
            } else {
                0
            }
        } else {
            0
        };
        Ok(Self {
            target: Some(target),
            source: None,
            source_size: (0, 0),
            size: (width, height),
            flags,
            swap_effect,
            device_created,
            hwnd,
            core,
            swap,
            composition,
            frame_waitable,
            attached: false,
            _not_send: PhantomData,
        })
    }

    pub(crate) fn device_created(&self) -> bool {
        self.device_created
    }

    pub(crate) fn is_alpha(&self) -> bool { self.composition.is_some() }

    pub(crate) fn d2(&self) -> &ID2D1DeviceContext {
        &self.core.d2
    }

    #[allow(dead_code)]
    pub(crate) fn swap_effect(&self) -> i32 {
        self.swap_effect
    }

    #[allow(dead_code)]
    pub(crate) fn hwnd(&self) -> isize {
        self.hwnd
    }

    #[allow(dead_code)]
    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    #[allow(dead_code)]
    pub(crate) fn feature_level(&self) -> i32 {
        self.core.feature_level
    }

    pub(crate) fn adapter_name(&self) -> &str {
        &self.core.adapter_name
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if !valid_dims(width, height) {
            return Err(super::failure("resize-invalid-size", E_INVALIDARG));
        }
        if self.size == (width, height) && self.target.is_some() {
            return Ok(());
        }
        // Release backbuffer reference BEFORE ResizeBuffers.
        unsafe { self.core.d2.SetTarget(None) };
        self.target = None;
        if self.size != (width, height) {
            unsafe {
                self.swap
                    .ResizeBuffers(
                        BUFFER_COUNT,
                        width,
                        height,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(self.flags as i32),
                    )
                    .map_err(|e| {
                        if super::device::is_device_lost_hr(e.code()) {
                            super::device::drop_shared();
                        }
                        super::failure("swapchain-resize-buffers", e.code())
                    })?;
            }
        }
        let target = make_target(&self.core.d2, &self.swap, self.is_alpha())?;
        unsafe { self.core.d2.SetTarget(&target) };
        self.target = Some(target);
        self.size = (width, height);
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn present(
        &mut self,
        top_down_bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        self.present_rect(top_down_bgra, width, height, None)
    }

    pub(crate) fn present_rect(
        &mut self,
        top_down_bgra: &[u8],
        width: u32,
        height: u32,
        dirty: Option<(u32, u32, u32, u32)>,
    ) -> Result<(), String> {
        let pitch = pitch_bytes(width).ok_or_else(|| super::failure("present-invalid-pitch", E_INVALIDARG))?;
        let expected = frame_len(width, height).ok_or_else(|| super::failure("present-invalid-frame-size", E_INVALIDARG))?;
        if top_down_bgra.len() != expected {
            return Err(format!("stage=present-frame-length hr=0x{:08x} expected={expected} actual={}", E_INVALIDARG.0 as u32, top_down_bgra.len()));
        }
        if self.size != (width, height) || self.target.is_none() {
            self.resize(width, height)?;
        }
        self.upload(top_down_bgra, width, height, pitch, dirty)?;
        let Some(src) = self.source.as_ref() else { return Err(super::missing_object("present-source-bitmap")) };
        let bmp: &ID2D1Bitmap = src;
        let dst = D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 };
        // Only infallible D2D calls between BeginDraw and EndDraw; upload happened before BeginDraw
        // so a failed upload never leaves an unclosed BeginDraw pair.
        unsafe {
            self.core.d2.BeginDraw();
            if self.is_alpha() { self.core.d2.Clear(None); }
            self.core.d2.DrawBitmap(
                bmp,
                Some(&dst as *const D2D_RECT_F),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        }
        let end = unsafe { self.core.d2.EndDraw(None, None) };
        if let Err(e) = end {
            if super::device::is_device_lost_hr(e.code()) {
                super::device::drop_shared();
            }
            return Err(super::failure("d2d-end-draw", e.code()));
        }
        self.present_swapchain()
    }

    pub(crate) fn present_swapchain(&mut self) -> Result<(), String> {
        if self.frame_waitable != 0 {
            unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObjectEx(self.frame_waitable as _, 16, 0);
            }
        }
        let hr = unsafe { self.swap.Present(1, DXGI_PRESENT(0)) };
        if hr.is_err() {
            if super::device::is_device_lost_hr(hr) {
                super::device::drop_shared();
            }
            return Err(super::failure("dxgi-present", hr));
        }
        if let Some(composition) = self.composition.as_ref().filter(|_| !self.attached) {
            composition.attach()?;
            self.attached = true;
        }
        Ok(())
    }

    fn upload(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        pitch: u32,
        dirty: Option<(u32, u32, u32, u32)>,
    ) -> Result<(), String> {
        if self.source_size == (width, height) {
            if let Some(src) = self.source.as_ref() {
                if let Some((l, t, r, b)) = dirty.and_then(|(l, t, r, b)| {
                    let l = l.min(width);
                    let t = t.min(height);
                    let r = r.min(width);
                    let b = b.min(height);
                    (r > l && b > t && ((r - l) < width || (b - t) < height)).then_some((l, t, r, b))
                }) {
                    let off = (t as usize) * (pitch as usize) + (l as usize) * 4;
                    let rect = D2D_RECT_U { left: l, top: t, right: r, bottom: b };
                    let r = unsafe { src.CopyFromMemory(Some(&rect), data.as_ptr().add(off) as *const c_void, pitch) };
                    return r.map_err(|e| super::failure("d2d-copy-from-memory-rect", e.code()));
                }
                let r = unsafe { src.CopyFromMemory(None, data.as_ptr() as *const c_void, pitch) };
                return r.map_err(|e| super::failure("d2d-copy-from-memory", e.code()));
            }
        }
        let props = source_props(self.is_alpha());
        let bmp = unsafe {
            self.core.d2.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(data.as_ptr() as *const c_void),
                pitch,
                &props as *const D2D1_BITMAP_PROPERTIES1,
            )
        }
        .map_err(|e| super::failure("d2d-create-source-bitmap", e.code()))?;
        self.source = Some(bmp);
        self.source_size = (width, height);
        Ok(())
    }

    /// Detaches and drops bitmaps, composition target and flushes D2D/D3D11 deferred destruction.
    /// Call on UI thread; idempotent.
    pub(crate) fn shutdown(&mut self) {
        unsafe { self.core.d2.SetTarget(None) };
        self.target = None;
        self.source = None;
        self.composition = None;
        if self.frame_waitable != 0 {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.frame_waitable as _) };
            self.frame_waitable = 0;
        }
        self.source_size = (0, 0);
        unsafe {
            let _ = self.core.d2.Flush(None, None);
            self.core._ctx.ClearState();
            self.core._ctx.Flush();
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[test]
fn composition_frames_keep_input_and_target_alpha() {
    assert_eq!(source_props(true).pixelFormat.alphaMode, D2D1_ALPHA_MODE_PREMULTIPLIED);
    assert_eq!(target_props(true).pixelFormat.alphaMode, D2D1_ALPHA_MODE_PREMULTIPLIED);
    assert_eq!(source_props(false).pixelFormat.alphaMode, D2D1_ALPHA_MODE_IGNORE);
}
