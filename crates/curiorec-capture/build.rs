//! Build the macOS ScreenCaptureKit shim. Every other platform compiles pure Rust only.

fn main() {
    println!("cargo:rerun-if-changed=src/platform/macos/sck_shim.m");
    println!("cargo:rerun-if-changed=src/platform/macos/sck_shim.h");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    cc::Build::new()
        .file("src/platform/macos/sck_shim.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .flag("-Wno-deprecated-declarations")
        // macOS 13 is the minimum for the system-audio API; the shim guards the calls itself.
        .flag("-mmacosx-version-min=12.3")
        .compile("curiorec_sck_shim");

    for framework in [
        "ScreenCaptureKit",
        "CoreMedia",
        "CoreVideo",
        "CoreGraphics",
        "AppKit",
        "Foundation",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
