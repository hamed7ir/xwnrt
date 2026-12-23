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
    if DIAGNOSTIC_KIT { let _ = DEFAULT_CHANNEL.set(channel); }
    if !enabled(channel) { return; }
    let exe = std::env::current_exe().map_or_else(|_| "?".into(), |p| p.display().to_string());
    let header = format!("--- diag-{channel} pid={} exe={exe}\r\n", std::process::id());
    for d in dirs() {
        let _ = std::fs::create_dir_all(&d);
        if std::fs::write(d.join(format!("diag-{channel}.log")), &header).is_ok() { return; }
    }
}

pub fn log(channel: &str, text: &str) {
    if !enabled(channel) { return; }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let line = format!("{ms} {text}\r\n");
    for d in dirs() {
        let _ = std::fs::create_dir_all(&d);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join(format!("diag-{channel}.log"))) {
            if f.write_all(line.as_bytes()).is_ok() { return; }
        }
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
