//! Compiles the plain-C SEH fault boundary (`src/native_fault.c`) for
//! `src/native_fault.rs`, following the `cc::Build` pattern of
//! `crates/sentinel-gpu/build.rs` (which lets the `cc` crate discover the
//! MSVC toolchain) instead of hand-rolling Visual Studio discovery here.
//!
//! The shim exists only where its consumer can: a Windows x64 MSVC target
//! with feature `t3`. On any other target, or with that
//! features off, this script links nothing and `native_fault.rs` must not
//! be compiled by the crate either. `__try`/`__except` requires MSVC, so
//! the `msvc` environment is part of the gate, not an accident of `cc`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/native_fault.c");

    let windows_x64_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let feature_on = std::env::var_os("CARGO_FEATURE_T3").is_some();
    if !windows_x64_msvc || !feature_on {
        return;
    }

    cc::Build::new()
        .file("src/native_fault.c")
        .warnings(false)
        .compile("sentinel_title_tick_native_fault");
}
