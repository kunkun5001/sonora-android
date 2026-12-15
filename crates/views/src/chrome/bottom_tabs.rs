use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Context, MouseButton, Render, Window, div, px, svg};
use router::{Destination, LibraryTab, SettingsPage, navigate, trail};
use ui::{ActiveTheme as _, Label, Text};

/// The portrait phone tab bar: Home, Search, Library and Services along the foot,
/// under the floating mini player. Landscape never draws it.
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
        div()
            .id("portrait-bottom-tabs")
            .role(Role::TabList)
            .flex()
            .flex_none()
            .mx_3()
            .mb_3()
            // A clear 16px between the floating mini player and the tabs, so the mini
            // reads as floating over them rather than stacked on them.
            .mt_4()
            .p_1()
            .gap_1()
            .rounded_full()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            // Nothing under the tab bar answers a tap meant for a tab.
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
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx: &mut App| navigate(destination.clone(), cx))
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
                                    .size(px(20.)),
                            )
                            .child(
                                Label::new(label).text_size(theme.text(Text::Small)),
                            ),
                    )
            }))
    }
}
