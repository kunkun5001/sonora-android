use gpui::{Pixels, Size, px};

pub const ALWAYS: Pixels = Pixels::ZERO;
pub const SNUG: Pixels = px(420.);
pub const ROOMY: Pixels = px(620.);
pub const WIDE: Pixels = px(740.);
pub const VAST: Pixels = px(1180.);
pub const GRAND: Pixels = px(1440.);

pub const MIN_CONTENT: Pixels = px(200.);

/// How far a width has to move before a [`Steady`] follows it.
const STEADY: Pixels = px(0.5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Room {
    Tight,
    Snug,
    Roomy,
    Wide,
    Vast,
    Grand,
}

/// A width that follows the page but ignores moves under half a pixel, so layout measured from
/// it holds still while the window's float maths jitters from frame to frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steady(Pixels);

impl Room {
    pub fn of(width: Pixels) -> Self {
        match width {
            width if width >= GRAND => Self::Grand,
            width if width >= VAST => Self::Vast,
            width if width >= WIDE => Self::Wide,
            width if width >= ROOMY => Self::Roomy,
            width if width >= SNUG => Self::Snug,
            _ => Self::Tight,
        }
    }

    pub fn fits(self, step: Room) -> bool {
        self >= step
    }

    /// The narrowest width that counts as this step, for an element that has to be as wide as a
    /// window of this room.
    pub fn least(self) -> Pixels {
        match self {
            Self::Tight => ALWAYS,
            Self::Snug => SNUG,
            Self::Roomy => ROOMY,
            Self::Wide => WIDE,
            Self::Vast => VAST,
            Self::Grand => GRAND,
        }
    }
}

/// Whether menus, pickers and dialogs stand as a bottom sheet in a window of
/// this size, rather than as a popover at their trigger or a centred dialog.
/// Portrait alone is too sharp a line: widening a Quest panel a little past
/// square flipped every sheet into a small anchored menu whose rows and
/// submenus answer hover, so taps landed on targets sized and timed for a
/// mouse. A window keeps its sheets while it is portrait, narrower than
/// `Room::Wide`, too short for a popover to stand in, or near enough square
/// that it is still the panel the listener was just using in portrait.
pub fn sheet_window(size: Size<Pixels>) -> bool {
    size.height > size.width
        || size.width < WIDE
        || size.height < SNUG
        || size.height * 5. > size.width * 4.
}

impl Steady {
    pub fn new(width: Pixels) -> Self {
        Self(width)
    }

    /// Follows `width` when it moved by half a pixel or more, and says whether it did.
    pub fn follow(&mut self, width: Pixels) -> bool {
        let moved = (width - self.0).abs() >= STEADY;
        if moved {
            self.0 = width;
        }
        moved
    }

    pub fn get(self) -> Pixels {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::sheet_window;

    #[test]
    fn sheets_survive_a_panel_widened_a_little_past_square() {
        let sheet = |width: f32, height: f32| {
            sheet_window(gpui::Size {
                width: px(width),
                height: px(height),
            })
        };
        // Portrait phone and tablet keep their sheets.
        assert!(sheet(411., 914.));
        assert!(sheet(800., 1280.));
        // A Quest panel widened a little past square keeps them too, whether
        // it is still under `Room::Wide` or near square above it.
        assert!(sheet(720., 540.));
        assert!(sheet(800., 700.));
        // A landscape phone is too short for a popover to stand in.
        assert!(sheet(914., 411.));
        // A plainly landscape window keeps its popovers and centred dialogs.
        assert!(!sheet(1024., 576.));
        assert!(!sheet(1440., 900.));
    }
}
