//! Swapchain, bitmap upload and 1:1 presentation for `Presenter`.

use std::ffi::c_void;
use std::marker::PhantomData;
use windows::core::HRESULT;
use windows::Win32::Foundation::{HWND, E_INVALIDARG};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use super::device::GpuDevice;
use super::{frame_len, pitch_bytes, valid_dims};

const BUFFER_COUNT: u32 = 2;

fn target_props() -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS(
            D2D1_BITMAP_OPTIONS_TARGET.0 | D2D1_BITMAP_OPTIONS_CANNOT_DRAW.0,
        ),
        ..Default::default()
    }
}

fn source_props() -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..target_props()
    }
}

fn make_target(
    d2: &ID2D1DeviceContext,
    swap: &IDXGISwapChain1,
) -> windows::core::Result<ID2D1Bitmap1> {
    let props = target_props();
    unsafe {
        let surface: IDXGISurface = swap.GetBuffer(0)?;
        d2.CreateBitmapFromDxgiSurface(&surface, Some(&props as *const D2D1_BITMAP_PROPERTIES1))
    }
}

/// UI-thread-only Stage 1 presenter. Full-frame top-down BGRA upload, no WARP, no DirectComposition.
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
    hwnd: isize,
    core: GpuDevice,
    swap: IDXGISwapChain1,
    _not_send: PhantomData<*mut ()>,
}

impl Presenter {
    pub(crate) fn new(hwnd: isize, width: u32, height: u32) -> Option<Self> {
        if hwnd == 0 || !valid_dims(width, height) {
            return None;
        }
        let core = GpuDevice::create(hwnd)?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFER_COUNT,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: 0,
            ..Default::default()
        };
        // NOTE for integration: target HWND must not carry WS_EX_LAYERED (caller removes it on open).
        let swap = unsafe {
            core.factory.CreateSwapChainForHwnd(
                &core.d3d,
                HWND(hwnd as *mut c_void),
                &desc as *const DXGI_SWAP_CHAIN_DESC1,
                None,
                None::<&IDXGIOutput>,
            )
        }
        .ok()?;
        let target = make_target(&core.d2, &swap).ok()?;
        unsafe { core.d2.SetTarget(&target) };
        Some(Self {
            target: Some(target),
            source: None,
            source_size: (0, 0),
            size: (width, height),
            flags: desc.Flags,
            hwnd,
            core,
            swap,
            _not_send: PhantomData,
        })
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

    pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<(), HRESULT> {
        if !valid_dims(width, height) {
            return Err(E_INVALIDARG);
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
                    .map_err(|e| e.code())?;
            }
        }
        let target = make_target(&self.core.d2, &self.swap).map_err(|e| e.code())?;
        unsafe { self.core.d2.SetTarget(&target) };
        self.target = Some(target);
        self.size = (width, height);
        Ok(())
    }

    pub(crate) fn present(
        &mut self,
        top_down_bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), HRESULT> {
        let pitch = pitch_bytes(width).ok_or(E_INVALIDARG)?;
        let expected = frame_len(width, height).ok_or(E_INVALIDARG)?;
        if top_down_bgra.len() != expected {
            return Err(E_INVALIDARG);
        }
        if self.size != (width, height) || self.target.is_none() {
            self.resize(width, height)?;
        }
        self.upload(top_down_bgra, width, height, pitch)?;
        let Some(src) = self.source.as_ref() else { return Err(E_INVALIDARG) };
        let bmp: &ID2D1Bitmap = src;
        let dst = D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 };
        // Only infallible D2D calls between BeginDraw and EndDraw; upload happened before BeginDraw
        // so a failed upload never leaves an unclosed BeginDraw pair.
        unsafe {
            self.core.d2.BeginDraw();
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
        end.map_err(|e| e.code())?;
        let hr = unsafe { self.swap.Present(1, DXGI_PRESENT(0)) };
        if hr.is_err() {
            return Err(hr);
        }
        Ok(())
    }

    fn upload(&mut self, data: &[u8], width: u32, height: u32, pitch: u32) -> Result<(), HRESULT> {
        if self.source_size == (width, height) {
            if let Some(src) = self.source.as_ref() {
                let r = unsafe { src.CopyFromMemory(None, data.as_ptr() as *const c_void, pitch) };
                return r.map_err(|e| e.code());
            }
        }
        let props = source_props();
        let bmp = unsafe {
            self.core.d2.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(data.as_ptr() as *const c_void),
                pitch,
                &props as *const D2D1_BITMAP_PROPERTIES1,
            )
        }
        .map_err(|e| e.code())?;
        self.source = Some(bmp);
        self.source_size = (width, height);
        Ok(())
    }

    /// Detaches and drops bitmaps on the caller's thread. Call on UI thread; idempotent.
    pub(crate) fn shutdown(&mut self) {
        unsafe { self.core.d2.SetTarget(None) };
        self.target = None;
        self.source = None;
        self.source_size = (0, 0);
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.shutdown();
    }
}
