//! Owned `ANativeWindow` state, distinct from swapchain configuration.
//!
//! A resize dirties the swapchain but does not invalidate the native pointer. Destruction
//! drops the acquired native reference and stops presentation. GPU device/atlas ownership
//! belongs to the renderer, not this state.
//!
//! Native-window replacement requires `&mut SurfaceState`. Do not put this state behind
//! interior mutability while returning borrowed raw handles: a `RefCell` borrow guard would
//! be gone before the returned handle, allowing its pointer to be released too early.

use std::cell::Cell;

use gpui::{DevicePixels, Size};
use ndk::native_window::NativeWindow;
use raw_window_handle::{AndroidNdkWindowHandle, HandleError, RawWindowHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validity {
    Pending,
    Valid,
    Invalid,
}

pub struct SurfaceState {
    validity: Validity,
    window: Option<NativeWindow>,
    size: Size<DevicePixels>,
    needs_configure: Cell<bool>,
}

impl SurfaceState {
    pub fn pending() -> Self {
        Self {
            validity: Validity::Pending,
            window: None,
            size: Size::default(),
            needs_configure: Cell::new(false),
        }
    }

    /// Takes one owned native-window reference. `NativeWindow` releases it on drop.
    /// The JNI bridge must supply this when `surfaceCreated` arrives.
    pub fn acquire(&mut self, window: NativeWindow) {
        self.size = Size {
            width: DevicePixels(window.width().max(0)),
            height: DevicePixels(window.height().max(0)),
        };
        self.window = Some(window);
        self.validity = Validity::Valid;
        self.needs_configure.set(true);
    }

    pub fn is_invalid(&self) -> bool {
        self.validity != Validity::Valid
    }

    pub fn is_valid(&self) -> bool {
        self.validity == Validity::Valid
    }

    pub fn size(&self) -> Size<DevicePixels> {
        self.size
    }

    pub fn needs_configure(&self) -> bool {
        self.needs_configure.get()
    }

    /// Only the configuration flag is mutable here, not native-window ownership.
    pub fn mark_configured(&self) {
        self.needs_configure.set(false);
    }

    /// Call only after dropping the wgpu surface that refers to this native window.
    pub fn release(&mut self) {
        self.window = None;
        self.size = Size::default();
        self.validity = Validity::Invalid;
        self.needs_configure.set(false);
    }

    /// Resize the existing native window; do not confuse this with surface destruction.
    pub fn resize(&mut self, width_px: u32, height_px: u32) {
        self.size = Size {
            width: DevicePixels(width_px.min(i32::MAX as u32) as i32),
            height: DevicePixels(height_px.min(i32::MAX as u32) as i32),
        };
        self.needs_configure.set(true);
    }

    pub fn raw_handle(&self) -> Result<RawWindowHandle, HandleError> {
        if !self.is_valid() {
            return Err(HandleError::Unavailable);
        }
        let window = self.window.as_ref().ok_or(HandleError::Unavailable)?;
        Ok(RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(
            window.ptr().cast(),
        )))
    }
}

/// Physical surface dimensions. Still awaiting the JNI bridge's current-surface snapshot.
pub fn surface_size_px() -> anyhow::Result<(u32, u32)> {
    todo!("ANativeWindow_getWidth/Height from the current surface")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_and_destroyed_handles_are_unavailable() {
        let mut surface = SurfaceState::pending();
        assert!(matches!(
            surface.raw_handle(),
            Err(HandleError::Unavailable)
        ));
        assert!(surface.is_invalid());
        surface.release();
        surface.release();
        assert!(matches!(
            surface.raw_handle(),
            Err(HandleError::Unavailable)
        ));
        assert!(!surface.is_valid());
    }

    #[test]
    fn resize_does_not_make_a_missing_surface_valid() {
        let mut surface = SurfaceState::pending();
        surface.resize(1080, 2400);
        assert!(surface.needs_configure());
        assert_eq!(surface.size().width, DevicePixels(1080));
        assert!(matches!(
            surface.raw_handle(),
            Err(HandleError::Unavailable)
        ));
        surface.mark_configured();
        assert!(!surface.needs_configure());
    }
}
