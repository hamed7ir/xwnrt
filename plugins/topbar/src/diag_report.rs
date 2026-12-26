//! Read-only `--diag-report [out.txt]` dump: glass config, effective per-part kinds, style/looks, and every live window
//! owned by a running `topbar.exe` with its layered/per-pixel/DWM accent state. Never creates or starts the bar.
use std::{collections::BTreeSet, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT},
    Graphics::Dwm::DwmGetWindowAttribute,
    System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::*,
};
use winrust_common::{glass as g, style as st};

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

fn cls_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn exe_name_of(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() { return String::new(); }
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        windows_sys::Win32::Foundation::CloseHandle(h);
        if ok == 0 { return String::new(); }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid); }
    pid
}

unsafe extern "system" fn collect_pids(hwnd: HWND, lp: LPARAM) -> i32 {
    unsafe {
        let set = &mut *(lp as *mut BTreeSet<u32>);
        let pid = pid_of(hwnd);
        if pid != 0 && !set.contains(&pid) && exe_name_of(pid).to_ascii_lowercase().ends_with("\\topbar.exe") {
            set.insert(pid);
        }
        1
    }
}

struct WinAcc { state: i32, ok: bool }

fn read_accent(hwnd: HWND) -> WinAcc {
    #[repr(C)] struct Policy { state: i32, flags: i32, color: u32, anim: i32 }
    #[repr(C)] struct Data { attr: i32, data: *mut core::ffi::c_void, size: usize }
    unsafe {
        let mut p = Policy { state: -1, flags: 0, color: 0, anim: 0 };
        let m = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(wide("user32.dll").as_ptr());
        if m.is_null() { return WinAcc { state: -1, ok: false }; }
        let f = windows_sys::Win32::System::LibraryLoader::GetProcAddress(m, b"GetWindowCompositionAttribute\0".as_ptr());
        let Some(f) = f else { return WinAcc { state: -1, ok: false }; };
        let f: unsafe extern "system" fn(HWND, *mut Data) -> i32 = std::mem::transmute(f);
        let mut d = Data { attr: 19, data: (&mut p as *mut Policy).cast(), size: std::mem::size_of::<Policy>() };
        let ok = f(hwnd, &mut d) != 0;
        WinAcc { state: p.state, ok }
    }
}

fn win_line(hwnd: HWND, prefix: &str) -> String {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        let mut ext: RECT = std::mem::zeroed();
        let ext_hr = DwmGetWindowAttribute(hwnd, 9 /* DWMWA_EXTENDED_FRAME_BOUNDS */, (&mut ext as *mut RECT).cast(), std::mem::size_of::<RECT>() as u32);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let (mut lf, mut la) = (0u32, 0u8);
        let lga = GetLayeredWindowAttributes(hwnd, null_mut(), &mut la, &mut lf);
        let ac = read_accent(hwnd);
        format!(
            "{prefix} hwnd=0x{:x} pid={} cls=\"{}\" vis={} style=0x{:08x} ex=0x{:08x} LAYERED={} per_pixel_prop={} lwa_get={} lwa_alpha={} lwa_flags=0x{:x} rect=({}, {})-({}, {}) ({}x{}) ext_hr=0x{:08x} ext=({}, {})-({}, {}) wca_get={} wca_state={} (wca unsupported on some builds; see last diag-glass.log section)",
            hwnd as isize, pid_of(hwnd), cls_name(hwnd), IsWindowVisible(hwnd) != 0, style, ex,
            ex & WS_EX_LAYERED != 0, g::is_per_pixel(hwnd), lga, la, lf,
            r.left, r.top, r.right, r.bottom, r.right - r.left, r.bottom - r.top,
            ext_hr as u32, ext.left, ext.top, ext.right, ext.bottom,
            ac.ok, ac.state,
        )
    }
}

unsafe extern "system" fn list_windows(hwnd: HWND, lp: LPARAM) -> i32 {
    unsafe {
        let (out, pids) = &mut *(lp as *mut (Vec<String>, &BTreeSet<u32>));
        if pids.contains(&pid_of(hwnd)) {
            out.push(win_line(hwnd, "win"));
        }
        1
    }
}

fn push_file(lines: &mut Vec<String>, label: &str, path: &std::path::Path) {
    match std::fs::read_to_string(path) {
        Ok(s) if s.len() <= 8192 => {
            lines.push(format!("--- {label} ({}) ---", path.display()));
            lines.push(s.trim_end().to_string());
        }
        Ok(s) => lines.push(format!("--- {label} ({}): {} bytes (skipped large) ---", path.display(), s.len())),
        Err(_) => lines.push(format!("--- {label} ({}): <missing> ---", path.display())),
    }
}

pub fn run(out: Option<&str>) {
    let mut lines = vec![format!("winrust 0.9.0 port diag-report; build={} pid={} WINRUST_DIAG={:?}", g::build(), std::process::id(), std::env::var("WINRUST_DIAG").ok())];
    lines.push(format!("style={} style_debug={:?} oxid_liquid_glass={} windows_looks_following={} win_transparency={}", st::style().name(), st::style(), st::style().glass(), st::following_windows(), g::windows_transparency()));
    let gc = st::glass_cfg();
    lines.push(format!("oxid glass_cfg: liquid={} tint={} clarity={} appearance={} font={}", gc.liquid, gc.tint, gc.clarity, gc.appearance, gc.font));
    lines.push(format!("port glass: kind={} options={:?} strength={} accent_tint={} tint_color=0x{:06x} bar_opacity={} bar_glass_a={} panel_glass_a={} panel_a={}",
        g::glass().name(), g::options().iter().map(|x| x.name()).collect::<Vec<_>>(), g::strength(), g::accent_tint(), g::tint_color(st::pal().bg, st::pal().accent), st::bar_opacity(), g::bar_glass_alpha(), g::panel_glass_alpha(), g::panel_alpha()));
    for &p in &g::PARTS {
        let _s = g::scope(p);
        lines.push(format!("part {:<10} on={} eff={:?} dwm={} see_through={} own={} per_pixel_now={}", p.name(), g::part_on(p), g::effective(), g::dwm(), g::effective().see_through(), g::effective().own(), g::per_pixel_now()));
    }
    lines.push(format!("start_menu={} charms={:?} bar_opacity_file={} start81_blur_only={}", st::start_menu().label(), st::charms(), st::bar_opacity(), st::start81_personalization().blur_only));
    for f in ["winrust-glass.txt", "glass.txt", "style.txt", "start-menu.txt", "start-tiles.txt", "charms.txt", "bar-opacity.txt", "windows-looks.txt"] {
        if let Some(d) = std::env::var_os("ProgramData") {
            push_file(&mut lines, f, &std::path::PathBuf::from(&d).join("WinRust").join(f));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let dir = std::path::PathBuf::from(appdata);
        for f in ["topbar-tile-start.txt", "topbar-charms-bar.txt", "topbar-charm-switcher.txt", "topbar-shell-menus.txt", "topbar-explorer-menus.txt", "topbar-window-blur.txt"] {
            push_file(&mut lines, f, &dir.join(f));
        }
    }
    unsafe {
        for cls in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "topbar", "xwnrt_start"] {
            let hw = FindWindowW(wide(cls).as_ptr(), null());
            if !hw.is_null() { lines.push(win_line(hw, &format!("find({cls})"))); } else { lines.push(format!("find({cls}) <none>")); }
        }
    }
    let mut pids: BTreeSet<u32> = BTreeSet::new();
    unsafe { EnumWindows(Some(collect_pids), &mut pids as *mut BTreeSet<u32> as LPARAM); }
    lines.push(format!("topbar.exe pids owning windows: {:?}", pids));
    let wlines = Vec::new();
    let mut pair = (wlines, &pids);
    unsafe { EnumWindows(Some(list_windows), &mut pair as *mut _ as LPARAM); }
    lines.extend(pair.0);
    let mut glass_log_tail = Vec::new();
    for v in ["ProgramData", "LOCALAPPDATA"] {
        if let Some(d) = std::env::var_os(v) {
            let p = std::path::PathBuf::from(d).join("WinRust").join("diag-glass.log");
            if let Ok(s) = std::fs::read_to_string(p) {
                let all: Vec<&str> = s.lines().collect();
                for l in &all[all.len().saturating_sub(80)..] {
                    glass_log_tail.push(l.to_string());
                }
                break;
            }
        }
    }
    lines.push("=== recent diag-glass.log (last glass apply/per_pixel lines from shell processes) ===".into());
    lines.extend(glass_log_tail);

    let text = lines.join("\r\n") + "\r\n";
    if let Some(path) = out.filter(|p| !p.is_empty() && !p.starts_with("--")) {
        let _ = std::fs::write(path, &text);
    } else {
        println!("{text}");
    }
}