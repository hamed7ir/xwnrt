//! Desktop minimize/recovery evidence, appended to %APPDATA%\WinRust\desktop-trace.log.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{env, fs::{self, OpenOptions}, io::Write, path::PathBuf};
use windows_sys::Win32::{Foundation::{HWND, RECT}, UI::WindowsAndMessaging::*};

/// Records the desktop window's actual state and the command/source bits visible to its wndproc.
/// Win32 does not expose a sender HWND for PostMessage; the low lParam nibble distinguishes a
/// system-menu command (0), accelerator (1) and mouse (2), and is marked unknown otherwise.
pub(crate) unsafe fn event(h: HWND, name: &str, wp: usize, lp: isize) {
    let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
    let exstyle = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetWindowRect(h, &mut r);
    let mut plc: WINDOWPLACEMENT = std::mem::zeroed();
    plc.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    GetWindowPlacement(h, &mut plc);
    let source = match lp & 0xf {
        0 => "system",
        1 => "accelerator",
        2 => "mouse",
        _ => "unknown",
    };
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let fg = GetForegroundWindow();
    let line = format!(
        "{ms} pid={} hwnd={:#x} event={name} wp={wp:#x} lp={lp:#x} cmd={:#x} source={source} iconic={} visible={} style={style:#010x} exstyle={exstyle:#010x} rect={},{},{},{} placement_cmd={} flags={:#x} fg={:#x}\n",
        std::process::id(), h as usize, wp & !3usize, IsIconic(h), IsWindowVisible(h),
        r.left, r.top, r.right, r.bottom, plc.showCmd, plc.flags, fg as usize
    );
    if let Some(dir) = env::var_os("APPDATA") {
        let dir = PathBuf::from(dir).join("WinRust");
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(dir.join("desktop-trace.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}
