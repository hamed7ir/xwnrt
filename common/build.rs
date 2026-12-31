fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_PGO_FLUSH");
    println!("cargo:rustc-check-cfg=cfg(pgo_flush)");
    // Enabled on PGO-gen builds so long-running shell processes flush .profraw periodically.
    if std::env::var_os("CARGO_PGO_FLUSH").is_some_and(|v| v == "1") {
        println!("cargo:rustc-cfg=pgo_flush");
    }
}
