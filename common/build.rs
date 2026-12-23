fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_PGO_FLUSH");
    // tools\build.ps1 sets this on -PGO gen builds: enables the periodic profile flush
    if std::env::var_os("CARGO_PGO_FLUSH").is_some_and(|v| v == "1") {
        println!("cargo:rustc-cfg=pgo_flush");
        println!("cargo:rustc-check-cfg=cfg(pgo_flush)");
    }
}
