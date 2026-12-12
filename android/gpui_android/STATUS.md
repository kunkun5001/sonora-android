# Android status

**Sonora runs on Android.** The debug APK launches the real `views::Root`, initializes the
state database and providers, unlocks the vault, starts the AAudio output, and renders the
Sonora home screen through wgpu/Vulkan on the Mali-G720 MC7. The earlier hello-world demo is
still available when the `sonora` feature is off. Landscape rotation and a short
background/return were verified; the user stopped a longer sleep-screen rerun and confirmed the
app works, so do not repeat that device test.

## Verified — 2026-11-15 (Sonora bring-up)

From `gpui-fork`, with the fork's local Sonora path dependencies and `sonora` feature:

```bash
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.0.13004108
export LIBCLANG_PATH=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/lib
cargo ndk -t arm64-v8a -P 26 check -p gpui_android --features sonora
cargo ndk -t arm64-v8a -P 26 \
  -o crates/gpui_android/android/app/src/main/jniLibs build -p gpui_android \
  --features sonora --release

cd crates/gpui_android/android
JAVA_HOME=$HOME/.jdks/temurin-21.0.12 ANDROID_HOME=$HOME/Android/Sdk \
  ./gradlew :app:assembleDebug
adb install -r --user 0 app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.sonora.android/.MainActivity
```

- Launch logs: `ndk-context initialized`; `music::output: output: using aaudio:-1 at 48000 Hz,
  2 channels, f32, 2048 frames (42.7 ms)`; `initialized Android renderer at 1220x2712`;
  `state::vault: vault: unlocked`.
- Screenshot shows the real home screen: “Quick picks”, two horizontal shelves, and the player
  dock. The process stays alive after startup.
- APK: about 110 MB, SHA-256
  `261ae886ea80204813231253036b32f897669d5c0ec7bac87dd6d2fa9288d01a`.

### Bring-up changes

- Optional `sonora` feature and `src/sonora_app.rs` start assets, state, router and `Root`.
- Kotlin supplies `filesDir()`/`cacheDir()`; Rust sets `HOME`/`XDG_*` before `Io::new`.
- `nativeInit` initializes `ndk-context` and installs a panic hook. Drain/frame callbacks catch
  panics instead of aborting at the JNI boundary.
- Sonora's `librespot`/`rodio` patches, Android `rquickjs-sys` bindgen dep, and the settings
  decoration-slot cfg fix are required for the app graph to compile.

### Sonora bring-up gaps

- Artwork is placeholder because GPUI uses `NullHttpClient`; a reqwest-backed client is next.
- Earlier builds logged a caught `async-task` “Task polled after completion” panic; the final
  run after the ndk-context fix had none. Keep watching the executor for repolled tasks.
- The desktop `Root` is running at phone width; M3 must add the narrow-screen shell and Android
  back/IME behavior. Media controls, SAF, Intents, clipboard, accessibility and release/16 KB
  packaging remain open.

## Verified — 2026-11-15

From `gpui-fork`, with Rust 1.98.1, NDK `28.0.13004108`, JDK 21 and the generated Gradle 8.10
wrapper:

```bash
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.0.13004108
cargo ndk -t arm64-v8a -P 26 check -p gpui_android -p gpui_platform
cargo ndk -t arm64-v8a -P 26 test -p gpui_android --lib --no-run
cargo ndk -t arm64-v8a -P 26 \
  -o crates/gpui_android/android/app/src/main/jniLibs build -p gpui_android

cd crates/gpui_android/android
JAVA_HOME=$HOME/.jdks/temurin-21.0.12 ANDROID_HOME=$HOME/Android/Sdk \
  ./gradlew :app:assembleDebug
adb install -r --user 0 app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.sonora.android/.MainActivity
```

- Cargo Android check passes; `cargo fmt --check -p gpui_android` passes.
- Fourteen native unit tests pass on the adb-connected arm64 phone.
- Debug APK builds at
  `crates/gpui_android/android/app/build/outputs/apk/debug/app-debug.apk` (about 73 MB,
  SHA-256 `48a25d442ee20b674321b4b50926eaa5f86be3957d8a2275b92a4cb28527090d` at the last
  build).
- Device screenshots show the dark GPUI view, centered “Hello, Android!” text, four colored
  squares, and “GPUI is running on Android”.
- Logcat identifies `Mali-G720 MC7` (Vulkan) and reports
  `initialized Android renderer at 1220x2712`.
- Forced landscape produced a `2712x1220` screenshot with the same scene. The rotation override
  was restored afterwards.
- A short background/return produced a pixel-identical screenshot. Rendering did not crash.
- A 65-second background rerun was aborted by the user; the device screen sleeps, and the user
  explicitly said not to retest this. Do not treat the black sleeping screenshot as a failure.

## What made rendering work

- `nativeInit` now handles the GPUI application on the Android UI thread and returns; it does
  not block in a nested looper.
- `AndroidExecutors` drains foreground work from a Kotlin `Handler`; frame requests are posted
  through `Choreographer`.
- `gpui` exposes its foreground queue on Android, and `gpui_wgpu` can create a headless
  context/atlas before `surfaceCreated`.
- The initial atlas is built from the system Roboto regular font. Missing optional Roboto
  variants only produce warnings; the rendered text is correct.
- `AndroidPlatform` supplies a software keyboard layout rather than panicking. Thermal-state
  listening and idle-sleep prevention are explicit no-ops on Android.
- `android_logger` is initialized in `nativeInit` at `Info`, so Rust errors and wgpu selection
  appear in logcat.
- Surface replacement keeps the device, adapter, renderer and atlas alive; the surface/swapchain
  alone is reconfigured on size changes.

## Known gaps

- Missing `/system/fonts/Roboto-*.ttf` variants still log warnings; font enumeration and CJK
  fallback are not implemented.
- Hardware-key mapping, IME surrounding text, clipboard, accessibility, system back wiring,
  SAF file prompts, and URL intents remain placeholders.
- `open_url`, `open_with_system`, credential storage, menus and other desktop verbs still
  contain `todo!()` bodies. They are outside the Milestone 1 render path.
- Release builds, 16 KB-page devices, and APK ZIP alignment have not been verified.
- The device sleeps quickly, so future visual checks should either wake it explicitly or rely
  on already-captured screenshots rather than repeated background timing tests.

## Next work

1. Finish font enumeration/fallback and remove noisy missing-font warnings.
2. Wire IME, hardware keys, clipboard, system back and accessibility.
3. Replace remaining desktop-only `todo!()` bodies with Android Intent/SAF implementations.
4. Verify a release build and 16 KB-page packaging before shipping.
5. Proceed to Sonora's actual views at Milestone 2; hello-world rendering itself is done.
