use gpui::prelude::*;
use gpui::{
    App, Bounds, Div, ElementId, Interactivity, Pixels, Stateful, StyleRefinement, TouchDragEvent,
    Window, canvas, div,
};

/// Swallows a touch drag that starts inside the element it fills, so a
/// control behind a sheet or dialog never hears it. Occluding only stops
/// the hit test, and a scrubber behind the panel claims touch drags from
/// its own bounds alone, without asking what stands over it: a tap on the
/// empty room between a sheet's rows would seek the track behind it. Lay
/// this under the panel's own children, so a slider inside the panel still
/// claims its drag first and only what nothing inside took is swallowed.
pub(crate) fn swallow_touch() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            window.on_mouse_event(move |event: &TouchDragEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Bubble && bounds.contains(&event.start_position) {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

#[derive(IntoElement)]
pub struct Shield {
    base: Stateful<Div>,
}

impl Shield {
    #[track_caller]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self { base: div().id(id) }
    }
}

impl Styled for Shield {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Shield {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Shield {}

impl RenderOnce for Shield {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut base = self.base;
        let overrides = std::mem::take(base.style());

        let mut shield = base.relative().occlude().child(swallow_touch());
        shield.style().refine(&overrides);
        shield
    }
}
