//! `WindowInsets` — safe areas and the keyboard.
//!
//! The fork already models this: `WindowInsets { safe_area, ime }`, with `effective()` taking
//! the max of the two so content avoids both. The doc comment names the Android source
//! precisely: `WindowInsets.systemBars() | displayCutout()` for `safe_area`, and
//! `WindowInsets.Type.ime()` for `ime`.
//!
//! Why this cannot be skipped: Sonora draws a bottom tab bar (milestone 3) and a fullscreen
//! player. Without safe-area insets the tabs sit under the gesture pill and the player's
//! controls sit under the status bar. It is the difference between "a port" and "a broken port".
//!
//! Note the API level: `WindowInsets.Type` is API 30+. Below that you read
//! `getSystemWindowInsetTop()` etc.; since our floor is 26 (cpal) but AAudio work is API 26+,
//! both paths are needed if we support Android 8–10 properly.

use gpui::{Corners, Edges, WindowInsets, px};

/// From Kotlin: the raw inset values in physical pixels, already resolved for the current
/// orientation and cutout.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawInsets {
    pub system_left_px: f32,
    pub system_top_px: f32,
    pub system_right_px: f32,
    pub system_bottom_px: f32,
    pub ime_bottom_px: f32,
}

/// Convert physical pixels to logical px. Note the direction: Android gives px, GPUI wants dp.
pub fn to_window_insets(raw: RawInsets, density: f32) -> WindowInsets {
    let d = if density > 0.0 { density } else { 1.0 };
    WindowInsets {
        safe_area: Edges {
            left: px(raw.system_left_px / d),
            top: px(raw.system_top_px / d),
            right: px(raw.system_right_px / d),
            bottom: px(raw.system_bottom_px / d),
        },
        ime: Edges {
            left: px(0.),
            // The IME only ever consumes the bottom edge; height is what matters.
            top: px(0.),
            right: px(0.),
            bottom: px(raw.ime_bottom_px / d),
        },
        corner_radii: Corners::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_insets_are_divided_by_density() {
        let insets = to_window_insets(
            RawInsets {
                system_left_px: 8.0,
                system_top_px: 96.0,
                system_right_px: 8.0,
                system_bottom_px: 48.0,
                ime_bottom_px: 800.0,
            },
            4.0,
        );
        assert_eq!(insets.safe_area.left, px(2.0));
        assert_eq!(insets.safe_area.top, px(24.0));
        assert_eq!(insets.safe_area.right, px(2.0));
        assert_eq!(insets.safe_area.bottom, px(12.0));
        assert_eq!(insets.ime.bottom, px(200.0));
        assert_eq!(insets.effective().bottom, px(200.0));
        assert_eq!(insets.effective().top, px(24.0));
    }

    #[test]
    fn hidden_ime_keeps_the_navigation_safe_area() {
        let insets = to_window_insets(
            RawInsets {
                system_bottom_px: 42.0,
                ..RawInsets::default()
            },
            2.0,
        );
        assert_eq!(insets.effective().bottom, px(21.0));
    }

    #[test]
    fn invalid_density_falls_back_to_one() {
        for density in [0.0, -1.0, f32::NAN] {
            let insets = to_window_insets(
                RawInsets {
                    system_top_px: 24.0,
                    ..RawInsets::default()
                },
                density,
            );
            assert_eq!(insets.safe_area.top, px(24.0));
        }
    }
}
