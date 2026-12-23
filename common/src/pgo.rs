//! PGO profile flushing for instrumented builds (the kit's `-PGO gen` builds).
//!
//! Shell processes (topbar, the shells, the launcher) never exit on their own: they are
//! killed at sign-out, so the profiling runtime's atexit write never runs and no .profraw
//! reaches the collection folder. In an instrumented build `init` spawns a thread that
//! rewrites the profile every two minutes; the last rewrite survives the kill. The cfg is
//! set by common\build.rs when tools\build.ps1 runs with -PGO gen (CARGO_PGO_FLUSH=1), so
//! normal and profile-use builds pay nothing and never reference the runtime symbol.
pub fn init() {
    flush_periodically();
}

#[cfg(pgo_flush)]
fn flush_periodically() {
    unsafe extern "C" {
        fn __llvm_profile_write_file() -> core::ffi::c_int;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(120));
        unsafe { __llvm_profile_write_file() };
    });
}

#[cfg(not(pgo_flush))]
fn flush_periodically() {}
