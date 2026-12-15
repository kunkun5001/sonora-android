use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Context, MouseButton, Render, Window, div, px, svg};
use router::{Destination, LibraryTab, SettingsPage, navigate, trail};
use ui::{ActiveTheme as _, Label, Text};

/// The portrait phone tab bar: Home, Search, Library and Services along the foot,
/// under the floating mini player. Landscape never draws it. While the library (or
/// the history) shows, a strip of library entries stands over the tabs, since the
/// sidebar that carries those rows in landscape is gone in portrait.
pub(crate) struct BottomTabs;

impl BottomTabs {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let trail = trail(cx);
        cx.observe(&trail, |_, _, cx| cx.notify()).detach();
        Self
    }
}

impl Render for BottomTabs {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let current = trail(cx).read(cx).current();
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
                Destination::Library(LibraryTab::Songs),
                matches!(current, Destination::Library(_)),
            ),
            (
                "portrait-tab-services",
                "icons/layout-grid.svg",
                "nav-services",
                Destination::Settings(SettingsPage::Providers),
                current.in_settings(),
            ),
        ];
        // The sidebar's library rows, as a strip of entries over the tabs. No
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
            .mx_3()
            .mb_3()
            // A clear gap between the floating mini player and what stands under it,
            // so the mini reads as floating over the page rather than stacked on it.
            .mt_3()
            .gap_2()
            // Nothing under the tab bar answers a tap meant for a tab.
            .occlude()
            .when(in_library, |this| {
                this.child(
                    div()
                        .id("portrait-library-entries")
                        .flex()
                        .p_1()
                        .gap_1()
                        .rounded_3xl()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.muted_foreground.opacity(0.4))
                        .shadow_lg()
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
                    .p_1()
                    .gap_1()
                    .rounded_full()
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .border_1()
                    .border_color(theme.muted_foreground.opacity(0.4))
                    .shadow_lg()
                    .occlude()
                    .children(tabs.into_iter().map(|(id, icon, key, destination, active)| {
                        let label = i18n::lookup(key, None);
                        div()
                            .id(id)
                            .role(Role::Tab)
                            .aria_label(label.clone())
                            .aria_selected(active)
                            .flex_1()
                            .flex()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(match active {
                                true => theme.foreground,
                                false => theme.muted_foreground,
                            })
                            .when(active, |this| this.bg(theme.secondary))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .on_click(move |_, _, cx: &mut App| {
                                navigate(destination.clone(), cx)
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .px_3()
                                    .py_1p5()
                                    .child(
                                        svg()
                                            .path(icons::path(icon))
                                            .flex_none()
                                            .size(px(20.))
                                            // An svg takes no colour from its parent;
                                            // without this it paints in nothing.
                                            .text_color(match active {
                                                true => theme.foreground,
                                                false => theme.muted_foreground,
                                            }),
                                    )
                                    .child(
                                        Label::new(label).text_size(theme.text(Text::Small)),
                                    ),
                            )
                    })),
            )
    }
}

/// One library entry in the strip over the tabs: its glyph over its name.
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
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(active)
        // Equal shares of the strip, even in a phone-width panel: without the
        // zero minimum each entry keeps its label's width and the row spills.
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .px_1()
        .py_2()
        .rounded_3xl()
        .cursor_pointer()
        .text_color(match active {
            true => theme.foreground,
            false => theme.muted_foreground,
        })
        .when(active, |this| this.bg(theme.secondary))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx: &mut App| navigate(destination.clone(), cx))
        .child(
            svg()
                .path(icons::path(icon))
                .flex_none()
                .size(px(18.))
                .text_color(match active {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                }),
        )
        .child(
            Label::new(label)
                .text_size(theme.text(Text::Small))
                .w_full()
                .min_w_0()
                .text_center()
                .truncate(),
        )
}
