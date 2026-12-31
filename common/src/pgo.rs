//! Periodic PGO profile flushing for instrumented (`-C profile-generate=...`) builds.
//!
//! Shell daemons (`topbar`, `rust-explorer --desktop`, `rs-shell`, `rs.exe`) stay resident
//! until sign-out/kill, so the LLVM profiling runtime's `atexit` hook may never run.
//! When `CARGO_PGO_FLUSH=1` is set at build time, `init()` spawns a lightweight background
//! thread that calls `__llvm_profile_write_file()` every 60 seconds; normal and PGO-use
//! builds compile to a no-op and never reference the runtime symbol.

pub fn init() {
    flush_periodically();
}

#[cfg(pgo_flush)]
fn flush_periodically() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Relaxed) {
        return;
    }
    unsafe extern "C" {
        fn __llvm_profile_write_file() -> core::ffi::c_int;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        unsafe { __llvm_profile_write_file() };
    });
}

#[cfg(not(pgo_flush))]
fn flush_periodically() {}
