//! winrust-rt: a panic hook for the programs, so a crash on a tablet leaves a reason behind. It appends to
//! `%ProgramData%\WinRust\crash-<name>.log` (or `%LOCALAPPDATA%\WinRust\` when ProgramData cannot be written): the time,
//! the message and place, the exe's load address and a backtrace (raw addresses on ARM32; the PDBs kept on the build
//! machine turn `address - base` into source lines). The previous hook still runs afterwards.
//! Also installs an SEH unhandled-exception filter so native faults (delay-load failures, heap corruption, C++ runtime
//! terminations) are recorded next to Rust panics instead of vanishing silently; always chains / continues to WER.
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};
use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};

fn dirs() -> Vec<PathBuf> {
    ["ProgramData", "LOCALAPPDATA"].iter().filter_map(|v| std::env::var_os(v)).map(|d| PathBuf::from(d).join("WinRust")).collect()
}

fn write_log(name: &str, text: &str) {
    for d in dirs() {
        let _ = std::fs::create_dir_all(&d);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join(format!("crash-{name}.log"))) {
            if f.write_all(text.as_bytes()).is_ok() {
                break;
            }
        }
    }
}

static NAME: OnceLock<&'static str> = OnceLock::new();
static UEF_INSTALLED: AtomicBool = AtomicBool::new(false);
static PREV_FILTER: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn native_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    let name = NAME.get().copied().unwrap_or("unknown");
    let base = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut text = format!("--- {name} native-exception unix-time {secs}\r\nexe base 0x{base:x}\r\n");
    if !info.is_null() {
        let rec = unsafe { (*info).ExceptionRecord };
        if !rec.is_null() {
            let code = unsafe { (*rec).ExceptionCode as u32 };
            let addr = unsafe { (*rec).ExceptionAddress as usize };
            let nparams = unsafe { (*rec).NumberParameters };
            text.push_str(&format!("code 0x{code:08x} address 0x{addr:x} (offset 0x{:x}) nparams={nparams}\r\n", addr.wrapping_sub(base)));
            for i in 0..nparams.min(4) as usize {
                text.push_str(&format!("param[{i}] = 0x{:x}\r\n", unsafe { (*rec).ExceptionInformation[i] }));
            }
        }
    }
    text.push_str(&format!("{}\r\n", std::backtrace::Backtrace::force_capture()));
    write_log(name, &text);
    let prev = PREV_FILTER.load(Relaxed);
    if prev != 0 {
        let f: unsafe extern "system" fn(*const EXCEPTION_POINTERS) -> i32 = unsafe { std::mem::transmute(prev) };
        unsafe { f(info) }
    } else {
        0 // EXCEPTION_CONTINUE_SEARCH: let WER capture its report as usual
    }
}

pub fn install(name: &'static str) {
    if !UEF_INSTALLED.swap(true, Relaxed) {
        let _ = NAME.set(name);
        unsafe {
            let prev = SetUnhandledExceptionFilter(Some(native_filter));
            PREV_FILTER.store(prev.map(|f| f as usize).unwrap_or(0), Relaxed);
        }
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let base = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let text = format!(
            "--- {name} {} unix-time {secs}\r\nexe base 0x{base:x}\r\n{info}\r\n{}\r\n",
            env!("CARGO_PKG_VERSION"),
            std::backtrace::Backtrace::force_capture()
        );
        write_log(name, &text);
        prev(info);
    }));
}
