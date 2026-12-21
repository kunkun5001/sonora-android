use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Context, MouseButton, Render, Window, div, px, svg};
use input::OpenSearch;
use router::{Destination, LibraryTab, SettingsPage, navigate, trail};
use state::Sonora;
use ui::{ActiveTheme as _, Label, Text, scroll_main_to_top};

/// The portrait phone tab bar: Home, Search, Library and Services along the foot,
/// under the mini player, over the fade the workspace lays along the page's foot.
/// Landscape never draws it. While the library (or the history) shows, a row of
/// small library chips stands over the tabs, since the sidebar that carries those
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
        // The sidebar's library rows, as a row of chips over the tabs. No
        // liked-songs entry: the sidebar has none either, on any service.
        let entries: [(&str, &str, &str, Destination, bool); 5] = [
            (
                "portrait-library-songs",
                LibraryTab::Songs.icon(),
                "nav-songs",
                Destination::Library(LibraryTab::Songs),
                current == Destination::Library(LibraryTab::Songs),
            ),
            (
                "portrait-library-albums",
                LibraryTab::Albums.icon(),
                "nav-albums",
                Destination::Library(LibraryTab::Albums),
                current == Destination::Library(LibraryTab::Albums),
            ),
            (
                "portrait-library-artists",
                LibraryTab::Artists.icon(),
                "nav-artists",
                Destination::Library(LibraryTab::Artists),
                current == Destination::Library(LibraryTab::Artists),
            ),
            (
                "portrait-library-playlists",
                LibraryTab::Playlists.icon(),
                "nav-playlists",
                Destination::Library(LibraryTab::Playlists),
                current == Destination::Library(LibraryTab::Playlists),
            ),
            (
                "portrait-library-history",
                "icons/clock.svg",
                "nav-history",
                Destination::History,
                current == Destination::History,
            ),
        ];
        let in_library = matches!(current, Destination::Library(_) | Destination::History);
        div()
            .id("portrait-bottom-tabs")
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            // Nothing under the tab bar answers a tap meant for a tab.
            .occlude()
            .when(in_library, |this| {
                this.child(
                    // Small chips in one row, scrolling sideways where a phone-width
                    // panel cannot hold them all, so no label ever truncates.
                    div()
                        .id("portrait-library-entries")
                        .flex()
                        .gap_1p5()
                        .overflow_x_scroll()
                        .occlude()
                        .children(entries.into_iter().map(
                            |(id, icon, key, destination, active)| {
                                entry(id, icon, key, destination, active, cx)
                            },
                        )),
                )
            })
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

/// One library chip over the tabs: its glyph beside its name, in a small pill.
fn entry(
    id: &'static str,
    icon: &'static str,
    key: &'static str,
    destination: Destination,
    active: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = *cx.theme();
    let label = i18n::lookup(key, None);
    let ink = match active {
        true => theme.background,
        false => theme.foreground,
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(active)
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px_3()
        .py_1()
        .rounded_full()
        .cursor_pointer()
        .bg(match active {
            true => theme.foreground,
            false => theme.secondary,
        })
        .text_color(ink)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx: &mut App| match active {
            // The chip on show scrolls its page back to the top, as its tab does.
            true => {
                scroll_main_to_top(window, cx);
            }
            false => navigate(destination.clone(), cx),
        })
        .child(
            svg()
                .path(icons::path(icon))
                .flex_none()
                .size(px(14.))
                // An svg takes no colour from its parent; without this it paints
                // in nothing.
                .text_color(ink),
        )
        .child(Label::new(label).text_size(theme.text(Text::Small)))
}
