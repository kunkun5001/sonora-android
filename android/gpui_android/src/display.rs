//! `impl PlatformDisplay` — 4 required, 2 defaulted.
//!
//! Android has exactly one logical display for a normal app. The values come from
//! `DisplayMetrics`, which we get over JNI once at startup and refresh on configuration change.

use std::time::Duration;

use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, Size, px};

#[derive(Clone)]
pub struct AndroidDisplay {
    id: DisplayId,
    /// Physical pixel size of the display. `PlatformDisplay::bounds` converts to logical pixels.
    size: Size<Pixels>,
    /// `DisplayMetrics.density` — the dp→px factor. 2.75 on many phones, 3.0 on many flagships,
    /// 3.5 on some. Feeding dp values to GPUI without dividing by this is the single most
    /// common way to get a port that "looks zoomed in".
    density: f32,
    /// `Display.getRefreshRate()`. Feed this to GPUI so `schedule_frame` can pace.
    refresh: f32,
}

impl AndroidDisplay {
    pub fn new() -> anyhow::Result<Self> {
        // todo!(): values from JNI (see crate::java). Defaults here are a Pixel-class phone so
        // the skeleton type-checks.
        Ok(Self {
            id: DisplayId::new(1),
            size: Size {
                width: px(1080.),
                height: px(2400.),
            },
            density: 2.75,
            refresh: 120.0,
        })
    }

    pub fn scale(&self) -> f32 {
        self.density
    }

    /// Apply a density value from JNI. Returns whether the value was usable.
    ///
    /// The Kotlin side always passes `DisplayMetrics.density`, but a configuration callback
    /// can arrive with a zero while a display is being torn down. Reject it instead of
    /// poisoning every later `content_size` division.
    pub fn set_density(&mut self, density: f32) -> bool {
        if !density.is_finite() || density <= 0.0 {
            return false;
        }
        self.density = density;
        true
    }

    /// Apply a refresh rate from JNI. Returns whether the value was usable.
    pub fn set_refresh_rate(&mut self, refresh: f32) -> bool {
        if !refresh.is_finite() || refresh <= 0.0 {
            return false;
        }
        self.refresh = refresh;
        true
    }

    /// Apply a physical display size from JNI. Returns whether the size was usable.
    pub fn set_size_px(&mut self, width_px: u32, height_px: u32) -> bool {
        if width_px == 0 || height_px == 0 {
            return false;
        }
        self.size = Size {
            width: px(width_px as f32),
            height: px(height_px as f32),
        };
        true
    }

    /// Update the display metrics from JNI configuration changes.
    pub fn update_metrics(&mut self, density: f32, refresh: f32) -> bool {
        let density_changed = self.set_density(density);
        let refresh_changed = self.set_refresh_rate(refresh);
        density_changed || refresh_changed
    }
}

impl std::fmt::Debug for AndroidDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndroidDisplay")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("density", &self.density)
            .finish()
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> anyhow::Result<uuid::Uuid> {
        // A stable per-device identifier. `Settings.Secure.ANDROID_ID` is the closest Android
        // offers and is per-app-per-device, which is fine for remembering window placement.
        anyhow::bail!("uuid(): read Settings.Secure.ANDROID_ID over JNI")
    }

    fn bounds(&self) -> Bounds<Pixels> {
        // GPUI's display bounds are logical pixels, like the Windows/wayland backends.
        let size = Size {
            width: px(f32::from(self.size.width) / self.density),
            height: px(f32::from(self.size.height) / self.density),
        };
        Bounds::new(gpui::Point::default(), size)
    }

    fn refresh_interval(&self) -> Option<Duration> {
        // Variable refresh (LTPO 1–120 Hz) makes this approximate; Android reports the peak.
        // GPUI caches it per display, so an LTPO panel idling at 10 Hz will still be told 120.
        Some(Duration::from_secs_f32(1.0 / self.refresh))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_metrics_are_rejected() {
        let mut display = AndroidDisplay::new().unwrap();
        let density = display.scale();
        let refresh = display.refresh_interval().unwrap();

        assert!(!display.set_density(0.0));
        assert!(!display.set_density(f32::NAN));
        assert!(!display.set_refresh_rate(0.0));
        assert!(!display.set_refresh_rate(f32::INFINITY));
        assert!(!display.set_size_px(0, 1080));

        assert_eq!(display.scale(), density);
        assert_eq!(display.refresh_interval().unwrap(), refresh);
    }

    #[test]
    fn valid_metrics_are_applied() {
        let mut display = AndroidDisplay::new().unwrap();
        assert!(display.update_metrics(3.5, 90.0));
        assert_eq!(display.scale(), 3.5);
        assert_eq!(
            display.refresh_interval().unwrap(),
            Duration::from_secs_f32(1.0 / 90.0)
        );

        assert!(display.set_size_px(1440, 3120));
        assert_eq!(f32::from(display.bounds().size.width), 1440.0 / 3.5);
        assert_eq!(f32::from(display.bounds().size.height), 3120.0 / 3.5);
    }
}
