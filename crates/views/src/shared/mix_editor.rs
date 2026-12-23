//! The playlist page's mix editor: the Mix toggle over the track list, the
//! chip between each pair of neighbours while it is on, and the screen a
//! chip opens. A pair's join is saved the moment it is shaped. The screen
//! previews the join on a loop from the moment it opens, the way
//! Spotify's editor does, restarting shortly after a control settles;
//! `Playback` puts back whatever it was playing when the preview ends. The
//! pair's waveforms stand in the timeline where one could be read, and
//! dragging a lane moves that side's edge the way Spotify's editor moves
//! it, the waveform following the finger, with arrows for a 10ms step and
//! a minimap of each whole track standing in for the track rows while a
//! lane was just touched. The fade's length is the slider's alone. Where
//! no waveform could be read the lanes show the envelope alone. Below the
//! lanes the screen is laid out the way Spotify's editor lays it out: a
//! preset row, then one row per category — volume, equalizer, filter,
//! effects, looping, beat matching — each opening under its row. Only
//! volume is real so far; the rest stand as rows that say they are not
//! built yet, rather than controls that pretend to shape the sound.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, DispatchPhase, Entity, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, SharedString,
    Task, TouchDragEvent, TouchPhase, WeakEntity, Window, canvas, div, fill, point, px, relative,
    svg,
};
use i18n::t;
use music::{Track, TransitionCurve};
use state::{
    Detail, Io, MAX_FADE_SECONDS, MAX_GAIN_DB, MIX_PRESETS, MixPairs, MixTransition, MixWaveforms,
    Origin, Playback, PlaybackState, Shelf, Sonora, mix_scope,
};
use ui::{
    ActiveTheme as _, Artwork, Button, Label, Modal, ModalFocus, Scrubber, ScrubberState,
    Separator, Switch, TabBar, Text,
};

/// How long a control has to rest before the looping preview starts over
/// with the values as they now stand.
const PREVIEW_RESTART: Duration = Duration::from_millis(600);
/// How tall the preview timeline stands, its two lanes and the room
/// between them. Tall the way Spotify's editor stands its lanes, so a
/// waveform's rise and fall reads at a glance instead of as a strip.
const TIMELINE_HEIGHT: gpui::Pixels = px(192.);
/// How tall a whole track's minimap stands over or under the timeline.
const MINIMAP_HEIGHT: gpui::Pixels = px(44.);
/// How long the 10ms arrows stand after a lane was last touched. Long
/// enough to aim at one, press it a few times and look at the result
/// before they go.
const ARROWS_FOR: Duration = Duration::from_millis(6000);
/// How long after the screen closes a chip tap is still the closing tap
/// landing through it, rather than a tap meant to open another pair.
const REOPEN_GUARD: Duration = Duration::from_millis(400);
/// One arrow press, in seconds.
const NUDGE: f64 = 0.01;
/// The preview's lead either side of the fade, in seconds.
const LEAD: f64 = 3.;
/// How much of a lane's height the quiet end of a track's own range keeps
/// once its levels are spread over that range, and how much of the track
/// counts as quieter than that end: the song page's waveform spreads the
/// same way, for the same reason.
const QUIET: f32 = 0.2;
const QUIET_SHARE: f32 = 0.1;

/// One lane's waveform as drawn: its levels, the track's length, and where
/// in the track the preview span starts.
type LaneWave = Option<(Rc<Vec<f32>>, f64, f64)>;

/// Which part of the join a timeline drag or arrow shapes: the outgoing
/// lane's end or the incoming lane's start. The fade's length is shaped
/// by its slider alone, so a lane drag never fights it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DragKind {
    EndTrim,
    StartOffset,
}

impl DragKind {
    /// The value this kind shapes, as the pair now stands.
    fn get(self, value: &MixTransition) -> f64 {
        match self {
            DragKind::EndTrim => value.end_trim,
            DragKind::StartOffset => value.start_offset,
        }
    }

    /// Sets the value this kind shapes, held inside its own track at the
    /// 10ms step the arrows move by. Either edge may stand anywhere in
    /// its track, as Spotify's editor lets it; `limit` is that track's
    /// length in seconds.
    fn set(self, value: &mut MixTransition, seconds: f64, limit: f64) {
        let stepped = (seconds * 100.).round() / 100.;
        match self {
            DragKind::EndTrim => value.end_trim = stepped.clamp(0., limit),
            DragKind::StartOffset => value.start_offset = stepped.clamp(0., limit),
        }
    }
}

/// One category row under the preset row, in the order Spotify's editor
/// stands them. Volume is the one that shapes the join today — the fade,
/// the edges, the levels and the curve. The rest are the shape of what
/// comes later: their rows open to say so, and nothing in them pretends
/// to change the sound. Beat matching cannot be built on what the
/// providers hand over at all, since neither BPM nor key comes with a
/// track, and its row says that instead.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Volume,
    Equalizer,
    Filter,
    Effects,
    Looping,
    BeatMatching,
}

impl Category {
    const ALL: [Category; 6] = [
        Category::Volume,
        Category::Equalizer,
        Category::Filter,
        Category::Effects,
        Category::Looping,
        Category::BeatMatching,
    ];

    fn id(self) -> &'static str {
        match self {
            Category::Volume => "mix-category-volume",
            Category::Equalizer => "mix-category-equalizer",
            Category::Filter => "mix-category-filter",
            Category::Effects => "mix-category-effects",
            Category::Looping => "mix-category-looping",
            Category::BeatMatching => "mix-category-beat-matching",
        }
    }

    fn key(self) -> &'static str {
        self.id()
    }

    /// The colour of the bar at the row's head, from the theme the way
    /// Spotify's editor colours each category its own: volume the level
    /// curve's colour, the rest spread over the theme's status colours,
    /// and beat matching muted, since it is the one that cannot be had.
    fn accent(self, theme: &ui::Theme) -> gpui::Hsla {
        match self {
            Category::Volume => theme.progress_bar,
            Category::Equalizer => theme.status_warning,
            Category::Filter => theme.status_info,
            Category::Effects => theme.primary,
            Category::Looping => theme.status_success,
            Category::BeatMatching => theme.muted_foreground,
        }
    }
}

/// One choice in the preset row, in the order Spotify's editor stands
/// them: none first, for a pair with no transition saved against it,
/// then custom, then the presets by their place in `MIX_PRESETS`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PresetPick {
    None,
    Custom,
    Preset(usize),
}

impl PresetPick {
    /// The pick's place in the row, for scrolling it into sight.
    fn place(self) -> usize {
        match self {
            PresetPick::None => 0,
            PresetPick::Custom => 1,
            PresetPick::Preset(index) => index + 2,
        }
    }
}

/// A timeline or minimap drag under way: what it shapes, where the finger
/// started, the value then, and how many seconds a pixel of travel is
/// worth, signed so the waveform or the minimap's marker follows the
/// finger whichever of them is being dragged.
struct Dragging {
    kind: DragKind,
    start_x: f32,
    start_value: f64,
    seconds_per_px: f64,
    /// How far the shaped edge may go: its own track's length.
    limit: f64,
}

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

    /// The slider's ends, in seconds or decibels as the field counts. An
    /// edge slider runs the whole of its own track, whose length the
    /// caller hands in as `limit`.
    fn range(self, limit: f64) -> (f64, f64) {
        match self {
            Field::Fade => (0., MAX_FADE_SECONDS),
            Field::StartOffset | Field::EndTrim => (0., limit),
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

    /// Sets the field from a slider fraction, in tenths of a second or
    /// half decibels.
    fn set(self, value: &mut MixTransition, fraction: f32, limit: f64) {
        let (low, high) = self.range(limit);
        let raw = low + f64::from(fraction.clamp(0., 1.)) * (high - low);
        let steps = match self {
            Field::FromGain | Field::ToGain => 2.,
            _ => 10.,
        };
        let stepped = (raw * steps).round() / steps;
        match self {
            Field::Fade => value.fade_seconds = stepped,
            Field::StartOffset => value.start_offset = stepped,
            Field::EndTrim => value.end_trim = stepped,
            Field::FromGain => value.from_gain_db = stepped,
            Field::ToGain => value.to_gain_db = stepped,
        }
    }

    fn fraction(self, value: &MixTransition, limit: f64) -> f32 {
        let (low, high) = self.range(limit);
        (((self.get(value) - low) / (high - low)) as f32).clamp(0., 1.)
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

/// The join a pair with no transition saved against it makes: no fade,
/// neither edge moved, neither level touched.
fn plain_join() -> MixTransition {
    MixTransition {
        fade_seconds: 0.,
        ..MixTransition::default()
    }
}

/// Whole seconds read plainly, a fraction keeps the digits it needs, down
/// to the 10ms step the timeline arrows move by. An edge may now stand
/// minutes into its track, and past a minute it reads as minutes and
/// seconds rather than as a count of seconds nobody can place.
fn seconds_label(seconds: f64) -> SharedString {
    if seconds >= 60. {
        let minutes = (seconds / 60.).floor();
        let rest = seconds - minutes * 60.;
        let rest = match rest.fract() == 0. {
            true => format!("{:02}", rest as i64),
            false => {
                let text = format!("{rest:05.2}");
                text.trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        };
        return t!(
            "mix-minutes-seconds",
            minutes = minutes as i64,
            seconds = rest
        );
    }
    match seconds.fract() == 0. {
        true => t!("mix-seconds", seconds = seconds as i64),
        false => {
            let text = format!("{seconds:.2}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            t!("mix-seconds-fraction", seconds = text.to_owned())
        }
    }
}

/// How far one edge may be shaped: the whole of its own track. A track
/// whose length nobody reported keeps the span the editor always offered,
/// or the value already saved against it when that stands further, so
/// opening the screen never pulls a saved edge back on its own.
fn edge_limit(track: &Track, current: f64) -> f64 {
    let duration = track.duration.as_secs_f64();
    match duration > 0. {
        true => duration,
        false => current.max(30.),
    }
}

/// The pair whose screen is open, by its place in the playlist and the ids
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
    /// Whether the screen's preview loops on its own, from opening until
    /// it is stopped or the screen closes.
    auto_preview: bool,
    /// The wait for a control to rest before the preview restarts.
    restart: Option<Task<()>>,
    /// The pair's waveforms, read when the screen opens.
    waveforms: Entity<MixWaveforms>,
    /// A timeline drag under way, if the finger is shaping the join.
    dragging: Option<Dragging>,
    /// The part of the join last touched on the timeline, whose 10ms
    /// arrows stand for a little while.
    touched: Option<DragKind>,
    /// The wait before the arrows go away again.
    arrows: Option<Task<()>>,
    /// Where the timeline was last drawn, for telling a drag's lane.
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where each minimap was last drawn, outgoing first, for telling a
    /// drag on one from a page scroll.
    minimap_bounds: [Rc<Cell<Bounds<Pixels>>>; 2],
    /// Where each 10ms arrow was last drawn, left first, so a press on
    /// one steps the join instead of starting a lane drag under it.
    arrow_bounds: [Rc<Cell<Bounds<Pixels>>>; 2],
    /// When the screen last closed, so the closing tap cannot fall
    /// through to a chip behind it and open another pair at once.
    closed_at: Option<Instant>,
    /// Whether this timeline claimed the touch drag now in progress, as a
    /// scrubber claims its own.
    touch_claimed: Rc<Cell<bool>>,
    sliders: [ScrubberState; 5],
    /// The category row standing open under the preset row, if any. The
    /// screen opens on volume, the one category that shapes the join.
    expanded: Option<Category>,
    focus: ModalFocus,
    me: WeakEntity<Self>,
}

impl MixEditor {
    pub(crate) fn new(
        detail: Entity<Detail>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        // the preview button follows the preview, which can end on its own,
        // and the timeline's playhead follows its position
        cx.observe(&playback, |this, _, cx| {
            if this.editing.is_some() {
                cx.notify();
            }
        })
        .detach();
        let ticks = playback.read(cx).ticks().clone();
        cx.observe(&ticks, |this, _, cx| {
            if this.editing.is_some() {
                cx.notify();
            }
        })
        .detach();
        let session = Sonora::global(cx).session.clone();
        let io = Io::global(cx);
        let waveforms = cx.new(move |_| MixWaveforms::new(session, io));
        cx.observe(&waveforms, |this, _, cx| {
            if this.editing.is_some() {
                cx.notify();
            }
        })
        .detach();
        Self {
            detail,
            playback,
            key: None,
            enabled: false,
            pairs: MixPairs::new(),
            editing: None,
            auto_preview: false,
            restart: None,
            waveforms,
            dragging: None,
            touched: None,
            arrows: None,
            timeline_bounds: Rc::new(Cell::new(Bounds::default())),
            minimap_bounds: [
                Rc::new(Cell::new(Bounds::default())),
                Rc::new(Cell::new(Bounds::default())),
            ],
            arrow_bounds: [
                Rc::new(Cell::new(Bounds::default())),
                Rc::new(Cell::new(Bounds::default())),
            ],
            closed_at: None,
            touch_claimed: Rc::new(Cell::new(false)),
            sliders: Field::ALL.map(|field| ScrubberState::new(field.id())),
            expanded: Some(Category::Volume),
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
            self.end_editing(cx);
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
                self.end_editing(cx);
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
            self.end_editing(cx);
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
        // One screen at a time, and never on the closing tap's tail: a
        // press that put the screen away can land on the chip behind it
        // in the same dispatch, and a second press while it stands would
        // swap the pair under the listener without the screen ever
        // having closed.
        if self.editing.is_some()
            || self
                .closed_at
                .is_some_and(|closed| closed.elapsed() < REOPEN_GUARD)
        {
            return;
        }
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
        let pair = [first.clone(), second.clone()];
        self.focus.take_own(window, cx);
        self.forget_drag();
        self.expanded = Some(Category::Volume);
        // The pair's waveforms are read alongside the preview starting, so
        // the lanes fill in as each one lands.
        let provider = self.key.as_ref().map(|(_, provider, _)| provider.clone());
        let vault = self.playback.read(cx).vault().clone();
        self.waveforms.update(cx, |waveforms, cx| {
            waveforms.load(&pair, provider.as_deref(), vault, cx)
        });
        self.editing = Some(Editing {
            from,
            from_id,
            to_id,
            // A pair with nothing saved stands at none, the preset
            // row's first choice: a plain join, until a preset, custom
            // or a control shapes one and saves it.
            value: saved.unwrap_or_else(plain_join),
            saved: saved.is_some(),
        });
        // The preview starts with the screen and loops until it closes,
        // so shaping the join is heard as it is shaped.
        self.auto_preview = true;
        self.preview(cx);
        cx.notify();
    }

    /// Ends the open pair's editing and its preview, whichever way the
    /// screen goes away: the close button, system back or escape through
    /// the modal's dismiss, a reset, the Mix toggle going off, the page
    /// moving to another playlist or account, or the pair no longer
    /// standing in the list. The looping preview never outlives the
    /// screen, and playback returns to what it was doing before it.
    fn end_editing(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.closed_at = Some(Instant::now());
        }
        self.editing = None;
        self.auto_preview = false;
        self.restart = None;
        self.forget_drag();
        self.playback
            .update(cx, |playback, cx| playback.stop_mix_preview(cx));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_editing(cx);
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

    /// Forgets the open pair's saved join, so the pair stands at none
    /// again and joins as the settings say.
    fn forget(&mut self, cx: &mut Context<Self>) {
        if let (Some((scope, provider, playlist)), Some(editing)) =
            (self.key.clone(), self.editing.as_ref())
        {
            let (from_id, to_id) = (editing.from_id.clone(), editing.to_id.clone());
            let store = self.playback.read(cx).mix_transitions().clone();
            match store.delete(&scope, &provider, &playlist, &from_id, &to_id) {
                Ok(()) => {
                    self.pairs.remove(&(from_id, to_id));
                    if let Some(editing) = &mut self.editing {
                        editing.saved = false;
                    }
                    self.playback
                        .update(cx, |playback, cx| playback.refresh_mix_transitions(cx));
                }
                Err(error) => log::warn!("mix: cannot delete a mix transition: {error:#}"),
            }
        }
        cx.notify();
    }

    /// Picks none in the preset row: the saved join goes, the screen
    /// stays open on the plain join, and the preview hears it that way.
    fn pick_none(&mut self, cx: &mut Context<Self>) {
        self.forget(cx);
        if let Some(editing) = &mut self.editing {
            editing.value = plain_join();
        }
        self.schedule_preview_restart(cx);
        cx.notify();
    }

    /// Forgets the open pair's join and closes the screen on it.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forget(cx);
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
            playback.preview_mix(first, second, origin, &value, true, cx)
        });
        if let Err(refusal) = answered {
            log::warn!("mix: preview refused: {}", refusal.key());
        }
        cx.notify();
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.auto_preview = false;
        self.restart = None;
        self.playback
            .update(cx, |playback, cx| playback.stop_mix_preview(cx));
        cx.notify();
    }

    /// Starts the looping preview over once a control has rested, so a
    /// slider let go or a preset picked is heard with its new values
    /// shortly after, without a press. Nothing restarts once the preview
    /// was stopped by hand.
    fn schedule_preview_restart(&mut self, cx: &mut Context<Self>) {
        if !self.auto_preview || self.editing.is_none() {
            return;
        }
        self.restart = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_RESTART).await;
            this.update(cx, |this, cx| {
                this.restart = None;
                if this.auto_preview && this.editing.is_some() {
                    this.preview(cx);
                }
            })
            .ok();
        }));
    }

    /// Drops any timeline drag and its arrows, as the screen closes or the
    /// pair under it changes.
    fn forget_drag(&mut self) {
        self.dragging = None;
        self.touched = None;
        self.arrows = None;
        for bounds in &self.arrow_bounds {
            bounds.set(Bounds::default());
        }
        self.touch_claimed.set(false);
    }

    /// The preview span's shape as shares of its width: where the fade
    /// starts, where it ends, and how many seconds the span holds.
    fn span(value: &MixTransition) -> (f32, f32, f64) {
        let total = LEAD + value.fade_seconds + LEAD;
        (
            (LEAD / total) as f32,
            ((LEAD + value.fade_seconds) / total) as f32,
            total,
        )
    }

    /// Which part of the join a press at `position` on the timeline
    /// shapes: the outgoing lane's end above, the incoming lane's start
    /// below.
    fn drag_kind_at(&self, position: Point<Pixels>) -> Option<DragKind> {
        let bounds = self.timeline_bounds.get();
        if bounds.size.width <= px(0.) || !bounds.contains(&position) {
            return None;
        }
        let down = (position.y - bounds.origin.y) / bounds.size.height;
        Some(match down < 0.5 {
            true => DragKind::EndTrim,
            false => DragKind::StartOffset,
        })
    }

    /// How far the part `kind` shapes may go: the whole of its own track,
    /// as the pair stands in the list now.
    fn limit_for(&self, kind: DragKind, cx: &App) -> f64 {
        let Some(editing) = &self.editing else {
            return 0.;
        };
        let tracks = self.detail.read(cx).tracks();
        let at = match kind {
            DragKind::EndTrim => editing.from,
            DragKind::StartOffset => editing.from + 1,
        };
        match tracks.get(at) {
            Some(track) => edge_limit(track, kind.get(&editing.value)),
            None => kind.get(&editing.value),
        }
    }

    /// Starts shaping the join from a press on the timeline. The waveform
    /// follows the finger: dragging the outgoing lane right stops that
    /// track sooner, so more of its end is trimmed, and dragging the
    /// incoming lane right starts that track sooner, so less of its head
    /// is skipped.
    fn begin_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        // A press on a standing 10ms arrow is the arrow's, never a lane
        // drag's: the timeline's own handlers see every press inside it,
        // the arrows included, and a drag starting under the finger made
        // the arrows near impossible to press cleanly.
        if self.touched.is_some()
            && self.arrow_bounds.iter().any(|bounds| {
                let bounds = bounds.get();
                bounds.size.width > px(0.)
                    && position.x >= bounds.left() - px(6.)
                    && position.x <= bounds.right() + px(6.)
                    && position.y >= bounds.top() - px(6.)
                    && position.y <= bounds.bottom() + px(6.)
            })
        {
            return false;
        }
        let Some(editing) = &self.editing else {
            return false;
        };
        let value = editing.value;
        let Some(kind) = self.drag_kind_at(position) else {
            return false;
        };
        let bounds = self.timeline_bounds.get();
        let (_, _, total) = Self::span(&value);
        let per_px = total / f64::from(bounds.size.width).max(1.);
        let limit = self.limit_for(kind, cx);
        self.dragging = Some(Dragging {
            kind,
            start_x: f32::from(position.x),
            start_value: kind.get(&value),
            seconds_per_px: match kind {
                DragKind::EndTrim => per_px,
                DragKind::StartOffset => -per_px,
            },
            limit,
        });
        self.touched = Some(kind);
        self.arrows = None;
        cx.notify();
        true
    }

    /// Starts shaping the join from a press on a minimap, whose marker
    /// follows the finger along the whole track: right stops the outgoing
    /// track later, so less is trimmed, and starts the incoming one
    /// later, so more of its head is skipped.
    fn begin_minimap_drag(
        &mut self,
        outgoing: bool,
        position: Point<Pixels>,
        duration: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editing) = &self.editing else {
            return false;
        };
        let bounds = self.minimap_bounds[usize::from(!outgoing)].get();
        if duration <= 0. || bounds.size.width <= px(0.) || !bounds.contains(&position) {
            return false;
        }
        let kind = match outgoing {
            true => DragKind::EndTrim,
            false => DragKind::StartOffset,
        };
        let per_px = duration / f64::from(bounds.size.width).max(1.);
        let limit = self.limit_for(kind, cx);
        self.dragging = Some(Dragging {
            kind,
            start_x: f32::from(position.x),
            start_value: kind.get(&editing.value),
            seconds_per_px: match kind {
                DragKind::EndTrim => -per_px,
                DragKind::StartOffset => per_px,
            },
            limit,
        });
        self.touched = Some(kind);
        self.arrows = None;
        cx.notify();
        true
    }

    /// Shapes the join as the finger travels, without saving yet.
    fn move_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (Some(dragging), Some(editing)) = (&self.dragging, &mut self.editing) else {
            return;
        };
        let travelled =
            f64::from(f32::from(position.x) - dragging.start_x) * dragging.seconds_per_px;
        dragging.kind.set(
            &mut editing.value,
            dragging.start_value + travelled,
            dragging.limit,
        );
        cx.notify();
    }

    /// Lets a timeline drag go: the pair saves as it stands, the preview
    /// restarts with it, and the arrows stand a little longer.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging.take().is_none() {
            return;
        }
        self.save(cx);
        self.schedule_preview_restart(cx);
        self.show_arrows(cx);
        cx.notify();
    }

    /// One arrow press: the touched part steps 10ms the way the arrow
    /// points, the waveform following it, then saves and is heard.
    fn nudge(&mut self, kind: DragKind, direction: f64, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            return;
        }
        let limit = self.limit_for(kind, cx);
        let Some(editing) = &mut self.editing else {
            return;
        };
        // The waveform steps the way the arrow points, as a lane drag
        // moves it: right trims more of the outgoing end and skips less
        // of the incoming head.
        let step = match kind {
            DragKind::EndTrim => direction * NUDGE,
            DragKind::StartOffset => -direction * NUDGE,
        };
        let seconds = kind.get(&editing.value) + step;
        kind.set(&mut editing.value, seconds, limit);
        self.touched = Some(kind);
        self.save(cx);
        self.schedule_preview_restart(cx);
        self.show_arrows(cx);
        cx.notify();
    }

    /// Keeps the 10ms arrows standing a little while past the last touch.
    fn show_arrows(&mut self, cx: &mut Context<Self>) {
        self.arrows = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ARROWS_FOR).await;
            this.update(cx, |this, cx| {
                this.arrows = None;
                if this.dragging.is_none() {
                    this.touched = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// One of the two tracks the open pair joins, cover and name, standing
    /// over or under the timeline the way Spotify's editor stands them.
    fn track_row(&self, track: &Track, cx: &App) -> AnyElement {
        let theme = *cx.theme();
        div()
            .flex()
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
            // the track's length stands at the row's far end, where
            // Spotify's editor stands it beside the BPM and key Sonora
            // cannot be handed
            .when(!track.duration.is_zero(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(ui::clock(track.duration)),
                )
            })
            .into_any_element()
    }

    /// The level a waveform holds over the span from `from` to `to` seconds
    /// into its track, or `None` outside the track. A column a few seconds
    /// wide carries the energy under it, never its loudest level: taking
    /// the loudest would draw a mastered track's minimap at full height
    /// however quiet most of each column is.
    fn level_at(levels: &[f32], duration: f64, from: f64, to: f64) -> Option<f32> {
        if levels.is_empty() || duration <= 0. || to <= 0. || from >= duration {
            return None;
        }
        let first = ((from.max(0.) / duration) * levels.len() as f64) as usize;
        let last = (((to.min(duration) / duration) * levels.len() as f64).ceil() as usize)
            .clamp(first + 1, levels.len());
        let under = &levels[first..last];
        let squares = under
            .iter()
            .map(|level| f64::from(*level) * f64::from(*level))
            .sum::<f64>();
        Some((squares / under.len() as f64).sqrt() as f32)
    }

    /// The range a track's levels are spread over when drawn: from the
    /// level its quietest tenth stays under up to its loudest. A mastered
    /// track sits loud all along, so drawn against full scale alone its
    /// waveform is one slab at full height; spread over its own range it
    /// shows where the track rises and falls.
    fn range(levels: &[f32]) -> (f32, f32) {
        let mut sorted = levels.to_vec();
        sorted.sort_by(f32::total_cmp);
        let low = sorted
            .get((sorted.len() as f32 * QUIET_SHARE) as usize)
            .copied()
            .unwrap_or_default();
        (low, sorted.last().copied().unwrap_or_default())
    }

    /// How tall `level` draws within a track whose levels span `low` to
    /// `high`, as a share of the lane: the range itself fills what is above
    /// [`QUIET`], and anything quieter shrinks from there towards nothing,
    /// so silence still reads as silence.
    fn spread(level: f32, (low, high): (f32, f32)) -> f32 {
        if high <= low {
            return level;
        }
        match level < low {
            true => QUIET * level / low,
            false => QUIET + (1. - QUIET) * (level - low) / (high - low),
        }
    }

    /// One waveform as a single continuous shape filling `rect` top to
    /// bottom at its loudest, the way Spotify's editor draws it, rather
    /// than a row of separate bars with gaps between them. `shares` holds
    /// one height share per column across the rect, mirrored around its
    /// middle; a `None` column stands outside the track and breaks the
    /// shape there instead of drawing a line through silence that is not
    /// the track's.
    fn paint_wave(window: &mut Window, rect: Bounds<Pixels>, shares: &[Option<f32>], color: Hsla) {
        if shares.is_empty() || rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return;
        }
        let middle = rect.top() + rect.size.height / 2.;
        let x = |column: usize| {
            rect.left() + rect.size.width * ((column as f32 + 0.5) / shares.len() as f32)
        };
        let mut run: Vec<(usize, f32)> = Vec::new();
        let flush = |run: &mut Vec<(usize, f32)>, window: &mut Window| {
            if run.is_empty() {
                return;
            }
            // A lone column still stands a column wide, so a short run at
            // a track's edge does not vanish between its neighbours.
            let step = rect.size.width / shares.len() as f32;
            let mut outline: Vec<Point<Pixels>> = Vec::with_capacity(run.len() * 2 + 2);
            if run.len() == 1 {
                let (column, share) = run[0];
                let half = rect.size.height * share.clamp(0.02, 1.) / 2.;
                outline.extend([
                    point(x(column) - step / 2., middle - half),
                    point(x(column) + step / 2., middle - half),
                    point(x(column) + step / 2., middle + half),
                    point(x(column) - step / 2., middle + half),
                ]);
            } else {
                for (column, share) in run.iter() {
                    let half = rect.size.height * share.clamp(0.02, 1.) / 2.;
                    outline.push(point(x(*column), middle - half));
                }
                for (column, share) in run.iter().rev() {
                    let half = rect.size.height * share.clamp(0.02, 1.) / 2.;
                    outline.push(point(x(*column), middle + half));
                }
            }
            let mut path = PathBuilder::fill();
            path.add_polygon(&outline, true);
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
            run.clear();
        };
        for (column, share) in shares.iter().enumerate() {
            match share {
                Some(share) => run.push((column, *share)),
                None => flush(&mut run, window),
            }
        }
        flush(&mut run, window);
    }

    /// One whole track as a minimap, standing in for its track row while
    /// a lane was just touched, as Spotify's editor shows it: its waveform
    /// where one could be read, a plain band where not, with the span the
    /// join takes from it shaded and the edge the fade meets marked. The
    /// outgoing track shades from where its fade starts to where it stops;
    /// the incoming one from where it starts to where its fade ends.
    /// Dragging it moves that edge along the whole track, claimed so the
    /// page does not scroll under the finger.
    fn minimap(
        &self,
        track: &Track,
        outgoing: bool,
        value: &MixTransition,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let levels = track
            .id
            .as_ref()
            .and_then(|id| self.waveforms.read(cx).get(id));
        let duration = Some(track.duration.as_secs_f64()).filter(|duration| *duration > 0.);
        let (span_from, span_to, mark) = match (outgoing, duration) {
            (true, Some(duration)) => {
                let stops = (duration - value.end_trim).max(0.);
                let starts = (stops - value.fade_seconds).max(0.);
                (starts, stops, starts)
            }
            (false, Some(duration)) => {
                let starts = value.start_offset.min(duration);
                let ends = (starts + value.fade_seconds).min(duration);
                (starts, ends, ends)
            }
            _ => (0., 0., 0.),
        };
        let band = theme.muted_foreground.opacity(0.12);
        let wave = theme.muted_foreground.opacity(0.55);
        let shade = theme.progress_bar.opacity(0.25);
        let mark_color = theme.progress_bar;
        let bounds_cell = self.minimap_bounds[usize::from(!outgoing)].clone();
        let claimed = self.touch_claimed.clone();
        let editor = cx.entity().downgrade();
        let drag_seconds = duration.unwrap_or(0.);
        div()
            .id(match outgoing {
                true => "mix-minimap-prev",
                false => "mix-minimap-next",
            })
            .role(Role::Group)
            .aria_label(match outgoing {
                true => t!("mix-waveform-prev"),
                false => t!("mix-waveform-next"),
            })
            .relative()
            .w_full()
            .h(MINIMAP_HEIGHT)
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if this.begin_minimap_drag(outgoing, event.position, drag_seconds, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.dragging.is_some() {
                    this.move_drag(event.position, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_cell.set(bounds);
                        bounds
                    },
                    move |_, bounds, window, _| {
                        // The touch drag is claimed the way the timeline
                        // claims its own, so dragging the minimap shapes
                        // the join instead of scrolling the page.
                        window.on_mouse_event({
                            let claimed = claimed.clone();
                            let editor = editor.clone();
                            move |event: &TouchDragEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                match event.phase {
                                    TouchPhase::Started => {
                                        let began = editor
                                            .update(cx, |this, cx| {
                                                this.begin_minimap_drag(
                                                    outgoing,
                                                    event.start_position,
                                                    drag_seconds,
                                                    cx,
                                                )
                                            })
                                            .unwrap_or(false);
                                        if began {
                                            claimed.set(true);
                                            window.prevent_default();
                                        }
                                    }
                                    TouchPhase::Moved if claimed.get() => {
                                        window.prevent_default();
                                        editor
                                            .update(cx, |this, cx| {
                                                this.move_drag(event.position, cx)
                                            })
                                            .ok();
                                    }
                                    TouchPhase::Ended | TouchPhase::Cancelled if claimed.get() => {
                                        claimed.set(false);
                                        window.prevent_default();
                                        editor.update(cx, |this, cx| this.end_drag(cx)).ok();
                                    }
                                    _ => {}
                                }
                            }
                        });
                        let width = bounds.size.width;
                        let height = bounds.size.height;
                        window.paint_quad(fill(bounds, band));
                        if let (Some(levels), Some(duration)) = (&levels, duration) {
                            let range = Self::range(levels);
                            let columns = (f32::from(width) / 3.).max(1.) as usize;
                            let shares: Vec<Option<f32>> = (0..columns)
                                .map(|column| {
                                    let from = duration * column as f64 / columns as f64;
                                    let to = duration * (column + 1) as f64 / columns as f64;
                                    Self::level_at(levels, duration, from, to)
                                        .map(|level| Self::spread(level, range))
                                })
                                .collect();
                            Self::paint_wave(window, bounds, &shares, wave);
                        }
                        if let Some(duration) = duration.filter(|duration| *duration > 0.) {
                            let share = |at: f64| (at / duration).clamp(0., 1.) as f32;
                            window.paint_quad(fill(
                                gpui::Bounds::new(
                                    point(bounds.left() + width * share(span_from), bounds.top()),
                                    gpui::size(
                                        width * (share(span_to) - share(span_from)).max(0.),
                                        height,
                                    ),
                                ),
                                shade,
                            ));
                            window.paint_quad(fill(
                                gpui::Bounds::new(
                                    point(bounds.left() + width * share(mark), bounds.top()),
                                    gpui::size(px(2.), height),
                                ),
                                mark_color,
                            ));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// The preview's span as two lanes, the outgoing track over the
    /// incoming one: each lane's waveform where one could be read, its
    /// level line through the fade over that, the fade shaded, and a
    /// playhead where the looping preview stands. Dragging a lane moves
    /// that side's edge, and the touched part's 10ms arrows stand at the
    /// lane's sides.
    fn timeline(
        &self,
        value: &MixTransition,
        first: &Track,
        second: &Track,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let progress = self.playback.read(cx).mix_preview_progress();
        let plan = value.plan();
        let lead = Duration::from_secs_f64(LEAD);
        let total = lead + plan.fade + lead;
        let share =
            |at: Duration| (at.as_secs_f32() / total.as_secs_f32().max(f32::EPSILON)).clamp(0., 1.);
        let fade_from = share(lead);
        let fade_to = share(lead + plan.fade);
        let playhead = progress.map(|progress| share(progress.elapsed));
        let curve = value.curve;
        let lane = theme.muted_foreground.opacity(0.12);
        let shade = theme.progress_bar.opacity(0.18);
        let line = theme.progress_bar;
        let head = theme.foreground;
        let wave = theme.muted_foreground.opacity(0.55);
        let wave_fade = theme.progress_bar.opacity(0.75);
        // Each lane's slice of its track: the outgoing lane ends where the
        // track stops, the incoming one starts where the track starts,
        // and the span reaches the preview's lead either side.
        let span = total.as_secs_f64();
        let lanes_wave: [LaneWave; 2] = [first, second].map(|track| {
            let levels = track
                .id
                .as_ref()
                .and_then(|id| self.waveforms.read(cx).get(id))?;
            let duration = track.duration.as_secs_f64();
            if duration <= 0. {
                return None;
            }
            Some((levels, duration, 0.))
        });
        let mut lanes_wave = lanes_wave;
        if let Some((_, duration, starts)) = &mut lanes_wave[0] {
            *starts = *duration - value.end_trim - value.fade_seconds - LEAD;
        }
        if let Some((_, _, starts)) = &mut lanes_wave[1] {
            *starts = value.start_offset - LEAD;
        }
        let bounds_cell = self.timeline_bounds.clone();
        let claimed = self.touch_claimed.clone();
        let editor = cx.entity().downgrade();
        let arrows = self.touched.map(|kind| {
            let down = match kind {
                DragKind::EndTrim => 0.25,
                DragKind::StartOffset => 0.75,
            };
            let arrow = |side: usize,
                         id: &'static str,
                         icon: &'static str,
                         direction: f64,
                         name: SharedString| {
                let bounds_cell = self.arrow_bounds[side].clone();
                // Filled, field-tall and with a larger glyph, so the
                // arrows read over the waveform instead of blending into
                // it, and a finger or a laser lands on one without
                // hunting. The wrapper records where it stands and
                // occludes, so the press is the arrow's alone.
                div()
                    .relative()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_cell.set(bounds);
                                bounds
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        Button::new(id)
                            .large()
                            .primary()
                            .icon(icon)
                            .icon_size(px(24.))
                            .name(name)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.nudge(kind, direction, cx)),
                            ),
                    )
            };
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(down))
                .mt(px(-18.))
                .flex()
                .justify_between()
                .px_1()
                .child(arrow(
                    0,
                    "mix-nudge-left",
                    "icons/chevron-left.svg",
                    -1.,
                    t!("mix-nudge-left"),
                ))
                .child(arrow(
                    1,
                    "mix-nudge-right",
                    "icons/chevron-right.svg",
                    1.,
                    t!("mix-nudge-right"),
                ))
        });
        div()
            .id("mix-preview-timeline")
            .role(Role::Group)
            .aria_label(t!("mix-preview-timeline"))
            .relative()
            .w_full()
            .h(TIMELINE_HEIGHT)
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.begin_drag(event.position, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.dragging.is_some() {
                    this.move_drag(event.position, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_cell.set(bounds);
                        bounds
                    },
                    move |_, bounds, window, _cx| {
                        // The touch drag is claimed the way a scrubber
                        // claims its own, so the page does not scroll away
                        // under the finger shaping the join.
                        window.on_mouse_event({
                            let claimed = claimed.clone();
                            let editor = editor.clone();
                            move |event: &TouchDragEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                match event.phase {
                                    TouchPhase::Started => {
                                        let began = editor
                                            .update(cx, |this, cx| {
                                                this.begin_drag(event.start_position, cx)
                                            })
                                            .unwrap_or(false);
                                        if began {
                                            claimed.set(true);
                                            window.prevent_default();
                                        }
                                    }
                                    TouchPhase::Moved if claimed.get() => {
                                        window.prevent_default();
                                        editor
                                            .update(cx, |this, cx| {
                                                this.move_drag(event.position, cx)
                                            })
                                            .ok();
                                    }
                                    TouchPhase::Ended | TouchPhase::Cancelled if claimed.get() => {
                                        claimed.set(false);
                                        window.prevent_default();
                                        editor.update(cx, |this, cx| this.end_drag(cx)).ok();
                                    }
                                    _ => {}
                                }
                            }
                        });
                        let width = bounds.size.width;
                        let height = bounds.size.height;
                        // Each lane fills most of its half, so the wave
                        // stands tall the way Spotify's does; the halves'
                        // centres stay where the arrows stand.
                        let lane_h = height * 0.44;
                        let lanes = [bounds.top() + height * 0.03, bounds.top() + height * 0.53];
                        for top in lanes {
                            window.paint_quad(fill(
                                gpui::Bounds::new(
                                    point(bounds.left(), top),
                                    gpui::size(width, lane_h),
                                ),
                                lane,
                            ));
                        }
                        // the fade's span, shaded across both lanes
                        window.paint_quad(fill(
                            gpui::Bounds::new(
                                point(bounds.left() + width * fade_from, bounds.top()),
                                gpui::size(width * (fade_to - fade_from).max(0.), height),
                            ),
                            shade,
                        ));
                        // each lane's waveform over the span it previews,
                        // one continuous shape, lit through the fade's span
                        for (side, top) in lanes.into_iter().enumerate() {
                            let Some((levels, duration, starts)) = &lanes_wave[side] else {
                                continue;
                            };
                            let range = Self::range(levels);
                            let columns = (f32::from(width) / 3.).max(1.) as usize;
                            let shares: Vec<Option<f32>> = (0..columns)
                                .map(|column| {
                                    let from = starts + span * column as f64 / columns as f64;
                                    let to = starts + span * (column + 1) as f64 / columns as f64;
                                    Self::level_at(levels, *duration, from, to)
                                        .map(|level| Self::spread(level, range))
                                })
                                .collect();
                            let rect = gpui::Bounds::new(
                                point(bounds.left(), top),
                                gpui::size(width, lane_h),
                            );
                            Self::paint_wave(window, rect, &shares, wave);
                            if fade_to > fade_from {
                                let lit = gpui::Bounds::new(
                                    point(bounds.left() + width * fade_from, top),
                                    gpui::size(width * (fade_to - fade_from), lane_h),
                                );
                                window.with_content_mask(
                                    Some(ContentMask { bounds: lit }),
                                    |window| Self::paint_wave(window, rect, &shares, wave_fade),
                                );
                            }
                        }
                        // each side's level through the span: held, traded
                        // over the fade by the curve, then held again
                        for (side, top) in lanes.into_iter().enumerate() {
                            let points: Vec<_> = (0..=48)
                                .map(|step| {
                                    let at = step as f32 / 48.;
                                    let t = if fade_to > fade_from {
                                        ((at - fade_from) / (fade_to - fade_from)).clamp(0., 1.)
                                    } else if at < fade_from {
                                        0.
                                    } else {
                                        1.
                                    };
                                    let (outgoing, incoming) = curve.gains(t);
                                    let gain = match side {
                                        0 => outgoing,
                                        _ => incoming,
                                    };
                                    point(
                                        bounds.left() + width * at,
                                        top + lane_h * (1. - gain.clamp(0., 1.)),
                                    )
                                })
                                .collect();
                            let mut path = PathBuilder::stroke(px(2.));
                            path.add_polygon(&points, false);
                            if let Ok(path) = path.build() {
                                window.paint_path(path, line);
                            }
                        }
                        // where the fade ends; its length is the slider's
                        // to shape, so nothing here is gripped
                        if fade_to > fade_from {
                            window.paint_quad(fill(
                                gpui::Bounds::new(
                                    point(bounds.left() + width * fade_to, bounds.top()),
                                    gpui::size(px(2.), height),
                                ),
                                line,
                            ));
                        }
                        if let Some(at) = playhead {
                            window.paint_quad(fill(
                                gpui::Bounds::new(
                                    point(bounds.left() + width * at, bounds.top()),
                                    gpui::size(px(2.), height),
                                ),
                                head,
                            ));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(arrows)
            .into_any_element()
    }

    /// One category row and whatever stands open under it, the way
    /// Spotify's editor stands its categories: the category's name at
    /// the head of the row behind its colour, what it currently holds at
    /// the far end, and a chevron for opening it. Volume holds the
    /// pair's real controls; a category not built yet holds a plain
    /// word saying so, and beat matching says why it cannot be had.
    fn category(
        &self,
        category: Category,
        value: &MixTransition,
        first: &Track,
        second: &Track,
        curves: Option<TabBar>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let open = self.expanded == Some(category);
        let name = i18n::lookup(category.key(), None);
        // what the category currently holds, at the row's far end: the
        // fade's preset or custom for volume, and for the rest that
        // nothing is built there yet
        let saved = self.editing.as_ref().is_some_and(|editing| editing.saved);
        let holds = match category {
            Category::Volume if !saved => t!("mix-chip-none"),
            Category::Volume => match value.preset() {
                Some(preset) => i18n::lookup(preset.key, None),
                None => t!("mix-chip-custom"),
            },
            _ => t!("mix-category-coming"),
        };
        let body = match (category, open) {
            (Category::Volume, true) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(Field::ALL.map(|field| {
                        // an edge slider runs the whole of its own track
                        let limit = match field {
                            Field::EndTrim => edge_limit(first, value.end_trim),
                            Field::StartOffset => edge_limit(second, value.start_offset),
                            _ => 0.,
                        };
                        self.slider(field, value, limit, cx)
                    }))
                    .when_some(curves, |column, curves| {
                        column.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(Label::new(t!("mix-curve")).spoken("mix-curve-label"))
                                .child(div().flex().child(curves)),
                        )
                    })
                    .into_any_element(),
            ),
            (Category::BeatMatching, true) => Some(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(t!("mix-beat-detail"))
                    .into_any_element(),
            ),
            (_, true) => Some(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(t!("mix-category-coming-detail"))
                    .into_any_element(),
            ),
            (_, false) => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id(category.id())
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .aria_expanded(open)
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_none()
                            .w(px(3.))
                            .h(theme.text(Text::Body))
                            .rounded_full()
                            .bg(category.accent(&theme)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(category != Category::Volume, |name| {
                                name.text_color(theme.muted_foreground)
                            })
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.text(Text::Small))
                            .text_color(theme.muted_foreground)
                            .child(holds),
                    )
                    .child(
                        svg()
                            .path(icons::path(match open {
                                true => "icons/chevron-up.svg",
                                false => "icons/chevron-down.svg",
                            }))
                            .size(theme.text(Text::Body))
                            .flex_none()
                            .text_color(theme.muted_foreground),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.expanded = match this.expanded == Some(category) {
                            true => None,
                            false => Some(category),
                        };
                        cx.notify();
                    })),
            )
            .when_some(body, |column, body| column.child(body))
            .into_any_element()
    }

    fn slider(
        &self,
        field: Field,
        value: &MixTransition,
        limit: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
                        Scrubber::new(&self.sliders[field as usize], field.fraction(value, limit))
                            .name(name)
                            .value(label)
                            .colors(
                                theme.progress_bar,
                                theme.muted_foreground.opacity(0.3),
                                theme.foreground,
                            )
                            .on_move(cx.listener(move |this, fraction: &f32, _, cx| {
                                if let Some(editing) = &mut this.editing {
                                    field.set(&mut editing.value, *fraction, limit);
                                    cx.notify();
                                }
                            }))
                            .on_release(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                this.save(cx);
                                this.schedule_preview_restart(cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for MixEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editing) = &self.editing else {
            return div().into_any_element();
        };
        // The preview's playhead glides frame by frame while it sounds.
        // Left to the twice-a-second position reports it jumps half a
        // second of the span at a time, which a wide landscape timeline
        // shows as a jerky step rather than a moving line.
        {
            let playback = self.playback.read(cx);
            if playback.mix_previewing() && matches!(playback.state(), PlaybackState::Playing) {
                window.request_animation_frame();
            }
        }
        let (from, value, saved) = (editing.from, editing.value, editing.saved);
        let tracks = self.detail.read(cx).tracks();
        let (Some(first), Some(second)) = (tracks.get(from), tracks.get(from + 1)) else {
            // The pair went from under the screen without sync seeing it,
            // so there is nothing to draw and no way left to close it by
            // hand. End the editing, and the preview with it, rather than
            // leaving the loop sounding behind a screen that is not there.
            let editor = self.me.clone();
            cx.defer(move |cx| {
                editor.update(cx, |this, cx| this.end_editing(cx)).ok();
            });
            return div().into_any_element();
        };
        let (first, second) = (first.clone(), second.clone());
        let theme = *cx.theme();

        // The preset row stands the way Spotify's editor stands it:
        // none first, lit while the pair has no transition saved
        // against it, then custom, lit while the fade is the
        // listener's own shape, then the presets sideways. Picking a
        // preset shapes the fade and curve alone; where either track
        // starts or stops stays where it was put. Picking none forgets
        // the saved join and stands the pair at a plain join, and
        // picking custom from none saves the join as it stands.
        let chosen = match saved {
            false => PresetPick::None,
            true => match MIX_PRESETS
                .iter()
                .position(|preset| Some(*preset) == value.preset())
            {
                Some(index) => PresetPick::Preset(index),
                None => PresetPick::Custom,
            },
        };
        let presets =
            TabBar::segmented(
                "mix-presets",
                [
                    (PresetPick::None, t!("mix-chip-none")),
                    (PresetPick::Custom, t!("mix-chip-custom")),
                ]
                .into_iter()
                .chain(MIX_PRESETS.iter().enumerate().map(|(index, preset)| {
                    (PresetPick::Preset(index), i18n::lookup(preset.key, None))
                })),
                chosen,
                cx.listener(|this, picked: &PresetPick, _, cx| match picked {
                    PresetPick::None => this.pick_none(cx),
                    PresetPick::Custom => {
                        if this.editing.as_ref().is_some_and(|editing| !editing.saved) {
                            this.save(cx);
                            this.schedule_preview_restart(cx);
                        }
                    }
                    PresetPick::Preset(index) => {
                        if let Some(editing) = &mut this.editing {
                            editing.value.apply_preset(MIX_PRESETS[*index]);
                            this.save(cx);
                            this.schedule_preview_restart(cx);
                        }
                    }
                }),
            )
            .name(t!("mix-preset"))
            .max_w_full()
            .restrict_to_axis()
            .reveal(Some(chosen.place()));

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
                    this.schedule_preview_restart(cx);
                }
            }),
        )
        .name(t!("mix-curve"))
        .max_w_full()
        .restrict_to_axis();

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
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(match previewing {
                        true => t!("mix-preview-looping"),
                        false => t!("mix-preview"),
                    }),
            )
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auto_preview = true;
                                this.preview(cx);
                            })),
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

        let playlist = self
            .detail
            .read(cx)
            .playlist()
            .map(|list| list.name.clone());
        // What the lanes could not draw says so, rather than leaving the
        // envelope to look like a waveform that is not there.
        let waveforms = self.waveforms.read(cx);
        let drawn = [&first, &second]
            .map(|track| track.id.as_ref().and_then(|id| waveforms.get(id)).is_some());
        let reading = [&first, &second]
            .iter()
            .any(|track| track.id.as_ref().is_some_and(|id| waveforms.loading(id)));
        let waveform_note = match (drawn, reading) {
            ([false, false], true) => Some(t!("mix-waveform-loading")),
            ([false, false], false) => Some(t!("mix-waveform-unavailable")),
            _ => None,
        };
        let modal = Modal::new("mix-editor", t!("mix-editor-title"))
            .page()
            .close_button()
            .focus(self.focus.handle())
            .when_some(playlist, |modal, name| modal.detail(name))
            .child(match self.touched.is_some() {
                true => self.minimap(&first, true, &value, cx),
                false => self.track_row(&first, cx),
            })
            .child(self.timeline(&value, &first, &second, cx))
            .child(match self.touched.is_some() {
                true => self.minimap(&second, false, &value, cx),
                false => self.track_row(&second, cx),
            })
            .child(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(t!("mix-drag-hint")),
            )
            .when_some(waveform_note, |modal, note| {
                modal.child(
                    div()
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            })
            .child(preview)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Separator::horizontal().flex_1())
                            .child(
                                div()
                                    .text_size(theme.text(Text::Small))
                                    .text_color(theme.muted_foreground)
                                    .child(t!("mix-preset")),
                            )
                            .child(Separator::horizontal().flex_1()),
                    )
                    .child(div().flex().child(presets)),
            )
            .child(div().flex().flex_col().children({
                let mut curves = Some(curves);
                Category::ALL.map(|category| {
                    let curves = match category {
                        Category::Volume => curves.take(),
                        _ => None,
                    };
                    self.category(category, &value, &first, &second, curves, cx)
                })
            }))
            .child(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(match saved {
                        true => t!("mix-saved"),
                        false => t!("mix-chip-none"),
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
