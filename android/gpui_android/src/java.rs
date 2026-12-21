//! JNI bridge to the Kotlin shims in `android/app/src/main/kotlin`.
//!
//! Everything the platform layer needs but cannot do from C lives here: the UI-thread wake,
//! insets, IME, dialogs, clipboard, Activity finishing, and the `DisplayMetrics`.
//!
//! The Kotlin side is deliberately thin — see `SonoraBridge.kt`. It exists so that GPUI code
//! never has to construct a `jclass` lookup at runtime: the Activity registers itself with a
//! global reference at startup.

use std::ffi::c_void;
use std::sync::{Mutex, Once, OnceLock};

use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};

static VM: OnceLock<JavaVM> = OnceLock::new();
static BRIDGE: Mutex<Option<GlobalRef>> = Mutex::new(None);
static ANDROID_CONTEXT: Once = Once::new();

/// Stores the `JavaVM` and a global reference to the Kotlin bridge.
///
/// Called exactly once from `MainActivity.onCreate`, before GPUI starts. The UI thread is
/// already attached, so no daemon attach is needed here.
pub fn init(env: &mut JNIEnv, bridge: &JObject) -> jni::errors::Result<()> {
    let vm = env.get_java_vm()?;
    let raw_vm = vm.get_java_vm_pointer() as *mut c_void;
    let context = env
        .call_method(bridge, "context", "()Landroid/content/Context;", &[])?
        .l()?;
    let context = env.new_global_ref(context)?;
    // ndk-context asserts that it is initialized exactly once. A quick close-and-reopen can
    // create a second Activity while this process is still alive, so reuse the first context
    // (its global ref is leaked and stays valid) instead of aborting the process on the assert.
    ANDROID_CONTEXT.call_once(|| {
        let raw_context = context.as_obj().as_raw() as *mut c_void;
        // SAFETY: the VM pointer is valid for the process, and the context global ref is leaked
        // because ndk-context stores a bare pointer for the app's lifetime.
        unsafe {
            ndk_context::initialize_android_context(raw_vm, raw_context);
        }
        std::mem::forget(context);
    });
    let _ = VM.set(vm);
    let bridge = env.new_global_ref(bridge)?;
    *BRIDGE.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge);
    Ok(())
}

/// Coalesced wake: Kotlin posts one main-thread drain no matter how many tasks arrived.
pub fn post_drain() {
    call_bridge("postDrain");
}

/// Coalesced `Choreographer` frame post.
pub fn post_frame() {
    call_bridge("postFrame");
}

/// The app's private files directory, for the state database and configuration.
pub fn files_dir() -> Option<String> {
    bridge_string("filesDir")
}

/// The app's private cache directory, for artwork and other disposable data.
pub fn cache_dir() -> Option<String> {
    bridge_string("cacheDir")
}

/// The system's night mode at startup, from `Configuration.uiMode`:
/// `Some(true)` for night, `Some(false)` for day, and `None` when the
/// system does not say, as Horizon OS may leave it undefined. Seeded into
/// the platform before GPUI starts, so a system theme resolves from the
/// device's own setting rather than a default.
pub fn night_mode() -> Option<bool> {
    match bridge_int("nightMode")? {
        2 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Whether this device is a Meta Quest, as Kotlin reads it from the build
/// identity and system features. Only there may the window carry alpha:
/// the panel compositor can show the room behind a translucent surface,
/// while on a phone the same wiring would expose the app behind Sonora.
pub fn is_quest() -> bool {
    bridge_int("isQuest") == Some(1)
}

/// Whether Android can blur what is behind the window (cross-window blur,
/// API 31+ and enabled). Where it cannot — Horizon OS may say no — the
/// window-blur setting stays hidden and a blurred ask is plain alpha.
pub fn background_blur_supported() -> bool {
    bridge_int("backgroundBlurSupported") == Some(1)
}

/// Asks Kotlin to set the window's blur-behind radius, in physical pixels;
/// zero clears it. Posted to the UI thread there.
pub fn set_background_blur(radius: i32) {
    let Some(vm) = VM.get() else {
        return;
    };
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bridge) = bridge.as_ref() else {
        return;
    };
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(_) => match vm.attach_current_thread_as_daemon() {
            Ok(env) => env,
            Err(_) => return,
        },
    };
    if let Err(error) = env.call_method(
        bridge.as_obj(),
        "setBackgroundBlur",
        "(I)V",
        &[JValue::Int(radius)],
    ) {
        log::warn!("SonoraBridge.setBackgroundBlur failed: {error}");
    }
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn bridge_int(method: &str) -> Option<i32> {
    let vm = VM.get()?;
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let bridge = bridge.as_ref()?;
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(_) => vm.attach_current_thread_as_daemon().ok()?,
    };
    let value = match env.call_method(bridge.as_obj(), method, "()I", &[]) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("SonoraBridge.{method} failed: {error}");
            return None;
        }
    };
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
        return None;
    }
    value.i().ok()
}

fn bridge_string(method: &str) -> Option<String> {
    let vm = VM.get()?;
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let bridge = bridge.as_ref()?;
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(_) => vm.attach_current_thread_as_daemon().ok()?,
    };
    let value = match env.call_method(bridge.as_obj(), method, "()Ljava/lang/String;", &[]) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("SonoraBridge.{method} failed: {error}");
            return None;
        }
    };
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
        return None;
    }
    let object = value.l().ok()?;
    let text = JString::from(object);
    env.get_string(&text).ok().map(String::from)
}

/// Seed the hidden Android editor and focus it so the IME can edit the focused field.
pub fn show_text_input(text: &str, start: usize, end: usize) {
    let Some(vm) = VM.get() else {
        return;
    };
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bridge) = bridge.as_ref() else {
        return;
    };
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(_) => match vm.attach_current_thread_as_daemon() {
            Ok(env) => env,
            Err(_) => return,
        },
    };
    let text = match env.new_string(text) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("cannot create the IME text argument: {error}");
            return;
        }
    };
    let args = [
        JValue::Object(&text),
        JValue::Int(start as i32),
        JValue::Int(end as i32),
    ];
    if let Err(error) = env.call_method(
        bridge.as_obj(),
        "beginTextInput",
        "(Ljava/lang/String;II)V",
        &args,
    ) {
        log::warn!("SonoraBridge.beginTextInput failed: {error}");
    }
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

/// Show or hide the soft keyboard.
pub fn set_ime_visible(visible: bool) {
    call_bridge(if visible {
        "showKeyboard"
    } else {
        "hideKeyboard"
    });
}

/// Publish the track on show to the Android media notification and session.
pub fn media_describe(
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    duration_ms: u64,
    cover: Option<&str>,
) {
    with_bridge(|env, bridge| {
        let mut strings = Vec::with_capacity(4);
        for value in [title, artist, album, cover] {
            let string = match value {
                Some(value) => match env.new_string(value) {
                    Ok(string) => JObject::from(string),
                    Err(error) => {
                        log::warn!("cannot create a media metadata string: {error}");
                        JObject::null()
                    }
                },
                None => JObject::null(),
            };
            strings.push(string);
        }
        let args = [
            JValue::Object(&strings[0]),
            JValue::Object(&strings[1]),
            JValue::Object(&strings[2]),
            JValue::Long(duration_ms as i64),
            JValue::Object(&strings[3]),
        ];
        if let Err(error) = env.call_method(
            bridge.as_obj(),
            "mediaDescribe",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JLjava/lang/String;)V",
            &args,
        ) {
            log::warn!("SonoraBridge.mediaDescribe failed: {error}");
        }
        clear_exception(env);
    });
}

/// Publish the transport state and position to the Android media session.
pub fn media_playback(playing: bool, stopped: bool, position_ms: u64) {
    with_bridge(|env, bridge| {
        let args = [
            JValue::Bool(u8::from(playing)),
            JValue::Bool(u8::from(stopped)),
            JValue::Long(position_ms as i64),
        ];
        if let Err(error) = env.call_method(bridge.as_obj(), "mediaPlayback", "(ZZJ)V", &args) {
            log::warn!("SonoraBridge.mediaPlayback failed: {error}");
        }
        clear_exception(env);
    });
}

fn with_bridge(mut f: impl FnMut(&mut JNIEnv, &GlobalRef)) {
    let Some(vm) = VM.get() else {
        return;
    };
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bridge) = bridge.as_ref() else {
        return;
    };
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(_) => match vm.attach_current_thread_as_daemon() {
            Ok(env) => env,
            Err(_) => return,
        },
    };
    f(&mut env, bridge);
}

fn clear_exception(env: &mut JNIEnv) {
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn bridge_string_arg(method: &str, value: &str) {
    with_bridge(|env, bridge| {
        let Ok(text) = env.new_string(value) else {
            log::warn!("cannot create a string argument for SonoraBridge.{method}");
            return;
        };
        let args = [JValue::Object(&text)];
        if let Err(error) = env.call_method(bridge.as_obj(), method, "(Ljava/lang/String;)V", &args)
        {
            log::warn!("SonoraBridge.{method} failed: {error}");
        }
        clear_exception(env);
    });
}

/// The user-visible device name (Settings device name, else the model).
pub fn device_name() -> Option<String> {
    bridge_string("deviceName")
}

/// Bring the main Activity back to the front after a browser sign-in.
pub fn bring_to_front() {
    call_bridge("bringToFront");
}

/// Open a URL in the system browser (ACTION_VIEW intent).
pub fn open_url(url: &str) {
    bridge_string_arg("openUrl", url);
}

/// Opens the sign-in WebView window; false when a shown window already holds the slot.
pub fn webview_open(
    url: &str,
    title: &str,
    script: Option<&str>,
    style: Option<&str>,
    shown: bool,
    clear: bool,
) -> bool {
    let mut opened = false;
    with_bridge(|env, bridge| {
        let mut strings = Vec::with_capacity(4);
        for value in [Some(url), Some(title), script, style] {
            let string = match value {
                Some(value) => match env.new_string(value) {
                    Ok(string) => JObject::from(string),
                    Err(error) => {
                        log::warn!("cannot create a WebView string: {error}");
                        JObject::null()
                    }
                },
                None => JObject::null(),
            };
            strings.push(string);
        }
        let args = [
            JValue::Object(&strings[0]),
            JValue::Object(&strings[1]),
            JValue::Object(&strings[2]),
            JValue::Object(&strings[3]),
            JValue::Bool(u8::from(shown)),
            JValue::Bool(u8::from(clear)),
        ];
        match env.call_method(
            bridge.as_obj(),
            "webViewOpen",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZ)Z",
            &args,
        ) {
            Ok(value) => opened = value.z().unwrap_or(false),
            Err(error) => log::warn!("SonoraBridge.webViewOpen failed: {error}"),
        }
        clear_exception(env);
    });
    opened
}

/// Whether the WebView window is gone (closed by the user, or never opened).
pub fn webview_closed() -> bool {
    let mut closed = true;
    with_bridge(|env, bridge| {
        match env.call_method(bridge.as_obj(), "webViewClosed", "()Z", &[]) {
            Ok(value) => closed = value.z().unwrap_or(true),
            Err(error) => log::warn!("SonoraBridge.webViewClosed failed: {error}"),
        }
        clear_exception(env);
    });
    closed
}

/// The host the WebView window is currently on.
pub fn webview_host() -> Option<String> {
    bridge_string("webViewHost")
}

/// The `Cookie` header the WebView store would send to `url`.
pub fn webview_cookies(url: &str) -> Option<String> {
    let mut header = None;
    with_bridge(|env, bridge| {
        let Ok(text) = env.new_string(url) else {
            return;
        };
        let args = [JValue::Object(&text)];
        match env.call_method(
            bridge.as_obj(),
            "webViewCookies",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &args,
        ) {
            Ok(value) => {
                if let Ok(object) = value.l()
                    && !object.is_null()
                {
                    header = env
                        .get_string(&JString::from(object))
                        .ok()
                        .map(String::from);
                }
            }
            Err(error) => log::warn!("SonoraBridge.webViewCookies failed: {error}"),
        }
        clear_exception(env);
    });
    header.filter(|header| !header.is_empty())
}

/// Loads `url` in the WebView window.
pub fn webview_load(url: &str) {
    bridge_string_arg("webViewLoad", url);
}

/// Runs `script` in the WebView window's current page.
pub fn webview_run(script: &str) {
    bridge_string_arg("webViewRun", script);
}

/// Closes the WebView window.
pub fn webview_close() {
    call_bridge("webViewClose");
}

/// Put text on the system clipboard.
pub fn set_clipboard(text: &str) {
    bridge_string_arg("setClipboard", text);
}

/// Send the app to the background.
pub fn move_task_to_back() {
    call_bridge("moveTaskToBack");
}

/// Finish the Activity cleanly.
pub fn finish_activity() {
    call_bridge("finishActivity");
}

fn call_bridge(method: &str) {
    let Some(vm) = VM.get() else {
        return;
    };
    let bridge = BRIDGE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bridge) = bridge.as_ref() else {
        return;
    };

    if let Ok(mut env) = vm.get_env() {
        call_method(&mut env, bridge, method);
    } else if let Ok(mut env) = vm.attach_current_thread_as_daemon() {
        call_method(&mut env, bridge, method);
    } else {
        log::warn!("could not attach to the JavaVM to call SonoraBridge.{method}");
    }
}

fn call_method(env: &mut JNIEnv, bridge: &GlobalRef, method: &str) {
    match env.call_method(bridge.as_obj(), method, "()V", &[]) {
        Ok(_) => {}
        Err(error) => log::warn!("SonoraBridge.{method} failed: {error}"),
    }
    if let Ok(true) = env.exception_check() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

/// Every audio file in the device MediaStore index, as paths Rust opens in
/// place. Empty without the READ_MEDIA_AUDIO permission (Kotlin re-asks).
pub fn media_audio_files() -> Vec<std::path::PathBuf> {
    bridge_string("mediaAudioPaths")
        .map(|paths| {
            paths
                .lines()
                .filter(|line| !line.is_empty())
                .map(std::path::PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Opens the SAF file prompt (tree, files, or create when `create_name` is set) and
/// resolves with the copied paths, `None` on cancel. Polls the bridge from a thread:
/// the picker result lands there from `onActivityResult`, and a large folder copy can
/// take a while, so the wait is generous.
pub fn prompt_paths(
    directories: bool,
    multiple: bool,
    create_name: Option<&str>,
) -> futures::channel::oneshot::Receiver<anyhow::Result<Option<Vec<std::path::PathBuf>>>> {
    let (sender, receiver) = futures::channel::oneshot::channel();
    let mode = match (create_name, directories) {
        (Some(_), _) => 2,
        (None, true) => 0,
        (None, false) => 1,
    };
    let name = create_name.map(str::to_owned);
    std::thread::spawn(move || {
        let outcome = (|| {
            if !file_prompt_start(mode, multiple, name.as_deref()) {
                anyhow::bail!("cannot launch the Android file picker");
            }
            // Thirty minutes: copying a large music folder is the slow case.
            for _ in 0..9000 {
                if let Some(result) = bridge_string("filePromptTake") {
                    if result.is_empty() {
                        return Ok(None);
                    }
                    if let Some(error) = result.strip_prefix("ERROR:") {
                        anyhow::bail!("file picker failed: {error}");
                    }
                    return Ok(Some(result.lines().map(std::path::PathBuf::from).collect()));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            anyhow::bail!("file picker timed out")
        })();
        let _ = sender.send(outcome);
    });
    receiver
}

fn file_prompt_start(mode: i32, multiple: bool, name: Option<&str>) -> bool {
    let mut started = false;
    with_bridge(|env, bridge| {
        let name = match name {
            Some(name) => match env.new_string(name) {
                Ok(text) => JObject::from(text),
                Err(_) => JObject::null(),
            },
            None => JObject::null(),
        };
        let args = [
            JValue::Int(mode),
            JValue::Bool(u8::from(multiple)),
            JValue::Object(&name),
        ];
        match env.call_method(
            bridge.as_obj(),
            "filePromptStart",
            "(IZLjava/lang/String;)Z",
            &args,
        ) {
            Ok(value) => started = value.z().unwrap_or(false),
            Err(error) => log::warn!("SonoraBridge.filePromptStart failed: {error}"),
        }
        clear_exception(env);
    });
    started
}

/// Detach the platform from Kotlin. Called on shutdown.
pub fn shutdown() {
    *BRIDGE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
