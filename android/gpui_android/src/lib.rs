//! Android platform backend for Sonora's GPUI fork.
//!
//! Milestone 1 of the Sonora-on-Android port. This crate fills the same role as
//! `gpui_linux`, `gpui_macos` and `gpui_windows`: it implements [`gpui::Platform`] and
//! [`gpui::PlatformWindow`] so that `gpui_platform::current_platform()` has an Android branch.
//!
//! # The shape of the problem
//!
//! The traits are large — 113 required methods across `Platform`, `PlatformWindow`,
//! `PlatformDisplay` and `PlatformTextSystem` — but they are not equally hard. Roughly a
//! hundred of them are one-line accessors over state the Android window already tracks.
//! The real work is:
//!
//! | Item | Why it is hard |
//! |---|---|
//! | [`surface`] | `ANativeWindow` dies on background and rotation; GPUI assumes a stable window |
//! | [`window::AndroidWindow::draw`] | wgpu surface lifetime across surface loss |
//! | [`input`] | raw `AInputEvent` → `PlatformInput::Touch`, then into the portable recognizer |
//! | [`insets`] | `WindowInsets` via JNI, with `Type.ime()` for the keyboard |
//! | [`text_system`] | no font-kit/fontconfig on Android |
//! | [`lifecycle`] | Activity callbacks → `AppLifecyclePhase` |
//!
//! # What already exists upstream, and must not be reinvented
//!
//! The fork is mobile-*shaped*: `AppLifecyclePhase`, `WindowInsets`, `on_app_lifecycle`,
//! `on_memory_warning`, `map_window`, `show_soft_keyboard`, `set_back_handler` and a portable
//! touch gesture recognizer (`gpui::gestures`) all exist already. This crate feeds them; it
//! does not replace them.
//!
//! # Threading model
//!
//! Android has one UI thread. The `ALooper` for the main thread is what GPUI's
//! `ForegroundExecutor` must post to, and it is also where `AChoreographer` callbacks arrive.
//! Rendering happens on that thread; the `BackgroundExecutor` is a plain thread pool. The JNI
//! environment is attached per thread and cached — never re-acquired inside a callback.

pub mod demo;
pub mod display;
pub mod executor;
#[cfg(feature = "sonora")]
mod android_media;
#[cfg(feature = "sonora")]
mod http;
pub mod input;
pub mod insets;
pub mod java;
pub mod jni;
pub mod lifecycle;
pub mod platform;
#[cfg(feature = "sonora")]
mod sonora_app;
pub mod surface;
pub mod text_system;
pub mod window;

pub use platform::AndroidPlatform;
pub use window::AndroidWindow;

/// Construct the single Android platform and register it with the JNI bridge.
///
/// `gpui_platform::current_platform` must call this rather than `AndroidPlatform::new`:
/// registration needs the final `Rc` allocation, not a stack value that is about to move.
pub fn current_platform(headless: bool) -> anyhow::Result<std::rc::Rc<dyn Platform>> {
    let platform = std::rc::Rc::new(AndroidPlatform::new(headless)?);
    AndroidPlatform::register_with_jni(&platform);
    Ok(platform)
}

/// Re-exported so `gpui_platform` does not need to know our module layout.
pub use gpui::{Platform, PlatformWindow};
