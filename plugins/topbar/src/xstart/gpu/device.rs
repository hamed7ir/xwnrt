//! Hardware-only D3D11 + D2D 1.1 device setup for the Stage 1 GPU Start presenter.
//!
//! `d3d11.dll`, `d2d1.dll` and `dxgi.dll` are opened with `LoadLibraryExW` and their exports
//! resolved via `GetProcAddress` so this module adds no static or delay-load imports and cannot
//! block process startup on Windows 8.1 x64 or Windows 10 build 15035 ARM32. Handles stay loaded
//! for process lifetime (never `FreeLibrary`). Hardware adapters only: WARP is never requested.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::OnceLock;
use windows::core::{GUID, HRESULT, Interface};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1Factory1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_9_1, D3D_FEATURE_LEVEL_9_2,
    D3D_FEATURE_LEVEL_9_3,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter1, IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGIFactory6,
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type D3dCreateFn = unsafe extern "system" fn(
    *mut c_void,
    i32,
    isize,
    u32,
    *const i32,
    u32,
    u32,
    *mut Option<ID3D11Device>,
    *mut i32,
    *mut Option<ID3D11DeviceContext>,
) -> HRESULT;
type D2dFactoryFn = unsafe extern "system" fn(
    i32,
    *const GUID,
    *const c_void,
    *mut Option<ID2D1Factory1>,
) -> HRESULT;
type DxgiFactoryFn =
    unsafe extern "system" fn(*const GUID, *mut Option<IDXGIFactory2>) -> HRESULT;

/// Owns the long-lived GPU objects. Drop only on the UI thread.
pub(super) struct GpuDevice {
    pub(super) d3d: ID3D11Device,
    // Kept alive with the device for D3D context lifetime; we draw exclusively via D2D.
    pub(super) _ctx: ID3D11DeviceContext,
    pub(super) factory: IDXGIFactory2,
    pub(super) d2: ID2D1DeviceContext,
    pub(super) feature_level: i32,
    pub(super) adapter_name: String,
}

const GPU_ADAPTER_OPT_FILE: &str = "topbar-start-gpu-adapter.txt";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AdapterPref {
    AutoLowPower,
    Index(u32),
}

pub(super) fn parse_adapter_pref(raw: &str) -> AdapterPref {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        AdapterPref::AutoLowPower
    } else if let Ok(i) = t.parse::<u32>() {
        AdapterPref::Index(i)
    } else {
        AdapterPref::AutoLowPower
    }
}

pub(super) fn read_adapter_pref() -> AdapterPref {
    std::env::var_os("APPDATA")
        .and_then(|d| std::fs::read_to_string(std::path::PathBuf::from(d).join(GPU_ADAPTER_OPT_FILE)).ok())
        .map_or(AdapterPref::AutoLowPower, |s| parse_adapter_pref(&s))
}

fn adapter_desc_name(ad: &IDXGIAdapter1) -> (String, bool) {
    match unsafe { ad.GetDesc1() } {
        Ok(d) => {
            let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..n]).trim().to_string();
            let sw = (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
            (name, sw)
        }
        Err(_) => (String::new(), false),
    }
}

fn enumerate_hw_adapters(factory: &IDXGIFactory2) -> Vec<(u32, IDXGIAdapter1, String)> {
    let mut out = Vec::new();
    for i in 0..16u32 {
        let Ok(ad) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let (name, sw) = adapter_desc_name(&ad);
        if sw { continue; }
        let idx = out.len() as u32;
        out.push((idx, ad, name));
    }
    if !out.is_empty() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let dir = std::path::PathBuf::from(local).join("WinRust");
            let _ = std::fs::create_dir_all(&dir);
            let body: String = out.iter().map(|(i, _, name)| format!("{i}={name}\n")).collect();
            let _ = std::fs::write(dir.join("gpu-adapters.txt"), body);
        }
    }
    out
}

fn low_power_hw_adapter(factory: &IDXGIFactory2) -> Option<(IDXGIAdapter1, String)> {
    let f6: IDXGIFactory6 = factory.cast().ok()?;
    for i in 0..16u32 {
        let Ok(ad): Result<IDXGIAdapter1, _> = (unsafe { f6.EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_MINIMUM_POWER) }) else { break };
        let (name, sw) = adapter_desc_name(&ad);
        if !sw {
            return Some((ad, name));
        }
    }
    None
}

fn module_handle(slot: &OnceLock<usize>, dll: &str) -> Result<usize, String> {
    let h = *slot.get_or_init(|| {
        let wide: Vec<u16> = dll.encode_utf16().chain([0]).collect();
        let m = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        m as usize
    });
    if h == 0 { Err(super::os_failure(&format!("load-{dll}"), unsafe { GetLastError() })) } else { Ok(h) }
}

fn export_addr(h: usize, name: &[u8]) -> Result<usize, String> {
    match unsafe { GetProcAddress(h as _, name.as_ptr()) } {
        Some(f) => Ok(f as usize),
        None => {
            let name = String::from_utf8_lossy(name.strip_suffix(&[0]).unwrap_or(name));
            Err(super::os_failure(&format!("export-{name}"), unsafe { GetLastError() }))
        }
    }
}

fn d3d_create_fn() -> Result<D3dCreateFn, String> {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    static ADDR: OnceLock<usize> = OnceLock::new();
    let h = module_handle(&HANDLE, "d3d11.dll")?;
    let a = *ADDR.get_or_init(|| export_addr(h, b"D3D11CreateDevice\0").unwrap_or(0));
    let a = if a == 0 { export_addr(h, b"D3D11CreateDevice\0")? } else { a };
    Ok(unsafe { std::mem::transmute::<usize, D3dCreateFn>(a) })
}

fn d2d_factory_fn() -> Result<D2dFactoryFn, String> {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    static ADDR: OnceLock<usize> = OnceLock::new();
    let h = module_handle(&HANDLE, "d2d1.dll")?;
    let a = *ADDR.get_or_init(|| export_addr(h, b"D2D1CreateFactory\0").unwrap_or(0));
    let a = if a == 0 { export_addr(h, b"D2D1CreateFactory\0")? } else { a };
    Ok(unsafe { std::mem::transmute::<usize, D2dFactoryFn>(a) })
}

fn dxgi_factory_fn() -> Result<DxgiFactoryFn, String> {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    static ADDR: OnceLock<usize> = OnceLock::new();
    let h = module_handle(&HANDLE, "dxgi.dll")?;
    let a = *ADDR.get_or_init(|| export_addr(h, b"CreateDXGIFactory1\0").unwrap_or(0));
    let a = if a == 0 { export_addr(h, b"CreateDXGIFactory1\0")? } else { a };
    Ok(unsafe { std::mem::transmute::<usize, DxgiFactoryFn>(a) })
}

fn monitor_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mon = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTOPRIMARY);
        if mon.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return None;
        }
        let r = mi.rcMonitor;
        (r.right > r.left && r.bottom > r.top).then_some((r.left, r.top, r.right, r.bottom))
    }
}

fn adapter_for_monitor(factory: &IDXGIFactory2, target: (i32, i32, i32, i32)) -> Option<IDXGIAdapter1> {
    for i in 0..16u32 {
        let Ok(ad) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        for j in 0..32u32 {
            let Ok(out) = (unsafe { ad.EnumOutputs(j) }) else { break };
            let Ok(d) = (unsafe { out.GetDesc() }) else { continue };
            let r = d.DesktopCoordinates;
            if r.right > r.left
                && r.bottom > r.top
                && r.left == target.0
                && r.top == target.1
                && r.right == target.2
                && r.bottom == target.3
            {
                return Some(ad);
            }
        }
    }
    None
}

fn create_d3d_hardware(
    create: D3dCreateFn,
    adapter: Option<&IDXGIAdapter1>,
) -> Result<(ID3D11Device, ID3D11DeviceContext, i32), String> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1.0,
        D3D_FEATURE_LEVEL_11_0.0,
        D3D_FEATURE_LEVEL_10_1.0,
        D3D_FEATURE_LEVEL_10_0.0,
        D3D_FEATURE_LEVEL_9_3.0,
        D3D_FEATURE_LEVEL_9_2.0,
        D3D_FEATURE_LEVEL_9_1.0,
    ];
    let (adapter_ptr, driver_type) = match adapter {
        Some(a) => (a.as_raw(), D3D_DRIVER_TYPE_UNKNOWN.0),
        None => (null_mut(), D3D_DRIVER_TYPE_HARDWARE.0),
    };
    let (mut dev, mut ctx, mut level) = (None, None, 0i32);
    let hr = unsafe {
        create(
            adapter_ptr,
            driver_type,
            0,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT.0,
            levels.as_ptr(),
            levels.len() as u32,
            D3D11_SDK_VERSION,
            &mut dev,
            &mut level,
            &mut ctx,
        )
    };
    let stage = if adapter.is_some() { "d3d11-create-monitor-adapter" } else { "d3d11-create-default-hardware" };
    if hr.is_err() {
        return Err(super::failure(stage, hr));
    }
    match (dev, ctx) {
        (Some(d), Some(c)) => Ok((d, c, level)),
        _ => Err(super::missing_object(stage)),
    }
}

impl GpuDevice {
    pub(super) fn create(hwnd: isize) -> Result<Self, String> {
        let d3d_create = d3d_create_fn()?;
        let d2d_create = d2d_factory_fn()?;
        let dxgi_create = dxgi_factory_fn()?;

        let mut factory = None;
        let hr = unsafe { dxgi_create(&IDXGIFactory2::IID, &mut factory) };
        if hr.is_err() {
            return Err(super::failure("create-dxgi-factory2", hr));
        }
        let factory = factory.ok_or_else(|| super::missing_object("create-dxgi-factory2"))?;

        let pref = read_adapter_pref();
        let hw_list = enumerate_hw_adapters(&factory);
        let mut preferred_error = None;
        let mut chosen: Option<(ID3D11Device, ID3D11DeviceContext, i32, String)> = None;

        // 1. Honor explicit user GPU index (e.g. GPU 0 or GPU 1), or default to low-power / GPU 0 so
        //    hybrid laptops (like Surface Book 2) never wake the discrete GPU and spin fans for Start.
        let primary_candidate: Option<(IDXGIAdapter1, String)> = match pref {
            AdapterPref::Index(idx) => hw_list
                .iter()
                .find(|(i, _, _)| *i == idx)
                .map(|(_, ad, name)| (ad.clone(), name.clone())),
            AdapterPref::AutoLowPower => low_power_hw_adapter(&factory)
                .or_else(|| hw_list.first().map(|(_, ad, name)| (ad.clone(), name.clone()))),
        };
        if let Some((ad, name)) = primary_candidate {
            match create_d3d_hardware(d3d_create, Some(&ad)) {
                Ok((d3d, ctx, fl)) => chosen = Some((d3d, ctx, fl, name)),
                Err(e) => preferred_error = Some(e),
            }
        }
        // 2. Fallback to monitor adapter or default hardware only if the preferred low-power/GPU 0 adapter failed.
        if chosen.is_none() {
            if let Some(ad) = monitor_rect(hwnd).and_then(|r| adapter_for_monitor(&factory, r)) {
                let (name, sw) = adapter_desc_name(&ad);
                if !sw {
                    match create_d3d_hardware(d3d_create, Some(&ad)) {
                        Ok((d3d, ctx, fl)) => chosen = Some((d3d, ctx, fl, name)),
                        Err(e) => if preferred_error.is_none() { preferred_error = Some(e); },
                    }
                }
            }
        }
        if chosen.is_none() {
            match create_d3d_hardware(d3d_create, None) {
                Ok((d3d, ctx, fl)) => chosen = Some((d3d, ctx, fl, String::from("default-hw"))),
                Err(e) => return Err(match preferred_error {
                    Some(first) => format!("preferred_adapter=[{first}] default_hardware=[{e}]"),
                    None => e,
                }),
            }
        }
        let (d3d, ctx, feature_level, mut adapter_name) = chosen.ok_or_else(|| super::missing_object("d3d11-create-device"))?;

        let dxgi_dev: IDXGIDevice = d3d.cast().map_err(|e| super::failure("query-dxgi-device", e.code()))?;
        // CreateSwapChainForHwnd requires the factory that created the device's adapter. The independently created
        // factory above is only for monitor enumeration; using it with a fallback/default adapter returns INVALID_CALL.
        let adapter = unsafe { dxgi_dev.GetAdapter() }
            .map_err(|e| super::failure("query-device-dxgi-adapter", e.code()))?;
        if adapter_name.is_empty() || adapter_name == "default-hw" {
            if let Ok(ad1) = adapter.cast::<IDXGIAdapter1>() {
                let (n, _) = adapter_desc_name(&ad1);
                if !n.is_empty() { adapter_name = n; }
            }
        }
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
            .map_err(|e| super::failure("query-device-parent-dxgi-factory", e.code()))?;
        if let Ok(d1) = dxgi_dev.cast::<IDXGIDevice1>() {
            let _ = unsafe { d1.SetMaximumFrameLatency(1) };
        }

        let mut d2d_factory = None;
        let hr = unsafe {
            d2d_create(
                D2D1_FACTORY_TYPE_SINGLE_THREADED.0,
                &ID2D1Factory1::IID,
                null(),
                &mut d2d_factory,
            )
        };
        if hr.is_err() {
            return Err(super::failure("create-d2d-factory1", hr));
        }
        let d2d_factory = d2d_factory.ok_or_else(|| super::missing_object("create-d2d-factory1"))?;
        let d2d_dev = unsafe { d2d_factory.CreateDevice(&dxgi_dev) }
            .map_err(|e| super::failure("create-d2d-device", e.code()))?;
        let d2: ID2D1DeviceContext = unsafe { d2d_dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| super::failure("create-d2d-device-context", e.code()))?;
        unsafe { d2.SetDpi(96.0, 96.0) };
        Ok(Self { d3d, _ctx: ctx, factory, d2, feature_level, adapter_name })
    }
}

thread_local! {
    static SHARED_DEVICE: RefCell<Option<(AdapterPref, Rc<GpuDevice>)>> = const { RefCell::new(None) };
}

pub(super) fn shared(hwnd: isize) -> Result<(Rc<GpuDevice>, bool), String> {
    let want = read_adapter_pref();
    if let Some(dev) = SHARED_DEVICE.with_borrow(|s| s.as_ref().filter(|(p, _)| *p == want).map(|(_, d)| d.clone())) {
        return Ok((dev, false));
    }
    super::scene::clear_caches();
    SHARED_DEVICE.with_borrow_mut(|s| *s = None);
    let dev = Rc::new(GpuDevice::create(hwnd)?);
    SHARED_DEVICE.with_borrow_mut(|s| *s = Some((want, dev.clone())));
    Ok((dev, true))
}

pub(super) fn drop_shared() {
    super::scene::clear_caches();
    SHARED_DEVICE.with_borrow_mut(|s| *s = None);
}

#[cfg(test)]
mod tests {
    use super::{parse_adapter_pref, AdapterPref};

    #[test]
    fn adapter_pref_defaults_to_low_power_and_parses_indices() {
        assert_eq!(parse_adapter_pref(""), AdapterPref::AutoLowPower);
        assert_eq!(parse_adapter_pref("auto"), AdapterPref::AutoLowPower);
        assert_eq!(parse_adapter_pref("AUTO\r\n"), AdapterPref::AutoLowPower);
        assert_eq!(parse_adapter_pref("0"), AdapterPref::Index(0));
        assert_eq!(parse_adapter_pref("1\n"), AdapterPref::Index(1));
        assert_eq!(parse_adapter_pref("bogus"), AdapterPref::AutoLowPower);
    }
}

pub(super) fn is_device_lost_hr(hr: HRESULT) -> bool {
    matches!(
        hr.0 as u32,
        0x887A_0005 // DXGI_ERROR_DEVICE_REMOVED
            | 0x887A_0006 // DXGI_ERROR_DEVICE_HUNG
            | 0x887A_0007 // DXGI_ERROR_DEVICE_RESET
            | 0x887A_0020 // DXGI_ERROR_DRIVER_INTERNAL_ERROR
            | 0x8899_000C // D2DERR_RECREATE_TARGET
    )
}
