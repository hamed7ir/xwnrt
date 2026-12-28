//! Device diagnostics: WINRUST_DIAG=settings,switcher (or all); diagnostic kits start one channel automatically.
use std::{io::Write, path::PathBuf, sync::OnceLock};

const DIAGNOSTIC_KIT: bool = true;
static DEFAULT_CHANNEL: OnceLock<&'static str> = OnceLock::new();

pub fn enabled(channel: &str) -> bool {
    static CHANNELS: OnceLock<String> = OnceLock::new();
    let channels = CHANNELS.get_or_init(|| std::env::var("WINRUST_DIAG").unwrap_or_default().to_ascii_lowercase());
    if channels.is_empty() {
        return DIAGNOSTIC_KIT && DEFAULT_CHANNEL.get().is_some_and(|c| *c == channel);
    }
    channels.split([',', ';', ' ']).any(|c| c == "all" || c == channel)
}

fn dirs() -> Vec<PathBuf> {
    ["ProgramData", "LOCALAPPDATA", "TEMP"].iter().filter_map(|v| std::env::var_os(v)).map(|d| PathBuf::from(d).join("WinRust")).collect()
}

pub fn start(channel: &'static str) {
    start_mode(channel, false);
}

/// Starts a diagnostic channel shared by several shell processes, retaining each process's header and earlier records.
pub fn start_shared(channel: &'static str) {
    start_mode(channel, true);
}

fn start_mode(channel: &'static str, append: bool) {
    if DIAGNOSTIC_KIT { let _ = DEFAULT_CHANNEL.set(channel); }
    if !enabled(channel) { return; }
    let exe = std::env::current_exe().map_or_else(|_| "?".into(), |p| p.display().to_string());
    let header = format!("--- diag-{channel} pid={} exe={exe}\r\n", std::process::id());
    for d in dirs() {
        let _ = std::fs::create_dir_all(&d);
        let path = d.join(format!("diag-{channel}.log"));
        let written = if append {
            std::fs::OpenOptions::new().create(true).append(true).open(path)
                .and_then(|mut f| f.write_all(header.as_bytes()))
        } else {
            std::fs::write(path, &header)
        };
        if written.is_ok() { return; }
    }
}

const MAX_DIAG_LOG: u64 = 512 * 1024;

fn diag_log_full(len: u64, max: u64) -> bool { len >= max }

/// Appends one record, starting the file over once it has grown past `max` so long-running shell processes never
/// fill the Surface eMMC with unbounded diag-*.log files.
fn append_capped_to(path: &std::path::Path, bytes: &[u8], max: u64) -> std::io::Result<()> {
    let full = std::fs::metadata(path).map(|m| diag_log_full(m.len(), max)).unwrap_or(false);
    let mut f = if full {
        std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(path)?
    } else {
        std::fs::OpenOptions::new().create(true).append(true).open(path)?
    };
    f.write_all(bytes)
}

pub fn log(channel: &str, text: &str) {
    if !enabled(channel) { return; }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let line = format!("{ms} {text}\r\n");
    for d in dirs() {
        let _ = std::fs::create_dir_all(&d);
        if append_capped_to(&d.join(format!("diag-{channel}.log")), line.as_bytes(), MAX_DIAG_LOG).is_ok() { return; }
    }
}

pub fn message_name(msg: u32) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let name = match msg {
        WM_PAINT => "WM_PAINT",
        WM_NCPAINT => "WM_NCPAINT",
        WM_NCACTIVATE => "WM_NCACTIVATE",
        WM_PRINTCLIENT => "WM_PRINTCLIENT",
        WM_SETTINGCHANGE => "WM_SETTINGCHANGE",
        WM_STYLECHANGED => "WM_STYLECHANGED",
        WM_DWMCOMPOSITIONCHANGED => "WM_DWMCOMPOSITIONCHANGED",
        WM_MOUSEMOVE => "WM_MOUSEMOVE",
        WM_NCMOUSEMOVE => "WM_NCMOUSEMOVE",
        WM_SETTEXT => "WM_SETTEXT",
        _ => "message",
    };
    format!("{name}(0x{msg:04X})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_logs_reset_at_the_size_cap() {
        assert!(!diag_log_full(MAX_DIAG_LOG - 1, MAX_DIAG_LOG));
        assert!(diag_log_full(MAX_DIAG_LOG, MAX_DIAG_LOG));
        let dir = std::env::temp_dir().join(format!("winrust-diag-cap-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("diag-test.log");
        let _ = std::fs::remove_file(&p);
        append_capped_to(&p, b"abc", 10).unwrap();
        append_capped_to(&p, b"defgh", 10).unwrap(); // 8 bytes: under the cap, appended
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefgh");
        append_capped_to(&p, b"ijkl", 10).unwrap(); // 12 bytes >= 10: still appended (checked before write)
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghijkl");
        append_capped_to(&p, b"xy", 10).unwrap(); // now over the cap: file starts over with this line
        assert_eq!(std::fs::read(&p).unwrap(), b"xy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
