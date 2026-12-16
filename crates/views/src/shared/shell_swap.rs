//! The cover flight and button handoff between the workspace and fullscreen player.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, App, Global, deferred};
use ui::Button;

/// The shared flight name for the playing cover in both shells.
pub(crate) const COVER_FLIGHT: &str = "playing-cover";

/// The direction of a shell transition, or its resting phase.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Settled,
    Opening,
    Closing,
}

/// The cover flight, fade and button handoff shared by both shells.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ShellSwap {
    pub(crate) phase: Phase,
    /// Whether the bar leaves its cover undrawn while the cover flies between shells.
    pub(crate) away: bool,
    /// How much of the opening fullscreen cover shows, from 0 to 1.
    pub(crate) fade: f32,
    /// How much room the bar's cover keeps beside its title, from 0 to 1.
    pub(crate) room: f32,
}

impl Global for ShellSwap {}

impl Default for ShellSwap {
    fn default() -> Self {
        Self {
            phase: Phase::Settled,
            away: false,
            fade: 1.,
            room: 1.,
        }
    }
}

/// How far a drag had already carried the shell move it asks for, left by the
/// gesture just before it dispatches the toggle and taken by the root as it
/// starts the move, so the spring carries on from the finger instead of
/// starting over. `remaining` is how much of the move is still hidden, as the
/// root's springs count it from 1 down to 0, and `speed` is how fast the drag
/// was closing that gap, in remaining a second.
#[derive(Clone, Copy)]
pub(crate) struct ShellDrag {
    remaining: f32,
    speed: f32,
    left_at: Instant,
}

impl Global for ShellDrag {}

impl ShellDrag {
    /// Leaves the drag's progress for the move the toggle is about to start.
    /// `progress` is how much of the move the drag already made, from 0 to 1,
    /// and `speed` how fast it was making it, in progress a second.
    pub(crate) fn hand_over(progress: f32, speed: f32, cx: &mut App) {
        cx.set_global(Self {
            remaining: (1. - progress).clamp(0.05, 1.),
            speed: speed.clamp(0., 3.),
            left_at: Instant::now(),
        });
    }

    /// Takes a drag's progress back out, so a move nobody dragged starts whole.
    pub(crate) fn take(cx: &mut App) -> Option<Self> {
        let drag = cx.try_global::<Self>().copied()?;
        cx.remove_global::<Self>();
        // The toggle a drag asks for moves at once; anything older is a drag
        // whose move never happened, and it must not colour a later one.
        (drag.left_at.elapsed() < Duration::from_secs(1)).then_some(drag)
    }

    /// The spring this drag hands the move to: standing where the finger left
    /// it and already moving the way the finger was.
    pub(crate) fn spring(self) -> ui::Sprung {
        let mut spring = ui::Sprung::at(self.remaining);
        spring.set_velocity(-self.speed);
        spring
    }
}

impl ShellSwap {
    /// Reads the transition, or its settled levels before the root first publishes it.
    pub(crate) fn global(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// Paints the arriving shell's button above the transition and hides the departing one's.
    pub(crate) fn handoff(self, button: Button, arriving: Phase) -> AnyElement {
        match self.phase {
            Phase::Settled => button.into_any_element(),
            phase if phase == arriving => deferred(button).into_any_element(),
            _ => button.invisible().into_any_element(),
        }
    }
}
