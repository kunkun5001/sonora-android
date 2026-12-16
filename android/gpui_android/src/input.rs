//! `AInputEvent` → `PlatformInput::Touch`.
//!
//! The important thing here is **how little we have to do**. The fork already ships a portable
//! recognizer in `gpui::gestures`:
//!
//! - taps synthesize mouse presses and releases, so every existing click listener and text
//!   selection path works unchanged on a phone;
//! - pans produce `ScrollWheelEvent`s **with post-release momentum**;
//! - long-press and touch-drag can be claimed by element listeners;
//! - `OngoingScroll` filters deltas to the dominant axis, so a diagonal swipe scrolls one list
//!   rather than two.
//!
//! So this module's job is narrow: read `AMotionEvent`, convert coordinates to logical pixels,
//! and hand `TouchEvent`s over. It must not reimplement gesture semantics.
//!
//! Things Android tells us that we must feed through:
//!
//! - **Multiple pointers.** `AMotionEvent_getPointerCount` > 1 during pinch. GPUI's `TouchId`
//!   maps from the Android pointer id, not the index — the index is not stable across frames.
//! - **Pressure and size.** Ignored by GPUI today, but the fields exist. Leave them zero.
//! - **Historical samples.** `AMotionEvent_getHistoricalX/Y` gives the sub-frame path; using
//!   only the latest sample makes fast flicks under-report velocity and the fling feel wrong.

use std::cell::Cell;

use gpui::{Pixels, Point, TouchEvent, TouchId, TouchPhase, point, px};

/// Translates Android pointer ids into GPUI touch ids and remembers the last position, which
/// `PlatformWindow::mouse_position` needs because touch has no persistent pointer.
#[derive(Default)]
pub struct TouchRouter {
    last: Cell<Option<Point<Pixels>>>,
}

impl TouchRouter {
    pub fn last_position(&self) -> Point<Pixels> {
        self.last.get().unwrap_or(Point::default())
    }

    /// Forget the resting point once a touch ends: there is no pointer left
    /// over the window, and a stale point would keep hover alive there.
    pub fn clear(&self) {
        self.last.set(Some(point(px(-100.), px(-100.))));
    }

    /// Build a `TouchEvent` from one Android pointer sample.
    ///
    /// `density` matters: Android reports physical pixels, GPUI lays out in logical px, and
    /// mixing them makes every tap land at the wrong place by the device's scale factor.
    ///
    /// Two fields deserve comment:
    ///
    /// - `predicted_position` — Android can predict where the finger will be next frame
    ///   (`MotionEvent.getHistoricalX/Y` plus its velocity estimate). Feeding it lets GPUI
    ///   scroll the right distance within a frame, which is what makes a fling feel native
    ///   instead of laggy. It must never influence hit testing; GPUI's contract is explicit.
    /// - `force` — normalized pressure. Most phone screens report it; a few do not.
    pub fn event(
        &self,
        pointer_id: i64,
        phase: TouchPhase,
        x_px: f32,
        y_px: f32,
        predicted: Option<(f32, f32)>,
        force: Option<f32>,
        density: f32,
    ) -> TouchEvent {
        let position = point(px(x_px / density), px(y_px / density));
        self.last.set(Some(position));
        TouchEvent {
            // TouchId wraps u64 and must be stable for the touch's lifetime; Android pointer
            // ids are recycled, which is fine because the id is only meaningful between
            // Started and Ended.
            id: TouchId(pointer_id as u64),
            phase,
            position,
            predicted_position: predicted
                .map(|(px_, py_)| point(px(px_ / density), px(py_ / density))),
            force,
        }
    }
}

/// Map `AMotionEvent_getAction` into a phase, and its masked pointer index.
///
/// Android packs the action and the pointer index into one int:
/// `action & AMOTION_EVENT_ACTION_MASK` is the verb, `(action & ACTION_POINTER_INDEX_MASK) >>
/// ACTION_POINTER_INDEX_SHIFT` is which pointer.
pub fn decode_action(action: i32) -> (Action, usize) {
    const ACTION_MASK: i32 = 0xff;
    const INDEX_MASK: i32 = 0xff00;
    const INDEX_SHIFT: i32 = 8;

    let verb = action & ACTION_MASK;
    let index = ((action & INDEX_MASK) >> INDEX_SHIFT) as usize;

    let action = match verb {
        0 => Action::Down,        // ACTION_DOWN
        1 => Action::Up,          // ACTION_UP
        2 => Action::Move,        // ACTION_MOVE
        5 => Action::PointerDown, // ACTION_POINTER_DOWN
        6 => Action::PointerUp,   // ACTION_POINTER_UP
        3 => Action::Cancel,      // ACTION_CANCEL
        _ => Action::Ignore,      // hover, scroll, etc. — mouse wheel does not exist here
    };
    (action, index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Down,
    Up,
    Move,
    PointerDown,
    PointerUp,
    Cancel,
    Ignore,
}

impl Action {
    pub fn touch_phase(self) -> Option<TouchPhase> {
        match self {
            Action::Down | Action::PointerDown => Some(TouchPhase::Started),
            Action::Move => Some(TouchPhase::Moved),
            Action::Up | Action::PointerUp => Some(TouchPhase::Ended),
            Action::Cancel => Some(TouchPhase::Cancelled),
            Action::Ignore => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_index_is_separate_from_the_action() {
        assert_eq!(decode_action(5 | (3 << 8)), (Action::PointerDown, 3));
        assert_eq!(decode_action(6 | (2 << 8)), (Action::PointerUp, 2));
        assert_eq!(decode_action(2), (Action::Move, 0));
        assert_eq!(decode_action(8), (Action::Ignore, 0));
    }

    #[test]
    fn phases_match_the_touch_lifetime() {
        assert_eq!(Action::Down.touch_phase(), Some(TouchPhase::Started));
        assert_eq!(Action::PointerDown.touch_phase(), Some(TouchPhase::Started));
        assert_eq!(Action::Move.touch_phase(), Some(TouchPhase::Moved));
        assert_eq!(Action::Up.touch_phase(), Some(TouchPhase::Ended));
        assert_eq!(Action::PointerUp.touch_phase(), Some(TouchPhase::Ended));
        assert_eq!(Action::Cancel.touch_phase(), Some(TouchPhase::Cancelled));
        assert_eq!(Action::Ignore.touch_phase(), None);
    }

    #[test]
    fn touch_coordinates_and_predictions_are_logical_pixels() {
        let router = TouchRouter::default();
        let event = router.event(
            17,
            TouchPhase::Moved,
            275.0,
            550.0,
            Some((302.5, 577.5)),
            Some(0.75),
            2.75,
        );
        assert_eq!(event.id, TouchId(17));
        assert_eq!(event.position, point(px(100.0), px(200.0)));
        assert_eq!(event.predicted_position, Some(point(px(110.0), px(210.0))));
        assert_eq!(event.force, Some(0.75));
        assert_eq!(router.last_position(), event.position);
    }
}
