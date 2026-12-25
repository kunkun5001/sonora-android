use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, MouseButton, SharedString, StyleRefinement,
    Window, div,
};

use crate::button::Button;
use crate::layout::sheet_window;
use crate::long_press::{self, LongPress};
use crate::menu::{Menu, Trigger, disarm};
use crate::scrollbar::Scrollbar;

/// Runs when a click or a long press on the trigger opens the popover.
pub(crate) type Open = Rc<dyn Fn(&(), &mut Window, &mut App) + 'static>;
/// Opens or closes the popover from a click on its trigger, shared by either kind of trigger.
type Toggle = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Default)]
pub struct Popovers {
    open: Rc<Cell<Option<&'static str>>>,
    triggers: Rc<RefCell<HashMap<&'static str, Trigger>>>,
}

impl Popovers {
    pub fn close(&self) {
        self.open.set(None);
    }

    /// Whether any popover of the group is open.
    pub fn any(&self) -> bool {
        self.open.get().is_some()
    }

    pub fn shows(&self, key: &'static str) -> bool {
        self.open.get() == Some(key)
    }

    /// Opens the popover `key` names and closes any other of the group, for a trigger drawn
    /// apart from the popover itself.
    pub fn open(&self, key: &'static str) {
        self.open.set(Some(key));
    }

    fn toggle(&self, key: &'static str) {
        let next = match self.shows(key) {
            true => None,
            false => Some(key),
        };
        self.open.set(next);
    }

    fn trigger(&self, key: &'static str) -> Trigger {
        self.triggers.borrow_mut().entry(key).or_default().clone()
    }
}

/// A trigger and the menu it opens. A click toggles the menu, and a long press opens it for a
/// drag onto an item that picks it on release. In a portrait window, taller than wide as a
/// phone shape is, the menu stands as a bottom sheet instead and a tap picks, so the long
/// press drag does not run there.
#[derive(IntoElement)]
pub struct Popover {
    base: Div,
    key: &'static str,
    group: Popovers,
    button: Option<Button>,
    /// A trigger the caller draws instead of a button, which the popover makes clickable.
    face: Option<AnyElement>,
    /// What a screen reader calls the `face` trigger, which draws no text the reader can reach.
    name: Option<SharedString>,
    menu: Option<Menu>,
    /// What a long press shows in place of `menu`.
    hold_menu: Option<Menu>,
    selected: bool,
    disabled: bool,
    commands: bool,
    on_open: Option<Open>,
}

impl Popover {
    pub fn new(key: &'static str, group: Popovers) -> Self {
        Self {
            base: div(),
            key,
            group,
            button: None,
            face: None,
            name: None,
            menu: None,
            hold_menu: None,
            selected: false,
            disabled: false,
            commands: false,
            on_open: None,
        }
    }

    pub fn button(mut self, button: Button) -> Self {
        self.button = Some(button);
        self
    }

    /// Opens the popover from `face`, drawn as given, rather than from a button. A click on it
    /// toggles the popover and goes no further.
    pub fn face(mut self, face: impl IntoElement) -> Self {
        self.face = Some(face.into_any_element());
        self
    }

    /// Names the `face` trigger for screen readers. A button trigger names itself and ignores it.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn menu(mut self, menu: Menu) -> Self {
        self.menu = Some(menu);
        self
    }

    /// Shows `menu` instead of the regular one while a long press holds the popover open.
    pub(crate) fn hold_menu(mut self, menu: Menu) -> Self {
        self.hold_menu = Some(menu);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Keeps a long press from opening the menu. A disabled button trigger already ignores clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn commands(mut self) -> Self {
        self.commands = true;
        self
    }

    /// Runs `handler` when a click or a long press opens the popover, not when a click closes
    /// it, as for reading afresh what the menu lists.
    pub fn on_open(mut self, handler: impl Fn(&(), &mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Rc::new(handler));
        self
    }
}

impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            mut base,
            key,
            group,
            button,
            face,
            name,
            menu,
            hold_menu,
            selected,
            disabled,
            commands,
            on_open,
        } = self;
        let overrides = std::mem::take(base.style());

        let open = group.shows(key);
        let trigger = group.trigger(key);
        let viewport = window.viewport_size();
        let sheet = sheet_window(viewport);
        // A sheet is picked by tapping, so no press is held over it: a long press
        // would let go over the rising sheet and pick whatever slid under the finger.
        let press = (menu.is_some() && !disabled && !sheet)
            .then(|| LongPress::keyed(key, &group, window, cx));
        let menu = match &press {
            Some(press) => LongPress::menu(press, menu, hold_menu, cx),
            None => menu,
        };
        let toggle: Toggle = {
            let group = group.clone();
            let press = press.clone();
            let on_open = on_open.clone();
            Rc::new(move |event, window, cx| {
                if press
                    .as_ref()
                    .is_some_and(|press| press.read(cx).swallows(event))
                {
                    return;
                }
                group.toggle(key);
                if !group.shows(key) {
                    // Toggling shut never runs the menu's dismiss, so its
                    // escape watch would stay armed over nothing.
                    disarm(cx);
                }
                if let Some(on_open) = on_open.as_ref().filter(|_| group.shows(key)) {
                    on_open(&(), window, cx);
                }
                cx.refresh_windows();
            })
        };
        let head = head(trigger.clone())
            .when_some(press, |head, press| long_press::track(head, press, on_open));
        let head = match (face, button) {
            (Some(face), _) => Some(
                head.max_w_full().child(
                    div()
                        .id(key)
                        .role(gpui::accesskit::Role::Button)
                        .aria_expanded(open)
                        .when_some(name, |this, name| this.aria_label(name))
                        .max_w_full()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |event, window, cx| toggle(event, window, cx))
                        .child(face),
                ),
            ),
            (None, Some(button)) => Some(
                head.child(
                    button
                        .selected(selected || open)
                        .expanded(open)
                        .on_click(move |event, window, cx| toggle(event, window, cx)),
                ),
            ),
            (None, None) => None,
        };
        let body = menu.filter(|_| open).map(|mut menu| {
            let outside = group.clone();
            let chosen = group.clone();
            // A sheet caps its height, so it always carries a scrollbar, its own
            // where the menu brought one and a kept one where it did not. Its
            // scrim dismisses through `on_dismiss` below, which is also how a
            // sticky menu closes there, its trigger being under the scrim.
            let menu = match sheet {
                true => {
                    let view = window.current_view();
                    let id = menu
                        .element_id()
                        .unwrap_or_else(|| ElementId::Name("menu".into()));
                    let scrollbar_key = ElementId::NamedChild(Arc::new(id), "sheet-scroll".into());
                    let scrollbar = window.use_keyed_state(scrollbar_key, cx, |_, _| {
                        Scrollbar::inset().watching(view)
                    });
                    if menu.scrollbar_entity().is_none() {
                        scrollbar.update(cx, |bar, _| bar.watch(view));
                    }
                    menu.sheet().scrollbar_if_none(scrollbar)
                }
                false => menu,
            };

            menu.trigger(trigger)
                .on_dismiss(move |_, _, cx| {
                    outside.close();
                    cx.refresh_windows();
                })
                .when(commands, |menu| {
                    menu.on_action(move |_, _, cx| {
                        chosen.close();
                        cx.refresh_windows();
                    })
                })
        });

        let mut popover = base.relative().children(head).children(body);
        popover.style().refine(&overrides);
        popover
    }
}

fn head(trigger: Trigger) -> Div {
    div().on_children_prepainted(move |bounds, _, _| trigger.observe(bounds))
}
