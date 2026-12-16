//! JNI entry points for the Android bridge.
//!
//! This module contains the actual `#[no_mangle]` exports that Kotlin calls through
//! `System.loadLibrary("gpui_android")`. Each function corresponds to a `private external fun`
//! in either `SonoraBridge.kt` or `MainActivity.kt`.
//!
//! # Threading
//!
//! All of these functions are called on the Android UI thread (the main thread); none of the
//! state below is touched from a worker thread.
//!
//! # Design
//!
//! The platform is held as a `Weak` reference registered after GPUI's `Rc` allocation exists.
//! The window is registered by pointer only after it has been boxed, so moving the `Box` into
//! GPUI cannot invalidate the pointer. A surface that arrives before the window exists is
//! retained and handed to the window at registration.

use jni::objects::{JClass, JString};
use jni::sys::{JNIEnv, jboolean, jfloat, jint, jlong, jobject, jstring};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gpui::{AppLifecyclePhase, TouchPhase};
use ndk::native_window::NativeWindow;

// Thread-local storage for platform and window instances.
thread_local! {
    static PLATFORM: RefCell<Option<Weak<crate::platform::AndroidPlatform>>> = RefCell::new(None);
    static WINDOW_PTR: RefCell<Option<*mut crate::window::AndroidWindow>> = RefCell::new(None);
    /// A `Surface` can be created before GPUI opens its window. Hold the owned native-window
    /// reference until `register_window`, rather than dropping it on the floor.
    static PENDING_SURFACE: RefCell<Option<NativeWindow>> = RefCell::new(None);
}

/// Register the platform after its final `Rc` allocation exists.
pub(crate) fn register_platform(platform: &Rc<crate::platform::AndroidPlatform>) {
    PLATFORM.with(|p| {
        *p.borrow_mut() = Some(Rc::downgrade(platform));
    });
}

/// Register the window pointer. Must be called after the window is boxed and before the box is
/// coerced, so the address is the final heap address.
pub(crate) fn register_window(window: *mut crate::window::AndroidWindow) {
    WINDOW_PTR.with(|w| {
        *w.borrow_mut() = Some(window);
    });

    let pending = PENDING_SURFACE.with(|p| p.borrow_mut().take());
    if let Some(surface) = pending {
        // SAFETY: Caller upholds that `window` points at a live `AndroidWindow`; this runs on
        // the UI thread, the same thread that owns it.
        unsafe { (*window).handle_surface_created(surface) };
    }
}

/// Clear the window slot only if it still points at this window.
pub(crate) fn unregister_window(window: *mut crate::window::AndroidWindow) {
    WINDOW_PTR.with(|w| {
        let mut guard = w.borrow_mut();
        if guard.as_ref() == Some(&window) {
            *guard = None;
        }
    });
}

/// Unregister both platform and window.
pub fn unregister_all() {
    PLATFORM.with(|p| p.borrow_mut().take());
    WINDOW_PTR.with(|w| w.borrow_mut().take());
    PENDING_SURFACE.with(|p| p.borrow_mut().take());
}

/// Helper to access the platform.
fn with_platform<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&crate::platform::AndroidPlatform) -> R,
{
    PLATFORM.with(|p| {
        let platform = p.borrow().as_ref()?.upgrade()?;
        Some(f(&platform))
    })
}

/// Helper to access the window mutably.
fn with_window_mut<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut crate::window::AndroidWindow) -> R,
{
    WINDOW_PTR.with(|w| {
        let mut guard = w.borrow_mut();
        guard.as_mut().map(|ptr| {
            // SAFETY: The pointer is registered from a live heap allocation and only used on
            // the UI thread. `unregister_window` runs from `Drop` before the allocation dies.
            unsafe { f(&mut **ptr) }
        })
    })
}

/// Convert a Java `Surface` into an owned native-window reference.
///
/// # Safety
/// `raw_env` and `surface` must be the arguments of the current JNI call on the UI thread.
unsafe fn native_window_from_surface(
    raw_env: *mut JNIEnv,
    surface: jobject,
) -> Option<NativeWindow> {
    if raw_env.is_null() || surface.is_null() {
        return None;
    }

    // SAFETY: `ANativeWindow_fromSurface` returns a new reference (owned by us) or null.
    let ptr =
        std::ptr::NonNull::new(unsafe { ndk_sys::ANativeWindow_fromSurface(raw_env, surface) })?;
    // SAFETY: `from_ptr` takes ownership of the reference acquired above.
    Some(unsafe { NativeWindow::from_ptr(ptr) })
}

/// Called from `MainActivity.onCreate` to hand us the JavaVM, Activity, and bridge.
///
/// Starting GPUI here runs the launch callback synchronously on the UI thread, then returns
/// into Java. Android owns the loop from then on: Kotlin's `Handler` drains foreground tasks
/// and its `Choreographer` post requests frames.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeInit(
    mut unowned_env: jni022::EnvUnowned,
    _class: jni022::objects::JObject,
    bridge: jni022::objects::JObject,
    context: jni022::objects::JObject,
) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("gpui-android"),
    );

    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "<unknown>".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic>");
        log::error!(
            "Rust panic at {location}: {message}\n{}",
            std::backtrace::Backtrace::force_capture()
        );
    }));

    unowned_env
        .with_env(|env| rustls_platform_verifier::android::init_with_env(env, context))
        .resolve::<jni022::errors::ThrowRuntimeExAndDefault>();

    // SAFETY: the raw pointers are the current JNI call's arguments on the UI thread.
    let mut env = unsafe { jni::JNIEnv::from_raw(unowned_env.as_raw() as *mut jni::sys::JNIEnv) }
        .expect("invalid JNIEnv");
    let bridge_raw = unsafe { jni::objects::JObject::from_raw(bridge.as_raw()) };
    if let Err(error) = crate::java::init(&mut env, &bridge_raw) {
        log::error!("failed to cache the Java bridge: {error}");
    }

    std::panic::catch_unwind(crate::demo::run).unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        log::error!("GPUI startup panicked: {message}");
    });
}

/// Called by `SonoraMedia`'s `MediaSession` for play, pause, skip and seek.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraMedia_nativeMediaCommand(
    _env: JNIEnv,
    _class: JClass,
    action: jint,
    position_ms: jlong,
) {
    #[cfg(feature = "sonora")]
    {
        use std::time::Duration;

        use state::MediaCommand;

        let command = match action {
            0 => MediaCommand::Play,
            1 => MediaCommand::Pause,
            2 => MediaCommand::Toggle,
            3 => MediaCommand::Next,
            4 => MediaCommand::Previous,
            5 => MediaCommand::Seek(Duration::from_millis(position_ms.max(0) as u64)),
            _ => return,
        };
        state::media_command(command);
    }
}

/// Called from `SonoraBridge.showKeyboard` (posted after the current frame) to seed the
/// hidden editor with the focused field's text. Returns false when nothing is focused.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeSeedTextInput(
    _env: JNIEnv,
    _class: jobject,
) -> jboolean {
    with_window_mut(|window| match window.input_text_state() {
        Some((text, start, end)) => {
            crate::java::show_text_input(&text, start, end);
            1
        }
        None => 0,
    })
    .unwrap_or(0)
}

/// Called from `SonoraBridge.surfaceCreated` — new Surface ready for rendering.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeSurfaceCreated(
    raw_env: *mut JNIEnv,
    _class: jobject,
    surface: jobject,
) {
    // SAFETY: These are the current JNI call's arguments on the UI thread.
    let Some(native_window) = (unsafe { native_window_from_surface(raw_env, surface) }) else {
        log::warn!("surfaceCreated: no ANativeWindow for the Java Surface");
        return;
    };

    let mut pending = Some(native_window);
    with_window_mut(|window| {
        if let Some(surface) = pending.take() {
            window.handle_surface_created(surface);
        }
    });

    if let Some(surface) = pending {
        PENDING_SURFACE.with(|p| *p.borrow_mut() = Some(surface));
    }
}

/// Called from `SonoraBridge.surfaceChanged` — surface size or format changed.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeSurfaceChanged(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    _surface: jobject,
    width: jint,
    height: jint,
    density: jfloat,
) {
    let width = width.max(0) as u32;
    let height = height.max(0) as u32;
    let density = density as f32;

    with_platform(|platform| {
        platform.update_display_density(density);
        platform.update_display_size(width, height);
    });
    with_window_mut(|window| {
        window.handle_surface_changed(width, height, density);
    });
}

/// Called from `SonoraBridge.surfaceDestroyed` — surface gone (rotation/background).
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeSurfaceDestroyed(
    _raw_env: *mut JNIEnv,
    _class: jobject,
) {
    PENDING_SURFACE.with(|p| p.borrow_mut().take());
    with_window_mut(|window| {
        window.handle_surface_destroyed();
    });
}

/// Called from `SonoraBridge.onApplyWindowInsets` — new insets available.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeInsets(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    l: jfloat,
    t: jfloat,
    r: jfloat,
    b: jfloat,
    ime_bottom: jfloat,
) {
    with_window_mut(|window| {
        window.set_insets_px(l, t, r, b, ime_bottom);
    });
}

/// Called from `SonoraBridge`'s touch listener for every pointer sample.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeTouch(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    pointer_id: jlong,
    phase: jint,
    x: jfloat,
    y: jfloat,
    force: jfloat,
) -> jboolean {
    let phase = match phase {
        0 => TouchPhase::Started,
        1 => TouchPhase::Moved,
        2 => TouchPhase::Ended,
        3 => TouchPhase::Cancelled,
        _ => return false as jboolean,
    };
    with_window_mut(|window| window.handle_touch(pointer_id, phase, x, y, force))
        .unwrap_or(false) as jboolean
}

/// Called from `SonoraBridge` when a touch is held long enough to mean a right click.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeRightClick(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    x: jfloat,
    y: jfloat,
) {
    with_window_mut(|window| {
        window.handle_right_click(x, y);
    });
}

/// Called from `SonoraBridge`'s generic-motion listener for wheel and thumbstick scrolls.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeScroll(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    x: jfloat,
    y: jfloat,
    dx: jfloat,
    dy: jfloat,
) {
    with_window_mut(|window| {
        window.handle_scroll(x, y, dx, dy);
    });
}

/// Called from `SonoraBridge`'s text watcher after the hidden editor changes.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeTextChanged(
    raw_env: *mut JNIEnv,
    _class: jobject,
    text: jstring,
    start: jint,
    end: jint,
) {
    let mut env = unsafe { jni::JNIEnv::from_raw(raw_env) }.expect("invalid JNIEnv");
    let text = unsafe { JString::from_raw(text) };
    let text = match env.get_string(&text) {
        Ok(text) => String::from(text),
        Err(error) => {
            log::warn!("cannot decode the IME text: {error}");
            return;
        }
    };
    with_window_mut(|window| {
        window.handle_text_changed(text, start.max(0) as usize, end.max(0) as usize);
    });
}

/// Called for the small set of keys the keyboard does not deliver as text.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeKey(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    key: jint,
) {
    with_window_mut(|window| {
        window.handle_key(key as u8);
    });
}

/// Called from `MainActivity` lifecycle callbacks.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeOnLifecycle(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    phase: jint,
) {
    with_platform(|platform| {
        let phase = match phase {
            0 => AppLifecyclePhase::Active,
            1 => AppLifecyclePhase::Inactive,
            2 => AppLifecyclePhase::Background,
            3 => AppLifecyclePhase::Foreground,
            4 => AppLifecyclePhase::Disconnected,
            _ => return,
        };
        platform.handle_lifecycle(phase);
    });
}

/// Called from `MainActivity`'s back callback — user pressed the system back
/// button or edge gesture. Answers whether the app handled it; unhandled
/// means the root, where Kotlin's two-press exit takes over.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeOnBack(
    _raw_env: *mut JNIEnv,
    _class: jobject,
) -> jboolean {
    with_window_mut(|window| window.handle_back()).unwrap_or(false) as jboolean
}

/// Called from `MainActivity.onTrimMemory` — Android requesting memory free.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeOnTrimMemory(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    level: jint,
) {
    with_platform(|platform| {
        use crate::lifecycle::TrimLevel;
        let trim_level = TrimLevel::from_android(level);
        if trim_level.should_notify_gpui() {
            platform.handle_memory_warning();
        }
    });
}

/// Called from `MainActivity.onConfigurationChanged` — density/night mode/refresh changed.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeOnConfigurationChanged(
    _raw_env: *mut JNIEnv,
    _class: jobject,
    density: jfloat,
    night: jint,
    refresh: jfloat,
) {
    let density = density as f32;
    let refresh = refresh as f32;
    // 2 for night, 1 for day, anything else where the system does not say.
    let night = match night {
        2 => Some(true),
        1 => Some(false),
        _ => None,
    };

    with_platform(|platform| {
        platform.update_display_metrics(density, refresh);
        platform.update_night_mode(night);
    });
    with_window_mut(|window| {
        window.update_configuration(density, refresh, night);
    });
}

/// Called from `SonoraBridge.postDrain` — run foreground tasks queued for the UI thread.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeDrainMainThread(
    _raw_env: *mut JNIEnv,
    _class: jobject,
) {
    catch_panic("main-thread drain", crate::executor::drain_main_thread);
}

/// Called from `SonoraBridge.postFrame` — the `Choreographer` callback requested a frame.
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_SonoraBridge_nativeFrame(
    _raw_env: *mut JNIEnv,
    _class: jobject,
) {
    catch_panic("frame", || {
        with_window_mut(|window| {
            window.handle_frame();
        });
    });
}

fn catch_panic(label: &str, f: impl FnOnce()) {
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        let message = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        log::error!("{label} panicked: {message}");
    }
}

/// Called from `MainActivity.onDestroy` when shutting down (not config change).
#[unsafe(no_mangle)]
pub extern "C" fn Java_dev_sonora_android_MainActivity_nativeShutdown(
    _raw_env: *mut JNIEnv,
    _class: jobject,
) {
    crate::demo::shutdown();
    crate::java::shutdown();
    unregister_all();
}
