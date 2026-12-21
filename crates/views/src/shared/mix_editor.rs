//! The playlist page's mix editor: the Mix toggle over the track list, the
//! chip between each pair of neighbours while it is on, and the sheet a
//! chip opens. A pair's join is saved the moment it is shaped, and the
//! sheet previews it through `Playback`, which puts back whatever it was
//! playing when the preview ends.

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, MouseUpEvent, Render, SharedString, WeakEntity, Window, div,
    svg,
};
use i18n::t;
use music::{Track, TransitionCurve};
use state::{
    Detail, MAX_EDGE_SECONDS, MAX_FADE_SECONDS, MAX_GAIN_DB, MIX_PRESETS, MixPairs, MixTransition,
    Origin, Playback, Shelf, Sonora, mix_scope,
};
use ui::{
    ActiveTheme as _, Artwork, Button, Label, Modal, ModalFocus, Scrubber, ScrubberState, Switch,
    TabBar, Text,
};

/// One slider of the sheet, over the field of the pair it shapes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Fade,
    StartOffset,
    EndTrim,
    FromGain,
    ToGain,
}

impl Field {
    const ALL: [Field; 5] = [
        Field::Fade,
        Field::StartOffset,
        Field::EndTrim,
        Field::FromGain,
        Field::ToGain,
    ];

    fn id(self) -> &'static str {
        match self {
            Field::Fade => "mix-fade",
            Field::StartOffset => "mix-start-offset",
            Field::EndTrim => "mix-end-trim",
            Field::FromGain => "mix-from-gain",
            Field::ToGain => "mix-to-gain",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Field::Fade => "mix-fade",
            Field::StartOffset => "mix-start-offset",
            Field::EndTrim => "mix-end-trim",
            Field::FromGain => "mix-from-gain",
            Field::ToGain => "mix-to-gain",
        }
    }

    /// The slider's ends, in seconds or decibels as the field counts.
    fn range(self) -> (f64, f64) {
        match self {
            Field::Fade => (0., MAX_FADE_SECONDS),
            Field::StartOffset | Field::EndTrim => (0., MAX_EDGE_SECONDS),
            Field::FromGain | Field::ToGain => (-MAX_GAIN_DB, MAX_GAIN_DB),
        }
    }

    fn get(self, value: &MixTransition) -> f64 {
        match self {
            Field::Fade => value.fade_seconds,
            Field::StartOffset => value.start_offset,
            Field::EndTrim => value.end_trim,
            Field::FromGain => value.from_gain_db,
            Field::ToGain => value.to_gain_db,
        }
    }

    /// Sets the field from a slider fraction, in half steps of its unit.
    fn set(self, value: &mut MixTransition, fraction: f32) {
        let (low, high) = self.range();
        let raw = low + f64::from(fraction.clamp(0., 1.)) * (high - low);
        let stepped = (raw * 2.).round() / 2.;
        match self {
            Field::Fade => value.fade_seconds = stepped,
            Field::StartOffset => value.start_offset = stepped,
            Field::EndTrim => value.end_trim = stepped,
            Field::FromGain => value.from_gain_db = stepped,
            Field::ToGain => value.to_gain_db = stepped,
        }
    }

    fn fraction(self, value: &MixTransition) -> f32 {
        let (low, high) = self.range();
        ((self.get(value) - low) / (high - low)) as f32
    }

    fn label(self, value: &MixTransition) -> SharedString {
        let amount = self.get(value);
        match self {
            Field::FromGain | Field::ToGain => t!(
                "mix-decibels",
                decibels = match amount {
                    0. => "0".to_owned(),
                    _ => format!("{amount:+.1}"),
                }
            ),
            _ => seconds_label(amount),
        }
    }
}

/// Whole seconds read plainly, halves keep their fraction.
fn seconds_label(seconds: f64) -> SharedString {
    match seconds.fract() == 0. {
        true => t!("mix-seconds", seconds = seconds as i64),
        false => t!("mix-seconds-fraction", seconds = format!("{seconds:.1}")),
    }
}

/// The pair whose sheet is open, by its place in the playlist and the ids
/// that stood there when it opened, so a list that moves under it closes
/// the sheet rather than editing another pair.
struct Editing {
    from: usize,
    from_id: String,
    to_id: String,
    value: MixTransition,
    saved: bool,
}

pub(crate) struct MixEditor {
    detail: Entity<Detail>,
    playback: Entity<Playback>,
    /// The scope, provider and playlist the pairs and toggle below belong
    /// to, `None` while no provider owns the page.
    key: Option<(String, String, String)>,
    enabled: bool,
    pairs: MixPairs,
    editing: Option<Editing>,
    sliders: [ScrubberState; 5],
    focus: ModalFocus,
    me: WeakEntity<Self>,
}

impl MixEditor {
    pub(crate) fn new(
        detail: Entity<Detail>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        // the preview button follows the preview, which can end on its own
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        Self {
            detail,
            playback,
            key: None,
            enabled: false,
            pairs: MixPairs::new(),
            editing: None,
            sliders: Field::ALL.map(|field| ScrubberState::new(field.id())),
            focus: ModalFocus::new(cx),
            me: cx.entity().downgrade(),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Brings the pairs and toggle in line with the playlist on show and
    /// the account signed in, reloading when either moved. The page calls
    /// it before the table draws, so the chips stand or fall in the same
    /// frame the toggle does. It notifies nothing itself; the caller
    /// redraws, as the page already is when it calls this.
    pub(crate) fn sync(&mut self, cx: &mut Context<Self>) {
        let key = self.current_key(cx);
        if key != self.key {
            self.key = key;
            self.editing = None;
            self.playback
                .update(cx, |playback, cx| playback.stop_mix_preview(cx));
            self.reload(cx);
        }
        if let Some(editing) = &self.editing {
            let tracks = self.detail.read(cx).tracks();
            let stands = tracks
                .get(editing.from)
                .and_then(|track| track.id.as_ref())
                .is_some_and(|id| id.to_string() == editing.from_id)
                && tracks
                    .get(editing.from + 1)
                    .and_then(|track| track.id.as_ref())
                    .is_some_and(|id| id.to_string() == editing.to_id);
            if !stands {
                self.editing = None;
                self.playback
                    .update(cx, |playback, cx| playback.stop_mix_preview(cx));
            }
        }
    }

    fn current_key(&self, cx: &App) -> Option<(String, String, String)> {
        let detail = self.detail.read(cx);
        let id = detail.id()?;
        let session = Sonora::global(cx).session.clone();
        let (scope, provider) = mix_scope(session.read(cx), Shelf::of(id))?;
        Some((scope, provider.to_owned(), id.to_string()))
    }

    fn reload(&mut self, cx: &App) {
        let Some((scope, provider, playlist)) = &self.key else {
            self.enabled = false;
            self.pairs.clear();
            return;
        };
        let store = self.playback.read(cx).mix_transitions().clone();
        self.enabled = store
            .enabled(scope, provider, playlist)
            .unwrap_or_else(|error| {
                log::warn!("mix: cannot read the playlist toggle: {error:#}");
                false
            });
        self.pairs = store
            .load(scope, provider, playlist)
            .unwrap_or_else(|error| {
                log::warn!("mix: cannot load mix transitions: {error:#}");
                MixPairs::new()
            });
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some((scope, provider, playlist)) = self.key.clone() else {
            return;
        };
        self.enabled = !self.enabled;
        let store = self.playback.read(cx).mix_transitions().clone();
        if let Err(error) = store.set_enabled(&scope, &provider, &playlist, self.enabled) {
            log::warn!("mix: cannot save the playlist toggle: {error:#}");
        }
        if !self.enabled {
            self.editing = None;
            self.playback
                .update(cx, |playback, cx| playback.stop_mix_preview(cx));
        }
        cx.notify();
    }

    /// The Mix toggle over the track list, with what it does beside it.
    pub(crate) fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let enabled = self.enabled;
        div()
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Label::new(t!("mix-toggle"))
                            .spoken("mix-toggle-label")
                            .text_size(theme.text(Text::Body)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme.text(Text::Small))
                            .text_color(theme.muted_foreground)
                            .child(t!("mix-toggle-detail")),
                    ),
            )
            .child(
                Switch::new("mix-toggle", enabled)
                    .name(t!("mix-toggle"))
                    .disabled(self.key.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(cx))),
            )
            .into_any_element()
    }

    /// Whether the chip stands between source rows `prev` and `row`: the
    /// toggle on, and the two neighbours in the playlist itself, so a
    /// sorted or searched list only chips pairs that still neighbour. The
    /// last track has no pair after it and takes no chip.
    pub(crate) fn joining(&self, prev: usize, row: usize, cx: &App) -> bool {
        if !self.enabled || row != prev + 1 {
            return false;
        }
        let tracks = self.detail.read(cx).tracks();
        [prev, row]
            .into_iter()
            .all(|at| tracks.get(at).is_some_and(|track| track.id.is_some()))
    }

    /// The chip between source rows `prev` and `row`, naming the pair's
    /// join: a preset's name, custom, or none yet.
    pub(crate) fn chip(&self, prev: usize, row: usize, cx: &App) -> Option<AnyElement> {
        let tracks = self.detail.read(cx).tracks();
        let from = tracks.get(prev)?;
        let to = tracks.get(row)?;
        let pair = (from.id.as_ref()?.to_string(), to.id.as_ref()?.to_string());
        let saved = self.pairs.get(&pair);
        let label = match saved {
            None => t!("mix-chip-none"),
            Some(value) => match value.preset() {
                Some(preset) => i18n::lookup(preset.key, None),
                None => t!("mix-chip-custom"),
            },
        };
        let editor = self.me.clone();
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    Button::new(("mix-chip", prev))
                        .small()
                        .outline()
                        .icon("icons/blend.svg")
                        .label(label)
                        .selected(saved.is_some())
                        .name(t!("mix-chip-edit", name = to.name.clone()))
                        .on_click(move |_, window, cx| {
                            editor
                                .update(cx, |this, cx| this.open(prev, window, cx))
                                .ok();
                        }),
                )
                .into_any_element(),
        )
    }

    fn open(&mut self, from: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let tracks = self.detail.read(cx).tracks();
        let (Some(first), Some(second)) = (tracks.get(from), tracks.get(from + 1)) else {
            return;
        };
        let (Some(from_id), Some(to_id)) = (
            first.id.as_ref().map(ToString::to_string),
            second.id.as_ref().map(ToString::to_string),
        ) else {
            return;
        };
        let saved = self.pairs.get(&(from_id.clone(), to_id.clone())).copied();
        self.focus.take_own(window, cx);
        self.editing = Some(Editing {
            from,
            from_id,
            to_id,
            value: saved.unwrap_or_default(),
            saved: saved.is_some(),
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        self.playback
            .update(cx, |playback, cx| playback.stop_mix_preview(cx));
        self.focus.release(window, cx);
        cx.notify();
    }

    /// Saves the open pair's values as they stand, and tells playback to
    /// judge its next join by them.
    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some((scope, provider, playlist)), Some(editing)) =
            (self.key.clone(), self.editing.as_ref())
        else {
            return;
        };
        let (from_id, to_id, value) = (
            editing.from_id.clone(),
            editing.to_id.clone(),
            editing.value,
        );
        let store = self.playback.read(cx).mix_transitions().clone();
        match store.save(&scope, &provider, &playlist, &from_id, &to_id, &value) {
            Ok(()) => {
                self.pairs.insert((from_id, to_id), value);
                if let Some(editing) = &mut self.editing {
                    editing.saved = true;
                }
                self.playback
                    .update(cx, |playback, cx| playback.refresh_mix_transitions(cx));
            }
            Err(error) => log::warn!("mix: cannot save a mix transition: {error:#}"),
        }
        cx.notify();
    }

    /// Forgets the open pair's join and closes the sheet on it.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some((scope, provider, playlist)), Some(editing)) =
            (self.key.clone(), self.editing.as_ref())
        {
            let (from_id, to_id) = (editing.from_id.clone(), editing.to_id.clone());
            let store = self.playback.read(cx).mix_transitions().clone();
            match store.delete(&scope, &provider, &playlist, &from_id, &to_id) {
                Ok(()) => {
                    self.pairs.remove(&(from_id, to_id));
                    self.playback
                        .update(cx, |playback, cx| playback.refresh_mix_transitions(cx));
                }
                Err(error) => log::warn!("mix: cannot delete a mix transition: {error:#}"),
            }
        }
        self.close(window, cx);
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let (from, value) = (editing.from, editing.value);
        let detail = self.detail.read(cx);
        let tracks = detail.tracks();
        let (Some(first), Some(second)) = (tracks.get(from), tracks.get(from + 1)) else {
            return;
        };
        let (first, second) = (first.clone(), second.clone());
        let Some(id) = detail.id().cloned() else {
            return;
        };
        let name = detail
            .playlist()
            .map(|list| list.name.clone())
            .unwrap_or_default();
        let origin = Origin::playlist(id).named(name);
        let answered = self.playback.update(cx, |playback, cx| {
            playback.preview_mix(first, second, origin, &value, cx)
        });
        if let Err(refusal) = answered {
            log::warn!("mix: preview refused: {}", refusal.key());
        }
        cx.notify();
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.playback
            .update(cx, |playback, cx| playback.stop_mix_preview(cx));
        cx.notify();
    }

    /// The two tracks the open pair joins, cover and name either side of
    /// the arrow between them.
    fn pair_row(&self, from: &Track, to: &Track, cx: &App) -> AnyElement {
        let theme = *cx.theme();
        let side = |track: &Track| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    Artwork::new(track.cover.as_deref().map(SharedString::from))
                        .size(theme.metrics.thumb)
                        .corner_radius(theme.radius)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(track.name.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_size(theme.text(Text::Small))
                                .text_color(theme.muted_foreground)
                                .child(track.artists.to_string()),
                        ),
                )
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(side(from))
            .child(
                svg()
                    .path(icons::path("icons/chevron-right.svg"))
                    .flex_none()
                    .size(theme.text(Text::Body))
                    .text_color(theme.muted_foreground),
            )
            .child(side(to))
            .into_any_element()
    }

    fn slider(&self, field: Field, value: &MixTransition, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let label = field.label(value);
        let name = i18n::lookup(field.key(), None);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new(name.clone())
                            .spoken(format!("{}-label", field.id()))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        Label::new(label.clone())
                            .spoken(format!("{}-value", field.id()))
                            .flex_none()
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .id(format!("{}-slider", field.id()))
                    .role(Role::Group)
                    .aria_label(name.clone())
                    .w_full()
                    .child(
                        Scrubber::new(&self.sliders[field as usize], field.fraction(value))
                            .name(name)
                            .value(label)
                            .colors(
                                theme.progress_bar,
                                theme.muted_foreground.opacity(0.3),
                                theme.foreground,
                            )
                            .on_move(cx.listener(move |this, fraction: &f32, _, cx| {
                                if let Some(editing) = &mut this.editing {
                                    field.set(&mut editing.value, *fraction);
                                    cx.notify();
                                }
                            }))
                            .on_release(
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| this.save(cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for MixEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editing) = &self.editing else {
            return div().into_any_element();
        };
        let (from, value, saved) = (editing.from, editing.value, editing.saved);
        let tracks = self.detail.read(cx).tracks();
        let (Some(first), Some(second)) = (tracks.get(from), tracks.get(from + 1)) else {
            return div().into_any_element();
        };
        let (first, second) = (first.clone(), second.clone());
        let theme = *cx.theme();

        let chosen_preset = MIX_PRESETS
            .iter()
            .position(|preset| preset.transition == value);
        let presets = TabBar::segmented(
            "mix-presets",
            MIX_PRESETS
                .iter()
                .enumerate()
                .map(|(index, preset)| (Some(index), i18n::lookup(preset.key, None))),
            chosen_preset,
            cx.listener(|this, picked: &Option<usize>, _, cx| {
                if let (Some(index), Some(editing)) = (picked, &mut this.editing) {
                    editing.value = MIX_PRESETS[*index].transition;
                    this.save(cx);
                }
            }),
        )
        .name(t!("mix-preset"))
        .max_w_full();

        let curves = TabBar::segmented(
            "mix-curve",
            [
                (TransitionCurve::EqualPower, t!("mix-curve-equal-power")),
                (TransitionCurve::Linear, t!("mix-curve-linear")),
                (TransitionCurve::Steep, t!("mix-curve-steep")),
            ],
            value.curve,
            cx.listener(|this, picked: &TransitionCurve, _, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.value.curve = *picked;
                    this.save(cx);
                }
            }),
        )
        .name(t!("mix-curve"))
        .max_w_full();

        let previewing = self.playback.read(cx).mix_previewing();
        let refusal = self
            .playback
            .read(cx)
            .mix_preview_refusal(&first, &second, cx);
        let preview = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("mix-preview")
                            .primary()
                            .icon("icons/play.svg")
                            .label(match previewing {
                                true => t!("mix-preview-again"),
                                false => t!("mix-preview"),
                            })
                            .disabled(refusal.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.preview(cx))),
                    )
                    .when(previewing, |row| {
                        row.child(
                            Button::new("mix-preview-stop")
                                .outline()
                                .icon("icons/stop.svg")
                                .label(t!("mix-preview-stop"))
                                .on_click(cx.listener(|this, _, _, cx| this.stop_preview(cx))),
                        )
                    }),
            )
            .when_some(refusal, |column, refusal| {
                column.child(
                    div()
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(i18n::lookup(refusal.key(), None)),
                )
            });

        let modal = Modal::new("mix-editor", t!("mix-editor-title"))
            .sheet()
            .close_button()
            .focus(self.focus.handle())
            .child(self.pair_row(&first, &second, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new(t!("mix-preset")).spoken("mix-preset-label"))
                    .child(div().flex().child(presets)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(Field::ALL.map(|field| self.slider(field, &value, cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new(t!("mix-curve")).spoken("mix-curve-label"))
                    .child(div().flex().child(curves)),
            )
            .child(preview)
            .child(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(match saved {
                        true => t!("mix-saved"),
                        false => t!("mix-not-saved"),
                    }),
            )
            .aside(
                Button::new("mix-reset")
                    .ghost()
                    .label(t!("mix-reset"))
                    .disabled(!saved)
                    .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
            )
            .action(
                Button::new("mix-close")
                    .ghost()
                    .label(t!("common-dismiss"))
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .on_dismiss(cx.listener(|this, _, window, cx| this.close(window, cx)));
        modal.into_any_element()
    }
}
