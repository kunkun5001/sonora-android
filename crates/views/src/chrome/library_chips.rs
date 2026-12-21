use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Context, MouseButton, Render, Window, div, px, svg};
use router::{Destination, LibraryTab, navigate, trail};
use ui::{ActiveTheme as _, Label, Text, scroll_main_to_top};

/// The library switcher of a portrait window: Songs, Albums, Artists,
/// Playlists and History as a row of chips along the top of the page, the way
/// a phone library reads, since the sidebar that carries those rows in
/// landscape is gone in portrait. It stands in the page's flow above the
/// content rather than floating over it, and folds away with the rest of
/// the portrait chrome as the page scrolls down. No liked-songs entry: the sidebar has none either, on
/// any service.
pub(crate) struct LibraryChips;

impl LibraryChips {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let trail = trail(cx);
        cx.observe(&trail, |_, _, cx| cx.notify()).detach();
        Self
    }
}

impl Render for LibraryChips {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = trail(cx).read(cx).current();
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
        // Chips in one row, scrolling sideways where a phone-width panel
        // cannot hold them all, so no label ever truncates. The side padding
        // is the page inset, so the first chip lines up with the hero and
        // cards under it.
        div()
            .id("portrait-library-entries")
            .flex()
            .flex_none()
            .gap_2()
            .overflow_x_scroll()
            .px(cx.theme().metrics.inset)
            .pt_2()
            .pb_1()
            .children(
                entries
                    .into_iter()
                    .map(|(id, icon, key, destination, active)| {
                        entry(id, icon, key, destination, active, cx)
                    }),
            )
    }
}

/// One library chip along the top of the page: its glyph beside its name, in
/// a pill sized for a thumb.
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
        .gap_1p5()
        .px_4()
        .py_2()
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
                .size(px(21.))
                // An svg takes no colour from its parent; without this it paints
                // in nothing.
                .text_color(ink),
        )
        .child(Label::new(label).text_size(theme.text(Text::Body)))
}
