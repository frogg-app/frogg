#[path = "../../packages/branding/native/build.rs"]
mod branding_build;
fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    branding_build::prepare(root);
    sherpa_guard();
}

/// Builds the C++ exception guard for native local speech (`src/voice/sherpa_guard.cc`).
/// Without a C++ compiler the daemon still builds; native speech is then off and the
/// Node sidecar serves local speech.
fn sherpa_guard() {
    println!("cargo:rerun-if-changed=src/voice/sherpa_guard.cc");
    println!("cargo:rustc-check-cfg=cfg(frogg_sherpa_guard)");
    let mut build = cc::Build::new();
    build.cpp(true).file("src/voice/sherpa_guard.cc");
    if build.get_compiler().is_like_msvc() {
        // extern "C" functions may throw here; /EHsc would let the compiler drop the catch.
        build.flag("/EHs").flag("/EHc-");
    } else {
        build.flag_if_supported("-fexceptions");
    }
    match build.try_compile("frogg_sherpa_guard") {
        Ok(()) => println!("cargo:rustc-cfg=frogg_sherpa_guard"),
        Err(e) => println!("cargo:warning=native speech disabled (no C++ build): {e}"),
    }
}
