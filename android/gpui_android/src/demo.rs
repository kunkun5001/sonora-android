//! Milestone 1 spike UI.
//!
//! The real Sonora app will live in its own crate. This module exists so the Android backend
//! can prove the complete path — Activity → JNI → GPUI → wgpu → SurfaceView — with a screen
//! that needs no assets and no network.

use std::cell::RefCell;

use gpui::{
    App, ApplicationHandle, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, WindowOptions, div, prelude::*, px, rgb,
};

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

struct HelloAndroid {
    text: SharedString,
}

impl Render for HelloAndroid {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .size_full()
            .justify_center()
            .items_center()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xf5f5f5))
            .child(
                div()
                    .text_2xl()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(self.text.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().size(px(40.0)).bg(gpui::red()))
                    .child(div().size(px(40.0)).bg(gpui::green()))
                    .child(div().size(px(40.0)).bg(gpui::blue()))
                    .child(div().size(px(40.0)).bg(gpui::yellow())),
            )
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0x9ca3af))
                    .child("GPUI is running on Android"),
            )
    }
}

/// Starts the GPUI application on the Android UI thread.
///
/// `run_embedded` is the right entry point: Android owns the run loop, so `Platform::run`
/// invokes the launch callback and returns. The returned handle keeps the app alive while
/// the Activity (and its `Handler`) pumps foreground work.
pub fn run() {
    #[cfg(feature = "sonora")]
    {
        crate::sonora_app::run();
    }

    #[cfg(not(feature = "sonora"))]
    {
        let platform =
            crate::current_platform(false).expect("failed to initialize Android platform");
        let app = gpui::Application::with_platform(platform);
        let handle = app.run_embedded(|cx: &mut App| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|_| HelloAndroid {
                    text: "Hello, Android!".into(),
                })
            })
            .expect("failed to open the Android window");
            cx.activate(true);
        });

        APPLICATION.with(|slot| {
            *slot.borrow_mut() = Some(handle);
        });
    }
}

/// Drops the application and its window. Called from `nativeShutdown`.
pub fn shutdown() {
    #[cfg(feature = "sonora")]
    {
        crate::sonora_app::shutdown();
    }

    #[cfg(not(feature = "sonora"))]
    {
        APPLICATION.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}
