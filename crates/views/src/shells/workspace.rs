use std::time::Duration;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Corners, Div, Entity, FocusHandle, Pixels, Render, SpringConfig,
    StyleRefinement, px,
};
use gpui::{ScrollEvent, Window, deferred, div, linear_color_stop, linear_gradient};
use input::WORKSPACE_CONTEXT;
use router::{Destination, trail};
use state::{AppSettings, Playback, Queue, SideTab, Sonora};
use ui::{
    Activate, ActiveTheme as _, Deselect, Entrance, Listing, PageDown, PageUp, Remove,
    SelectAllRows, SelectFirst, SelectLast, SelectNext, SelectPrevious, Sprung, VeilEdge, VeilRamp,
    Veiled as _, shown_listing, veil,
};

use crate::chrome::{
    AppNotice, BottomTabs, Chrome, Footing, Held, LibraryChips, PlayerBar, SidebarLeft,
    SidebarRight, SwipeCue, TitleBarOptions, foot_fade, portrait, sheet_cuts, sheet_edge,
};
use crate::shells::Shell;

/// How close in pixels a sliding sidebar has to come to its width to count as landed.
const SLIDE_REST: f32 = 0.5;
/// How long a sidebar takes to slide out and back at the default animation speed.
const SLIDE: Duration = Duration::from_millis(200);
/// How close the island's shift between the sheet's centre and the window's, or its glide on
/// from where the pointer held it, has to come to its end to count as landed.
const SHIFT_REST: f32 = 0.002;
/// How tall the band the page fades out through under the island stands, as a multiple of the
/// island's bar.
const ISLAND_FADE: f32 = 2.;
/// What stands under the portrait mini player: the gap under it, the icon
/// and label tab row and the padding at the window's foot.
const PORTRAIT_UNDER_MINI: f32 = 59.;
/// How far above the portrait stack its fade into the page colour starts, and how
/// many straight pieces the eased fade is drawn in, since a gradient only runs
/// straight between two stops.
const PORTRAIT_FADE_RISE: f32 = 72.;
const PORTRAIT_FADE_PIECES: usize = 6;
/// How tall the library chips row stands, its padding included, so the
/// workspace can fold it away by that much as the page scrolls down.
const PORTRAIT_CHIPS: f32 = 48.;
/// How far the portrait stack sinks when the bottom tabs fold away, leaving
/// the mini player resting near the window's foot where the tabs stood.
const PORTRAIT_TABS_AWAY: f32 = PORTRAIT_UNDER_MINI - 4.;
/// How far down the page has to scroll before the portrait chrome folds
/// away, and how little back up brings it out again, in pixels of scroll.
const CHROME_HIDE_AFTER: f32 = 28.;
const CHROME_SHOW_AFTER: f32 = 6.;

pub(crate) struct Workspace {
    sidebar: Entity<SidebarLeft>,
    player_bar: Entity<PlayerBar>,
    settings: Entity<AppSettings>,
    sidebar_right: Entity<SidebarRight>,
    notice: Entity<AppNotice>,
    bottom_tabs: Entity<BottomTabs>,
    library_chips: Entity<LibraryChips>,
    swipe_cue: Entity<SwipeCue>,
    content: AnyView,
    /// A screen's own header, floated over the top of the page and outside its transition.
    /// The page pads itself to start beneath it.
    header: Option<AnyView>,
    /// Whether the page is laid out cached. A page that redraws part of itself every frame is
    /// not, since a cached view that redraws builds every view in it again, and it caches its
    /// own parts instead.
    cached: bool,
    transition: Option<Entrance>,
    focus: FocusHandle,
    left_slide: Slide,
    right_slide: Slide,
    /// Where the island stands between the sheet's centre, at 0, and the window's, at 1. It
    /// springs there when the island stops or starts fitting on the sheet.
    island_shift: Option<Sprung>,
    /// Where the island stood last frame, as its left edge and its width with clear space.
    island_at: Option<(Pixels, Pixels)>,
    /// Where the island stood when the pointer left it, and how far it has glided on from there
    /// to where it belongs, 0 to 1.
    island_glide: Option<((Pixels, Pixels), Sprung)>,
    /// Whether the portrait chrome is folded away on a downward scroll: the
    /// bottom tabs, the library chips and the title bar's refresh and
    /// account buttons. Scrolling back up, or moving to another page,
    /// brings it out again.
    chrome_hidden: bool,
    /// Where the fold stands this frame, 0 shown to 1 hidden.
    chrome_away: Sprung,
    /// Scroll gathered towards the next fold or unfold, down negative.
    chrome_scroll: f32,
}

/// How far a sidebar beside the page has slid out. It springs when the listener opens or closes
/// the sidebar or a drag snaps it across a midpoint, and follows any other change of width at
/// once.
#[derive(Default)]
struct Slide {
    spring: Option<Sprung>,
    /// The sidebar's count of slides as last seen.
    slides: usize,
}

impl Slide {
    /// Steps towards `width` and answers how wide the sidebar shows this frame. A new count in
    /// `slides` starts a slide from where the last one is, so a reversal turns back mid-flight.
    /// The first call lands at once, so the window opens with its sidebars already out.
    fn follow(&mut self, width: Pixels, slides: usize, window: &Window, cx: &App) -> Pixels {
        let target = width / px(1.);
        let spring = self.spring.get_or_insert_with(|| Sprung::at(target));
        if slides == self.slides && spring.resting() {
            spring.jump(target);
        }
        self.slides = slides;
        px(spring
            .follow(target, slide(), SLIDE_REST, window, cx)
            .max(0.))
    }
}

impl Workspace {
    pub fn new(
        playback: Entity<Playback>,
        queue: Entity<Queue>,
        content: AnyView,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(SidebarLeft::new);
        let sidebar_right = cx.new(|cx| SidebarRight::new(queue.clone(), playback.clone(), cx));
        let player_bar = cx.new(|cx| PlayerBar::new(playback.clone(), queue, cx));
        // The island holds still under the pointer and moves on once it leaves.
        cx.subscribe(&player_bar, |_, _, _: &Held, cx| cx.notify())
            .detach();
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        cx.observe(&sidebar_right, |_, _, cx| cx.notify()).detach();
        let settings = Sonora::global(cx).settings.clone();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        // A new page starts with its chrome out, however far the last one
        // had scrolled it away.
        cx.observe(&trail(cx), |this, _, cx| {
            this.chrome_scroll = 0.;
            if this.chrome_hidden {
                this.chrome_hidden = false;
                cx.notify();
            }
        })
        .detach();

        Self {
            sidebar,
            player_bar,
            settings,
            sidebar_right,
            notice: cx.new(AppNotice::new),
            bottom_tabs: cx.new(BottomTabs::new),
            library_chips: cx.new(LibraryChips::new),
            swipe_cue: cx.new(SwipeCue::new),
            content,
            header: None,
            cached: true,
            transition: None,
            focus: cx.focus_handle(),
            left_slide: Slide::default(),
            right_slide: Slide::default(),
            island_shift: None,
            island_at: None,
            island_glide: None,
            chrome_hidden: false,
            chrome_away: Sprung::at(0.),
            chrome_scroll: 0.,
        }
    }

    /// Where the island stands this frame, given the `span` it belongs at. While the pointer rests
    /// on it the island holds where it stood, so its buttons stay under the pointer as a sidebar
    /// comes or goes, and once the pointer leaves it glides on to where it belongs. A window
    /// narrowed under a held island still keeps it inside.
    fn hold_island(
        &mut self,
        span: (Pixels, Pixels),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Pixels, Pixels) {
        let viewport = window.viewport_size().width;
        let held = self.player_bar.read(cx).held();
        let shown = match (held, self.island_at) {
            (true, Some((left, width))) => {
                let width = width.min(viewport);
                let at = (left.clamp(Pixels::ZERO, viewport - width), width);
                self.island_glide = Some((at, Sprung::at(0.)));
                at
            }
            _ => match self.island_glide.as_mut() {
                Some((from, glide)) if *from != span => {
                    let progress = glide.follow(1., slide(), SHIFT_REST, window, cx);
                    let between = |from: Pixels, to: Pixels| from + (to - from) * progress;
                    let shown = (between(from.0, span.0), between(from.1, span.1));
                    if glide.resting() {
                        self.island_glide = None;
                    }
                    shown
                }
                _ => {
                    self.island_glide = None;
                    span
                }
            },
        };
        // Root reads where the island stood for the toasts before this frame lays it out, so a
        // move with nothing else animating draws once more to bring them along.
        if self.island_at != Some(shown) {
            window.request_animation_frame();
        }
        self.island_at = Some(shown);
        shown
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn toggle_sidebar(&self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.toggle(cx));
    }

    pub fn toggle_sidebar_right(&self, cx: &mut Context<Self>) {
        self.sidebar_right.update(cx, |panel, cx| panel.toggle(cx));
    }

    pub fn show_side(&self, tab: SideTab, cx: &mut Context<Self>) {
        self.sidebar_right
            .update(cx, |panel, cx| panel.show(tab, cx));
    }

    /// Opens the right sidebar on `tab` without closing it when it already shows there.
    pub fn reveal_side(&self, tab: SideTab, cx: &mut Context<Self>) {
        self.sidebar_right
            .update(cx, |panel, cx| panel.reveal(tab, cx));
    }

    /// Shows a page, with the header it wants above it or none, and laid out `cached` or not.
    /// The three arrive together so a header can never outlive its screen.
    pub fn set_content(
        &mut self,
        content: AnyView,
        header: Option<AnyView>,
        cached: bool,
        cx: &mut Context<Self>,
    ) {
        self.content = content;
        self.header = header;
        self.cached = cached;
        cx.notify();
    }

    pub fn reveal_content(&mut self, cx: &mut Context<Self>) -> Duration {
        if cx.reduce_motion() {
            self.transition = None;
            return Duration::ZERO;
        }

        let entrance = Entrance::start();
        self.transition = Some(entrance);
        cx.notify();
        entrance.span()
    }

    pub fn finish_transition(&mut self, cx: &mut Context<Self>) {
        if self.transition.take().is_some() {
            cx.notify();
        }
    }

    /// Follows the page's scroll for the portrait chrome: a downward scroll
    /// folds the bottom tabs, the library chips and the title bar's refresh
    /// and account buttons away, and the first scroll back up brings them
    /// out again. Landscape keeps its chrome where it stands.
    fn scrolled(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        if !portrait(window) {
            return;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        // A sideways rail scrolling under the page is not the page scrolling.
        if delta.x.abs() > delta.y.abs() {
            return;
        }
        // Gather only towards the next fold or unfold: scroll past the
        // threshold in the direction the chrome already stands must not
        // pile up, or the way back would have to unwind all of it first
        // and the fold would only ever work once.
        self.chrome_scroll = (self.chrome_scroll + delta.y / px(1.))
            .clamp(-CHROME_HIDE_AFTER - 12., CHROME_SHOW_AFTER + 4.);
        let hidden = match self.chrome_hidden {
            false if self.chrome_scroll < -CHROME_HIDE_AFTER => Some(true),
            true if self.chrome_scroll > CHROME_SHOW_AFTER => Some(false),
            _ => None,
        };
        if let Some(hidden) = hidden {
            self.chrome_hidden = hidden;
            self.chrome_scroll = 0.;
            cx.notify();
        }
    }

    fn hidden(&mut self, window: &mut Window, cx: &Context<Self>) -> f32 {
        if cx.reduce_motion() {
            self.transition = None;
            return 0.;
        }
        let Some(transition) = self.transition else {
            return 0.;
        };
        if transition.running() {
            window.request_animation_frame();
        }
        transition.hidden()
    }
}

impl Shell for Workspace {
    fn title_bar(&self, content: Option<AnyView>, cx: &App) -> TitleBarOptions {
        TitleBarOptions {
            navigation: true,
            sidebar_open: self.sidebar.read(cx).is_open(),
            sidebar_right: Some(self.sidebar_right.read(cx).is_open()),
            // The page lies on the chrome as a sheet with its own edge.
            border: false,
            sheet: true,
            content,
            transparent: false,
        }
    }

    /// The player bar, or the island's pill while the bar floats. The island can stand off the
    /// window's centre over the sheet, so the toasts centre on it and slide out from under it
    /// whole. Root asks before the workspace renders, so that is where the island stood last
    /// frame.
    fn footing(&self, window: &Window, cx: &App) -> Footing {
        let footing = Footing::bar(PlayerBar::top(window, cx));
        match (PlayerBar::floating(window, cx), self.island_at) {
            (true, Some((left, width))) => footing.across(left, width),
            _ => footing,
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let portrait = portrait(window);
        if !cx.has_active_drag() {
            self.sidebar.update(cx, |sidebar, cx| sidebar.settle(cx));
            self.sidebar_right
                .update(cx, |sidebar, cx| sidebar.settle(cx));
        }
        // Portrait shows no right sidebar, so it reserves nothing beside the page.
        let reserved = match portrait {
            true => Pixels::ZERO,
            false => self.sidebar_right.read(cx).reserved_width(),
        };
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.adapt(reserved, window, cx));
        // Each sidebar beside the page slides out and back, and the page gives way as it goes.
        let left_target = self.sidebar.read(cx).occupied_width();
        let right_target = self.sidebar_right.read(cx).occupied_width(window);
        let left_slides = self.sidebar.read(cx).slides();
        let right_slides = self.sidebar_right.read(cx).slides();
        let left = self.left_slide.follow(left_target, left_slides, window, cx);
        let right = self
            .right_slide
            .follow(right_target, right_slides, window, cx);
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.present(left, left_target, cx));
        self.sidebar_right
            .update(cx, |sidebar, cx| sidebar.present(right, right_target, cx));
        // In narrow windows the same spring moves the overlay without resizing the page.
        let overlay = self.sidebar.read(cx).overlays();
        let (left, left_target, overlay_width) = match overlay {
            true => (Pixels::ZERO, Pixels::ZERO, left),
            false => (left, left_target, Pixels::ZERO),
        };
        let left_breadth = self.sidebar.read(cx).breadth();
        let right_breadth = self.sidebar_right.read(cx).breadth();
        // Portrait phone: no sidebars beside the page; bottom tabs take over below.
        let (left, right, left_target, right_target, overlay_width) = match portrait {
            true => (
                Pixels::ZERO,
                Pixels::ZERO,
                Pixels::ZERO,
                Pixels::ZERO,
                Pixels::ZERO,
            ),
            false => (left, right, left_target, right_target, overlay_width),
        };
        // While a sidebar slides the page fills the sheet on every frame and is laid out again
        // at its width, as it is while the window is resized, so it never jumps or runs under a
        // sidebar.
        let place = move |this: Div| this.left(-overlay_width).right_0();

        Chrome::publish((left, left_target), (right, right_target), reserved, cx);
        let covered = !portrait && self.sidebar_right.read(cx).covers_content(window);
        let overlay = !portrait && self.sidebar.read(cx).overlays();
        let bar_height = PlayerBar::height(window, cx);
        let floating = !portrait && PlayerBar::floating(window, cx);
        // A floating island has no bar to stop the page at, so it runs under it too.
        // Portrait never underlaps in the landscape sense: the mini player and the
        // bottom tabs stand over the page's foot as one overlay on a fade, and the
        // page pads its foot by their whole height so its last item can still
        // scroll clear of them.
        let underlap = !portrait && (self.settings.read(cx).player_bar_translucent() || floating);
        // The library switcher stands along the top of the page in portrait, in
        // the page's flow above its content; landscape keeps the sidebar rows.
        let in_library = portrait
            && matches!(
                trail(cx).read(cx).current(),
                Destination::Library(_) | Destination::History
            );
        // On iOS the page runs to the screen's bottom edge, under the home
        // indicator, and the stack pads itself by the bottom inset instead:
        // the material behind it then reaches the edge with the page behind
        // it, so what scrolls under the tabs blurs through to the very foot
        // rather than stopping at the safe area over a flat band. Elsewhere
        // the shell already stops at the safe area, so there is no inset to
        // carry here.
        let foot_inset = match cfg!(target_os = "ios") {
            true => window.insets().safe_area.bottom,
            false => Pixels::ZERO,
        };
        // The portrait chrome folds away as the page scrolls down and springs
        // back on the first scroll up; the title bar reads the same motion.
        let away = match portrait {
            true => self.chrome_away.follow(
                match self.chrome_hidden {
                    true => 1.,
                    false => 0.,
                },
                slide(),
                SHIFT_REST,
                window,
                cx,
            ),
            false => {
                self.chrome_away.jump(0.);
                0.
            }
        }
        .clamp(0., 1.);
        Chrome::set_chrome_away(away, cx);
        let bottom = match (portrait, underlap) {
            (true, _) => bar_height + px(PORTRAIT_UNDER_MINI) + foot_inset,
            (false, true) => bar_height,
            (false, false) => Pixels::ZERO,
        };
        Chrome::set_bottom(bottom, cx);
        // The sheet meets the window's edge wherever no chrome lies beside it, rounding into a
        // sidebar as it slides out, and its bottom runs under a translucent player bar to the
        // window's foot. Pages pad against the corners the sheet lands with, and only the frame
        // drawn here rounds along with a slide.
        let beside = |shown: Pixels, breadth: Pixels| match breadth > Pixels::ZERO {
            true => (shown / breadth).min(1.),
            false => 0.,
        };
        // An overlaid sidebar floats over the page with an edge of its own and takes no room
        // beside it, so the sheet stays square under it.
        Chrome::set_sheet(
            f32::from(left_target > Pixels::ZERO),
            f32::from(right_target > Pixels::ZERO),
            underlap,
            cx,
        );
        let (corners, edges) = Chrome::sheet_shape(
            beside(left, left_breadth),
            beside(right, right_breadth),
            underlap,
            cx,
        );
        // Under a translucent bar the row, the sheet and the sidebars reach the window's bottom
        // corners, so each rounds the corner it meets.
        let foot = crate::chrome::foot_radius(window, cx);
        let at_edge = |shown: Pixels| match shown == Pixels::ZERO {
            true => foot,
            false => Pixels::ZERO,
        };
        let sheet_left = corners.bottom_left.max(at_edge(left + overlay_width));
        let sheet_right = corners.bottom_right.max(at_edge(right));
        // A cached view is laid out from the style given here and its own root
        // style is never consulted, so it can only be cached while it is in the
        // flow at a width this knows: an overlaid sidebar places itself, and a
        // closed one hides itself and takes no space at all. A sliding one keeps its
        // full width and shows only the part that has slid out, nothing on the frame a slide
        // starts from, and is cached on either side so a slide never rebuilds what it moves.
        let sidebar = match overlay || (left == Pixels::ZERO && !self.sidebar.read(cx).is_open()) {
            true => self.sidebar.clone().into_any_element(),
            false => slid(
                self.sidebar
                    .clone()
                    .cached(StyleRefinement::default().w(left_breadth).h_full())
                    .into_any_element(),
                left,
                left_breadth,
                true,
            ),
        };
        // The right one is cached out at rest too, laid out as its panel lays itself out, so
        // the page scrolling beside it or the lyrics sheet redrawing inside it leaves the rest of
        // it be. Its render reads the player bar's overlap, whose change refreshes the window.
        let sidebar_right = match right == Pixels::ZERO && !self.sidebar_right.read(cx).is_open() {
            true => self.sidebar_right.clone().into_any_element(),
            false => slid(
                self.sidebar_right
                    .clone()
                    .cached(
                        StyleRefinement::default()
                            .flex_none()
                            .w(right_breadth)
                            .h_full(),
                    )
                    .into_any_element(),
                right,
                right_breadth,
                false,
            ),
        };
        // The header is cached at the height it last measured, so a page that redraws every
        // frame leaves it be. Until it has measured itself it is laid out as it is.
        let top = crate::screens::settings::Layout::of(window, cx);
        let header = self.header.clone().map(|header| match top.measured {
            true => header
                .cached(StyleRefinement::default().w_full().h(top.top))
                .into_any_element(),
            false => header.into_any_element(),
        });
        // An island centred on the page stands over the sheet as it is this frame, sliding with
        // it as a sidebar comes and goes, and reaches over a sidebar only when the sheet is too
        // narrow for it. One centred on the window takes the whole window for its sheet. A bar
        // runs along the window's whole foot.
        let viewport = window.viewport_size().width;
        let island = floating.then(|| {
            let page = self.settings.read(cx).player_bar_island_page();
            let (sheet, width) = match page {
                true => (
                    overlay_width + left,
                    viewport - overlay_width - left - right,
                ),
                false => (Pixels::ZERO, viewport),
            };
            // Off the page the island stands at the window's centre, so turning the page on
            // glides it over from there.
            let target = match page && PlayerBar::island_fits(width, window, cx) {
                true => 0.,
                false => 1.,
            };
            let shift = self
                .island_shift
                .get_or_insert_with(|| Sprung::at(target))
                .follow(target, slide(), SHIFT_REST, window, cx);
            let span = PlayerBar::island_span(sheet, width, shift, window, cx);
            self.hold_island(span, window, cx)
        });
        if island.is_none() {
            self.island_shift = None;
            self.island_at = None;
            self.island_glide = None;
        }
        self.player_bar
            .update(cx, |bar, cx| bar.stand(island.map(|(_, width)| width), cx));
        // While the island stands on the sheet clear of the sidebars, their floating buttons
        // stand at their foot rather than above a bar that is not there.
        let (start, end) = (overlay_width + left, viewport - right);
        let over = island.is_some_and(|(at, width)| at < start || at + width > end);
        Chrome::set_island_clear(island.is_some() && !over, cx);
        let hidden = self.hidden(window, cx);
        // The scrim is what fades the outgoing page: it is the page's own colour at
        // full strength, so covering the content with it costs no layout and the
        // content view keeps its cache. A see-through window has no such colour. The
        // scrim would be one more translucent layer over the one the root already
        // paints, and the content area would sit visibly darker than the chrome
        // around it for the length of the transition — a quad can only add coverage,
        // never replace it. There the content carries the fade itself, which is the
        // same curve at the price of leaving the cached layout path while it runs.
        let dissolving = cx.theme().transparent;
        let scrim = match dissolving {
            true => 0.,
            false => hidden,
        };
        let theme = *cx.theme();
        let backdrop = theme.background;
        // That price has to be paid for real, not merely accepted: opacity is baked
        // into a primitive as it is painted, and a cached view replays its primitives
        // until something notifies it, so a fading page that stayed cached would be
        // recorded on the first frame, nearly clear, and replayed that way long after
        // the transition had ended. While it carries its own fade the content is
        // rendered uncached. Every screen sizes its root `size_full`, so the layout
        // is the one the cache would have used, and only the frames of the
        // transition pay for the render.
        // A sliding sidebar renders the page uncached too. A cached page would only learn of
        // the width published above after this frame, and would be laid out again at the new
        // size with the widths it worked out for an earlier one.
        let sliding = left != left_target || right != right_target;
        // A cached page without a header draws alone as it scrolls or changes, while the
        // workspace around it replays. Nothing here reads the page's state, apart from the
        // header's measured height, which the header tells the page of, so a page under a header
        // still dirties the workspace.
        let content = match (dissolving && hidden > 0.) || !self.cached || sliding {
            true => self.content.clone().into_any_element(),
            false => self
                .content
                .clone()
                .cached(StyleRefinement::default().size_full())
                .when(self.header.is_none(), |this| this.island())
                .into_any_element(),
        };

        // The player bar in its wrapper. In portrait the wrapper rounds the mini
        // player's corners a little clear of the window's edges, and the whole
        // mini-plus-tabs stack stands over the page's foot on a fade instead of in
        // the flow under it.
        let player_bar = div()
            .relative()
            .when(portrait, |this| {
                this.rounded_3xl().overflow_hidden().occlude()
            })
            .map(|bar| match (island, underlap) {
                (Some((left, width)), _) => bar.absolute().bottom_0().left(left).w(width),
                (None, true) => bar.absolute().left_0().right_0().bottom_0(),
                (None, false) => bar,
            })
            // The bar draws alone as its clocks tick. The workspace reads nothing of its
            // state but whether the pointer holds the island, which the bar announces.
            .child(
                self.player_bar
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(bar_height))
                    .island(),
            );

        // The full height matters only where the root lays the workspace out cached, on its own,
        // and leaves it no flex line to grow in.
        div()
            .id("workspace")
            .role(Role::Main)
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .flex_1()
            .min_h_0()
            .key_context(super::shell_context(WORKSPACE_CONTEXT))
            .track_focus(&self.focus)
            .on_action(on_listing_focus::<SelectNext>(Listing::select_next))
            .on_action(on_listing_focus::<SelectPrevious>(Listing::select_previous))
            .on_action(on_listing_focus::<PageDown>(Listing::page_down))
            .on_action(on_listing_focus::<PageUp>(Listing::page_up))
            .on_action(on_listing_focus::<SelectFirst>(Listing::select_first))
            .on_action(on_listing_focus::<SelectLast>(Listing::select_last))
            .on_action(on_listing_focus::<SelectAllRows>(Listing::select_all))
            .on_action(on_listing::<Deselect>(Listing::deselect))
            .on_action(on_listing::<Activate>(Listing::activate))
            .on_action(on_listing::<Remove>(Listing::remove))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    // Under an opaque window the chrome backs the whole row. A see-through one
                    // stacks the alpha of every fill laid over another, so there each sidebar and
                    // the sheet paint only their own part of it.
                    .when(!theme.transparent, |this| this.bg(theme.sidebar))
                    .rounded_b(foot)
                    // The right sidebar comes after the sheet, so a blur on the page would find
                    // nothing painted beside its right edge yet and let the desktop through
                    // there. Its fill is laid first instead.
                    .when(theme.transparent && right > Pixels::ZERO, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(right)
                                .rounded_br(foot)
                                .bg(theme.sidebar),
                        )
                    })
                    .when(!overlay && !portrait, |this| this.child(sidebar))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .ml(overlay_width)
                            // The page lies on the chrome as a sheet. Its fill stops at the
                            // curve of each rounded corner, where the sheet's cuts lay the
                            // chrome's colour instead.
                            .bg(theme.background)
                            .rounded_tl(corners.top_left)
                            .rounded_tr(corners.top_right)
                            .rounded_bl(sheet_left)
                            .rounded_br(sheet_right)
                            .when(overlay, |this| this.overflow_hidden())
                            .when(covered, |this| this.hidden())
                            .when(in_library, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .overflow_hidden()
                                        .h(px(PORTRAIT_CHIPS * (1. - away)))
                                        .opacity(1. - away)
                                        .child(
                                            div()
                                                .relative()
                                                .top(px(-PORTRAIT_CHIPS * away))
                                                .child(self.library_chips.clone()),
                                        ),
                                )
                            })
                            // A two-finger swipe across the page steps through its history,
                            // as in a browser.
                            .on_scroll({
                                let cue = self.swipe_cue.clone();
                                let workspace = cx.weak_entity();
                                move |event, window, cx| {
                                    cue.update(cx, |cue, cx| cue.follow(event, window, cx));
                                    let _ = workspace.update(cx, |workspace, cx| {
                                        workspace.scrolled(event, window, cx)
                                    });
                                }
                            })
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .when(hidden > 0., |this| this.overflow_hidden())
                                    .child(
                                        div()
                                            .absolute()
                                            .map(place)
                                            .top_0()
                                            .bottom_0()
                                            .flex()
                                            .flex_col()
                                            .map(|this| match dissolving {
                                                true => this.entering(hidden),
                                                false => this.veiled(hidden),
                                            })
                                            .child(content),
                                    )
                                    .when(scrim > 0., |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top_0()
                                                .bottom_0()
                                                .bg(backdrop)
                                                .opacity(scrim),
                                        )
                                    })
                                    // The corners are cut before the header, whose veil blurs
                                    // what lies under it and would read the window unpainted
                                    // past their curve.
                                    .child(sheet_cuts(corners, cx))
                                    // The header comes last, so it paints over the page and
                                    // the scrim, and spans the same width the page does
                                    // beneath an overlaid sidebar.
                                    .when_some(header, |this, header| {
                                        this.child(
                                            div().absolute().map(place).top_0().child(header),
                                        )
                                    }),
                            )
                            .when(floating, |this| {
                                // the page blurs and fades under the island, as it passes
                                // behind it rather than through it
                                let ground = cx.theme().background;
                                let band = bar_height * ISLAND_FADE;
                                this.child(foot_fade(
                                    band,
                                    bar_height,
                                    ground,
                                    Corners {
                                        bottom_left: sheet_left,
                                        bottom_right: sheet_right,
                                        ..Corners::default()
                                    },
                                    window,
                                    cx,
                                ))
                            })
                            .child(self.swipe_cue.clone())
                            .child(sheet_edge(corners, edges, cx)),
                    )
                    .when(!portrait, |this| this.child(sidebar_right))
                    .when(overlay, |this| this.child(self.sidebar.clone())),
            )
            .map(|this| match portrait {
                // The mini player and the bottom tabs stand at the very foot of the
                // page over a fade rising out of the page colour, the way a phone
                // app's chrome does: no floating cards, the content dissolving
                // under them. The fade itself answers no pointer, so what shows
                // through its clear top still scrolls and taps.
                true => this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-PORTRAIT_TABS_AWAY * away))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(bottom + px(PORTRAIT_FADE_RISE - PORTRAIT_TABS_AWAY * away))
                                // On iOS the foot chrome stands on a material, the
                                // way a SwiftUI tab bar does: what scrolls under
                                // it blurs and is tinted most of the way to the
                                // page colour, so cards never read through the
                                // tabs. The plain fade left them sharp and half
                                // visible there. Other platforms keep the fade
                                // they were tuned with.
                                .when(cfg!(target_os = "ios"), |this| {
                                    this.child(veil(
                                        VeilEdge::Bottom,
                                        VeilRamp::Steep,
                                        bottom + px(PORTRAIT_FADE_RISE),
                                        px(18.),
                                        theme.background,
                                        Corners::default(),
                                        window,
                                    ))
                                })
                                .child(div().absolute().inset_0().flex().flex_col().children(
                                    (0..PORTRAIT_FADE_PIECES).map(|piece| {
                                        let ramp = |at: usize| {
                                            let share = at as f32 / PORTRAIT_FADE_PIECES as f32;
                                            let opacity = match cfg!(target_os = "ios") {
                                                // Near-opaque where the mini player
                                                // and tabs stand, dissolving only
                                                // through the rise above them.
                                                true => {
                                                    let stack = PORTRAIT_FADE_RISE
                                                        / (f32::from(bottom) + PORTRAIT_FADE_RISE);
                                                    match share <= stack {
                                                        true => 0.88 * (share / stack).powi(2),
                                                        false => {
                                                            0.88 + 0.10 * (share - stack)
                                                                / (1. - stack)
                                                        }
                                                    }
                                                }
                                                false => share * share,
                                            };
                                            theme.background.opacity(opacity)
                                        };
                                        div().flex_1().w_full().bg(linear_gradient(
                                            180.,
                                            linear_color_stop(ramp(piece), 0.),
                                            linear_color_stop(ramp(piece + 1), 1.),
                                        ))
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .px_2()
                                // The usual foot padding, plus the bottom
                                // inset on iOS, where the stack stands at
                                // the screen's edge (see `foot_inset`).
                                .pb(window.rem_size() * 0.5 + foot_inset)
                                .child(player_bar)
                                .child(
                                    div()
                                        .opacity(1. - away)
                                        .when(away >= 1., |this| this.invisible())
                                        .child(self.bottom_tabs.clone()),
                                ),
                        ),
                ),
                false => this.child(player_bar),
            })
            // Deferred so the cards sit above the sidebars' resize grips. The root draws the
            // dialogs after the shell, so those still cover them.
            .child(deferred(self.notice.clone()))
    }
}

/// Shows `shown` of a sidebar `breadth` wide, cut along the side facing the page so it seems to
/// slide in from the window's edge, `leading` for the left one. A sidebar all the way out is laid
/// out as it is, so its edge grip can reach over the page.
fn slid(
    sidebar: gpui::AnyElement,
    shown: Pixels,
    breadth: Pixels,
    leading: bool,
) -> gpui::AnyElement {
    if shown >= breadth {
        return sidebar;
    }
    div()
        .relative()
        .flex_none()
        .h_full()
        .w(shown)
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(breadth)
                .map(|this| match leading {
                    true => this.right_0(),
                    false => this.left_0(),
                })
                .child(sidebar),
        )
        .into_any_element()
}

fn on_listing_focus<A: gpui::Action>(
    run: fn(&(dyn Listing + 'static), &mut Window, &mut App),
) -> impl Fn(&A, &mut Window, &mut App) {
    move |_, window, cx| {
        if let Some(table) = shown_listing(cx) {
            table.focus(window, cx);
            run(table.as_ref(), window, cx);
            cx.stop_propagation();
        }
    }
}

fn on_listing<A: gpui::Action>(
    run: fn(&(dyn Listing + 'static), &mut App),
) -> impl Fn(&A, &mut Window, &mut App) {
    move |_, _, cx| {
        if let Some(table) = shown_listing(cx) {
            run(table.as_ref(), cx);
            cx.stop_propagation();
        }
    }
}

/// The spring a sidebar slides out and back on, and the island moves beside it on: quick,
/// without overshoot and stretched by the listener's animation speed.
fn slide() -> SpringConfig {
    ui::spring(ui::paced(SLIDE).as_secs_f32(), 0.)
}
