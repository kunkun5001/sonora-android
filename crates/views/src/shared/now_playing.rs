use std::cell::Cell;
use std::rc::Rc;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Window,
    canvas, div,
};
use i18n::t;
use music::features::TrackOpensDetails;
use router::Destination;
use state::{Playback, QueuePosition, Shelf, Sonora};
use ui::{ActiveTheme as _, Badge, ClippedText, Perch, Pinnable, Sparkle, Tails as _};

use crate::shared::ahead::LinkAhead as _;
use crate::shared::artist_links::ArtistLinks as _;
use crate::shared::pins::Pinned as _;
use crate::shared::transport::LikeButton;

/// Opens the track menu of the view that draws the details at the pointer's window position.
type OpenMenu<V> = fn(&mut V, Point<Pixels>, &mut Window, &mut Context<V>);

/// Where the details stand, which decides where the heart sits and whether the title and
/// artists are links. The heart stands to the title's right in the bar, at the title
/// row's right end in the fullscreen player, and outside this block altogether in the
/// portrait mini player, beside its play button at the row's right end.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetailsMode {
    /// The landscape player bar: title and artist links live, heart beside the title.
    Bar,
    /// The portrait floating mini player: no links at all, since a tap on the block opens
    /// the fullscreen player instead of jumping to the album. The right-click menu stays.
    PortraitMini,
    /// The fullscreen player's narrow bar: links live, heart at the title row's right end.
    Fullscreen,
}

/// The playing track's title and artist links with its explicit badge and heart, the way the
/// player bar draws them beside its cover. A sparkle leads the title when smart shuffle
/// recommended the song. The fullscreen player draws the same block where the
/// bar has it, so the two read as one. Its two lines are spaced like a track row's stacked title
/// and artists. `centered` keeps the title centred without moving the
/// heart into it, and a right click on the title calls `open_menu`. `mode` says where the
/// block stands; see [`DetailsMode`]. `actions_bounds`, when given, hears
/// where the heart's row last drew, for a gesture over the whole block that
/// has to leave the heart its own tap.
pub(crate) fn track_details<V: 'static>(
    track: Option<&music::Track>,
    playback: &Entity<Playback>,
    centered: bool,
    mode: DetailsMode,
    open_menu: OpenMenu<V>,
    actions_bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
    marquee: Option<Pixels>,
    cx: &mut Context<V>,
) -> gpui::Div {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let artists = theme.text(ui::Text::Small);
    let explicit = track.is_some_and(|track| track.explicit);
    let recommended = track.is_some()
        && playback
            .read(cx)
            .shown_queue(cx)
            .recommended(QueuePosition::Current, cx);
    let title = match track {
        Some(track) => {
            let name = SharedString::from(track.name.clone());
            let page = match mode {
                DetailsMode::PortraitMini => None,
                _ => title_page(track, cx),
            };
            div()
                .id("now-playing-track")
                .when_some(track.pin(), Pinnable::pin)
                .map(|this| match page {
                    Some(page) => this
                        .aria_label(name.clone())
                        .hover(|style| style.underline())
                        .link_ahead(page),
                    None => this.role(Role::Label).aria_value(name.clone()),
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        open_menu(this, event.position, window, cx);
                    }),
                )
                .map(|this| match marquee {
                    // The mini player scrolls a title too long for its slot
                    // sideways instead of ellipsizing it, the way Spotify
                    // does: the whole line stands inside a clipped box and
                    // travels left by the offset the bar counted.
                    Some(offset) => this.flex_1().min_w_0().overflow_hidden().child(
                        div()
                            .whitespace_nowrap()
                            .layer_translate(gpui::point(-offset, Pixels::ZERO))
                            .child(name),
                    ),
                    None => this
                        .child(ClippedText::new("title", name).perch(Perch::Above))
                        .min_w_0()
                        .truncate()
                        .tails(),
                })
        }
        None => div()
            .id("now-playing-album")
            .role(Role::Status)
            .aria_label(t!("player-nothing-playing"))
            .child(t!("player-nothing-playing"))
            .min_w_0()
            .text_color(muted)
            .truncate(),
    };
    let actions = div()
        .id("now-playing-actions")
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .when_some(actions_bounds, |this, bounds| {
            this.child(
                canvas(move |at, _, _| bounds.set(at), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
        })
        .when(explicit, |this| {
            this.child(div().flex_none().child(Badge::explicit()))
        })
        // The mini player's heart stands beside its play button instead, so
        // it never sits in the swipe's way between title and transport.
        .when(mode != DetailsMode::PortraitMini, |this| {
            this.child(LikeButton::new(track, playback, cx))
        });
    let headline = match centered {
        true => {
            // Equal clearance on both sides keeps the title itself centered. Actions sit
            // outside its measured width and remain reachable even for a truncated title.
            let clearance = theme.metrics.control_small
                * match explicit {
                    true => 2.,
                    false => 1.,
                }
                + theme.metrics.pad;
            div().w_full().flex().justify_center().px(clearance).child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .min_h(theme.text(ui::Text::Body) * ui::STACKED_LEADING)
                    .when(recommended, |this| this.child(Sparkle::new()))
                    .child(title)
                    .child(
                        actions
                            .absolute()
                            .left(gpui::relative(1.))
                            .ml(theme.metrics.pad * 0.5)
                            .top_0()
                            .bottom_0(),
                    ),
            )
        }
        // The row is one line of the title tall, so the heart beside it reaches past it rather
        // than pushing the artist line down.
        false => {
            let row = div()
                .w_full()
                .flex()
                .min_w_0()
                .items_center()
                .h(theme.text(ui::Text::Body) * ui::STACKED_LEADING)
                .gap_1()
                .when(recommended, |this| this.child(Sparkle::new()));
            // The heart stands to the title's right; in the fullscreen player the title
            // takes the row's slack so the heart lands on its right end.
            match mode {
                DetailsMode::Fullscreen => row.child(title.flex_1()).child(actions),
                _ => row.child(title).child(actions),
            }
        }
    };
    div()
        .flex()
        .flex_col()
        .line_height(gpui::relative(ui::STACKED_LEADING))
        .gap_1p5()
        // Both lines stretch to the block's width and centre their own content, since a line
        // centred by the block takes its whole text's width and runs past the block.
        .justify_center()
        .flex_1()
        .min_w_0()
        .child(headline)
        // A track with no artist, as a radio station is, keeps its title centred beside the cover
        .when_some(
            track.filter(|track| !track.artists.is_empty()),
            |this, track| match mode {
                // No artist links in the mini player: the line is plain text and a tap on
                // it opens the fullscreen player with the rest of the block.
                DetailsMode::PortraitMini => this.child(
                    div()
                        .id("now-playing-artist")
                        .role(Role::Label)
                        .aria_value(SharedString::from(track.artists.clone()))
                        .min_w_0()
                        .truncate()
                        .text_size(artists)
                        .text_color(muted)
                        .child(SharedString::from(track.artists.clone())),
                ),
                _ => this.child(
                    ui::InlineLinks::artists(
                        "now-playing-artist",
                        &track.artist_refs,
                        track.artists.clone(),
                        muted,
                    )
                    .text_size(artists)
                    .when(centered, |this| this.justify_center())
                    .truncate(),
                ),
            },
        )
}

/// The page the title of `track` opens: the song's own where its provider's songs stand on their
/// own or the song came out on no album, and its album otherwise. `None` for a song with neither,
/// such as a radio station's.
pub(crate) fn title_page(track: &music::Track, cx: &App) -> Option<Destination> {
    let id = track.id.as_ref().filter(|id| !id.is_station());
    let alone = id.is_some_and(|id| {
        Sonora::global(cx)
            .session
            .read(cx)
            .features_of(Shelf::of_track(id))
            .has::<TrackOpensDetails>()
    });
    match (&track.album_id, id) {
        (Some(album), _) if !alone => Some(Destination::Album(album.text().into())),
        (_, id) => id.map(|id| Destination::Song(id.to_string().into())),
    }
}
