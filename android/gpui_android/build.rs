//! Build script: link the Android system libraries and permute any WGSL shaders.
//!
//! The linking is the part that matters. `check` never links, so the first `build` is where
//! missing system libraries surface — exactly the risk the audio spike called out. Keep this
//! list minimal and explicit; a wrong `-l` here fails at the very end of a long build.

use std::path::PathBuf;

fn main() {
    // Only Android needs the NDK's libraries. On a host `cargo check`, say nothing.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // ANativeWindow, AChoreographer, AInputEvent, ALooper, AssetManager.
        println!("cargo:rustc-link-lib=android");
        // ALog, for the Rust `log` crate's Android backend.
        println!("cargo:rustc-link-lib=log");
        // AAudio — only if this crate builds its own output host. Milestone 4 lives in
        // `music`, not here, so comment this out until it is needed; linking a library you do
        // not use is free but misleading.
        // println!("cargo:rustc-link-lib=aaudio");

        // Vulkan is loaded by wgpu at runtime through the loader, so nothing to link here.
        // GLES fallback also loads at runtime.

        if std::env::var("CARGO_NDK_ANDROID_PLATFORM")
            .ok()
            .and_then(|p| p.parse::<u32>().ok())
            .is_some_and(|api| api < 26)
        {
            println!(
                "cargo:warning=API level below 26: AAudio does not exist and Android will not \
                 load the library on Android 7 or older"
            );
        }
    }

    permute_shaders();
}

/// Mirrors what the other GPUI backends do: WGSL is compiled to SPIR-V for Vulkan and to
/// MSL for Metal. On Android only the Vulkan path applies, but wgpu can also consume WGSL
/// at runtime, so this is a no-op until shader compile time becomes a startup cost worth
/// removing.
fn permute_shaders() {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let shader_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
    println!("cargo:rerun-if-changed={}", shader_dir.display());
    // todo!(): compile shaders/*.wgsl to SPIR-V with naga and write into out_dir, if startup
    // shader compilation on a phone turns out to be slow. Measure first: three shaders is
    // probably fine to compile at launch.
    let _ = out_dir;
}
