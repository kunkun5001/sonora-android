# gpui_android — Sonora's native Android GPUI backend

M1 platform crate for the **sonorahq/gpui** fork. The target is Sonora's own GPUI UI on
Android, not a reimplemented UI or a web wrapper.

**Current state:** the debug APK runs the real Sonora `Root` on a Mali-G720 device through
Vulkan: state/database init, vault unlock, providers, router, the home screen and the AAudio
output all start. The hello-world demo remains available without the `sonora` feature. See
`STATUS.md` for exact evidence and remaining gaps; read `COMPILE.md` for build/install commands.

## Architecture

- One `ComponentActivity`, one `SurfaceView`, GPUI rendering into its native window.
- The Android UI thread owns its looper. `Platform::run` starts the app and returns; Kotlin
  `Handler` drains foreground tasks and `Choreographer` drives frame callbacks.
- The wgpu device, adapter, pipelines and atlas survive surface destruction. Only the native
  surface/swapchain is replaced. Native references are owned by `NativeWindow`.
- Text uses cosmic-text with the system Roboto regular font. Optional missing Roboto variants
  currently log warnings; enumeration and CJK fallback are still open.
- Android physical touch/inset coordinates are divided by density. Density, display size,
  refresh rate and night mode flow from surface/configuration callbacks.
- Hardware keys, IME surrounding text, clipboard, accessibility, SAF and Intents remain future
  work. Audio currently comes from Sonora's cpal/AAudio backend; a direct `ndk::audio` path
  remains milestone 4 work.

## Files

```text
gpui-android/
├── COMPILE.md             build integration, APK build/install and device-test commands
├── STATUS.md              verified status and ordered remaining work
├── Cargo.toml             fork-internal cdylib + rlib, desktop GPUI features disabled
├── build.rs               Android/log link directives
├── src/
│   ├── lib.rs             modules/exports
│   ├── platform.rs        Platform implementation
│   ├── window.rs          PlatformWindow, wgpu renderer lifecycle, frame scheduling
│   ├── surface.rs         owned native-window state and swapchain dirty flag
│   ├── display.rs         metrics updated from JNI callbacks; defaults at startup
│   ├── text_system.rs     cosmic-text over system Roboto fonts
│   ├── executor.rs        Android foreground/background/timer dispatcher
│   ├── java.rs            JavaVM/JNI bridge and UI-thread callbacks
│   ├── demo.rs            hello-world view; dispatches to `sonora_app` with the feature
│   ├── sonora_app.rs      real Sonora assets/state/router/`Root` bring-up
│   ├── jni.rs             JNI exports and application startup
│   ├── input.rs           touch coordinate/action conversion and tests
│   ├── insets.rs          safe-area/IME conversion and tests
│   └── lifecycle.rs       lifecycle/trim conversion and tests
└── android/               Gradle/Kotlin app, wrapper and jniLibs output
```

The editable source copy is `gpui-android/`; the build copy is
`gpui-fork/crates/gpui_android/`. Keep source/docs synchronized. Generated libraries/APKs do not
belong in the source copy or version control.

## Verified build

Run from the **fork root**:

```bash
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.0.13004108
cargo ndk -t arm64-v8a -P 26 \
  -o crates/gpui_android/android/app/src/main/jniLibs build -p gpui_android \
  --features sonora --release

cd crates/gpui_android/android
JAVA_HOME=$HOME/.jdks/temurin-21.0.12 ANDROID_HOME=$HOME/Android/Sdk \
  ./gradlew :app:assembleDebug
adb install -r --user 0 app/build/outputs/apk/debug/app-debug.apk
```

The copied AArch64 `.so` has 16 KB-aligned ELF LOAD segments. The APK was installed and
launched on the connected phone. Release builds and 16 KB-page devices remain unverified.

## Licensing

This backend is GPL-3.0-or-later. Verbatim `COPYING`, `LICENSE-APACHE`, and Zed `NOTICE` are
included in the source and Android legal assets; see `LICENSING.md`. APK asset packaging and
the complete third-party notice audit still need verification. The fork's pre-existing deleted
per-crate licence files have not been restored or changed by this work.
