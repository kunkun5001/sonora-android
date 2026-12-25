use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Context, MouseButton, Render, Window, div, px, svg};
use input::OpenSearch;
use router::{Destination, LibraryTab, SettingsPage, navigate, trail};
use state::Sonora;
use ui::{ActiveTheme as _, Glass as _, Label, Text, blurring, scroll_main_to_top};

/// The portrait phone tab bar: Home, Search, Library and Services along the foot,
/// under the mini player, over the fade the workspace lays along the page's foot.
/// Landscape never draws it. The library's own pages switch along the top of
/// the page instead (see `LibraryChips`), since the sidebar that carries those
/// rows in landscape is gone in portrait. The tabs are an icon over a small
/// label, the way a phone tab bar reads, kept as thin as that allows.
pub(crate) struct BottomTabs;

impl BottomTabs {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let trail = trail(cx);
        cx.observe(&trail, |_, _, cx| cx.notify()).detach();
        // The library tab opens the page last opened for the provider in use, so a
        // provider switch or a newly remembered page redraws its destination.
        let (session, settings) = {
            let sonora = Sonora::global(cx);
            (sonora.session.clone(), sonora.settings.clone())
        };
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        Self
    }
}

impl Render for BottomTabs {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let current = trail(cx).read(cx).current();
        // The library tab reopens the page last opened for the provider in use.
        let library_tab = {
            let sonora = Sonora::global(cx);
            let session = sonora.session.read(cx);
            let slug = match session.local_only() {
                true => session.local_slug(),
                false => session
                    .provider_slug()
                    .unwrap_or_else(|| session.local_slug()),
            };
            sonora
                .settings
                .read(cx)
                .library_tab(slug)
                .and_then(LibraryTab::from_id)
                .unwrap_or(LibraryTab::Songs)
        };
        let tabs: [(&str, &str, &str, Destination, bool); 4] = [
            (
                "portrait-tab-home",
                "icons/house.svg",
                "nav-home",
                Destination::Home,
                current == Destination::Home,
            ),
            (
                "portrait-tab-search",
                "icons/search.svg",
                "nav-search",
                Destination::Search,
                current == Destination::Search,
            ),
            (
                "portrait-tab-library",
                "icons/library-big.svg",
                "sidebar-library",
                Destination::Library(library_tab),
                matches!(current, Destination::Library(_)),
            ),
            (
                "portrait-tab-services",
                "icons/layout-grid.svg",
                "nav-services",
                // Straight to the streaming services, not the settings list over
                // them: the tab is named for the services themselves. Landscape
                // keeps its own way in through Settings.
                Destination::Settings(SettingsPage::Accounts),
                current.in_settings(),
            ),
        ];
        div()
            .id("portrait-bottom-tabs")
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            // The tabs stand over the page's foot fade, which only blurs on a
            // see-through window, so the artwork scrolling under them and the
            // desktop behind that would both show through sharp. They take the
            // mini player's ground there, frosted while the blur is on.
            .when(theme.transparent, |this| match blurring(cx) {
                true => this.portrait_bar_surface(cx),
                false => this.bg(theme.popover.opacity(0.9)),
            })
            // Nothing under the tab bar answers a tap meant for a tab.
            .occlude()
            .child(
                div()
                    .id("portrait-tab-list")
                    .role(Role::TabList)
                    .flex()
                    .occlude()
                    .children(
                        tabs.into_iter()
                            .map(|(id, icon, key, destination, active)| {
                                let current = current.clone();
                                let label = i18n::lookup(key, None);
                                let ink = match active {
                                    true => theme.foreground,
                                    false => theme.muted_foreground,
                                };
                                div()
                                    .id(id)
                                    .role(Role::Tab)
                                    .aria_label(label.clone())
                                    .aria_selected(active)
                                    .flex_1()
                                    .flex()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(ink)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    // Holding the search tab opens search with the
                                    // keyboard already in its field, where a tap only
                                    // goes to the page. A held touch reaches here as
                                    // a right press, the way every long press does,
                                    // and its release clicks nothing, so the tap
                                    // below never also fires.
                                    .when(destination == Destination::Search, |this| {
                                        this.on_mouse_down(MouseButton::Right, |_, window, cx| {
                                            cx.stop_propagation();
                                            window.prevent_default();
                                            window.dispatch_action(Box::new(OpenSearch), cx);
                                        })
                                    })
                                    .on_click(move |_, window, cx: &mut App| {
                                        // Re-tapping the tab on show glides its page back
                                        // to the top, the phone way, instead of going
                                        // nowhere. The library tab counts every library
                                        // page as its own, so it scrolls the one on
                                        // show rather than switching it for Songs; the
                                        // services tab still goes to the services
                                        // themselves from another settings page.
                                        let retap = active
                                            && (destination == current
                                                || (matches!(
                                                    current,
                                                    Destination::Library(_) | Destination::History
                                                ) && matches!(
                                                    destination,
                                                    Destination::Library(_)
                                                )));
                                        match retap {
                                            true => {
                                                scroll_main_to_top(window, cx);
                                            }
                                            false => navigate(destination.clone(), cx),
                                        }
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap_0p5()
                                            .px_3()
                                            .py_1()
                                            .child(
                                                svg()
                                                    .path(icons::path(icon))
                                                    .flex_none()
                                                    .size(px(18.))
                                                    // An svg takes no colour from its parent;
                                                    // without this it paints in nothing.
                                                    .text_color(ink),
                                            )
                                            .child(
                                                Label::new(label)
                                                    .text_size(theme.text(Text::Small)),
                                            ),
                                    )
                            }),
                    ),
            )
    }
}
