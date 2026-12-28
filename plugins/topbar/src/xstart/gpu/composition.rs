//! A per-window DirectComposition target for premultiplied Start frames.
use std::{ffi::c_void, ptr::null_mut, sync::OnceLock};
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        DirectComposition::{IDCompositionDevice, IDCompositionTarget, IDCompositionVisual},
        Dxgi::{IDXGIDevice, IDXGIOutput, IDXGISwapChain1, DXGI_SCALING_STRETCH,
            DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT},
        Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
};
use windows::core::{GUID, HRESULT, Interface};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use super::device::GpuDevice;

type CreateDevice = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;

pub(super) struct Composition {
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Composition {
    pub(super) fn create(core: &GpuDevice, hwnd: isize, width: u32, height: u32) -> Result<(IDXGISwapChain1, Self), String> {
        static CREATE: OnceLock<Option<CreateDevice>> = OnceLock::new();
        let create = CREATE.get_or_init(|| unsafe {
            let name: Vec<_> = "dcomp.dll".encode_utf16().chain([0]).collect();
            let module = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if module.is_null() { return None; }
            GetProcAddress(module, c"DCompositionCreateDevice".as_ptr().cast())
                .map(|entry| std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateDevice>(entry))
        }).ok_or_else(|| super::missing_object("dcomp-create-export"))?;
        let dxgi: IDXGIDevice = core.d3d.cast().map_err(|e| super::failure("dcomp-query-device", e.code()))?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width, Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        unsafe {
            let swap = core.factory.CreateSwapChainForComposition(&core.d3d, &desc, None::<&IDXGIOutput>)
                .map_err(|e| {
                    if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                    super::failure("dcomp-create-swapchain", e.code())
                })?;
            let mut raw = null_mut();
            let hr = create(dxgi.as_raw(), &IDCompositionDevice::IID, &mut raw);
            if hr.is_err() {
                if super::device::is_device_lost_hr(hr) { super::device::drop_shared(); }
                return Err(super::failure("dcomp-create-device", hr));
            }
            if raw.is_null() { return Err(super::missing_object("dcomp-create-device")); }
            let device = IDCompositionDevice::from_raw(raw);
            let target = device.CreateTargetForHwnd(HWND(hwnd as _), true)
                .map_err(|e| {
                    if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                    super::failure("dcomp-create-target", e.code())
                })?;
            let visual = device.CreateVisual().map_err(|e| {
                if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                super::failure("dcomp-create-visual", e.code())
            })?;
            visual.SetContent(&swap).map_err(|e| {
                if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                super::failure("dcomp-set-content", e.code())
            })?;
            Ok((swap, Self { device, target, _visual: visual }))
        }
    }

    pub(super) fn attach(&self) -> Result<(), String> {
        unsafe {
            self.target.SetRoot(&self._visual).map_err(|e| {
                if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                super::failure("dcomp-set-root", e.code())
            })?;
            self.device.Commit().map_err(|e| {
                if super::device::is_device_lost_hr(e.code()) { super::device::drop_shared(); }
                super::failure("dcomp-commit", e.code())
            })
        }
    }
}

impl Drop for Composition {
    fn drop(&mut self) {
        unsafe {
            let _ = self.target.SetRoot(None::<&IDCompositionVisual>);
            let _ = self.device.Commit();
        }
    }
}
