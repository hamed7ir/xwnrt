//! winrust-rt: a panic hook for the programs, so a crash on a tablet leaves a reason behind. It appends to
//! `%ProgramData%\WinRust\crash-<name>.log` (or `%LOCALAPPDATA%\WinRust\` when ProgramData cannot be written): the time,
//! the message and place, the exe's load address and a backtrace (raw addresses on ARM32; the PDBs kept on the build
//! machine turn `address - base` into source lines). The previous hook still runs afterwards.
use std::{io::Write, path::PathBuf};

fn dirs() -> Vec<PathBuf> {
    ["ProgramData", "LOCALAPPDATA"].iter().filter_map(|v| std::env::var_os(v)).map(|d| PathBuf::from(d).join("WinRust")).collect()
}

pub fn install(name: &'static str) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let base = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let text = format!(
            "--- {name} {} unix-time {secs}\r\nexe base 0x{base:x}\r\n{info}\r\n{}\r\n",
            env!("CARGO_PKG_VERSION"),
            std::backtrace::Backtrace::force_capture()
        );
        for d in dirs() {
            let _ = std::fs::create_dir_all(&d);
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join(format!("crash-{name}.log"))) {
                if f.write_all(text.as_bytes()).is_ok() {
                    break;
                }
            }
        }
        prev(info);
    }));
}
