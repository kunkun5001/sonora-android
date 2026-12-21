//! `impl Platform` — 55 required methods, 22 defaulted.
//!
//! Grouped by what they actually have to do, because treating them as one list hides that
//! most are trivial:
//!
//! 1. **Executors and text** — real work, see [`crate::executor`] and [`crate::text_system`].
//! 2. **Run loop** — hand control to the ALooper; `on_finish_launching` runs there.
//! 3. **Displays** — Android exposes one display; `JNI` → `DisplayManager` for metrics.
//! 4. **Desktop-only verbs** — `hide_other_apps`, `set_menus`, `update_jump_list`,
//!    `zoom`-style window management, url-scheme registration. On Android these are no-ops or
//!    map to an Intent. They must exist; almost none of them do anything.
//! 5. **Mobile hooks** — `on_app_lifecycle`, `on_memory_warning`, `gestures`. The fork already
//!    defines these; we just have to drive them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Action, Keymap};
use gpui::{
    AnyWindowHandle, AppLifecyclePhase, BackgroundExecutor, ClipboardItem, CursorStyle,
    ForegroundExecutor, GestureTuning, Menu, MenuItem, OperatingSystem, PathPromptOptions,
    Platform, PlatformDisplay, PlatformGestures, PlatformInfo, PlatformKeyboardLayout,
    PlatformTarget, PlatformTextSystem, ThermalState, WindowAppearance, WindowParams, px,
};

use crate::display::AndroidDisplay;
use crate::executor::{self, AndroidExecutors};
use crate::text_system::AndroidTextSystem;

/// Gesture feel for Android panels and phones.
///
/// The default 8px touch slop is tuned for a fingertip resting on glass.
/// A Quest laser pointer is a hand-held ray: squeezing the trigger moves
/// the hit point by well over 8 logical px on a panel a few metres away,
/// so ordinary taps kept resolving into pans and the click was dropped.
/// 24px keeps a jittery trigger pull a tap, while an intentional list
/// drag still pans — the recognizer carries the full accumulated travel
/// into the first scroll step, so nothing is lost, it just starts later.
/// Claimed touch drags (scrubbers) bypass the slop entirely.
struct AndroidGestures;

impl PlatformGestures for AndroidGestures {
    fn tuning(&self) -> GestureTuning {
        GestureTuning {
            touch_slop: px(24.),
            multi_tap_slop: px(32.),
            ..GestureTuning::default()
        }
    }
}

struct AndroidKeyboardLayout;

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        "android.software-keyboard"
    }

    fn name(&self) -> &str {
        "Android"
    }
}

pub struct AndroidPlatform {
    executors: AndroidExecutors,
    text_system: Arc<AndroidTextSystem>,
    /// Behind a `RefCell` because GPUI hands out cloned displays and JNI updates the metrics
    /// from the UI thread without owning the platform.
    main_display: RefCell<AndroidDisplay>,
    /// The system's night mode, seeded from `Configuration.uiMode` at
    /// startup and refreshed on configuration change. `None` where the
    /// system does not say, as Horizon OS may leave it undefined.
    night_mode: Cell<Option<bool>>,
    /// The single window. Android apps are one Activity with one surface; a second window
    /// would be a second Activity, which multi-window mode would need (deferred).
    window: RefCell<Option<gpui::AnyWindowHandle>>,
    quit_callbacks: RefCell<Vec<Box<dyn FnMut() -> bool>>>,
    lifecycle_callbacks: RefCell<Vec<Box<dyn FnMut(AppLifecyclePhase)>>>,
    memory_callbacks: RefCell<Vec<Box<dyn FnMut()>>>,
}

impl AndroidPlatform {
    /// Built on the UI thread, after the Activity's `onCreate` has handed us the
    /// `Application` context and the `ANativeWindow`.
    pub fn new(_headless: bool) -> anyhow::Result<Self> {
        let executors = AndroidExecutors::new()?;

        let platform = Self {
            executors,
            text_system: Arc::new(AndroidTextSystem::new()),
            main_display: RefCell::new(AndroidDisplay::new()?),
            night_mode: Cell::new(crate::java::night_mode()),
            window: Default::default(),
            quit_callbacks: Default::default(),
            lifecycle_callbacks: Default::default(),
            memory_callbacks: Default::default(),
        };

        Ok(platform)
    }

    /// Register the platform after its final `Rc` allocation exists. Calling this from `new`
    /// would leave JNI holding a pointer to a moved value.
    pub(crate) fn register_with_jni(platform: &Rc<Self>) {
        crate::jni::register_platform(platform);
    }

    /// Called from JNI when Kotlin sees `onStart`/`onResume`/`onPause`/`onStop`/`onDestroy`.
    pub fn handle_lifecycle(&self, phase: AppLifecyclePhase) {
        for callback in self.lifecycle_callbacks.borrow_mut().iter_mut() {
            callback(phase);
        }
    }

    /// Called from JNI on `onTrimMemory`. Must not allocate if the level is `TRIM_MEMORY_RUNNING_CRITICAL`
    /// — hand it straight to GPUI, which already frees its offscreen targets when idle.
    pub fn handle_memory_warning(&self) {
        for callback in self.memory_callbacks.borrow_mut().iter_mut() {
            callback();
        }
    }

    /// Apply density and refresh rate from `onConfigurationChanged`.
    pub fn update_display_metrics(&self, density: f32, refresh: f32) -> bool {
        self.main_display
            .borrow_mut()
            .update_metrics(density, refresh)
    }

    /// Apply the density delivered with `surfaceChanged`, without guessing the refresh rate.
    pub fn update_display_density(&self, density: f32) -> bool {
        self.main_display.borrow_mut().set_density(density)
    }

    /// Apply the physical pixel size delivered with `surfaceChanged`.
    pub fn update_display_size(&self, width_px: u32, height_px: u32) -> bool {
        self.main_display
            .borrow_mut()
            .set_size_px(width_px, height_px)
    }

    /// Store the night mode from `onConfigurationChanged`.
    pub fn update_night_mode(&self, night: Option<bool>) {
        self.night_mode.set(night);
    }
}

impl Platform for AndroidPlatform {
    // ---- 1. executors and text ------------------------------------------------

    fn background_executor(&self) -> BackgroundExecutor {
        self.executors.background()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        // Posts onto the ALooper of the UI thread. Never a JNI hop per task: the looper fd
        // is written to directly and drained on the UI thread.
        self.executors.foreground()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    // ---- 2. run loop ----------------------------------------------------------

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // The Android main thread is already running an ALooper via `android_main`, so this
        // does not start a loop: it runs the closure and returns into the looper, which the
        // NativeActivity entry point blocks on.
        on_finish_launching();
        executor::run_looper(); // todo!(): ALooper_acquire + prepare/poll loop
    }

    fn quit(&self) {
        for callback in self.quit_callbacks.borrow_mut().iter_mut() {
            if !callback() {
                return;
            }
        }
        // todo!(): finish the Activity through JNI rather than exiting the process; Android
        // does not want you calling exit(), and `onDestroy` is the correct teardown point.
        todo!("finish the Activity via JNI")
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {
        // Android restarts an app by killing and relaunching it; there is no exec() we own.
        // Sonora's `restart` is used by the updater, which Android replaces with a store flow.
        todo!("schedule a relaunch through AlarmManager/PendingIntent, or no-op on mobile")
    }

    // ---- 3. activation (no window manager concept on mobile) ------------------

    fn activate(&self, _ignoring_other_apps: bool) {
        // A foreground Activity is already active. Nothing to do.
    }

    fn hide(&self) {
        // Moving to background is the system's decision, not ours.
    }

    fn hide_other_apps(&self) {
        // Not possible on Android.
    }

    fn unhide_other_apps(&self) {
        // Not possible on Android.
    }

    // ---- 4. displays ----------------------------------------------------------

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::new(self.main_display.borrow().clone())]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(self.main_display.borrow().clone()))
    }

    fn on_displays_changed(&self, _callback: Box<dyn FnMut()>) {
        // One display. A foldable or an external monitor would need DisplayManager callbacks;
        // defer until a device actually needs it.
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        *self.window.borrow()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        _options: WindowParams,
    ) -> anyhow::Result<Box<dyn gpui::PlatformWindow>> {
        // One Activity, one surface: the "window" already exists when this is called, because
        // ANativeWindow arrived with the surface. Anything about position or size in
        // `_options` is ignored — the system owns geometry.
        let display = self.main_display.borrow().clone();
        let window = Box::new(crate::window::AndroidWindow::new(
            handle,
            display,
            self.night_mode.get(),
        )?);

        // The pointer must be taken after the box allocation and before the box is coerced to
        // a trait object. Coercion moves the `Box`, not the `AndroidWindow` it points at.
        let window_ptr: *mut crate::window::AndroidWindow =
            (&*window as *const crate::window::AndroidWindow).cast_mut();
        crate::jni::register_window(window_ptr);

        let window: Box<dyn gpui::PlatformWindow> = window;
        *self.window.borrow_mut() = Some(handle);
        Ok(window)
    }

    fn window_appearance(&self) -> WindowAppearance {
        // Seeded from `Configuration.uiMode & UI_MODE_NIGHT_MASK` at
        // startup and refreshed on configuration change. Where the system
        // does not say — Horizon OS may leave it undefined — dark stands,
        // the Quest shell's own look and Sonora's default, rather than
        // forcing the light theme on a device with no light mode to pick.
        match self.night_mode.get() {
            Some(false) => WindowAppearance::Light,
            Some(true) | None => WindowAppearance::Dark,
        }
    }

    // ---- 5. urls --------------------------------------------------------------

    fn open_url(&self, url: &str) {
        crate::java::open_url(url);
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {
        // todo!(): Sonora uses this for "open with" on local files. Android delivers those as
        // Intents from the Activity, so the Activity must forward them here.
    }

    fn register_url_scheme(&self, _url: &str) -> gpui::Task<anyhow::Result<()>> {
        // Android registers schemes in the manifest, not at runtime.
        gpui::Task::ready(Ok(()))
    }

    // ---- 6. file prompts ------------------------------------------------------

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> futures::channel::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>> {
        // SAF picker via the Kotlin bridge; picked trees/files are copied into app
        // storage there, so the paths are ordinary filesystem paths the local
        // provider can scan. A tree pick is single-folder: SAF has no multi-tree.
        crate::java::prompt_paths(options.directories, options.multiple, None)
    }

    fn prompt_for_new_path(
        &self,
        _directory: &std::path::Path,
        suggested_name: Option<&str>,
    ) -> futures::channel::oneshot::Receiver<anyhow::Result<Option<PathBuf>>> {
        let receiver = crate::java::prompt_paths(false, false, Some(suggested_name.unwrap_or("sonora-export")));
        let (sender, mapped) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let outcome = futures::executor::block_on(receiver)
                .unwrap_or_else(|_| Err(anyhow::anyhow!("file prompt was dropped")))
                .map(|paths| paths.and_then(|paths| paths.into_iter().next()));
            let _ = sender.send(outcome);
        });
        mapped
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        // ACTION_OPEN_DOCUMENT cannot mix files and directories in one chooser.
        false
    }

    fn reveal_path(&self, _path: &std::path::Path) {
        // No file manager "reveal" verb on Android.
    }

    fn open_with_system(&self, path: &std::path::Path) {
        // No FileProvider is set up yet; log instead of crashing the app.
        log::warn!("open_with_system is not implemented on Android: {}", path.display());
    }

    // ---- 7. app lifecycle -----------------------------------------------------

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.quit_callbacks.borrow_mut().push(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {
        // No "reopen" concept: relaunching is a fresh process.
    }

    fn on_system_sleep(&self, _callback: Box<dyn FnMut()>) {
        // todo!(): ACTION_SCREEN_OFF broadcast, if anything needs it. Playback does not:
        // AAudio keeps running with the screen off, which we measured.
    }

    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {
        // todo!(): ACTION_SCREEN_ON, same reasoning.
    }

    // Mobile lifecycle. These are the ones that matter and the reason the fork is worth using.
    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.lifecycle_callbacks.borrow_mut().push(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.memory_callbacks.borrow_mut().push(callback);
    }

    fn gestures(&self) -> Option<Rc<dyn PlatformGestures>> {
        // GPUI's built-in recognizer still handles TouchEvents itself; this
        // only supplies Android/Quest feel constants (see AndroidGestures).
        // Native recognizers stay off: Sonora's back navigation is its own
        // action stack, not the OS back-swipe.
        Some(Rc::new(AndroidGestures))
    }

    // ---- 8. menus (desktop vocabulary, all no-ops) ----------------------------

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn update_jump_list(
        &self,
        _menus: Vec<MenuItem>,
        _entries: Vec<smallvec::SmallVec<[PathBuf; 2]>>,
    ) -> gpui::Task<Vec<smallvec::SmallVec<[PathBuf; 2]>>> {
        // No jump lists on Android; the default impl returns an empty list.
        gpui::Task::ready(Vec::new())
    }

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    // ---- 9. power -------------------------------------------------------------

    fn thermal_state(&self) -> ThermalState {
        // todo!(): PowerManager.getCurrentThermalStatus (API 29+). Sonora should drop the
        // blur and the waves shader at THERMAL_STATUS_SEVERE; a phone in a warm pocket
        // throttling on a blur shader is a real battery complaint.
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> gpui::Task<anyhow::Result<gpui::ActivityGuard>> {
        gpui::Task::ready(Ok(gpui::ActivityGuard::noop()))
    }

    // ---- 10. paths ------------------------------------------------------------

    fn app_path(&self) -> anyhow::Result<PathBuf> {
        // todo!(): context.getFilesDir(). Sonora's `dirs`-based paths must be replaced on
        // Android; `dirs` returns None for most of its functions here.
        todo!("context.getFilesDir() via JNI")
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> anyhow::Result<PathBuf> {
        // Android cannot execute a binary from the app's data dir without an exec hack.
        // Anything Sonora spawns as a process (widevine CDM host, yt-dlp-ish helpers) is
        // milestone 7's problem.
        anyhow::bail!("no auxiliary executables on Android")
    }

    // ---- 11. cursor (invisible on touch, but GPUI asks) ----------------------

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
            target: PlatformTarget::Native,
        }
    }

    fn hide_cursor_until_mouse_moves(&self) {}

    fn show_cursor(&self) {}

    fn is_cursor_visible(&self) -> bool {
        // No cursor unless a mouse is paired; assume hidden so nothing waits on hover.
        false
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        // Desktops auto-hide on mobile-style input; on Android just hide them.
        true
    }

    // ---- 12. clipboard -------------------------------------------------------

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        // Reading needs a ClipboardManager bridge call; not wired yet. Returning None
        // keeps paste a no-op instead of panicking the UI thread.
        None
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            crate::java::set_clipboard(&text);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        // Android has no X11-style primary selection. Clipboard is the only one.
        self.read_from_clipboard()
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, item: ClipboardItem) {
        self.write_to_clipboard(item)
    }

    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _item: ClipboardItem) {}

    // ---- 13. credentials ----------------------------------------------------

    fn write_credentials(
        &self,
        _url: &str,
        _username: &str,
        _password: &[u8],
    ) -> gpui::Task<anyhow::Result<()>> {
        // Android has no keychain behind this backend. Saying so lets the caller fall back
        // to its key file; pretending to store the vault's master key would seal every
        // download under a key the next launch cannot find. The wording is the sign
        // `state::vault` recognises as having no keychain to ask.
        gpui::Task::ready(Err(anyhow::anyhow!("no keychain on this platform")))
    }

    fn read_credentials(
        &self,
        _url: &str,
    ) -> gpui::Task<anyhow::Result<Option<(String, Vec<u8>)>>> {
        gpui::Task::ready(Err(anyhow::anyhow!("no keychain on this platform")))
    }

    fn delete_credentials(&self, _url: &str) -> gpui::Task<anyhow::Result<()>> {
        gpui::Task::ready(Err(anyhow::anyhow!("no keychain on this platform")))
    }

    // ---- 14. keyboard -------------------------------------------------------

    fn keyboard_layout(&self) -> Box<dyn gpui::PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn gpui::PlatformKeyboardMapper> {
        // Hardware keyboards are rare on phones; the default US-ish mapper is fine until a
        // user complains. Physical keyboards via USB-C and DeX will need this.
        Rc::new(gpui::DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {
        // todo!(): Configuration change with keyboardLayout, if hardware keys matter.
    }
}
