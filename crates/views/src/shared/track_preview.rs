//! The track a sideways swipe is about to skip to, shown peeking in while
//! the finger is still down, the way a phone player previews the next song.

use gpui::prelude::*;
use gpui::{App, Entity, Pixels, SharedString, Window, div};
use state::{Playback, QueuePosition, Repeat};
use ui::{ActiveTheme as _, Artwork, Springs, Sprung};

/// How far a sideways swipe travels before the preview page beside the
/// playing one stands fully opaque. The page itself never closes the gap
/// to the playing page: both move together at a fixed spacing, the way a
/// carousel's pages do, and the fade only softens the page appearing at
/// the screen's edge when the swipe locks, and leaving when it springs
/// back home.
pub(crate) const PREVIEW_FADE: f32 = 24.;

/// How opaque the preview page stands at a swipe offset of `offset`
/// pixels from the playing page's place.
pub(crate) fn preview_opacity(offset: f32) -> f32 {
    (offset.abs() / PREVIEW_FADE).clamp(0., 1.)
}

/// A sideways swipe let go, settling the two pages where they belong: back
/// to the playing page's place when the swipe fell short, or on to the
/// preview page's place when it committed, so the skip itself lands only
/// once the preview stands where the playing page stood and nothing jumps
/// at the change. The spring starts at the finger's own speed.
pub(crate) struct SideSettle {
    spring: Sprung,
    /// Where the pages are headed: zero for a swipe let go short, a page's
    /// pitch toward the preview for one that committed.
    target: f32,
    /// Which way the committed skip goes, `None` for a swipe let go short.
    skip: Option<bool>,
    /// The track playing when the swipe committed, so a skip whose page
    /// was still travelling while the track changed some other way does
    /// not then skip again from the new track.
    from: Option<music::TrackId>,
    /// Whether the landing skip has already been handed to the next
    /// frame, so render does not hand it over twice.
    scheduled: bool,
}

impl SideSettle {
    /// A settle starting at `offset` pixels, moving at `velocity` pixels a
    /// second, headed for `target`.
    pub(crate) fn new(
        offset: f32,
        velocity: f32,
        target: f32,
        skip: Option<bool>,
        from: Option<music::TrackId>,
    ) -> Self {
        let mut spring = Sprung::at(offset);
        spring.set_velocity(velocity);
        Self {
            spring,
            target,
            skip,
            from,
            scheduled: false,
        }
    }

    /// How far beside its place the playing page stands now.
    pub(crate) fn offset(&self) -> f32 {
        self.spring.position()
    }

    /// Whether the preview page is the next track, standing to the right.
    /// A swipe let go short keeps the side it was heading for.
    pub(crate) fn forward(&self) -> bool {
        self.skip.unwrap_or_else(|| self.offset() < 0.)
    }

    /// Whether this settle committed to a skip, rather than falling short.
    pub(crate) fn committed(&self) -> bool {
        self.skip.is_some()
    }

    /// Marks the landing skip as handed to the next frame, answering
    /// whether this call was the one to hand it over. The skip waits a
    /// frame because the settle lands while the player draws, and the
    /// preview page standing in the playing page's place covers the wait.
    pub(crate) fn mark_scheduled(&mut self) -> bool {
        !std::mem::replace(&mut self.scheduled, true)
    }

    /// Steps the pages toward their place and answers whether they have
    /// landed, within half a pixel, where the caller makes the skip a
    /// committed swipe owes and drops the settle.
    pub(crate) fn step(&mut self, window: &Window, cx: &App) -> bool {
        self.spring
            .follow(self.target, Springs::RESPONSIVE, 0.5, window, cx)
            == self.target
    }

    /// The skip this settle owes once it lands, if the track it committed
    /// from is still the one playing.
    pub(crate) fn owed_skip(&self, playback: &Entity<Playback>, cx: &App) -> Option<bool> {
        let forward = self.skip?;
        let shown = playback.read(cx).shown_track(cx).and_then(|track| track.id);
        (shown == self.from).then_some(forward)
    }
}

/// The track skipping `forward` from the shown one lands on, as far as the
/// shown queue can say: the first playable track still to come, or the last
/// playable one already played going back. Repeat-all wraps to the queue's
/// first playable track once nothing is ahead, as the skip itself does.
/// A live station's next is not in the queue to preview, and neither is a
/// queue with nothing that way, so those answer `None` and the swipe
/// simply shows no preview. Shuffle needs no special case: the queue
/// already stands in the order shuffle lined up.
pub(crate) fn preview_track(
    playback: &Entity<Playback>,
    forward: bool,
    cx: &App,
) -> Option<music::Track> {
    let playback = playback.read(cx);
    if playback.shown_listen_mode(cx).live() {
        return None;
    }
    let queue = playback.shown_queue(cx);
    let sections = &queue.sections;
    match forward {
        true => (0..sections.upcoming)
            .filter_map(|at| queue.track(QueuePosition::Upcoming(at), cx))
            .find(|track| track.playable)
            .or_else(|| {
                // Nothing playable ahead: repeat-all rewinds to the first
                // playable track the queue holds, past first.
                (playback.shown_repeat(cx) == Repeat::All).then(|| {
                    (0..sections.past)
                        .filter_map(|at| queue.track(QueuePosition::Past(at), cx))
                        .find(|track| track.playable)
                        .or_else(|| queue.track(QueuePosition::Current, cx))
                })?
            }),
        false => (0..sections.past)
            .rev()
            .filter_map(|at| queue.track(QueuePosition::Past(at), cx))
            .find(|track| track.playable),
    }
}

/// The preview itself: a replica of the fullscreen player's cover and meta
/// column — the cover `side` across, then the title and artist at the meta
/// row's own sizes and gaps, centred — so the incoming page lines up with
/// the one it replaces instead of floating beside it as a smaller card.
/// `cover` is the large artwork the caller sized up for the page; the
/// track's own thumbnail would show its pixels at this size, and the page
/// landing in place would then sharpen as the playing cover's large layer
/// fades in over it. The mini player sets its own row-sized version in
/// the row's slot.
pub(crate) fn preview_card(
    track: &music::Track,
    cover: Option<SharedString>,
    side: Pixels,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_5()
        .w(side)
        // The fullscreen cover rounds at twice the theme radius; the preview
        // stands in its place, so it takes the same corners rather than the
        // artwork default, which is held to a few pixels for small covers.
        .child(
            Artwork::new(cover)
                .size(side)
                .corner_radius(theme.radius * 2.),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .text_center()
                        .text_size(theme.text(ui::Text::Title))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(SharedString::from(track.name.clone())),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .text_center()
                        .text_size(theme.text(ui::Text::Body))
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(track.artists.clone())),
                ),
        )
}

/// How long the covers take to settle side by side as a mixed join starts,
/// and for the incoming one to take the whole place as it ends. A fade
/// shorter than twice this spends half of itself on each.
const MIX_SETTLE: f32 = 0.7;
/// How wide each cover stands beside the other, as a share of the playing
/// cover's side, and how far each centre sits from the middle.
const MIX_PAIR_SCALE: f32 = 0.46;
const MIX_PAIR_X: f32 = 0.26;
/// Where a cover enters from and leaves to, in cover sides from the middle.
const MIX_OFF_X: f32 = 0.78;

/// Where the two covers stand while a mixed join sounds, the way Spotify
/// shows one: the outgoing cover shrinks and steps left, the incoming one
/// slides in beside it, the pair stands through the fade, and at the end
/// the incoming cover grows back to the whole place while the outgoing one
/// leaves. Scales and offsets are shares of the playing cover's side, the
/// offset from its centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MixPose {
    pub from_scale: f32,
    pub from_x: f32,
    pub from_opacity: f32,
    pub to_scale: f32,
    pub to_x: f32,
    /// How far the incoming title has arrived, 0 to 1.
    pub enter: f32,
    /// Whether the covers are still travelling, rather than standing paired.
    pub moving: bool,
}

/// The pose `elapsed` into a fade of `fade`.
pub(crate) fn mix_pose(elapsed: std::time::Duration, fade: std::time::Duration) -> MixPose {
    let fade = fade.as_secs_f32();
    let elapsed = elapsed.as_secs_f32().clamp(0., fade.max(0.));
    let settle = MIX_SETTLE.min(fade / 2.).max(f32::EPSILON);
    let enter = smooth(elapsed / settle);
    let leave = smooth((elapsed - (fade - settle)) / settle);
    MixPose {
        from_scale: lerp(1., MIX_PAIR_SCALE, enter),
        from_x: lerp(lerp(0., -MIX_PAIR_X, enter), -MIX_OFF_X, leave),
        from_opacity: 1. - leave,
        to_scale: lerp(MIX_PAIR_SCALE, 1., leave),
        to_x: lerp(lerp(MIX_OFF_X, MIX_PAIR_X, enter), 0., leave),
        enter,
        moving: enter < 1. || (leave > 0. && leave < 1.),
    }
}

/// A share eased at both ends, held inside 0 to 1.
fn smooth(share: f32) -> f32 {
    let share = share.clamp(0., 1.);
    share * share * (3. - 2. * share)
}

fn lerp(from: f32, to: f32, share: f32) -> f32 {
    from + (to - from) * share
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_mix_starts_on_the_outgoing_cover_and_ends_on_the_incoming() {
        let start = mix_pose(Duration::ZERO, Duration::from_secs(5));
        assert_eq!(start.from_scale, 1.);
        assert_eq!(start.from_x, 0.);
        assert_eq!(start.enter, 0.);

        let end = mix_pose(Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(end.to_scale, 1.);
        assert_eq!(end.to_x, 0.);
        assert_eq!(end.from_opacity, 0.);
        assert!(!end.moving);
    }

    #[test]
    fn the_covers_stand_paired_through_the_middle_of_a_fade() {
        let middle = mix_pose(Duration::from_millis(2500), Duration::from_secs(5));
        assert_eq!(middle.from_scale, MIX_PAIR_SCALE);
        assert_eq!(middle.to_scale, MIX_PAIR_SCALE);
        assert_eq!(middle.from_x, -MIX_PAIR_X);
        assert_eq!(middle.to_x, MIX_PAIR_X);
        assert!(!middle.moving);
    }

    #[test]
    fn a_short_fade_still_lands_on_the_incoming_cover() {
        let end = mix_pose(Duration::from_millis(500), Duration::from_millis(500));
        assert_eq!(end.to_scale, 1.);
        assert_eq!(end.to_x, 0.);
    }
}
