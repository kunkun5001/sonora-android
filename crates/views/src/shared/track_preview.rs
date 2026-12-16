//! The track a sideways swipe is about to skip to, shown peeking in while
//! the finger is still down, the way a phone player previews the next song.

use gpui::prelude::*;
use gpui::{App, Entity, Pixels, SharedString, div};
use state::{Playback, QueuePosition, Repeat};
use ui::{ActiveTheme as _, Artwork};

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
/// The mini player sets its own row-sized version in the row's slot.
pub(crate) fn preview_card(track: &music::Track, side: Pixels, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_5()
        .w(side)
        .child(Artwork::new(track.cover.clone()).size(side))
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
