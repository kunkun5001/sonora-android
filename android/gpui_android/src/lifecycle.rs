//! Activity lifecycle → `AppLifecyclePhase`.
//!
//! The fork already defines the vocabulary, and its doc comment on `Background` is precisely
//! the Android contract:
//!
//! > Not visible. The GPU surface may be destroyed while backgrounded and the process may be
//! > killed without further notice.
//!
//! So this module is a translation table plus the two things Android does that iOS does not:
//!
//! 1. **Configuration changes.** Rotation destroys and recreates the Activity by default. The
//!    manifest should declare `android:configChanges="orientation|screenSize|screenLayout|
//!    keyboardHidden|density|uiMode|smallestScreenSize"` so GPUI keeps its state and only the surface changes.
//!    Without this, every rotation restarts the whole app — including its audio and its
//!    downloads, which is exactly what Sonora's users would notice.
//! 2. **onTrimMemory.** The one lifecycle callback with no GPUI equivalent until the fork added
//!    `on_memory_warning`. GPUI's fork already frees its offscreen targets when idle, so this
//!    is a nudge rather than a rescue.

use gpui::AppLifecyclePhase;

/// Kotlin `onResume` — foreground and receiving input.
pub fn resumed() -> AppLifecyclePhase {
    AppLifecyclePhase::Active
}

/// Kotlin `onPause` — still visible, input going elsewhere (a dialog, the lock screen).
pub fn paused() -> AppLifecyclePhase {
    AppLifecyclePhase::Inactive
}

/// Kotlin `onStop` — not visible. Surface likely destroyed shortly.
pub fn stopped() -> AppLifecyclePhase {
    AppLifecyclePhase::Background
}

/// Kotlin `onStart` — becoming visible, before input returns.
pub fn started() -> AppLifecyclePhase {
    AppLifecyclePhase::Foreground
}

/// Kotlin `onDestroy` when not a configuration change.
pub fn destroyed() -> AppLifecyclePhase {
    AppLifecyclePhase::Disconnected
}

/// `ComponentCallbacks2.onTrimMemory` levels worth reacting to differently.
///
/// GPUI's `on_memory_warning` takes no argument, so classification lives here: below
/// `RUNNING_LOW` we let GPUI decide, and at `RUNNING_CRITICAL` the Android side should also
/// drop its own non-essential caches (artwork bitmaps, the SQLite page cache hint) rather than
/// waiting to be killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimLevel {
    /// RUNNING_MODERATE (5).
    Moderate,
    /// RUNNING_LOW (10).
    Low,
    /// RUNNING_CRITICAL (15).
    Critical,
    /// UI_HIDDEN (20): release UI-only caches, not audio resources.
    UiHidden,
    /// BACKGROUND (40) and MODERATE (60): eligible for process reclamation.
    Background,
    /// COMPLETE (80).
    Complete,
    Unknown,
}

impl TrimLevel {
    pub fn from_android(level: i32) -> Self {
        // Android documents threshold comparisons, not exact equality: intermediate
        // levels may be added. UI_HIDDEN is not critical foreground memory pressure.
        match level {
            80.. => TrimLevel::Complete,
            40..=79 => TrimLevel::Background,
            20..=39 => TrimLevel::UiHidden,
            15..=19 => TrimLevel::Critical,
            10..=14 => TrimLevel::Low,
            5..=9 => TrimLevel::Moderate,
            _ => TrimLevel::Unknown,
        }
    }

    /// Whether GPUI should be told to release idle GPU memory now.
    pub fn should_notify_gpui(self) -> bool {
        matches!(
            self,
            TrimLevel::Low
                | TrimLevel::Critical
                | TrimLevel::UiHidden
                | TrimLevel::Background
                | TrimLevel::Complete
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_lifecycle_phases_match_gpui() {
        assert_eq!(started(), AppLifecyclePhase::Foreground);
        assert_eq!(resumed(), AppLifecyclePhase::Active);
        assert_eq!(paused(), AppLifecyclePhase::Inactive);
        assert_eq!(stopped(), AppLifecyclePhase::Background);
        assert_eq!(destroyed(), AppLifecyclePhase::Disconnected);
    }

    #[test]
    fn android_trim_constants_are_not_shifted() {
        for (level, expected) in [
            (5, TrimLevel::Moderate),
            (10, TrimLevel::Low),
            (15, TrimLevel::Critical),
            (20, TrimLevel::UiHidden),
            (40, TrimLevel::Background),
            (60, TrimLevel::Background),
            (80, TrimLevel::Complete),
        ] {
            assert_eq!(TrimLevel::from_android(level), expected);
        }
    }

    #[test]
    fn intermediate_trim_levels_use_thresholds() {
        assert_eq!(TrimLevel::from_android(12), TrimLevel::Low);
        assert_eq!(TrimLevel::from_android(17), TrimLevel::Critical);
        assert_eq!(TrimLevel::from_android(90), TrimLevel::Complete);
        assert_eq!(TrimLevel::from_android(-1), TrimLevel::Unknown);
    }

    #[test]
    fn ui_hidden_and_background_release_ui_caches() {
        assert!(TrimLevel::from_android(20).should_notify_gpui());
        assert!(TrimLevel::from_android(40).should_notify_gpui());
        assert!(!TrimLevel::from_android(0).should_notify_gpui());
    }
}
