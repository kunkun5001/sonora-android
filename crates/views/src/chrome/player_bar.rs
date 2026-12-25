use router::Destination;
use ui::ActiveTheme as _;

use gpui::accesskit::Role;
use gpui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Entity, EventEmitter, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, SharedString, Stateful,
    Task, TouchDragEvent, TouchPhase,
};
use gpui::{Div, Window, canvas, div, px, rems};
use i18n::t;
use input::ToggleFullscreen;
use state::{
    AppSettings, Item, Playback, PlayerBarIsland, PlayerBarLayout, Queue, QueuePosition, Slot,
    Sonora, Variant,
};
use ui::{
    Artwork, Button, FingerVelocity, Flight, Glass as _, Pinnable, Popup, Room, Scrollbar,
    ScrubberState, Springs, Sprung,
};

use crate::chrome::Chrome;
use crate::chrome::panels;
use crate::chrome::sessions_button::SessionsButton;
use crate::chrome::timeline::{Released, Timeline};
use crate::chrome::{jam, members};
use crate::shared::ahead::LinkAhead as _;
use crate::shared::menus::ItemMenu;
use crate::shared::now_playing::{DetailsMode, track_details};
use crate::shared::pins::Pinned as _;
use crate::shared::seek::moved;
use crate::shared::shell_swap::{
    COVER_FLIGHT, FLICK_SPEED, LOCK_SLOP, Phase, SCRUB_COMMIT, SCRUB_SPAN, SIDE_FLICK_SPEED,
    ShellDrag, ShellScrub, ShellSwap,
};
use crate::shared::track_preview::{SideSettle, mix_pose, preview_opacity, preview_track};
use crate::shared::transport::{LikeButton, Transport};
use crate::shared::volume::{RisingVolume, VolumeHost, rising_volume, volume_slider};

const SEEK_MAX: f32 = 680.;
/// The widest either side of the classic bar grows. Past it the extra room
/// becomes margin at both ends instead of stretching the title and the volume
/// away from the transport, so a very wide window (a Quest panel pulled
/// large) keeps the proportions of an ordinary desktop window.
const SIDE_MAX: f32 = 480.;
const VOLUME_WIDTH: f32 = 110.;
/// The least a volume slider that gives way to the seek bar shrinks to.
const VOLUME_TIGHT: f32 = 72.;
/// How wide a small icon button draws: `SMALL_INSET` on each side of a 16 px icon. Every button
/// on the classic bar's right side is one, the sessions picker included.
const ICON_BUTTON: f32 = 32.;
/// The icon inside one of those buttons.
const ICON_GLYPH: f32 = 16.;
/// The classic bar's spacing in rems: its `px_5` at either end, its `gap_4` between the three
/// columns, the right side's `gap_2` between its groups, the `gap_1` between the panel buttons
/// and the volume group's `gap_1` between the mute button and the slider.
const BAR_PAD: f32 = 1.25;
const COLUMN_GAP: f32 = 1.;
const SIDE_GAP: f32 = 0.5;
const TOOL_GAP: f32 = 0.25;
const VOLUME_GAP: f32 = 0.25;
/// The gap between the cover and the title in a now playing row, in rems.
pub(crate) const COVER_GAP: f32 = 0.75;
/// The width the classic bar's middle column holds while the volume slider gives way beside
/// it, the least it shrinks to before the volume folds into a button, and the least it takes
/// once the volume has folded, about the transport's own width over a short seek bar.
const SEEK_KEEP: f32 = 300.;
const SEEK_LEAST: f32 = 260.;
const SEEK_FLOOR: f32 = 220.;
/// The room a side of the classic bar keeps for the track's title once the volume has folded,
/// as a share of the cover metric.
const TITLE_ROOM: f32 = 1.4;
/// The transport's `gap_2` between its buttons, and the centred bar's `gap_3` between its cover
/// and its transport, in rems.
const TRANSPORT_GAP: f32 = 0.5;
const WING_GAP: f32 = 0.75;
/// The stacked bar's `gap_2` between its two rows, in rems.
const STACK_GAP: f32 = 0.5;
/// The minimal row's `gap_5` between its transport, its middle and its tools, in rems.
const MINIMAL_GAP: f32 = 1.25;
/// The least the minimal row's middle keeps for the cover and the title beside it, as a share
/// of the cover metric.
const MINIMAL_MIDDLE: f32 = 1.3;
/// How far below what stands over it the middle of the slim seek line stands, and as far again
/// the row's content runs on below it, in pads. The line's hit area reaches no higher, so it
/// never covers the artist link over it.
pub(crate) const LINE_DROP: f32 = 0.5;
/// The space inside the minimal bar above its content and below it, in pads.
const MINIMAL_INSET: f32 = 1.;
/// How far the island keeps from the sheet's sides and the window's foot, in pads.
const ISLAND_CLEAR: f32 = 1.5;
/// The widest the island grows in every layout, so it stays a pill on a wide sheet rather than a
/// bar.
const ISLAND_MAX: f32 = 800.;
/// The width of the line drawn along the top of a see-through bar, which takes no room.
const EDGE: Pixels = px(1.);
/// How tall the seek bar's hit area stands, in pads, as `ui::Scrubber` lays it out. Its line
/// sits in the middle of it. Touch gets a taller strip than a mouse.
#[cfg(target_os = "android")]
const SEEK_HIT: f32 = 5.;
#[cfg(not(target_os = "android"))]
const SEEK_HIT: f32 = 3.;
/// The hit strip a mouse gets, in pads: the classic column is laid out to this, and a taller
/// touch strip overlaps the room around it instead of pushing the transport up.
const SEEK_HIT_MOUSE: f32 = 3.;
/// How long the pointer rests on the slim seek line before the line opens.
const SEEK_DWELL: Duration = Duration::from_millis(40);
/// How long the spring that opens and shuts the seek line takes, with the cover and title fading
/// out and back as it goes, and how far it swells past open before it settles.
const SEEK_SPRING: Duration = Duration::from_millis(420);
const SEEK_BOUNCE: f32 = 0.2;
/// How close to open or shut the seek line's spring has to come to count as landed.
const SEEK_REST: f32 = 1e-3;
/// How far up the portrait mini player has to be swiped to open the fullscreen
/// player, and how fast, in pixels per millisecond, a shorter swipe has to be:
/// the fullscreen pull-down's own terms, mirrored. A sideways swipe skips a
/// track on the same distance, or on a shorter, faster flick, since a track
/// skipped by accident costs more than a player opened by one.
const SWIPE_FLING: Pixels = px(36.);
const SWIPE_SIDE_FLICK: Pixels = px(20.);
/// How far a press may wander and still count as the tap the claimed touch
/// no longer synthesizes, and how long it may rest before it counts as the
/// long press that opens the track menu instead.
const SWIPE_TAP_SLOP: Pixels = px(LOCK_SLOP);
const SWIPE_LONG_PRESS: Duration = Duration::from_millis(500);
/// How long after a swipe opens the player its release click is kept from
/// counting as a tap on the mini player, which would fold it straight back.
const SWIPE_CLICK_GUARD: Duration = Duration::from_millis(500);
/// How fast a mini player title too long for its slot scrolls sideways to
/// show its end, in pixels per second, and how long it rests at each end
/// before travelling or starting over.
const MARQUEE_SPEED: f32 = 28.;
const MARQUEE_REST: f32 = 1.6;

/// How far a marquee title stands scrolled `elapsed` seconds after its track
/// came on: resting at the start, travelling to show the end, resting there,
/// then starting over.
fn marquee_offset(overflow: f32, elapsed: f32) -> f32 {
    if overflow <= 0. {
        return 0.;
    }
    let travel = overflow / MARQUEE_SPEED;
    let at = elapsed % (MARQUEE_REST * 2. + travel);
    ((at - MARQUEE_REST) * MARQUEE_SPEED).clamp(0., overflow)
}

/// Which way a swipe on the portrait mini player locked: up opens the
/// fullscreen player, sideways skips a track.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MiniAxis {
    Up,
    Side,
}

/// A swipe on the portrait mini player's cover and title block, measured from
/// where the press went down. A touch swipe and a mouse swipe are told apart,
/// since each hears only its own moves.
struct MiniSwipe {
    origin: Point<Pixels>,
    began: Instant,
    touch: bool,
    /// The way it locked once it travelled, so a diagonal swipe answers one
    /// gesture only.
    axis: Option<MiniAxis>,
    /// How far the press stands from where it went down.
    offset: Point<Pixels>,
    /// How fast the finger is moving, smoothed over time and faded once
    /// it rests, for the flick call and the springs it hands over to.
    finger: FingerVelocity,
}

/// How the bar draws its volume control.
#[derive(Clone, Copy)]
pub(crate) enum Volume {
    /// The mute button with a slider this wide beside it.
    Slider(Pixels),
    /// The mute button alone, with a slider that rises over it on hover.
    Rising,
}

/// What a player bar lays out in every layout but the centred one. The narrow fullscreen player
/// hands its own pieces to [`PlayerBar::arrange`], so its controls stand exactly where the bar's
/// do. `now_playing` fills the room left of the controls and `corner` ends the bar.
pub(crate) struct BarParts {
    pub(crate) now_playing: AnyElement,
    pub(crate) transport: AnyElement,
    pub(crate) seek: AnyElement,
    /// The sessions and panel buttons, which only the bar itself draws. The classic layout
    /// counts them either way, so the controls around them stay put without them.
    pub(crate) tools: Option<AnyElement>,
    /// The volume control, drawn the way [`PlayerBar::volume`] says.
    pub(crate) sound: AnyElement,
    pub(crate) corner: AnyElement,
}

pub(crate) struct PlayerBar {
    playback: Entity<Playback>,
    settings: Entity<AppSettings>,
    track_menu: ItemMenu,
    sessions: Entity<SessionsButton>,
    context_menu: Option<(music::Track, Point<Pixels>)>,
    /// The clocks and the seek bar, which follow the position without redrawing the bar.
    timeline: Entity<Timeline>,
    volume: ScrubberState,
    /// The mute memory and the drag both volume controls share, and the slider that rises
    /// over the button where the bar has no room for one beside it.
    rising: RisingVolume,
    over_volume: Option<f32>,
    /// How far the slim seek line has opened on its spring, 0 shut and 1 open with a
    /// little swing past either end, and whether it is headed for open. It opens once the pointer
    /// has rested on the line and shuts when it leaves.
    seek_open: Sprung,
    opening: bool,
    /// The wait before the line opens, kept so the pointer leaving the line drops it.
    dwell: Option<Task<()>>,
    /// How wide the workspace stands the island this frame, clear space included, while the bar
    /// floats as one.
    span: Option<Pixels>,
    /// Whether the pointer rests on the bar, which holds a floating island where it stands.
    held: bool,
    /// A swipe on the portrait mini player under way, when one last ended, so
    /// its release click does not fold the player back, and the settle that
    /// carries the cover and title page and the preview page beside it home
    /// or on to the preview's place once a sideways swipe is let go.
    mini_swipe: Option<MiniSwipe>,
    mini_swiped: Option<Instant>,
    mini_side_settle: Option<SideSettle>,
    /// How far beside its place the cover and title page stands this frame,
    /// stepped once in render so the page and its preview move together.
    mini_side_at: Pixels,
    /// An upward swipe let go short of opening, springing the scrubbed
    /// player shut again from where the finger left it.
    mini_scrub_back: Option<Sprung>,
    /// Where the portrait mini player last drew, which a swipe has to start
    /// inside: the whole row answers, the way a phone mini player does, so
    /// where on the row the finger lands does not decide whether it moves.
    mini_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the mini player's heart and transport last drew. A swipe never
    /// starts there, so their taps stay whole.
    heart_bounds: Rc<Cell<Bounds<Pixels>>>,
    transport_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the title and artist block last drew, which says how much room
    /// the mini player's title has before it has to scroll, and the title
    /// being scrolled with when it came on and how wide it sets.
    details_bounds: Rc<Cell<Bounds<Pixels>>>,
    marquee_name: Option<SharedString>,
    marquee_since: Instant,
    marquee_width: Pixels,
}

/// Says that the pointer came to rest on the bar or left it. The workspace holds a floating
/// island still while the pointer is on it, so its buttons stay under the pointer as a sidebar
/// comes or goes, and lets it move on once the pointer leaves.
pub(crate) struct Held;

impl EventEmitter<Held> for PlayerBar {}

impl VolumeHost for PlayerBar {
    fn volume(&mut self) -> &mut RisingVolume {
        &mut self.rising
    }

    fn playback(&self) -> &Entity<Playback> {
        &self.playback
    }
}

impl PlayerBar {
    pub fn new(playback: Entity<Playback>, queue: Entity<Queue>, cx: &mut Context<Self>) -> Self {
        let library = Sonora::global(cx).library.clone();
        let settings = Sonora::global(cx).settings.clone();
        let devices = Sonora::global(cx).devices.clone();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        cx.observe(&devices, |_, _, cx| cx.notify()).detach();
        cx.observe(&queue, |_, _, cx| cx.notify()).detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<ShellSwap>(|_, cx| cx.notify()).detach();
        // The bar's buttons turn into tiles while the customize page shows, and any item it holds
        // shows or lights as stations, sessions, listening along and comments come and go.
        cx.observe(&router::trail(cx), |_, _, cx| cx.notify())
            .detach();
        let sonora = Sonora::global(cx);
        let (stations, session, listening, comments) = (
            sonora.radio_stations.clone(),
            sonora.session.clone(),
            sonora.listening.clone(),
            sonora.comments.clone(),
        );
        cx.observe(&stations, |_, _, cx| cx.notify()).detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&listening, |_, _, cx| cx.notify()).detach();
        cx.observe(&comments, |_, _, cx| cx.notify()).detach();

        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));
        let sessions = cx.new(SessionsButton::new);
        let timeline = cx.new(|cx| Timeline::new(playback.clone(), cx));
        // Pointer hover is suspended during a drag, so where the pointer lets go is what says
        // whether it is still on the seek line.
        cx.subscribe(&timeline, |this, timeline, released: &Released, cx| {
            let on_seek = timeline.read(cx).on_seek(released.0, cx);
            this.aim_seek(on_seek, cx);
        })
        .detach();

        Self {
            playback,
            settings,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            sessions,
            context_menu: None,
            timeline,
            volume: ScrubberState::new("volume"),
            over_volume: None,
            rising: RisingVolume::new("volume-rise"),
            seek_open: Sprung::at(0.),
            opening: false,
            dwell: None,
            span: None,
            held: false,
            mini_swipe: None,
            mini_swiped: None,
            mini_side_settle: None,
            mini_side_at: Pixels::ZERO,
            mini_scrub_back: None,
            mini_bounds: Rc::default(),
            heart_bounds: Rc::default(),
            transport_bounds: Rc::default(),
            details_bounds: Rc::default(),
            marquee_name: None,
            marquee_since: Instant::now(),
            marquee_width: Pixels::ZERO,
        }
    }

    /// Starts a swipe on the portrait mini player at `position`. Answers
    /// whether the swipe took the press: it has to land on the mini player's
    /// row, and never on the heart or the transport, whose taps stay their
    /// own. The tracker hears the whole window, so these checks are what
    /// stands in for hit testing.
    fn mini_swipe_start(
        &mut self,
        position: Point<Pixels>,
        touch: bool,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        if !super::portrait(window) {
            return false;
        }
        // While a shell move runs, both shells stand in the tree and this
        // tracker hears presses meant for the arriving one; a swipe starting
        // then would toggle straight back, which read as the animation only
        // flashing for an instant. Wait for the move to settle.
        if ShellSwap::global(cx).phase != Phase::Settled {
            return false;
        }
        // A sheet or menu over the mini player owns the touch, even where it
        // lands on the row behind it; claiming it would eat the sheet's own
        // scroll and taps.
        if ui::menu_open(cx) || ui::dialog_open() || crate::shared::menus::CardMenu::open(cx) {
            return false;
        }
        // The whole row answers, so the finger may land on the cover, the
        // title or the empty room beside the transport alike. The bounds are
        // the row itself, grown a few pixels vertically for a frame of layout
        // lag, but no further: reaching past the row would claim presses on
        // the chips above and the bottom tabs below, which then read as the
        // mini player moving when it was not touched at all.
        let bounds = self.mini_bounds.get();
        if bounds.size.height <= Pixels::ZERO
            || position.x < bounds.left()
            || position.x > bounds.right()
            || position.y < bounds.top() - px(4.)
            || position.y > bounds.bottom() + px(4.)
        {
            return false;
        }
        let on_button = |button: Bounds<Pixels>| {
            button.size.width > Pixels::ZERO
                && position.x >= button.left() - px(4.)
                && position.x <= button.right() + px(4.)
                && position.y >= button.top() - px(4.)
                && position.y <= button.bottom() + px(4.)
        };
        if on_button(self.heart_bounds.get()) || on_button(self.transport_bounds.get()) {
            return false;
        }
        // A new swipe over a committed one still travelling makes that
        // skip at once, so the pages start from the track it landed on.
        self.flush_side_settle(cx);
        self.mini_swipe = Some(MiniSwipe {
            origin: position,
            began: Instant::now(),
            touch,
            axis: None,
            offset: Point::default(),
            finger: FingerVelocity::new(position),
        });
        true
    }

    /// How far the cover and title page stands from its place for a swipe
    /// offset: one to one with the finger along the locked axis, counted
    /// from where the axis locked so the page does not jump as it starts
    /// to follow, the preview page beside it keeping its spacing.
    fn mini_follow(swipe: &MiniSwipe) -> Point<Pixels> {
        let past = |travel: Pixels| {
            let sign = match travel < Pixels::ZERO {
                true => -1.,
                false => 1.,
            };
            px((travel.abs() - SWIPE_TAP_SLOP).max(Pixels::ZERO) / px(1.) * sign)
        };
        match swipe.axis {
            Some(MiniAxis::Side) => gpui::point(past(swipe.offset.x), Pixels::ZERO),
            // Up, the shell scrub itself follows the finger; the block
            // standing still under it is what the player opens over.
            Some(MiniAxis::Up) | None => Point::default(),
        }
    }

    /// How open an upward swipe of `travel` stands the scrub: counted
    /// from where the axis locked, the slop left out, so the player and
    /// its cover start moving from where they stand instead of jumping
    /// by the slop the moment the swipe locks.
    fn scrub_openness(travel: Pixels) -> f32 {
        ((travel / px(1.) - LOCK_SLOP).max(0.) / SCRUB_SPAN).clamp(0., 1.)
    }

    /// How far apart the playing page and the preview page beside it stand
    /// in the mini player's slot: the slot's own width and the gap between
    /// pages, so the two never overlap however far the swipe travels. The
    /// slot is the row less its padding, the gap and the heart and play
    /// cluster at its end, measured where the heart last drew.
    fn mini_pitch(&self, window: &Window, cx: &App) -> f32 {
        let rem = window.rem_size();
        let row = self.mini_bounds.get();
        let heart = self.heart_bounds.get();
        let slot = match row.size.width > Pixels::ZERO && heart.size.width > Pixels::ZERO {
            true => heart.left() - rem * 0.5 - (row.left() + rem * 0.75),
            // Nothing measured yet: the cluster stands 80 pixels wide, the
            // heart's and play button's touch areas and the gap between.
            false => window.viewport_size().width - rem * 2. - px(80.),
        };
        ((slot + cx.theme().metrics.pad * 2.) / px(1.)).max(0.)
    }

    /// Skips the way a committed sideways swipe said: forward to the next
    /// track, back to the one before it, never a restart.
    fn skip_side(&self, forward: bool, cx: &mut App) {
        self.playback.update(cx, |playback, cx| match forward {
            true => playback.next(cx),
            false => playback.previous_track(cx),
        });
    }

    /// Makes the skip a committed sideways swipe still travelling owes,
    /// at once, and drops its settle. A swipe let go short owes nothing.
    fn flush_side_settle(&mut self, cx: &mut App) {
        if let Some(settle) = self.mini_side_settle.take()
            && let Some(forward) = settle.owed_skip(&self.playback, cx)
        {
            self.skip_side(forward, cx);
        }
        self.mini_side_at = Pixels::ZERO;
    }

    /// Steps the sideways pages for this frame and answers how far beside
    /// its place the playing page stands: following the finger while a
    /// swipe is under way, settling with the preview page beside it once
    /// let go. A committed swipe makes its skip as the preview lands in
    /// the playing page's place, so the change moves nothing on screen.
    fn mini_side_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Pixels {
        let at = match self.mini_swipe.as_ref() {
            Some(swipe) => Self::mini_follow(swipe).x,
            None => match self.mini_side_settle.as_mut() {
                Some(settle) => {
                    let landed = settle.step(window, cx);
                    let at = settle.offset();
                    match (landed, settle.committed()) {
                        // The preview stands in the playing page's place;
                        // the skip lands next frame, off the render path,
                        // and the new page stands where the preview did.
                        (true, true) => {
                            self.schedule_side_flush(window, cx);
                            px(at)
                        }
                        (true, false) => {
                            self.mini_side_settle = None;
                            Pixels::ZERO
                        }
                        (false, _) => px(at),
                    }
                }
                // While a mixed join sounds, the incoming page slides in
                // from the right over the outgoing one, which stands a
                // page to its left in the preview slot; once it has landed
                // the row stands still for the rest of the fade.
                None => match self.playback.read(cx).mix_showing() {
                    Some(showing) if !cx.reduce_motion() => {
                        let pose = mix_pose(showing.elapsed, showing.fade);
                        if pose.enter < 1. && self.playback.read(cx).wants_playing() {
                            window.request_animation_frame();
                        }
                        px(self.mini_pitch(window, cx) * (1. - pose.enter))
                    }
                    _ => Pixels::ZERO,
                },
            },
        };
        self.mini_side_at = at;
        at
    }

    /// Hands a committed swipe's owed skip to the next frame, once, for
    /// the paths that notice it while the bar draws.
    fn schedule_side_flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settle) = self.mini_side_settle.as_mut() else {
            return;
        };
        if settle.mark_scheduled() {
            cx.on_next_frame(window, |this, _, cx| this.flush_side_settle(cx));
        }
    }

    /// Follows a swipe: the first clear direction locks it, up or sideways,
    /// and the cover and title block follows part of the way. Nothing fires
    /// until the press is let go, as the fullscreen pull decides on release
    /// too; firing mid-drag opened the player under a finger that was still
    /// travelling, and where that finger then landed decided what happened
    /// next. Answers whether a swipe is under way, for a touch to claim.
    fn mini_swipe_move(
        &mut self,
        position: Point<Pixels>,
        touch: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(swipe) = self
            .mini_swipe
            .as_mut()
            .filter(|swipe| swipe.touch == touch)
        else {
            return false;
        };
        swipe.finger.track(position);
        swipe.offset = position - swipe.origin;
        let (dx, dy) = (swipe.offset.x, swipe.offset.y);
        let up = -dy;
        if swipe.axis.is_none() {
            swipe.axis = match (
                up > SWIPE_TAP_SLOP && up > dx.abs() * 1.25,
                dx.abs() > SWIPE_TAP_SLOP && dx.abs() > dy.abs() * 1.25,
            ) {
                (true, _) => Some(MiniAxis::Up),
                (_, true) => Some(MiniAxis::Side),
                _ => None,
            };
        }
        // Locked up, the finger scrubs the opening move itself: the player
        // stands as open as the swipe has come, and dragging back down
        // closes it again before anything has been decided.
        if swipe.axis == Some(MiniAxis::Up) {
            ShellScrub::publish(
                Self::scrub_openness(up),
                -swipe.finger.current().y * 1000. / SCRUB_SPAN,
                cx,
            );
        }
        cx.notify();
        true
    }

    /// Ends a swipe. Far or fast enough up opens the fullscreen player,
    /// handing the opening move the progress and speed the swipe had made;
    /// sideways skips to the next track or back to the one before, never a
    /// restart. Anything shorter springs the block back to its place. A
    /// claimed touch synthesizes no tap of its own, so a short touch that
    /// went nowhere answers as the tap that opens the player, and one that
    /// rested as the long press that opens the track menu. A mouse release
    /// still clicks, so a travelled swipe arms the click guard from the
    /// release, not from when it fired.
    fn mini_swipe_end(
        &mut self,
        touch: bool,
        cancelled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(swipe) = self.mini_swipe.take_if(|swipe| swipe.touch == touch) else {
            return false;
        };
        cx.notify();
        // The speed the finger lets go with, faded if it rested first:
        // every call and handover below reads this one measure.
        let velocity = swipe.finger.release();
        let follow = Self::mini_follow(&swipe);
        // The two pages settle together at the speed the finger was
        // carrying them, so letting go does not stop them dead for a
        // frame: back home when the swipe fell short, or on to the
        // preview page's place when it committed, where the skip itself
        // lands. With no slot measured there is no page to travel to, so
        // a committed swipe skips at once.
        let settle_side = |this: &mut Self, committed: bool, cx: &mut App| {
            if follow == Point::default() {
                return;
            }
            let dx = swipe.offset.x / px(1.);
            let pitch = this.mini_pitch(window, cx);
            let (target, skip) = match (committed, pitch > 0.) {
                (true, true) => (dx.signum() * pitch, Some(dx < 0.)),
                (true, false) => {
                    this.skip_side(dx < 0., cx);
                    (0., None)
                }
                (false, _) => (0., None),
            };
            let from = this
                .playback
                .read(cx)
                .shown_track(cx)
                .and_then(|track| track.id);
            this.mini_side_settle = Some(SideSettle::new(
                follow.x / px(1.),
                velocity.x * 1000.,
                target,
                skip,
                from,
            ));
        };
        if cancelled {
            // A scrub cut short springs the player shut from where the
            // finger left it, at the speed it left with, as a short
            // release does.
            match swipe.axis {
                Some(MiniAxis::Up) => {
                    let mut back = Sprung::at(Self::scrub_openness(-swipe.offset.y));
                    back.set_velocity(-velocity.y * 1000. / SCRUB_SPAN);
                    self.mini_scrub_back = Some(back);
                }
                Some(MiniAxis::Side) => settle_side(self, false, cx),
                None => {}
            }
            return true;
        }
        let wandered =
            swipe.offset.x.abs() > SWIPE_TAP_SLOP || swipe.offset.y.abs() > SWIPE_TAP_SLOP;
        if wandered {
            self.mini_swiped = Some(Instant::now());
        }
        match swipe.axis {
            Some(MiniAxis::Up) => {
                let travel = -swipe.offset.y;
                let openness = Self::scrub_openness(travel);
                // Far enough open finishes the move; so does a flick,
                // measured by how fast the finger is moving up as it
                // lets go, so an up-and-back wiggle does not open the
                // player on its way down and a rested finger does not
                // open it on the speed it arrived with. Anything
                // shorter springs the scrub shut.
                let flung = openness >= SCRUB_COMMIT
                    || (travel > SWIPE_TAP_SLOP && -velocity.y > FLICK_SPEED);
                match flung {
                    true => {
                        // The opening spring carries on from where the
                        // scrub had got to, at the speed the finger was
                        // moving, so letting go changes nothing on screen.
                        ShellScrub::clear(cx);
                        let speed = (-velocity.y * 1000. / SCRUB_SPAN).max(0.);
                        ShellDrag::hand_over(openness, speed, cx);
                        window.dispatch_action(Box::new(ToggleFullscreen), cx);
                    }
                    false => {
                        let mut back = Sprung::at(openness);
                        back.set_velocity(-velocity.y * 1000. / SCRUB_SPAN);
                        self.mini_scrub_back = Some(back);
                    }
                }
            }
            Some(MiniAxis::Side) => {
                let dx = swipe.offset.x;
                let flung = dx.abs() >= SWIPE_FLING
                    || (dx.abs() >= SWIPE_SIDE_FLICK
                        && velocity.x.abs() > SIDE_FLICK_SPEED
                        && (velocity.x < 0.) == (dx < Pixels::ZERO));
                // Left is the next track; right is the one before it.
                settle_side(self, flung, cx);
            }
            None => match (touch, wandered) {
                (true, false) if swipe.began.elapsed() >= SWIPE_LONG_PRESS => {
                    self.open_playing_menu(swipe.origin, cx);
                }
                (true, false) => {
                    window.dispatch_action(Box::new(ToggleFullscreen), cx);
                }
                _ => {}
            },
        }
        true
    }

    /// The track a sideways swipe is about to skip to, standing as the page
    /// beside the playing one in the block's slot: the same cover and
    /// lines, a slot's width and the page gap over, clear of the heart and
    /// play button, which the slot's clip keeps it from sliding under. The
    /// two pages move together one to one with the finger at that fixed
    /// spacing, so neither cover nor title ever stands over the other; the
    /// preview only fades in as it leaves the slot's edge. It stays
    /// through the settle after the finger lifts, sliding back out on a
    /// short swipe or into the playing page's place on a committed one.
    /// No preview where the queue cannot say what is that way. `offset` is
    /// where the playing page stands this frame, from `mini_side_step`.
    fn mini_preview(&self, offset: Pixels, window: &Window, cx: &App) -> Option<AnyElement> {
        if offset == Pixels::ZERO {
            return None;
        }
        // a mixed join's outgoing page, standing a page left of the
        // incoming one as it slides in; it needs no fade at the slot's
        // edge, since it starts in the playing page's own place
        let mixing = match (
            self.mini_swipe
                .as_ref()
                .filter(|swipe| swipe.axis == Some(MiniAxis::Side)),
            self.mini_side_settle.as_ref(),
        ) {
            (None, None) => self.playback.read(cx).mix_showing(),
            _ => None,
        };
        let (track, slide, opacity) = match mixing {
            Some(showing) => (showing.from, offset - px(self.mini_pitch(window, cx)), 1.),
            None => {
                let forward = match self
                    .mini_swipe
                    .as_ref()
                    .filter(|swipe| swipe.axis == Some(MiniAxis::Side))
                {
                    Some(swipe) => swipe.offset.x < Pixels::ZERO,
                    None => self.mini_side_settle.as_ref()?.forward(),
                };
                let track = preview_track(&self.playback, forward, cx)?;
                // Left is the next track, which stands to the right; right
                // is the one before, to the left.
                let from = match forward {
                    true => 1.,
                    false => -1.,
                };
                (
                    track,
                    offset + px(self.mini_pitch(window, cx) * from),
                    preview_opacity(offset / px(1.)),
                )
            }
        };
        let theme = cx.theme();
        let cover = Self::cover(window, cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .opacity(opacity)
                .layer_translate(gpui::point(slide, Pixels::ZERO))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(rems(COVER_GAP))
                        .min_w_0()
                        .child(Artwork::new(track.cover.clone()).size(cover))
                        .child(
                            // The playing block's own line spacing, so the
                            // preview's title and artist stand exactly where
                            // they will once this page lands in its place.
                            div()
                                .flex()
                                .flex_1()
                                .flex_col()
                                .line_height(gpui::relative(ui::STACKED_LEADING))
                                .gap_1p5()
                                .justify_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(theme.text(ui::Text::Body) * ui::STACKED_LEADING)
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .child(SharedString::from(track.name.clone())),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(theme.text(ui::Text::Small))
                                        .text_color(theme.muted_foreground)
                                        .child(SharedString::from(track.artists)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Listens across the whole window while a swipe is under way, so it keeps
    /// following the press off the mini player and ends wherever it is let go.
    /// Touch does not become a mouse drag, so a finger or a Quest pinch is
    /// claimed at the start, as the fullscreen pull claims its own; unclaimed,
    /// it would resolve into a pan and the swipe would never be heard.
    fn mini_swipe_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        moved
                            .update(cx, |this, cx| {
                                this.mini_swipe_move(event.position, false, window, cx)
                            })
                            .ok();
                    }
                });
                let released = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        released
                            .update(cx, |this, cx| this.mini_swipe_end(false, false, window, cx))
                            .ok();
                    }
                });
                // Capture, like the mouse path above: the claim is decided at
                // the touch's start, and hearing it before any element under
                // the finger keeps a bubble-phase stop from eating the swipe.
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let claimed = view
                        .update(cx, |this, cx| match event.phase {
                            TouchPhase::Started => {
                                this.mini_swipe_start(event.start_position, true, window, cx)
                            }
                            TouchPhase::Moved => {
                                this.mini_swipe_move(event.position, true, window, cx)
                            }
                            TouchPhase::Ended => this.mini_swipe_end(true, false, window, cx),
                            TouchPhase::Cancelled => this.mini_swipe_end(true, true, window, cx),
                        })
                        .unwrap_or(false);
                    if claimed {
                        window.prevent_default();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Whether the pointer rests on the bar.
    pub(crate) fn held(&self) -> bool {
        self.held
    }

    /// Follows the pointer onto the bar and off it. Leaving shuts the slim seek line
    /// and drops the seek bar's hover. Only a floating island is held, so a bar along the
    /// window's foot never stirs the workspace.
    fn hovered(&mut self, hovered: bool, window: &Window, cx: &mut Context<Self>) {
        if !hovered {
            self.aim_seek(false, cx);
            self.timeline.update(cx, |timeline, cx| timeline.leave(cx));
        }
        let held = hovered && Self::floating(window, cx);
        if self.held != held {
            self.held = held;
            cx.emit(Held);
        }
    }

    /// Hears how wide the workspace stands the island this frame, clear space included, or that
    /// the bar runs along the window's foot. The classic layout splits the island's row by it.
    pub(crate) fn stand(&mut self, span: Option<Pixels>, cx: &mut Context<Self>) {
        if self.span != span {
            self.span = span;
            cx.notify();
        }
    }

    /// Opens the slim seek line once the pointer has rested on it for `SEEK_DWELL`, and shuts
    /// it as soon as the pointer is off it, unless a drag on it is still going.
    fn aim_seek(&mut self, on_seek: bool, cx: &mut Context<Self>) {
        if on_seek {
            if self.opening || self.dwell.is_some() {
                return;
            }
            self.dwell = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEEK_DWELL).await;
                this.update(cx, |this, cx| {
                    this.dwell = None;
                    this.opening = true;
                    cx.notify();
                })
                .ok();
            }));
            return;
        }
        self.dwell = None;
        if self.opening && !self.timeline.read(cx).dragging() {
            self.opening = false;
            cx.notify();
        }
    }

    fn open_context_menu(
        &mut self,
        track: music::Track,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.track_menu.reset(cx);
        self.context_menu = Some((track, position));
        cx.notify();
    }

    /// Opens the track menu on whatever is playing when the click lands, so a render does not
    /// have to hold a copy of the track for a menu that is rarely asked for.
    fn open_playing_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(track) = self.playback.read(cx).shown_track(cx) else {
            return;
        };
        self.open_context_menu(track, position, cx);
    }

    fn hover(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let pad = cx.theme().metrics.pad;
        self.timeline
            .update(cx, |timeline, cx| timeline.hover(event.position, cx));
        let on_seek = Self::slim(window, cx) && self.timeline.read(cx).over_seek();
        self.aim_seek(on_seek, cx);
        let volume = self.volume.hovered(event.position, pad);

        if moved(self.over_volume, volume) {
            self.over_volume = volume;
            cx.notify();
        }
    }

    /// The volume control, drawn the way `volume` says.
    fn sound(&self, volume: Volume, cx: &mut Context<Self>) -> AnyElement {
        match volume {
            Volume::Slider(width) => volume_slider(
                &self.volume,
                self.over_volume,
                self.rising.held,
                width,
                &self.playback,
                cx,
            )
            .into_any_element(),
            Volume::Rising => {
                rising_volume(&self.rising, &self.playback, false, cx).into_any_element()
            }
        }
    }

    /// The buttons one of the player bar's slots holds, before the volume or after it, or its
    /// tiles while the bars are arranged. The bar draws the Sessions picker and the fullscreen
    /// button itself, since both have state of their own.
    fn items(&self, slot: Slot, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let base = div()
            .id(slot.id())
            .flex()
            .flex_none()
            .items_center()
            .gap(panels::spacing(window));
        if panels::tiled(cx) {
            let tiles = panels::tiles(slot, Variant::Compact, window, cx);
            return panels::frame(slot, base, window, cx)
                .children(tiles)
                .into_any_element();
        }
        let drawn = panels::items(slot, cx)
            .into_iter()
            .map(|item| {
                let element = match item {
                    Item::Sessions => panels::present(item, window, cx)
                        .then(|| self.sessions.clone().into_any_element()),
                    Item::Fullscreen => Some(self.fullscreen_button(slot, cx)),
                    item => panels::control(item, slot, Variant::Compact, window, cx),
                };
                (item, element)
            })
            .collect();
        base.children(panels::lay_out(slot, drawn, cx))
            .into_any_element()
    }

    /// The button that opens the fullscreen player, muted in a slot that mutes it. It takes over
    /// from the player's leave button the moment the player starts closing and paints above its
    /// fade, and it paints nothing while the player opens over it.
    fn fullscreen_button(&self, slot: Slot, cx: &gpui::App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let button = Button::new("toggle-fullscreen")
            .ghost()
            .small()
            .icon("icons/maximize.svg")
            .when(slot.muted(), |button| button.tint(muted))
            .tooltip_above("player-fullscreen")
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleFullscreen), cx));
        ShellSwap::global(cx).handoff(button, Phase::Closing)
    }

    fn now_playing(
        &mut self,
        room: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let playback = self.playback.read(cx);
        let recommended = playback
            .shown_queue(cx)
            .recommended(QueuePosition::Current, cx);
        let label = match playback.shown_track(cx) {
            Some(track) => {
                let mut label = format!("{} — {}", track.name, track.artists);
                if let Some(added) = members::picked_by(cx) {
                    label = format!(
                        "{label}, {}",
                        t!("queue-added-by", name = added.name.as_str())
                    );
                }
                if recommended {
                    label = format!("{label}, {}", t!("queue-recommended"));
                }
                SharedString::from(label)
            }
            None => t!("player-nothing-playing"),
        };
        let portrait = super::portrait(window);
        // While a swipe is under way the block follows the finger part of the
        // way, sideways toward the track it will skip to or up toward the
        // fullscreen player, so the gesture shows before it fires. Let go
        // short, it springs back instead of snapping.
        // A scrub let go short springs shut here, publishing each step so
        // the root keeps drawing both shells by it until it lands.
        if portrait && let Some(back) = self.mini_scrub_back.as_mut() {
            let openness = back.follow(0., Springs::RESPONSIVE, 0.001, window, cx);
            match openness <= 0.001 {
                true => {
                    self.mini_scrub_back = None;
                    ShellScrub::clear(cx);
                }
                false => ShellScrub::publish(openness, back.velocity(), cx),
            }
        }
        // Stepped once in the portrait row's render, so this page and the
        // preview page beside it move by the same offset this frame.
        let swipe_follow = match portrait {
            true => gpui::point(self.mini_side_at, Pixels::ZERO),
            false => Point::default(),
        };
        div()
            .id("now-playing")
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .items_center()
            .gap(rems(COVER_GAP))
            .flex_1()
            .min_w_0()
            // The portrait mini player opens the fullscreen player from its cover and
            // title block, the way a phone mini player does: a tap, or a swipe up
            // the tracker below follows. The heart stops its own click from
            // reaching here, and the transport and seek bar stand outside.
            .when(portrait, |this| {
                // Sideways, this page and the preview page beside it travel
                // together at a fixed spacing, clipped to the slot, so the
                // two covers and titles never stand over each other.
                this.relative()
                    .when(swipe_follow != Point::default(), |this| {
                        this.layer_translate(swipe_follow)
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        // A sheet or menu over the mini player owns the tap,
                        // even where it lands on the row behind it.
                        if ui::menu_open(cx)
                            || ui::dialog_open()
                            || crate::shared::menus::CardMenu::open(cx)
                        {
                            return;
                        }
                        // The release of a swipe that already opened the player
                        // clicks here too; it is not a tap asking to fold it back.
                        let swiped = this
                            .mini_swiped
                            .is_some_and(|at| at.elapsed() < SWIPE_CLICK_GUARD);
                        if !swiped {
                            // A committed swipe still travelling owes its
                            // skip before the player opens over it.
                            this.flush_side_settle(cx);
                            window.dispatch_action(Box::new(ToggleFullscreen), cx);
                        }
                    }))
            })
            .child(Self::tuck(
                self.artwork(window, cx),
                Self::cover(window, cx),
                Self::cover_room(cx),
                window,
            ))
            .when(room, |this| this.child(self.details(window, cx)))
    }

    /// The title and artist block beside the cover.
    fn details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.playback.read(cx).shown_track(cx);
        let portrait = super::portrait(window);
        let mode = match portrait {
            true => DetailsMode::PortraitMini,
            false => DetailsMode::Bar,
        };
        // A title too long for the mini player's slot scrolls sideways to
        // show its end instead of ellipsizing, resting at each end. The room
        // it has is where the block last drew, less the explicit badge's
        // place when one stands beside it.
        let marquee = match (portrait, shown.as_ref()) {
            (true, Some(track)) if !cx.reduce_motion() => {
                let name = SharedString::from(track.name.clone());
                if self.marquee_name.as_ref() != Some(&name) {
                    self.marquee_name = Some(name.clone());
                    self.marquee_since = Instant::now();
                    let size = gpui::TextStyleRefinement {
                        font_size: Some(cx.theme().text(ui::Text::Body).into()),
                        ..Default::default()
                    };
                    self.marquee_width =
                        window.with_text_style(Some(size), |window| ui::text_width(name, window));
                }
                let room = self.details_bounds.get().size.width
                    - match track.explicit {
                        true => px(28.),
                        false => Pixels::ZERO,
                    };
                let overflow = (self.marquee_width - room) / px(1.);
                match room > Pixels::ZERO && overflow > 4. {
                    true => {
                        window.request_animation_frame();
                        Some(px(marquee_offset(
                            overflow,
                            self.marquee_since.elapsed().as_secs_f32(),
                        )))
                    }
                    false => None,
                }
            }
            _ => None,
        };
        let bounds = self.details_bounds.clone();
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .child(
                canvas(move |at, _, _| bounds.set(at), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                track_details(
                    shown.as_ref(),
                    &self.playback,
                    false,
                    mode,
                    Self::menu_at,
                    None,
                    marquee,
                    cx,
                )
                .flex_1()
                .min_w_0(),
            )
    }

    fn menu_at(&mut self, position: Point<Pixels>, _: &mut Window, cx: &mut Context<Self>) {
        self.open_playing_menu(position, cx);
    }

    /// The playing cover keeps its album link and context menu in every layout but the
    /// portrait mini player, where a tap on it opens the fullscreen player instead.
    fn artwork(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let artwork = Self::cover(window, cx);
        let away = ShellSwap::global(cx).away;
        let shown = self.playback.read(cx).shown_track(cx);
        let track = shown.as_ref();
        let cover = track.and_then(|track| track.cover.clone());
        let album = track.map(|track| match track.album.is_empty() {
            true => t!("song-view-album"),
            false => SharedString::from(track.album.clone()),
        });
        let stamp = members::picked_by(cx).filter(|_| !away).map(|added| {
            let ring = match self.settings.read(cx).player_bar_translucent() {
                true => theme.popover,
                false => theme.secondary,
            };
            jam::stamp("now-playing-adder", &added, artwork, ring, window)
        });
        div()
            .id("now-playing-artwork")
            .relative()
            .when_some(track.and_then(|track| track.pin()), Pinnable::pin)
            .when_some(
                track
                    .and_then(|track| track.album_id.clone())
                    .filter(|_| !super::portrait(window)),
                |this, album| this.link_ahead(Destination::Album(album.text().into())),
            )
            .when_some(album, |this, album| this.aria_label(album))
            .when(track.is_some(), |this| {
                this.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        this.open_playing_menu(event.position, cx);
                    }),
                )
            })
            .child(
                // The fullscreen player's cover flies to and from this one, which stays undrawn
                // while that one is in the air.
                Flight::new(
                    "now-playing-cover",
                    div()
                        .when(away, |this| this.invisible())
                        .child(Artwork::new(cover).size(artwork)),
                )
                .seen_as(COVER_FLIGHT)
                // The island rides along with the sheet as a sidebar slides, and a cover that flew
                // after every such move would trail behind the rest of it.
                .follows(!Self::floating(window, cx)),
            )
            .children(stamp)
            .flex_none()
    }
}

impl PlayerBar {
    /// Splits the classic bar's row, `row` wide inside the bar's padding: how wide the seek bar's
    /// column in the middle is, and how the volume draws. The two sides always share what is left
    /// evenly, so the middle stays centred. While the middle has `SEEK_KEEP` the row splits in even thirds. Narrower, the
    /// volume slider gives way first, down to `VOLUME_TIGHT`, then the middle, down to
    /// `SEEK_LEAST`, and only then does the volume fold into a button whose slider rises on
    /// hover. From there the middle gives the track's title `TITLE_ROOM`, down to
    /// `SEEK_FLOOR`.
    fn classic(row: Pixels, window: &Window, cx: &gpui::App) -> (Pixels, Volume) {
        let title = cx.theme().metrics.cover * TITLE_ROOM;
        let rem = window.rem_size();
        let row = row - rem * COLUMN_GAP * 2.;
        let rising = Self::rising_side(window, cx);
        let around = rising + rem * VOLUME_GAP;
        let keep = (row / 3.).max(px(SEEK_KEEP)).min(px(SEEK_MAX));
        let slider = (row - keep) / 2. - around;
        if slider >= px(VOLUME_TIGHT) {
            return (keep, Volume::Slider(slider.min(px(VOLUME_WIDTH))));
        }
        let middle = row - (around + px(VOLUME_TIGHT)) * 2.;
        if middle >= px(SEEK_LEAST) {
            return (middle, Volume::Slider(px(VOLUME_TIGHT)));
        }
        let middle = (row - title * 2.)
            .max(px(SEEK_FLOOR))
            .min(keep)
            .min(row - rising * 2.);
        (middle, Volume::Rising)
    }

    /// The layout the settings pick for the bar.
    fn layout(cx: &App) -> PlayerBarLayout {
        Sonora::global(cx).settings.read(cx).player_bar_layout()
    }

    /// The narrowest window `layout` lays out in one row. Centered and minimal need room for all
    /// their controls in it, and below its room every control stays reachable in the shared
    /// stacked layout.
    fn one_row(layout: PlayerBarLayout) -> Room {
        match layout {
            PlayerBarLayout::Centered | PlayerBarLayout::Minimal => Room::Wide,
            PlayerBarLayout::Classic | PlayerBarLayout::Compact => Room::Roomy,
        }
    }

    /// Whether `layout` stacks into two rows at this width. Only the whole window's width
    /// determines the choice.
    fn stacked(window: &Window, layout: PlayerBarLayout) -> bool {
        !Chrome::window_room(window).fits(Self::one_row(layout))
    }

    /// Whether the bar draws the slim seek line, which opens under the pointer with its clocks
    /// over it: in the island whatever its layout, and in the minimal row along the window's
    /// foot.
    fn slim(window: &Window, cx: &App) -> bool {
        let layout = Self::layout(cx);
        !super::portrait(window)
            && (Self::floating(window, cx)
                || (layout == PlayerBarLayout::Minimal && !Self::stacked(window, layout)))
    }

    /// How tall `layout` stands in one row along the window's foot.
    fn row_height(layout: PlayerBarLayout, cx: &App) -> Pixels {
        let metrics = cx.theme().metrics;
        match layout {
            PlayerBarLayout::Classic | PlayerBarLayout::Centered => metrics.player_bar,
            PlayerBarLayout::Compact => metrics.row + metrics.pad * 2.,
            PlayerBarLayout::Minimal => Self::slim_height(cx),
        }
    }

    /// How tall a row stands that holds a thumbnail or the title and artist lines, whichever is
    /// taller, with the slim seek line under it and no more: the minimal row along the window's
    /// foot, and the island's pill in every layout.
    fn slim_height(cx: &App) -> Pixels {
        let theme = cx.theme();
        let metrics = theme.metrics;
        let lines = (theme.text(ui::Text::Body) + theme.text(ui::Text::Small)) * ui::LEADING;
        metrics.thumb.max(lines) + metrics.pad * (LINE_DROP + MINIMAL_INSET) * 2.
    }

    /// How wide the row of the bar along the window's foot is inside its padding.
    fn strip_row(window: &Window) -> Pixels {
        window.viewport_size().width - window.rem_size() * BAR_PAD * 2.
    }

    /// The clear space the island keeps around its pill, above and below as on the sheet's
    /// sides.
    pub(crate) fn clear(cx: &App) -> Pixels {
        cx.theme().metrics.pad * ISLAND_CLEAR
    }

    /// The narrowest the island's pill draws around `layout`. The minimal row counts every
    /// control, sized the way the classic bar sizes its right side, around a middle that keeps
    /// `MINIMAL_MIDDLE` for the cover and the title. The centred layout takes as much as the
    /// narrowest window it lays out in one row. The classic row takes that too, and never less
    /// than its transport needs between two sides as wide as its right one, which grows with
    /// every panel button.
    fn island_least(layout: PlayerBarLayout, window: &Window, cx: &App) -> Pixels {
        let pill = Self::slim_height(cx);
        let rem = window.rem_size();
        match layout {
            PlayerBarLayout::Minimal => {
                Self::island_pad(pill, cx) * 2.
                    + Self::transport_width(window)
                    + rem * MINIMAL_GAP * 2.
                    + cx.theme().metrics.cover * MINIMAL_MIDDLE
                    + Self::rising_side(window, cx)
            }
            PlayerBarLayout::Centered => Self::one_row(layout).least(),
            PlayerBarLayout::Classic | PlayerBarLayout::Compact => {
                let row = Self::island_lead(pill, cx)
                    + Self::island_pad(pill, cx)
                    + rem * COLUMN_GAP * 2.
                    + Self::transport_width(window)
                    + Self::rising_side(window, cx) * 2.;
                Self::one_row(layout).least().max(row)
            }
        }
    }

    /// How wide the small transport stands: five icon buttons `TRANSPORT_GAP` apart.
    fn transport_width(window: &Window) -> Pixels {
        px(ICON_BUTTON) * 5. + window.rem_size() * TRANSPORT_GAP * 4.
    }

    /// How wide the bar's right side stands with its volume folded into a button: the icon
    /// buttons of the slot before the volume, the mute button `SIDE_GAP` on from them and the
    /// buttons of the end slot `SIDE_GAP` on again, each slot's buttons `TOOL_GAP` apart.
    fn rising_side(window: &Window, cx: &App) -> Pixels {
        let rem = window.rem_size();
        let button = px(ICON_BUTTON);
        let run = |count: usize| {
            let count = count as f32;
            button * count + rem * TOOL_GAP * (count - 1.).max(0.)
        };
        run(Self::tool_count(Slot::Player, window, cx))
            + button
            + run(Self::tool_count(Slot::PlayerEnd, window, cx))
            + rem * SIDE_GAP * 2.
    }

    /// Whether the whole island fits on a sheet `sheet_width` wide. One that does not widens over
    /// the sidebars and stands centred on the window instead.
    pub(crate) fn island_fits(sheet_width: Pixels, window: &Window, cx: &App) -> bool {
        let layout = Self::layout(cx);
        (sheet_width - Self::clear(cx) * 2.).min(px(ISLAND_MAX))
            >= Self::island_least(layout, window, cx)
    }

    /// Where the island's bar stands across the window, as its left edge and its width, clear
    /// space included, for a sheet starting at `sheet_left` and `sheet_width` wide. The pill
    /// takes the sheet's width up to `ISLAND_MAX`, and never less than every control needs nor
    /// more than the window has. `shift` runs from 0, centred on the sheet, to 1,
    /// centred on the window, so the pill can glide between the two as
    /// [`island_fits`](Self::island_fits) turns.
    pub(crate) fn island_span(
        sheet_left: Pixels,
        sheet_width: Pixels,
        shift: f32,
        window: &Window,
        cx: &App,
    ) -> (Pixels, Pixels) {
        let layout = Self::layout(cx);
        let clear = Self::clear(cx);
        let viewport = window.viewport_size().width;
        let room = (viewport - clear * 2.).max(Pixels::ZERO);
        let width = (sheet_width - clear * 2.)
            .min(px(ISLAND_MAX))
            .max(Self::island_least(layout, window, cx))
            .min(room);
        let on_sheet = sheet_left + sheet_width / 2.;
        let centre = on_sheet + (viewport / 2. - on_sheet) * shift;
        (centre - width / 2. - clear, width + clear * 2.)
    }

    /// Whether the bar floats over the page as an island: the settings ask for one at this
    /// width, the layout lays out in one row here and the window has room for its pill. The
    /// workspace then stands it over the page's sheet where [`island_span`](Self::island_span)
    /// puts it, and lets the page run under it to the window's foot whatever the bar's
    /// transparency.
    pub(crate) fn floating(window: &Window, cx: &App) -> bool {
        let settings = Sonora::global(cx).settings.read(cx);
        let layout = settings.player_bar_layout();
        let wanted = match settings.player_bar_island() {
            PlayerBarIsland::Off => false,
            PlayerBarIsland::Wide => Chrome::window_room(window).fits(Room::Grand),
            PlayerBarIsland::Fits => true,
        };
        let room = window.viewport_size().width - Self::clear(cx) * 2.;
        // Portrait stands the floating mini player over the bottom tabs instead, whatever
        // the island settings say, so the island path never runs there.
        !super::portrait(window)
            && wanted
            && !Self::stacked(window, layout)
            && room >= Self::island_least(layout, window, cx)
    }

    /// How far below its place in a full-height bar the fullscreen button sits, which is where
    /// a stacked or compact bar puts it. The fullscreen player drops its own corner by as
    /// much, so the button stays under the pointer when the player opens and closes.
    pub(crate) fn fullscreen_drop(window: &Window, cx: &gpui::App) -> Pixels {
        let theme = *cx.theme();
        let layout = Self::layout(cx);
        let spare = theme.metrics.player_bar - Self::height(window, cx);
        let drop = match Self::stacked(window, layout) {
            // The button's row is centred under the cover's row and the gap between the two.
            true => spare + theme.metrics.row + window.rem_size() * STACK_GAP,
            false => spare,
        };
        ui::snapped((drop / 2.).max(Pixels::ZERO), window)
    }

    /// The padding inside the island's round ends, which centres a control's height on the curve
    /// so the first and last buttons sit as far from the edge as from the top and bottom.
    fn island_pad(pill: Pixels, cx: &App) -> Pixels {
        (pill - cx.theme().metrics.control) / 2.
    }

    /// The padding before a cover that starts the island's pill: as far in as the icon of the
    /// button that ends the pill, so the two ends mirror each other. On a round end that also
    /// leaves the cover's corner nearly as much room along the curve as above and below it.
    fn island_lead(pill: Pixels, cx: &App) -> Pixels {
        Self::island_pad(pill, cx) + px(ICON_BUTTON - ICON_GLYPH) / 2.
    }

    /// The height the workspace reserves, shared by the overlay's bottom scroll clearance: the
    /// island's pill with the clear space around it while the bar floats, and the bar's own
    /// height otherwise.
    pub(crate) fn height(window: &Window, cx: &gpui::App) -> Pixels {
        // The portrait mini player always stands one row tall, at any width, so the
        // workspace reserves that height for it even where the bar's own width
        // rules would stack it into two.
        if super::portrait(window) {
            let theme = *cx.theme();
            return ui::snapped(theme.metrics.row + theme.metrics.pad * 2., window);
        }
        match Self::floating(window, cx) {
            true => ui::snapped(Self::slim_height(cx) + Self::clear(cx) * 2., window),
            false => Self::strip_height(window, cx),
        }
    }

    /// How far above the window's foot the bar's own surface reaches, which toasts slide out
    /// from under: the top of the island's pill while it floats, centred in the clear space
    /// around it, and the top of the bar along the foot otherwise.
    pub(crate) fn top(window: &Window, cx: &gpui::App) -> Pixels {
        match Self::floating(window, cx) {
            true => {
                let pill = ui::snapped(Self::slim_height(cx), window);
                (Self::height(window, cx) + pill) / 2.
            }
            false => Self::strip_height(window, cx),
        }
    }

    /// The height of a bar along the window's foot in the layout it has at this width, which the
    /// narrow fullscreen player gives its own bar whether or not the workspace's floats.
    pub(crate) fn strip_height(window: &Window, cx: &gpui::App) -> Pixels {
        let theme = *cx.theme();
        let layout = Self::layout(cx);
        let height = match Self::stacked(window, layout) {
            true => theme.metrics.player_bar + theme.metrics.pad * 3.,
            false => Self::row_height(layout, cx),
        };
        ui::snapped(height, window)
    }

    /// How many icon buttons one of the bar's slots stands: its items that have something to
    /// show, or room for its tiles while the bars are arranged, two at least before the volume
    /// and one after it, so an empty slot still takes a drop.
    fn tool_count(slot: Slot, window: &Window, cx: &App) -> usize {
        match panels::tiled(cx) {
            true => panels::shown(slot, cx).max(match slot {
                Slot::PlayerEnd => 1,
                _ => 2,
            }),
            false => panels::items(slot, cx)
                .into_iter()
                .filter(|item| panels::present(*item, window, cx))
                .count(),
        }
    }

    /// Whether the bar shows its Sessions picker.
    fn picker_shown(cx: &App) -> bool {
        Sonora::global(cx).settings.read(cx).sessions_button()
            && (Sonora::global(cx).devices.read(cx).available()
                || Sonora::global(cx).listening.read(cx).available(cx))
    }

    /// The tools for a view below `Room::Wide` that copies the bar's layout: `sessions` where the
    /// bar shows its picker. The bar has no panel buttons there, and its tools take their place
    /// in the row even when they draw nothing, so the copy's do too and its seek bar ends where
    /// the bar's does.
    pub(crate) fn tools_like(sessions: Entity<SessionsButton>, cx: &App) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(Self::picker_shown(cx), |this| this.child(sessions))
    }

    /// The end slot as the fullscreen player draws it in the bar's corner: `leave` where the
    /// fullscreen button stands, or last when the slot leaves it out, with every other item that
    /// still does something over the fullscreen player beside it.
    pub(crate) fn corner_like(leave: AnyElement, window: &Window, cx: &App) -> Div {
        let mut leave = Some(leave);
        let mut row: Vec<AnyElement> = panels::items(Slot::PlayerEnd, cx)
            .into_iter()
            .filter_map(|item| match item {
                Item::Fullscreen => leave.take(),
                item if panels::follows_fullscreen(item) => {
                    panels::control(item, Slot::PlayerEnd, Variant::Compact, window, cx)
                }
                _ => None,
            })
            .collect();
        row.extend(leave);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(panels::spacing(window))
            .children(row)
    }

    /// How a bar along the window's foot draws its volume control at this width, in whatever
    /// layout it has. The narrow fullscreen player draws its own the same way.
    pub(crate) fn volume(window: &Window, cx: &App) -> Volume {
        Self::volume_in(Self::strip_row(window), window, cx)
    }

    /// How the bar draws its volume control with `row` across inside its padding.
    fn volume_in(row: Pixels, window: &Window, cx: &App) -> Volume {
        let layout = Self::layout(cx);
        match (Self::stacked(window, layout), layout) {
            // A narrow bar keeps its seek bar long and folds the volume into the mute button.
            (true, _) => Volume::Rising,
            (false, PlayerBarLayout::Classic) => Self::classic(row, window, cx).1,
            // The minimal row keeps to its low height, so its volume is a button with a slider
            // that rises.
            (false, PlayerBarLayout::Minimal) => Volume::Rising,
            (false, _) => Volume::Slider(px(VOLUME_WIDTH)),
        }
    }

    /// How big the playing cover draws in a bar along the window's foot at this width: a
    /// thumbnail in an unstacked compact or minimal bar, which leave no height for more, and a
    /// row's height everywhere else.
    pub(crate) fn cover_side(window: &Window, cx: &App) -> Pixels {
        let theme = cx.theme();
        let layout = Self::layout(cx);
        let small = matches!(layout, PlayerBarLayout::Compact | PlayerBarLayout::Minimal);
        let side = match small && !Self::stacked(window, layout) && !super::portrait(window) {
            true => theme.metrics.thumb,
            false => theme.metrics.row,
        };
        ui::snapped(side, window)
    }

    /// How big the bar's own playing cover draws: a thumbnail in the island, whose pill leaves
    /// no height for more in any layout, and what [`cover_side`](Self::cover_side) says along
    /// the window's foot.
    fn cover(window: &Window, cx: &App) -> Pixels {
        match Self::floating(window, cx) {
            true => ui::snapped(cx.theme().metrics.thumb, window),
            false => Self::cover_side(window, cx),
        }
    }

    /// How far above the bar's middle a stacked bar's cover and title row sits, half of the seek
    /// row and the gap over it. The narrow fullscreen player lowers that row by as much while
    /// its controls sleep, so it rests centred in the bar. An unstacked bar is already centred.
    pub(crate) fn title_lift(window: &Window, cx: &App) -> Pixels {
        let layout = Self::layout(cx);
        match Self::stacked(window, layout) {
            true => {
                let lift = (window.rem_size() * STACK_GAP + cx.theme().metrics.control_small) / 2.;
                ui::snapped(lift, window)
            }
            false => Pixels::ZERO,
        }
    }

    /// Whether the title and artist show beside the cover. They always do: below
    /// `Room::Snug` (a portrait phone) the secondary transport controls fold away
    /// instead, and the title truncates into whatever room is left.
    pub(crate) fn shows_track(_window: &Window) -> bool {
        true
    }

    /// Whether the bar is too narrow for shuffle and repeat beside the title.
    fn compact_transport(window: &Window) -> bool {
        !Chrome::window_room(window).fits(Room::Snug)
    }

    /// Gives `base` the bar's ground: the frosted surface or the secondary colour the settings
    /// pick, the border along its top and the window's bottom corners. The narrow fullscreen
    /// player stands its own bar on the same ground, so the two draw alike to the pixel. A
    /// floating island is a raised pill instead, edged all round, shadowed and clear of the
    /// window's corners. Under square corners it keeps square corners too.
    pub(crate) fn surface(base: Stateful<Div>, window: &Window, cx: &App) -> Stateful<Div> {
        let theme = *cx.theme();
        let transparent = Sonora::global(cx)
            .settings
            .read(cx)
            .player_bar_translucent();
        let island = Self::floating(window, cx);
        let portrait = super::portrait(window);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let radius = crate::chrome::window_radius(Sonora::global(cx).settings.read(cx), cx, window);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let radius: Option<Pixels> = {
            let _ = window;
            None
        };
        base.when_some(radius.filter(|_| !island), |this, radius| {
            this.rounded_b(radius)
        })
        // The portrait mini player frosts on the same terms as the landscape bar:
        // the translucency setting and Blur UI together, or the raised popover
        // ground a step lighter than the page when either is off.
        .when_else(
            transparent,
            |this| match portrait && theme.transparent {
                // Over a see-through window the bar's tint would let the desktop
                // straight through the mini player, past the page it frosts.
                true => this
                    .portrait_bar_surface(cx)
                    .text_color(theme.popover_foreground),
                false => this.bar_surface(cx).text_color(theme.popover_foreground),
            },
            |this| match island || portrait {
                true => this.bg(theme.popover).text_color(theme.popover_foreground),
                false => this.bg(theme.sidebar),
            },
        )
        // Glass over the page needs an edge, while an opaque bar is chrome that the sheet's own
        // edge already parts from the page. The line is a child drawn before the bar's content
        // rather than a border, since gpui paints a border over children and it would cut through
        // the volume bubble that rises past the top of a compact bar. It takes no room, so the
        // bar's content sits where it does on an opaque bar.
        .when(transparent && !island && !portrait, |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(EDGE)
                    .bg(theme.border),
            )
        })
        .when(island, |this| {
            this.when_else(
                theme.radius == px(0.),
                |this| this.rounded_none(),
                |this| this.rounded_full(),
            )
            .border_1()
            .border_color(theme.border)
            .shadow_md()
        })
    }

    /// How much room the cover takes beside the title right now, which [`ShellSwap`] sets.
    pub(crate) fn cover_room(cx: &App) -> f32 {
        ShellSwap::global(cx).room.clamp(0., 1.)
    }

    /// Tucks the cover, `side` across, that starts a now playing row away by `room`. It keeps
    /// its size and spot and fades, while what follows it slides over its place, so a cover a
    /// flight targets never changes its bounds. With no room left it answers no pointer either.
    pub(crate) fn tuck(
        cover: Stateful<Div>,
        side: Pixels,
        room: f32,
        window: &Window,
    ) -> Stateful<Div> {
        if room >= 1. {
            return cover;
        }
        let taken = side + window.rem_size() * COVER_GAP;
        cover
            .mr(Pixels::ZERO - taken * (1. - room))
            .opacity(room)
            .when(room <= 0., |this| this.invisible())
    }

    /// Gives `base` the height and padding of a bar along the window's foot in the layout it has
    /// at this width.
    fn frame(base: Stateful<Div>, window: &Window, cx: &App) -> Stateful<Div> {
        let layout = Self::layout(cx);
        base.flex()
            .w_full()
            .h(Self::strip_height(window, cx))
            .flex_none()
            .px_5()
            .when(Self::stacked(window, layout), |this| this.py_2())
    }

    /// Lays `parts` out in `base` as a bar along the window's foot is laid out at this width,
    /// for every layout but an unstacked centred or minimal one, which the bar draws itself.
    /// `base` is sized and padded here.
    pub(crate) fn arrange(
        base: Stateful<Div>,
        parts: BarParts,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        let base = Self::frame(base, window, cx);
        Self::lay_out(base, parts, Self::strip_row(window), None, window, cx)
    }

    /// Lays `parts` out in `base`, already sized and padded with `row` across inside, the way
    /// the layout lays them out at this width. `slim` is how far the island's slim seek line has
    /// opened, which the classic middle sets under its transport, and `None` along the window's
    /// foot.
    fn lay_out(
        base: Stateful<Div>,
        parts: BarParts,
        row: Pixels,
        slim: Option<f32>,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        let theme = *cx.theme();
        let layout = Self::layout(cx);
        let BarParts {
            now_playing,
            transport,
            seek,
            tools,
            sound,
            corner,
        } = parts;
        let now_playing = div().flex().flex_1().min_w_0().child(now_playing);
        match (Self::stacked(window, layout), layout) {
            (true, _) => base
                .flex_col()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(now_playing)
                        .child(transport),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .child(div().flex_1().min_w_0().child(seek))
                        .children(tools)
                        .child(sound)
                        .child(corner),
                ),
            (false, PlayerBarLayout::Compact) => base
                .items_center()
                .gap_3()
                .child(now_playing.max_w(theme.metrics.cover * 1.6))
                .child(transport)
                // The compact row never floats, since the settings lay it out as classic while
                // the bar may, so its seek bar is always the full one.
                .child(div().flex_1().min_w_0().child(seek))
                .children(tools)
                .child(sound)
                .child(corner),
            // The two sides share what the middle leaves them evenly, so the transport and the
            // seek bar stay centred. `classic` works out how wide the middle is.
            _ => {
                let (middle, _) = Self::classic(row, window, cx);
                // Both sides get the same explicit width. Letting them flex from their
                // contents' widths made the wider side (the volume and tools) push the
                // middle off centre on a wide window, so the transport no longer stood
                // over the seek bar's centre.
                let side = ((row - middle) / 2. - window.rem_size() * COLUMN_GAP)
                    .min(px(SIDE_MAX))
                    .max(Pixels::ZERO);
                let column = div().flex().flex_col().items_center().flex_none().w(middle);
                let column = match slim {
                    // In the island the transport stands in the middle of the room over the
                    // slim line rather than right on it, clear of the line and the pill's top
                    // alike.
                    Some(_) => column
                        .h_full()
                        .pb(theme.metrics.pad * MINIMAL_INSET)
                        .child(under_line(
                            div().flex().flex_1().items_center().child(transport),
                            slim,
                        ))
                        .child(Self::slim_line(seek, cx)),
                    // The column starts a pad below the bar's top, as on desktop, rather
                    // than centring: a touch seek strip is taller than a mouse's, and
                    // centring the taller column stood the transport against the bar's
                    // top edge. The strip's extra height overlaps the gap over it, so
                    // the seek line itself stays where desktop puts it.
                    None => column
                        .h_full()
                        .pt(theme.metrics.pad)
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .child(transport),
                        )
                        .child(
                            div()
                                .w_full()
                                .mt(-theme.metrics.pad * (SEEK_HIT - SEEK_HIT_MOUSE) / 2.)
                                .child(seek),
                        ),
                };
                base.items_center()
                    .justify_center()
                    .gap_4()
                    .child(now_playing.flex_none().w(side))
                    .child(column)
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .w(side)
                            .min_w_0()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .children(tools)
                            .child(sound)
                            .child(corner),
                    )
            }
        }
    }

    /// Sets the slim seek line under what stands over it. The seek bar's hit area reaches only
    /// `LINE_DROP` above the line's middle but further below it, where it overlaps the bar's
    /// inset, so in the flow it takes `LINE_DROP` on either side of the line's middle.
    fn slim_line(seek: impl IntoElement, cx: &App) -> Div {
        let overlap = cx.theme().metrics.pad * (SEEK_HIT / 2. - LINE_DROP);
        div().flex_none().w_full().mb(-overlap).child(seek)
    }
}

impl Render for PlayerBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let layout = self.settings.read(cx).player_bar_layout();
        let portrait = super::portrait(window);
        let stacked = Self::stacked(window, layout);
        let floating = Self::floating(window, cx);
        // A pill that is gone leaves no pointer resting on it.
        if !floating {
            self.held = false;
        }
        // Equal wings keep the title centered. Along the window's foot they reserve the volume
        // slider's width, and in the island, whose volume folds into a button, they hold the
        // cover and the transport.
        let centered_wing = match floating {
            true => {
                let left = Self::cover(window, cx)
                    + window.rem_size() * WING_GAP
                    + Self::transport_width(window);
                left.max(Self::rising_side(window, cx))
            }
            false => theme.metrics.control * 4. + px(VOLUME_WIDTH) + theme.metrics.pad * 3.,
        };
        // The island keeps to the minimal row's width in every layout, so its volume is a button
        // with a slider that rises, as the minimal row's is.
        let island_volume = floating.then_some(Volume::Rising);
        panels::animate(window, cx);
        let buttons = self.items(Slot::Player, window, cx);

        // Only the slim seek line opens. A bar that draws the full seek bar starts it shut the
        // next time.
        let opened = match Self::slim(window, cx) {
            true => {
                let spring = ui::spring(ui::paced(SEEK_SPRING).as_secs_f32(), SEEK_BOUNCE);
                let target = f32::from(u8::from(self.opening));
                Some(self.seek_open.follow(target, spring, SEEK_REST, window, cx))
            }
            false => {
                self.opening = false;
                self.dwell = None;
                self.seek_open.jump(0.);
                None
            }
        };
        // The compact row is too low for the seek bar's bubble to stand its usual height over it.
        let low = layout == PlayerBarLayout::Compact && !stacked && !portrait;
        self.timeline.update(cx, |timeline, cx| {
            timeline.spread(opened, low, cx);
            timeline.line_only(portrait, cx);
        });
        let seek = self.timeline.clone();

        let base = Self::surface(
            div()
                .id("player-bar")
                .role(Role::Toolbar)
                .aria_label(t!("settings-page-player-bar")),
            window,
            cx,
        )
        .occlude()
        .on_mouse_move(cx.listener(Self::hover))
        .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
            this.hovered(*hovered, window, cx);
        }));

        // The island's pill takes its layout's own height and keeps the controls clear of its
        // round ends, with as much row inside as the workspace gives it. A bar runs along the
        // window's foot.
        let clear = Self::clear(cx);
        let (base, row) = match floating {
            true => {
                let pill = ui::snapped(Self::slim_height(cx), window);
                let pad = ui::snapped(Self::island_pad(pill, cx), window);
                // Every layout but the minimal row starts the pill with the cover.
                let lead = match layout == PlayerBarLayout::Minimal {
                    true => pad,
                    false => ui::snapped(Self::island_lead(pill, cx), window),
                };
                let span = self.span.unwrap_or_else(|| window.viewport_size().width);
                let base = base.flex().w_full().h(pill).flex_none().pl(lead).pr(pad);
                (base, span - clear * 2. - pad - lead)
            }
            // The portrait mini player is sized by `height`, one row at any width, not
            // by the strip frame the width rules pick.
            false if portrait => (
                base.flex()
                    .w_full()
                    .h(Self::height(window, cx))
                    .flex_none()
                    .px_3(),
                Self::strip_row(window),
            ),
            false => (Self::frame(base, window, cx), Self::strip_row(window)),
        };

        let context_menu = self.context_menu.clone().map(|(track, position)| {
            Popup::new(position, self.track_menu.for_track(&track, cx)).on_close(cx.listener(
                |this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                },
            ))
        });

        let content = match (stacked, layout) {
            // The portrait phone mini player, one row like a phone app's: cover
            // and title, then the heart and the play button at the row's right
            // end, with a bare progress line along its foot that nothing grabs.
            // Skipping is the sideways swipe, so no step buttons stand in the
            // swipe's way. The tools, volume and fullscreen buttons are not
            // drawn at all, so nothing hidden answers a tap meant for the
            // bottom tabs; volume, device choice and seeking live in the
            // fullscreen player, which a tap on the cover and title opens.
            _ if portrait => {
                let bounds = self.mini_bounds.clone();
                let heart = self.heart_bounds.clone();
                let transport = self.transport_bounds.clone();
                let shown = self.playback.read(cx).shown_track(cx);
                let side_at = self.mini_side_step(window, cx);
                let preview = self.mini_preview(side_at, window, cx);
                base.relative()
                    .items_center()
                    .gap_2()
                    // A mouse swipe starts anywhere on the row the touch
                    // tracker claims, the heart and play button excepted.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.mini_swipe_start(event.position, false, window, cx);
                        }),
                    )
                    .child(
                        canvas(move |at, _, _| bounds.set(at), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    // The playing page and the preview page beside it,
                    // clipped to the slot they travel in, so neither slides
                    // under the heart and play button at the row's end.
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .overflow_hidden()
                            .child(self.now_playing(Self::shows_track(window), window, cx))
                            .children(preview),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .child(
                                        LikeButton::new(shown.as_ref(), &self.playback, cx).mini(),
                                    )
                                    .child(
                                        canvas(move |at, _, _| heart.set(at), |_, _, _, _| {})
                                            .absolute()
                                            .inset_0(),
                                    ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .child(Transport::new(&self.playback).toggle_only(true))
                                    .child(
                                        canvas(move |at, _, _| transport.set(at), |_, _, _, _| {})
                                            .absolute()
                                            .inset_0(),
                                    ),
                            ),
                    )
                    .child(div().absolute().left_0().right_0().bottom_0().child(seek))
                    .child(self.mini_swipe_tracker(cx))
            }
            (false, PlayerBarLayout::Centered) => base
                .items_center()
                // The island's pill is only as tall as the slim line lets it be, with no room
                // for a bar's padding.
                .when(!floating, |this| this.py(theme.metrics.pad))
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(centered_wing)
                        .h_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(self.artwork(window, cx))
                        .child(
                            Transport::new(&self.playback).compact(Self::compact_transport(window)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(SEEK_MAX))
                        .h_full()
                        .flex()
                        .flex_col()
                        // In the island the slim line keeps the inset under it that it has in
                        // the other layouts, and the title and artist stand on it.
                        .map(|this| match floating {
                            true => this.justify_end().pb(theme.metrics.pad * MINIMAL_INSET),
                            false => this.justify_center(),
                        })
                        .child({
                            let shown = self.playback.read(cx).shown_track(cx);
                            let details = track_details(
                                shown.as_ref(),
                                &self.playback,
                                true,
                                DetailsMode::Bar,
                                Self::menu_at,
                                None,
                                None,
                                cx,
                            )
                            .w_full();
                            // Over the island's slim line the two lines stand flush and fade
                            // as it opens, its clocks taking their place.
                            match floating {
                                true => under_line(details.gap_0(), opened),
                                false => details,
                            }
                        })
                        .child(match floating {
                            true => Self::slim_line(seek, cx),
                            false => div().flex_none().w_full().child(seek),
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(centered_wing)
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(buttons)
                        .child(self.sound(
                            island_volume.unwrap_or(Volume::Slider(px(VOLUME_WIDTH))),
                            cx,
                        ))
                        .child(self.items(Slot::PlayerEnd, window, cx)),
                ),
            (false, PlayerBarLayout::Minimal) => {
                let shown = self.playback.read(cx).shown_track(cx);
                base.items_center()
                    .gap(rems(MINIMAL_GAP))
                    .child(div().flex_none().child(
                        Transport::new(&self.playback).compact(Self::compact_transport(window)),
                    ))
                    .child(
                        // The seek bar runs under the cover and the title both. Opening
                        // it fades them out and puts its clocks in their place.
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .justify_end()
                            .pb(theme.metrics.pad * MINIMAL_INSET)
                            .child(
                                under_line(
                                    div().flex().items_center().gap(rems(COVER_GAP)),
                                    opened,
                                )
                                .child(self.artwork(window, cx))
                                .child(
                                    track_details(
                                        shown.as_ref(),
                                        &self.playback,
                                        false,
                                        DetailsMode::Bar,
                                        Self::menu_at,
                                        None,
                                        None,
                                        cx,
                                    )
                                    // The two lines stand flush, so they read as one block
                                    // beside the row's small cover.
                                    .gap_0()
                                    .flex_1()
                                    .min_w_0(),
                                ),
                            )
                            .child(Self::slim_line(seek, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .child(buttons)
                            .child(self.sound(Volume::Rising, cx))
                            .child(self.items(Slot::PlayerEnd, window, cx)),
                    )
            }
            _ => {
                let parts = BarParts {
                    now_playing: self
                        .now_playing(Self::shows_track(window), window, cx)
                        .into_any_element(),
                    // The wrapper matches the one the fullscreen player hears the pointer through, so
                    // the two round to the same pixels.
                    transport: div()
                        .flex()
                        .items_center()
                        .child(
                            Transport::new(&self.playback).compact(Self::compact_transport(window)),
                        )
                        .into_any_element(),
                    seek: seek.into_any_element(),
                    tools: Some(buttons.into_any_element()),
                    sound: self.sound(
                        island_volume.unwrap_or_else(|| Self::volume_in(row, window, cx)),
                        cx,
                    ),
                    corner: self.items(Slot::PlayerEnd, window, cx),
                };
                let slim = opened.filter(|_| floating);
                Self::lay_out(base, parts, row, slim, window, cx)
            }
        };
        // The island's wrapper takes the whole bar's height and answers no pointer, so the page
        // shows and scrolls around the pill that floats in it.
        let content = match floating {
            true => div()
                .id("player-island")
                .flex()
                .w_full()
                .h(Self::height(window, cx))
                .flex_none()
                .items_center()
                .justify_center()
                .px(clear)
                .child(content),
            false => content,
        };

        content
            .relative()
            .when_some(context_menu, |this, menu| this.child(menu))
    }
}

/// Fades what stands over the slim seek line as the line opens to `opened`, its clocks taking
/// its place. Opacity leaves it under the pointer, so once it has faded all the way it is hidden
/// for good measure and a click on the clocks cannot reach its links.
fn under_line<E: Styled + FluentBuilder>(element: E, opened: Option<f32>) -> E {
    element
        .opacity((1. - opened.unwrap_or_default()).clamp(0., 1.))
        .when(opened.is_some_and(|open| open >= 1.), |this| {
            this.invisible()
        })
}

#[cfg(test)]
mod tests {
    use super::marquee_offset;

    #[test]
    fn a_marquee_title_rests_travels_and_rests() {
        // 56px of overflow at 28px/s takes two seconds to travel.
        assert_eq!(marquee_offset(56., 0.), 0.);
        assert_eq!(marquee_offset(56., 1.6), 0.);
        assert_eq!(marquee_offset(56., 2.6), 28.);
        assert_eq!(marquee_offset(56., 3.6), 56.);
        assert_eq!(marquee_offset(56., 5.2), 56.);
        assert_eq!(marquee_offset(56., 5.3), 0.);
        assert_eq!(marquee_offset(0., 10.), 0.);
    }
}
