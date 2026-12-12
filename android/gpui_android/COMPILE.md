# Build integration and verification

Read this before building. This crate belongs **inside Sonora's GPUI fork**; it inherits the
workspace's edition, lints and dependencies. It does not build standalone.

As of 2026-11-15, Android check, debug native link, fourteen silent on-device unit tests, APK
packaging, installation, launch and GPUI hello-world rendering all pass. Landscape rotation and
a short background/return were verified. The user stopped a longer sleep-screen rerun and asked
that it not be repeated. See `STATUS.md` for exact evidence and remaining gaps.

## 1. Put the backend inside the fork

For the checked-in workspace this is already done. To transfer the source to another tree,
set these two paths and copy the directory contents (not a nested copy):

```bash
backend_source=/home/kakis/Downloads/z/gpui-android
gpui_root=$HOME/gpui
mkdir -p "$gpui_root/crates/gpui_android"
cp -a "$backend_source/." "$gpui_root/crates/gpui_android/"
```

This overwrites the destination backend's files; back up local backend edits first. It does
not alter desktop backend sources or fetch/upgrade the fork.

In the fork's root `Cargo.toml`, add this entry to the existing `[workspace] members` array:

```toml
"crates/gpui_android",
```

Add this complete dependency entry under `[workspace.dependencies]`:

```toml
gpui_android = { path = "crates/gpui_android" }
```

The checked-in fork uses explicit members, not `crates/*`. All inherited external dependencies
already exist: accesskit 0.24.0, raw-window-handle 0.6, uuid 1.1, smallvec, futures, anyhow, log,
libc. Do not change their versions to fix a manifest error.

GPUI **must** have `default-features = false`. Its defaults enable desktop platforms/font-kit.
The backend manifest already disables them and uses ndk 0.9's `nativewindow` / `api-level-26`
features. There is **no `looper` feature**; the looper module is always available.

## 2. Wire `gpui_platform`

Add this complete target dependency block to `crates/gpui_platform/Cargo.toml`:

```toml
[target.'cfg(target_os = "android")'.dependencies]
gpui_android.workspace = true
```

Replace only the `current_platform` function in
`crates/gpui_platform/src/gpui_platform.rs` with this complete function, preserving its other
helpers/imports:

```rust
pub fn current_platform(headless: bool) -> Rc<dyn Platform> {
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    compile_error!("this fork carries no backend for this platform yet");

    #[cfg(target_os = "android")]
    {
        gpui_android::current_platform(headless)
            .expect("failed to initialize Android platform")
    }

    #[cfg(target_os = "macos")]
    {
        Rc::new(gpui_macos::MacPlatform::new(headless))
    }

    #[cfg(target_os = "windows")]
    {
        Rc::new(
            gpui_windows::WindowsPlatform::new(headless)
                .expect("failed to initialize Windows platform"),
        )
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        gpui_linux::current_platform(headless)
    }
}
```

Use `gpui_android::current_platform`, not `AndroidPlatform::new` directly: the wrapper keeps
the platform alive behind `Rc` and registers a weak reference with the JNI bridge. The
constructor now executes on the Activity UI thread. Surface size is seeded from the platform
display and corrected by surface callbacks.

## 3. Check with the fork's actual toolchain

The fork pins Rust **1.98.1**, edition **2024**. cargo-ndk needs the versioned NDK directory,
not an `ndk-bundle` symlink.

```bash
cd "$gpui_root"
rustup target add --toolchain 1.98.1 aarch64-linux-android
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.0.13004108
cargo ndk -t arm64-v8a -P 26 check -p gpui_android -p gpui_platform
```

Capture full diagnostics rather than piping the running compiler into `head`. The corrected
backend passes this command without warnings. Errors diagnosed on the first check:

| Diagnostic | Actual fix |
|---|---|
| Invalid ndk feature | Remove `looper`; enable `nativewindow`, `api-level-26` |
| E0782 `keyboard_layout` | Return `Box<dyn PlatformKeyboardLayout>` |
| E0407 clipboard methods | Match Linux/FreeBSD and macOS `cfg` gates |
| E0437 associated `Window` | Remove `type Window = ();`: it is **not in this fork's trait** |
| E0407 `get_raw_handle` | Remove it from Android; the trait method is Windows-only |
| E0277 raw-handle traits | Implement both `HasWindowHandle` and `HasDisplayHandle` |

No `draw` or TouchEvent signature changes were needed. `draw` still takes only `&Scene`.
`update_jump_list` still returns `Task<Vec<SmallVec<[PathBuf; 2]>>>`.

Raw handles must return `Unavailable` without a live window. A temporary `RefCell` guard does
**not** keep a native pointer alive for a returned `WindowHandle<'_>`. The corrected backend
uses owned `NativeWindow` state, native replacement/release requiring `&mut`, and Android's
pointer-free `DisplayHandle::android()`.

## 4. Perform a real native link

Run from the **fork root**, selecting the backend explicitly. The Gradle project lives inside
this crate, not at a top-level `android/` directory:

```bash
cargo ndk -t arm64-v8a -P 26 \
  -o crates/gpui_android/android/app/src/main/jniLibs \
  build -p gpui_android
```

This exact **debug** command has passed and creates:

```text
crates/gpui_android/android/app/src/main/jniLibs/arm64-v8a/libgpui_android.so
```

For a future release build use the same command with `--release`. Release compilation has not
been verified in this pass. No APK packaging is implied by a successful link.

Inspect the ELF and exports:

```bash
ndk_bin=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
library=crates/gpui_android/android/app/src/main/jniLibs/arm64-v8a/libgpui_android.so
"$ndk_bin/llvm-readelf" -h -l -d "$library"
"$ndk_bin/llvm-nm" -D --defined-only "$library"
```

The current ELF is AArch64 with 16 KB-aligned LOAD segments. `llvm-nm -D --defined-only` must
list all ten `Java_dev_sonora_android_*` JNI exports. The native unit-test executable links
`libandroid` and loads successfully on hardware. Export presence does not prove that an
Activity starts GPUI or that a renderer works.

## 5. Run silent helper tests on the phone

These tests do not open audio streams or play tones. They test conversion/state helpers, not
ANativeWindow acquisition from an Activity or wgpu rendering.

From the fork root, with adb access to the intended phone:

```bash
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.0.13004108
ndk_bin=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
cargo ndk -t arm64-v8a -P 26 test -p gpui_android --lib --no-run
adb devices -l
adb_serial=M7TWEIZLYPQK49Q8

test_bin=$(find target/aarch64-linux-android/debug/deps -maxdepth 1 \
  -type f -name 'gpui_android-*' -executable -printf '%T@ %p\n' \
  | sort -n | tail -1 | cut -d' ' -f2-)
test -n "$test_bin" || exit 1
"$ndk_bin/llvm-strip" --strip-debug -o target/gpui_android_tests "$test_bin"
adb -s "$adb_serial" push target/gpui_android_tests /data/local/tmp/gpui_android_tests
adb -s "$adb_serial" shell chmod 755 /data/local/tmp/gpui_android_tests
adb -s "$adb_serial" shell /data/local/tmp/gpui_android_tests --test-threads=1
```

Set the serial to your own device if different. The recorded device run passes **14/14** tests,
including display-metric validation.
The helper executable remains at `/data/local/tmp/gpui_android_tests` for repeat runs.

## 6. Build, install and launch the APK

The Gradle wrapper is checked in at `crates/gpui_android/android/gradlew`. The verified setup
uses JDK 21 (`/home/kakis/.jdks/temurin-21.0.12`), Android SDK 35 and build-tools 35.0.0:

```bash
cd "$gpui_root/crates/gpui_android/android"
JAVA_HOME="$HOME/.jdks/temurin-21.0.12" ANDROID_HOME="$HOME/Android/Sdk" \
  ./gradlew :app:assembleDebug
adb install -r --user 0 app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.sonora.android/.MainActivity
```

`local.properties` points at the SDK. `gradle.properties` enables AndroidX. Do not replace the
working Kotlin bridge with the old skeleton notes; `SonoraBridge.kt` and `MainActivity.kt` are
the files that actually build.

Useful runtime checks (avoid repeated sleep-screen tests; the device times out quickly):

```bash
adb logcat -v time | rg "gpui-android|panicked"
adb exec-out screencap -p > /tmp/sonora.png
```

The last successful run logged `Selected GPU adapter: "Mali-G720 MC7" (Vulkan)` and
`initialized Android renderer at 1220x2712`. Missing optional Roboto variants log warnings but
do not prevent correct text rendering.

## 7. M1 acceptance

GPUI hello-world renders on the phone, and landscape rotation was verified from a screenshot.
A short background/return produced a pixel-identical frame. A 65-second rerun was stopped by
the user, who confirmed the app works and asked not to retest the sleeping-screen behavior.

Do not interpret a black screenshot taken after the display sleeps as a rendering failure.
Release builds, 16 KB-page devices and APK ZIP alignment remain unverified. No audio tests
without a new explicit request from the user.

## Building the real Sonora app

The default build launches the hello-world demo. To start Sonora's `Root` instead, enable the
`sonora` feature. Its dependencies are path dependencies into `sonora-src/`, and the fork's
`[patch.crates-io]`/`[patch."https://github.com/sonorahq/gpui"]` entries must map Sonora's git
sources back to this checkout:

```bash
export LIBCLANG_PATH=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/lib
cargo ndk -t arm64-v8a -P 26 \
  -o crates/gpui_android/android/app/src/main/jniLibs build -p gpui_android \
  --features sonora --release
```

`state` must use its `bundled-sqlite` feature on Android. `SonoraBridge.kt` supplies
`filesDir()` and `cacheDir()`; the Rust entry point sets `HOME`, `XDG_DATA_HOME`,
`XDG_CACHE_HOME` and `XDG_CONFIG_HOME` before opening the database.

