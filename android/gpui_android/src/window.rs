//! `impl PlatformWindow` — 43 required, 62 defaulted.
//!
//! Read the required list and notice how much of it is accessors:
//!
//! `bounds`, `is_maximized`, `window_bounds`, `content_size`, `resize`, `scale_factor`,
//! `appearance`, `display`, `mouse_position`, `modifiers`, `capslock`, `set_input_handler`,
//! `take_input_handler`, `prompt`, `activate`, `is_active`, `visibility`, `is_hovered`,
//! `background_appearance`, `set_title`, `set_background_appearance`, `minimize`, `zoom`,
//! `toggle_fullscreen`, `is_fullscreen`, `on_*` callbacks, `get_raw_handle`, `gpu_specs`,
//! `update_ime_position`.
//!
//! Only four are the real work:
//!
//! - [`AndroidWindow::draw`] — wgpu present against a surface that may have been destroyed
//! - [`AndroidWindow::on_input`] — `AInputEvent` → `PlatformInput::Touch`
//! - [`AndroidWindow::on_request_frame`] + `schedule_frame` — `AChoreographer` pacing
//! - [`AndroidWindow::sprite_atlas`] — the glyph/atlas texture both forks share
//!
//! The 62 defaulted methods include the mobile-specific ones we *want*
//! (`insets`, `map_window`, `show_soft_keyboard`, `set_back_handler`), so overriding them is
//! opt-in rather than mandatory.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, Bounds, Capslock, GpuSpecs, Modifiers, Pixels, PlatformDisplay, PlatformInput,
    PlatformInputHandler, PlatformWindow, Point, PromptButton, PromptLevel, RequestFrameOptions,
    Size, WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowInsets, WindowVisibility,
};
use gpui_renderer_wgpu::{WgpuAtlas, WgpuContext, WgpuRenderer, WgpuSurfaceConfig};
use raw_window_handle::{
    AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle,
    RawWindowHandle, WindowHandle,
};

use crate::display::AndroidDisplay;
use crate::input::TouchRouter;
use crate::surface::SurfaceState;

/// How hard the compositor blurs behind a blurred window, in dp. In the
/// range desktop Sonora's own backdrop blur reads at.
const BLUR_BEHIND_DP: f32 = 32.;

/// A cloneable copy of the current `ANativeWindow` pointer, for `WgpuRenderer`'s
/// `HasWindowHandle + Clone + Send + Sync` bound. The pointer is owned by `SurfaceState`;
/// the renderer is always dropped or unconfigured before that reference is released.
#[derive(Clone, Debug)]
struct AndroidRawWindow {
    ptr: NonNull<c_void>,
}

// SAFETY: the raw window is only used to create and replace a wgpu surface on the UI thread.
// `SurfaceState` keeps the ANativeWindow reference alive for as long as the renderer exists.
unsafe impl Send for AndroidRawWindow {}
unsafe impl Sync for AndroidRawWindow {}

impl HasWindowHandle for AndroidRawWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(
                self.ptr,
            )))
        })
    }
}

impl HasDisplayHandle for AndroidRawWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

/// Display source for the pre-surface GPU context. Android NDK surfaces carry no display
/// pointer, so the handle is a unit value.
#[derive(Clone, Debug)]
struct AndroidDisplaySource;

impl HasDisplayHandle for AndroidDisplaySource {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

/// Read the focused handler's whole text. `text_length_utf16` is optional in GPUI's
/// `InputHandler` trait and many widgets (including Sonora's) do not implement it, so fall
/// back to a clamped maximal range; their `text_for_range` implementations clamp it.
fn read_handler_text(handler: &mut gpui::PlatformInputHandler) -> Option<(String, usize)> {
    let mut adjusted = None;
    let text = if let Some(length) = handler.text_length_utf16() {
        handler.text_for_range(0..length, &mut adjusted)?
    } else {
        handler.text_for_range(0..usize::MAX, &mut adjusted)?
    };
    let length = adjusted
        .map(|range| range.end)
        .unwrap_or_else(|| text.encode_utf16().count());
    Some((text, length))
}

pub struct AndroidWindow {
    handle: AnyWindowHandle,
    /// Owns the `ANativeWindow` pointer and its validity flag. See [`crate::surface`].
    surface: SurfaceState,
    display: AndroidDisplay,
    /// Shared GPU device/queue. The context survives surface loss; only the swapchain is
    /// rebuilt when Android destroys and recreates the native window.
    gpu_context: gpui_renderer_wgpu::GpuContext,
    atlas: Option<Arc<WgpuAtlas>>,
    renderer: RefCell<Option<WgpuRenderer>>,
    /// Set while a `Choreographer` callback is pending, so frame requests coalesce.
    frame_scheduled: Cell<bool>,
    /// Logical size, in px. Updated from the surface's pixel size and the density.
    content_size: RefCell<Size<Pixels>>,
    scale_factor: RefCell<f32>,
    visibility: RefCell<WindowVisibility>,
    active: RefCell<bool>,
    input_handler: RefCell<Option<PlatformInputHandler>>,

    on_request_frame: RefCell<Option<Box<dyn FnMut(RequestFrameOptions)>>>,
    on_input: RefCell<Option<Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>>>,
    on_resize: RefCell<Option<Box<dyn FnMut(Size<Pixels>, f32)>>>,
    on_insets_changed: RefCell<Option<Box<dyn FnMut(WindowInsets)>>>,
    on_visibility_change: RefCell<Option<Box<dyn FnMut(WindowVisibility)>>>,
    on_active_status_change: RefCell<Option<Box<dyn FnMut(bool)>>>,

    /// Android has no hover, so this stays empty; the setter exists for API completeness.
    on_hover_status_change: RefCell<Option<Box<dyn FnMut(bool)>>>,
    /// Back button handler for Android's onBackPressed
    on_back_handler: RefCell<Option<Box<dyn FnMut()>>>,

    /// Seeded from `Configuration.uiMode` and refreshed by JNI. `None`
    /// where the system does not say, as Horizon OS may leave it undefined.
    night_mode: Cell<Option<bool>>,
    on_appearance_changed: RefCell<Option<Box<dyn FnMut()>>>,

    /// Whether this device is a Quest, where a translucent panel can show
    /// the room or another panel behind Sonora. Phones stay opaque: a
    /// see-through Activity there would show the app behind it, which the
    /// window transparency setting never promised on Android.
    transparency_allowed: bool,
    /// The background appearance Sonora last asked for, kept so a rebuilt
    /// surface (rotation, background return) configures its swapchain the
    /// same way instead of falling back to opaque.
    background_appearance: Cell<WindowBackgroundAppearance>,

    /// Latest safe-area/IME insets, in logical pixels.
    insets: RefCell<WindowInsets>,

    touch: TouchRouter,
}

impl AndroidWindow {
    pub fn new(
        handle: AnyWindowHandle,
        display: AndroidDisplay,
        night_mode: Option<bool>,
    ) -> anyhow::Result<Self> {
        let density = display.scale();
        let display_size = display.bounds().size;
        log::info!("android window: initial density={density} display={display_size:?}");

        // GPUI requests the sprite atlas during window construction, before Android has
        // created the SurfaceView's surface. Create the device and atlas now, with the display
        // handle that the real surface will use later.
        let gpu_context = Rc::new(RefCell::new(None));
        let atlas = match WgpuContext::new_headless_with_display(Box::new(AndroidDisplaySource)) {
            Ok(context) => {
                let atlas = Arc::new(WgpuAtlas::from_context(&context));
                *gpu_context.borrow_mut() = Some(context);
                Some(atlas)
            }
            Err(error) => {
                log::error!("failed to initialize the Android GPU context: {error:#}");
                None
            }
        };

        Ok(Self {
            handle,
            surface: SurfaceState::pending(),
            display,
            gpu_context,
            atlas,
            renderer: RefCell::new(None),
            frame_scheduled: Cell::new(false),
            content_size: RefCell::new(display_size),
            scale_factor: RefCell::new(density),
            // A GPUI window is visible once it exists; Android may hand us a surface while the
            // Activity is still starting, so this starts as Visible and lifecycle corrects it.
            visibility: RefCell::new(WindowVisibility::Visible),
            active: RefCell::new(true),
            input_handler: RefCell::new(None),
            on_request_frame: RefCell::new(None),
            on_input: RefCell::new(None),
            on_resize: RefCell::new(None),
            on_insets_changed: RefCell::new(None),
            on_visibility_change: RefCell::new(None),
            on_active_status_change: RefCell::new(None),
            on_hover_status_change: RefCell::new(None),
            on_back_handler: RefCell::new(None),
            night_mode: Cell::new(night_mode),
            on_appearance_changed: RefCell::new(None),
            transparency_allowed: crate::java::is_quest(),
            background_appearance: Cell::new(WindowBackgroundAppearance::Opaque),
            insets: RefCell::new(WindowInsets::default()),
            touch: TouchRouter::default(),
        })
    }

    /// Apply `onConfigurationChanged`. Density changes move the logical window size even when
    /// the physical surface size does not change, so recompute it from the last surface size.
    pub fn update_configuration(&mut self, density: f32, refresh: f32, night_mode: Option<bool>) {
        log::info!(
            "android config: density={density} refresh={refresh} night={night_mode:?} surface={:?}",
            self.surface.size()
        );
        self.display.update_metrics(density, refresh);
        let appearance_changed = self.night_mode.replace(night_mode) != night_mode;
        if appearance_changed {
            // GPUI's appearance observers — Sonora's system theme among
            // them — only hear about a change through this callback.
            if let Some(callback) = self.on_appearance_changed.borrow_mut().as_mut() {
                callback();
            }
            self.schedule_frame();
        }

        let density = self.display.scale();
        *self.scale_factor.borrow_mut() = density;

        let surface_size = self.surface.size();
        let width_px = i32::from(surface_size.width).max(0) as u32;
        let height_px = i32::from(surface_size.height).max(0) as u32;
        if width_px > 0 && height_px > 0 {
            let size = Size {
                width: gpui::px(width_px as f32 / density),
                height: gpui::px(height_px as f32 / density),
            };
            *self.content_size.borrow_mut() = size;
            if let Some(callback) = self.on_resize.borrow_mut().as_mut() {
                callback(size, density);
            }
        }
    }

    /// Called from JNI on `surfaceCreated` / `surfaceChanged` / `surfaceDestroyed`, and on
    /// rotation. This is the contract that the rest of the port leans on.
    pub fn handle_surface_created(&mut self, window: ndk::native_window::NativeWindow) {
        self.surface.acquire(window);

        // A renderer only exists after the first frame. On rotation/background-return the
        // device and atlas survive in `Unconfigured`; rebuild just the wgpu surface.
        if self.renderer.borrow().is_some() {
            let replaced = self.replace_renderer_surface();
            if let Err(error) = &replaced {
                log::error!("could not rebuild the Android surface: {error:#}");
                *self.renderer.borrow_mut() = None;
            }
        }

        self.schedule_frame();
    }

    fn replace_renderer_surface(&self) -> anyhow::Result<()> {
        let Some(raw_window) = self.raw_window() else {
            anyhow::bail!("surface is not valid");
        };
        let instance = self
            .gpu_context
            .borrow()
            .as_ref()
            .map(|context| context.instance.clone())
            .ok_or_else(|| anyhow::anyhow!("GPU context is not initialized"))?;
        let config = self.surface_config();
        let mut renderer = self.renderer.borrow_mut();
        let renderer = renderer
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("renderer is not initialized"))?;
        renderer.replace_surface(&raw_window, config, &instance)
    }

    fn raw_window(&self) -> Option<AndroidRawWindow> {
        match self.surface.raw_handle().ok()? {
            RawWindowHandle::AndroidNdk(handle) => Some(AndroidRawWindow {
                ptr: handle.a_native_window,
            }),
            _ => None,
        }
    }

    fn surface_config(&self) -> WgpuSurfaceConfig {
        WgpuSurfaceConfig {
            size: self.surface.size(),
            transparent: self.wants_transparency(),
            // Triple buffering avoids blocking `get_current_texture` during transitions.
            preferred_present_mode: Some(gpui_renderer_wgpu::wgpu::PresentMode::Mailbox),
        }
    }

    /// Whether the swapchain should carry alpha: only on a Quest, and only
    /// while Sonora asks for a see-through background. Everywhere else the
    /// panel stays opaque, so a platform that ignores the alpha degrades to
    /// exactly the old look.
    fn wants_transparency(&self) -> bool {
        // Plain transparency is Quest-only, but a blurred window needs its
        // alpha on a phone too: the blur sits behind the window, and only
        // the see-through parts of Sonora's background show it.
        match self.background_appearance.get() {
            WindowBackgroundAppearance::Blurred => true,
            WindowBackgroundAppearance::Transparent => self.transparency_allowed,
            WindowBackgroundAppearance::Opaque => false,
        }
    }

    fn ensure_renderer(&self) {
        if self.renderer.borrow().is_some() {
            return;
        }
        let Some(raw_window) = self.raw_window() else {
            return;
        };

        let result = match self.atlas.clone() {
            Some(atlas) => WgpuRenderer::new_with_atlas(
                self.gpu_context.clone(),
                &raw_window,
                self.surface_config(),
                None,
                atlas,
            ),
            None => WgpuRenderer::new(
                self.gpu_context.clone(),
                &raw_window,
                self.surface_config(),
                None,
            ),
        };
        match result {
            Ok(renderer) => {
                log::info!(
                    "initialized Android renderer at {}x{}",
                    self.surface.size().width.0,
                    self.surface.size().height.0
                );
                *self.renderer.borrow_mut() = Some(renderer);
            }
            Err(error) => {
                log::error!("failed to initialize Android renderer: {error:#}");
            }
        }
    }

    /// Called from Kotlin when a posted `Choreographer` frame is due.
    pub(crate) fn handle_frame(&self) {
        self.frame_scheduled.set(false);
        self.request_frame(RequestFrameOptions::default());
    }

    pub fn handle_surface_changed(&mut self, width_px: u32, height_px: u32, density: f32) {
        let density = if density.is_finite() && density > 0.0 {
            density
        } else {
            1.0
        };
        let size = Size {
            width: gpui::px(width_px as f32 / density),
            height: gpui::px(height_px as f32 / density),
        };
        *self.content_size.borrow_mut() = size;
        *self.scale_factor.borrow_mut() = density;
        self.display.set_density(density);
        self.display.set_size_px(width_px, height_px);
        log::info!(
            "android surface: {}x{} density={density} => {:?}",
            width_px,
            height_px,
            size
        );

        // A size change dirties the swapchain, not the live ANativeWindow reference.
        self.surface.resize(width_px, height_px);
        if width_px > 0
            && height_px > 0
            && let Some(renderer) = self.renderer.borrow_mut().as_mut()
        {
            renderer.update_drawable_size(self.surface.size());
            self.surface.mark_configured();
        }

        if let Some(callback) = self.on_resize.borrow_mut().as_mut() {
            callback(size, density);
        }
        self.schedule_frame();
    }

    /// Called from JNI on `surfaceDestroyed`. Rendering must stop until the next create.
    pub fn handle_surface_destroyed(&mut self) {
        // Drop the wgpu surface while the ANativeWindow is still alive. The device, pipelines,
        // and atlas stay in `Unconfigured` so rotation does not re-upload glyphs.
        if let Some(renderer) = self.renderer.borrow_mut().as_mut() {
            renderer.unconfigure_surface();
        }
        self.surface.release();
        self.frame_scheduled.set(false);
    }

    /// Update the window insets from JNI. Called when Android reports new insets.
    pub fn set_insets(&self, insets: gpui::WindowInsets) {
        *self.insets.borrow_mut() = insets.clone();
        if let Some(callback) = self.on_insets_changed.borrow_mut().as_mut() {
            callback(insets);
        }
        self.schedule_frame();
    }

    /// Store raw physical-pixel insets from Kotlin, converting them to logical px first.
    pub fn set_insets_px(&self, left: f32, top: f32, right: f32, bottom: f32, ime_bottom: f32) {
        let density = *self.scale_factor.borrow();
        log::info!(
            "android insets: left={left} top={top} right={right} bottom={bottom} ime={ime_bottom} density={density}"
        );
        let raw = crate::insets::RawInsets {
            system_left_px: left,
            system_top_px: top,
            system_right_px: right,
            system_bottom_px: bottom,
            ime_bottom_px: ime_bottom,
        };
        self.set_insets(crate::insets::to_window_insets(raw, density));
    }

    /// Dispatch one Android pointer sample into GPUI's touch pipeline.
    /// Answers whether a listener claimed the touch drag at its start, so the
    /// Kotlin long-press timer can leave a claimed drag (a swipe, a scrubber)
    /// alone instead of cancelling it into a right click mid-gesture.
    pub fn handle_touch(
        &self,
        pointer_id: i64,
        phase: gpui::TouchPhase,
        x: f32,
        y: f32,
        force: f32,
    ) -> bool {
        let density = *self.scale_factor.borrow();
        if matches!(phase, gpui::TouchPhase::Started | gpui::TouchPhase::Ended) {
            log::info!(
                "android touch: phase={phase:?} px=({x},{y}) logical=({},{}) density={density} content={:?} insets={:?}",
                x / density,
                y / density,
                *self.content_size.borrow(),
                *self.insets.borrow(),
            );
        }
        let event = self.touch.event(
            pointer_id,
            phase,
            x,
            y,
            None,
            Some(force.clamp(0.0, 1.0)),
            density,
        );
        let mut claimed = false;
        if let Some(callback) = self.on_input.borrow_mut().as_mut() {
            claimed = callback(gpui::PlatformInput::Touch(event)).default_prevented;
            // No synthetic mouse move to park the pointer offscreen: GPUI
            // counts any MouseMove as mouse modality, so parking after each
            // sample flipped the modality back to mouse and the next
            // sample's scroll (which sets the mouse position to the pan's
            // starting point) painted hover highlights at that fixed point
            // while the list scrolled under it. Leaving the modality as
            // touch lets the ui crate suppress hover for touch centrally;
            // a real mouse move restores mouse modality on its own.
        }
        if matches!(phase, gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled) {
            self.touch.clear();
        }
        self.schedule_frame();
        claimed
    }

    /// Dispatch a right-button press and release at one point: what a long press means on
    /// touch, so every context menu the desktop opens with the right button opens here too.
    /// The release lands where the press did, which menus read as "keep open".
    pub fn handle_right_click(&self, x: f32, y: f32) {
        let density = *self.scale_factor.borrow();
        let position = gpui::point(gpui::px(x / density), gpui::px(y / density));
        if let Some(callback) = self.on_input.borrow_mut().as_mut() {
            callback(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button: gpui::MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            callback(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button: gpui::MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        }
        self.schedule_frame();
    }

    /// Dispatch one wheel or thumbstick scroll step. Kotlin has already scaled the
    /// Android scroll axes into physical pixels; positive `dy` is wheel up, which is
    /// GPUI's sign too, so the delta passes through with only the density conversion.
    pub fn handle_scroll(&self, x: f32, y: f32, dx: f32, dy: f32) {
        let density = *self.scale_factor.borrow();
        let position = gpui::point(gpui::px(x / density), gpui::px(y / density));
        if let Some(callback) = self.on_input.borrow_mut().as_mut() {
            callback(gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(gpui::point(
                    gpui::px(dx / density),
                    gpui::px(dy / density),
                )),
                modifiers: Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            }));
        }
        self.schedule_frame();
    }

    /// The focused field's text and UTF-16 selection, for seeding Android's hidden editor.
    pub fn input_text_state(&self) -> Option<(String, usize, usize)> {
        let mut handler = self.input_handler.borrow_mut();
        let handler = handler.as_mut()?;
        let (text, _) = read_handler_text(handler)?;
        let selection = handler.selected_text_range(true)?;
        Some((text, selection.range.start, selection.range.end))
    }

    /// Apply the hidden editor's edit back into GPUI's input handler.
    ///
    /// Android reports the editor's whole text, but `replace_text_in_range` implementations
    /// differ: `Input` replaces the given range, while the OTP field appends whatever text it
    /// is given. Sending the whole text would make the OTP field repeat its prefix ("6", then
    /// "667"). Instead send only the changed span, and express tail deletions as Backspace
    /// key events, which every focused field handles.
    pub fn handle_text_changed(&self, text: String, start: usize, end: usize) {
        enum Action {
            Replace(Option<std::ops::Range<usize>>, String),
            Backspaces { prefix: usize, count: usize },
            SelectionOnly,
        }

        let action = {
            let mut guard = self.input_handler.borrow_mut();
            let Some(handler) = guard.as_mut() else {
                log::info!("android text: no input handler, dropping {text:?}");
                return;
            };
            let current = read_handler_text(handler)
                .map(|(text, _)| text)
                .unwrap_or_default();
            let current_utf16: Vec<u16> = current.encode_utf16().collect();
            let new_utf16: Vec<u16> = text.encode_utf16().collect();
            log::info!("android text: native={text:?} sel={start}..{end} current={current:?}");

            if current_utf16 == new_utf16 {
                Action::SelectionOnly
            } else {
                let shortest = current_utf16.len().min(new_utf16.len());
                let mut prefix = 0;
                while prefix < shortest && current_utf16[prefix] == new_utf16[prefix] {
                    prefix += 1;
                }
                let mut suffix = 0;
                while suffix < shortest - prefix
                    && current_utf16[current_utf16.len() - 1 - suffix]
                        == new_utf16[new_utf16.len() - 1 - suffix]
                {
                    suffix += 1;
                }
                let removed = current_utf16.len() - prefix - suffix;
                let inserted = String::from_utf16(&new_utf16[prefix..new_utf16.len() - suffix])
                    .unwrap_or_default();

                if removed > 0 && inserted.is_empty() && prefix == new_utf16.len() {
                    Action::Backspaces {
                        prefix,
                        count: removed,
                    }
                } else {
                    Action::Replace(Some(prefix..prefix + removed), inserted)
                }
            }
        };

        log::info!(
            "android text: action={}",
            match &action {
                Action::Replace(range, inserted) => format!("replace {range:?} {inserted:?}"),
                Action::Backspaces { prefix, count } => format!("backspaces {prefix}..{count}"),
                Action::SelectionOnly => "selection only".to_string(),
            }
        );
        match action {
            Action::Replace(range, inserted) => {
                if let Some(handler) = self.input_handler.borrow_mut().as_mut() {
                    handler.replace_text_in_range(range, &inserted);
                }
            }
            Action::Backspaces { prefix, count } => {
                // Deleting through the handler works for normal text fields, but the OTP
                // field appends text and ignores ranges. Try the removed span first, then
                // fall back to real Backspace key events when the field did not change.
                let before = self
                    .input_handler
                    .borrow_mut()
                    .as_mut()
                    .and_then(read_handler_text)
                    .map(|(text, _)| text);
                if let Some(handler) = self.input_handler.borrow_mut().as_mut() {
                    handler.replace_text_in_range(Some(prefix..prefix + count), "");
                }
                let after = self
                    .input_handler
                    .borrow_mut()
                    .as_mut()
                    .and_then(read_handler_text)
                    .map(|(text, _)| text);
                if after == before {
                    for _ in 0..count {
                        self.handle_key(0);
                    }
                }
            }
            Action::SelectionOnly => {}
        }

        if let Some(handler) = self.input_handler.borrow_mut().as_mut() {
            handler.set_selected_text_range(start..end);
        }
        self.schedule_frame();
    }

    /// Send a small set of non-character keys the soft keyboard does not deliver as text.
    pub fn handle_key(&self, key: u8) {
        let key = match key {
            0 => "backspace",
            1 => "enter",
            2 => "escape",
            _ => return,
        };
        let input = gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        });
        if let Some(callback) = self.on_input.borrow_mut().as_mut() {
            let result = callback(input);
            log::info!("android key: synthesized {key} result={result:?}");
        }
        self.schedule_frame();
    }

    /// Handle back button press from JNI. Called when the user presses the system back button.
    /// Answers whether the app took it (closed a sheet, left fullscreen, went
    /// back a page); at the root nothing claims it and Kotlin runs its
    /// two-press exit. GPUI's `Window` exposes no `set_back_handler`, so the
    /// press travels as a committed `BackGestureEvent` the root listens for
    /// and claims with `prevent_default` only when it acted.
    pub fn handle_back(&self) -> bool {
        if let Some(callback) = self.on_back_handler.borrow_mut().as_mut() {
            callback();
            return true;
        }
        let size = *self.content_size.borrow();
        let handled = match self.on_input.borrow_mut().as_mut() {
            Some(callback) => {
                callback(gpui::PlatformInput::BackGesture(gpui::BackGestureEvent {
                    phase: gpui::BackGesturePhase::Committed,
                    start_position: gpui::point(size.width / 2., size.height / 2.),
                    progress: 1.,
                }))
                .default_prevented
            }
            None => false,
        };
        self.schedule_frame();
        handled
    }

    fn request_frame(&self, options: RequestFrameOptions) {
        if let Some(callback) = self.on_request_frame.borrow_mut().as_mut() {
            callback(options);
        }
    }
}

impl Drop for AndroidWindow {
    fn drop(&mut self) {
        crate::jni::unregister_window(self as *mut Self);
    }
}

impl raw_window_handle::HasWindowHandle for AndroidWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let raw = self.surface.raw_handle()?;
        // SAFETY: SurfaceState::Valid owns an acquired NativeWindow reference. Native
        // replacement/release requires &mut self, so the pointer cannot be released while
        // this handle borrows self. Pending/destroyed surfaces return Unavailable above.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

impl raw_window_handle::HasDisplayHandle for AndroidWindow {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        // Android's display handle contains no borrowed pointer.
        Ok(raw_window_handle::DisplayHandle::android())
    }
}

impl PlatformWindow for AndroidWindow {
    // ---- geometry ------------------------------------------------------------

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(Point::default(), *self.content_size.borrow())
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        *self.content_size.borrow()
    }

    fn resize(&mut self, _size: Size<Pixels>) {
        // The system owns geometry. Attempting to resize is meaningless; Android will call
        // back through `handle_surface_changed` when it decides the size.
    }

    fn is_maximized(&self) -> bool {
        // Full screen by definition.
        true
    }

    fn scale_factor(&self) -> f32 {
        *self.scale_factor.borrow()
    }

    // ---- appearance ----------------------------------------------------------

    fn appearance(&self) -> WindowAppearance {
        // Undefined, as Horizon OS may leave it, stands as dark: the Quest
        // shell's own look, rather than forcing the light theme.
        match self.night_mode.get() {
            Some(false) => WindowAppearance::Light,
            Some(true) | None => WindowAppearance::Dark,
        }
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        match self.background_appearance.get() {
            WindowBackgroundAppearance::Transparent if !self.transparency_allowed => {
                WindowBackgroundAppearance::Opaque
            }
            appearance => appearance,
        }
    }

    fn is_background_blur_supported(&self) -> bool {
        crate::java::background_blur_supported()
    }

    fn set_background_appearance(&self, appearance: WindowBackgroundAppearance) {
        // Sonora already draws its root background with the setting's alpha;
        // what was missing is the swapchain carrying that alpha to the
        // compositor. On a Quest the panel can then show what is behind it.
        // A blurred ask also sets the window's blur-behind radius, so the
        // compositor frosts what shows through; where cross-window blur is
        // unavailable that ask degrades to the plain alpha.
        if self.background_appearance.replace(appearance) == appearance {
            return;
        }
        let blur_radius = match appearance {
            WindowBackgroundAppearance::Blurred => {
                (BLUR_BEHIND_DP * *self.scale_factor.borrow()) as i32
            }
            _ => 0,
        };
        crate::java::set_background_blur(blur_radius);
        let transparent = self.wants_transparency();
        log::info!(
            "android background: appearance={appearance:?} quest={} transparent={transparent}",
            self.transparency_allowed
        );
        if let Some(renderer) = self.renderer.borrow_mut().as_mut() {
            renderer.update_transparency(transparent);
        }
        self.schedule_frame();
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(self.display.clone()))
    }

    // ---- input --------------------------------------------------------------

    fn mouse_position(&self) -> Point<Pixels> {
        // The fork's recognizer synthesizes mouse positions from touches; AAudio-style direct
        // querying is not meaningful with no pointer. Keep the last synthesized point.
        self.touch.last_position()
    }

    fn modifiers(&self) -> Modifiers {
        // Hardware keyboards only. The soft keyboard's modifier state arrives through the IME.
        Modifiers::default()
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn is_hovered(&self) -> bool {
        // No hover on touch. Returning false keeps hover-only UI dormant, which is what we
        // want: milestone 3 replaces those affordances anyway.
        false
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        // GPUI takes and re-sets the handler every frame to refresh its configuration. Showing
        // or hiding the IME here would make the keyboard flash; focus changes drive that
        // instead, via `text_input_state_changed`.
        *self.input_handler.borrow_mut() = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.input_handler.borrow_mut().take()
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {
        // todo!(): tell the Activity where the cursor is so the keyboard does not cover it.
        // On Android this is `InputMethodManager.updateCursorAnchorInfo`, which is fiddly and
        // is milestone 5 alongside the rest of the IME work.
    }

    // ---- the real work: drawing ---------------------------------------------

    fn draw(&self, scene: &gpui::Scene) {
        if !self.surface.is_valid() {
            // Android destroyed the surface; the next `surfaceCreated` posts a new frame.
            return;
        }

        self.ensure_renderer();
        let mut renderer = self.renderer.borrow_mut();
        let Some(renderer) = renderer.as_mut() else {
            return;
        };

        if self.surface.needs_configure() {
            renderer.update_drawable_size(self.surface.size());
            self.surface.mark_configured();
        }

        if !renderer.draw(scene) {
            log::debug!("wgpu frame did not reach the Android surface");
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn gpui::PlatformAtlas> {
        self.ensure_renderer();
        if let Some(renderer) = self.renderer.borrow().as_ref() {
            return renderer.sprite_atlas().clone();
        }
        self.atlas
            .clone()
            .expect("no GPU atlas was created for the Android window")
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        // Cleartype-style subpixel AA is meaningless on a phone held at any angle; the fork
        // already handles greyscale fallback.
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.ensure_renderer();
        self.renderer.borrow().as_ref()?.gpu_specs()
    }

    // ---- frame pacing -------------------------------------------------------

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        *self.on_request_frame.borrow_mut() = Some(callback);
    }

    fn schedule_frame(&self) {
        if self.frame_scheduled.replace(true) {
            return;
        }
        crate::java::post_frame();
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        // Lets the app request a frame from any thread; routes back to the looper.
        let handle = self.handle;
        Some(Rc::new(move || {
            crate::executor::wake_main_loop(handle);
        }))
    }

    // ---- input registration -------------------------------------------------

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>) {
        *self.on_input.borrow_mut() = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        *self.on_resize.borrow_mut() = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        *self.on_visibility_change.borrow_mut() = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        *self.on_active_status_change.borrow_mut() = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        *self.on_hover_status_change.borrow_mut() = Some(callback);
    }

    // ---- mobile specifics the fork already models ---------------------------

    fn insets(&self) -> WindowInsets {
        self.insets.borrow().clone()
    }

    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        *self.on_insets_changed.borrow_mut() = Some(callback);
    }

    fn prepare_frame(&self) -> bool {
        // Sample geometry before drawing; `draw` must then see consistent values. Returns
        // whether view caches need invalidating — true when the surface was recreated.
        self.surface.needs_configure()
    }

    fn map_window(&mut self) -> anyhow::Result<()> {
        // The surface exists by the time a window does. Nothing to map.
        Ok(())
    }

    fn show_soft_keyboard(&self) {
        crate::java::set_ime_visible(true);
    }

    fn hide_soft_keyboard(&self) {
        crate::java::set_ime_visible(false);
    }

    fn text_input_state_changed(&self, change: gpui::TextInputStateChange) {
        log::info!("android ime: state change {change:?}");
        match change {
            // Reading the handler here would re-enter `cx.update` while the window is
            // drawing, which fails. `showKeyboard` asks Kotlin to post `nativeSeedTextInput`,
            // which runs after the frame and can safely read the focused field.
            gpui::TextInputStateChange::FocusGained => crate::java::set_ime_visible(true),
            gpui::TextInputStateChange::FocusLost => crate::java::set_ime_visible(false),
            // Android's hidden editor drives these changes; pushing them back would loop.
            gpui::TextInputStateChange::SelectionChanged
            | gpui::TextInputStateChange::ContentChanged => {}
        }
    }

    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        *self.on_back_handler.borrow_mut() = Some(callback);
    }

    fn set_back_enabled(&self, _enabled: bool) {
        // Paired with set_back_handler: disable it on the root screen so back exits.
    }

    // ---- the desktop verbs that mean nothing here ---------------------------

    fn visibility(&self) -> WindowVisibility {
        *self.visibility.borrow()
    }

    fn is_active(&self) -> bool {
        *self.active.borrow()
    }

    fn activate(&self) {
        // The Activity is either resumed or it is not; we cannot raise ourselves.
    }

    fn minimize(&self) {
        crate::java::move_task_to_back();
    }

    fn zoom(&self) {
        // No maximize on a phone.
    }

    fn toggle_fullscreen(&self) {
        // Already fullscreen; immersive mode is a window-decoration concern.
    }

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn set_title(&mut self, _title: &str) {
        // No title bar. The Activity label is set in the manifest.
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        // todo!(): AlertDialog via JNI. Sonora uses this for destructive confirmations
        // (delete a playlist, remove a download), so it cannot stay unimplemented for long.
        todo!("AlertDialog from Kotlin, resolved through a oneshot")
    }

    fn on_should_close(&self, _callback: Box<dyn FnMut() -> bool>) {}

    fn on_close(&self, _callback: Box<dyn FnOnce()>) {}

    fn on_moved(&self, _callback: Box<dyn FnMut()>) {}

    fn on_display_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        *self.on_appearance_changed.borrow_mut() = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn a11y_init(&self, _callbacks: gpui::A11yCallbacks) {
        // todo!(): accesskit's Android adapter. Sonora's contributing guide requires an
        // AccessKit role and a Fluent-resolved name on every interactive element, so this is
        // the path to keeping TalkBack working — milestone 3, not an afterthought.
    }

    fn a11y_tree_update(&self, _tree_update: accesskit::TreeUpdate) {
        // todo!(): forward to the adapter, then to AccessibilityNodeInfo.
    }
}
