//! Something floating over the window (a menu, a picker): drawn after everything else, kept
//! inside the window 8 px from its edges, as gpui-kit's context menu and positioner do.

use gpui::{Anchor, AnyElement, Bounds, Pixels, Point, anchored, deferred, point, prelude::*, px};

/// `content` floating with its top left at `at` (a context menu at the pointer), moved in to
/// stay inside the window.
pub fn at(at: Point<Pixels>, content: impl IntoElement) -> AnyElement {
    deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(opaque(content))).with_priority(1).into_any_element()
}

/// `content` dropping down from `trigger` (a dropdown under its button), 4 px below it; with
/// no room below, it goes above instead of covering its button.
pub fn below(trigger: Bounds<Pixels>, content: impl IntoElement) -> AnyElement {
    deferred(anchored().anchor(Anchor::TopLeft).attach(trigger, Anchor::BottomLeft).offset(point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(opaque(content)))
        .with_priority(1)
        .into_any_element()
}

/// `content` taking the pointer for itself: what lies under it is neither hovered nor clicked
/// (a click on a menu item would also press the file row behind it).
fn opaque(content: impl IntoElement) -> impl IntoElement {
    gpui::div().occlude().child(content)
}

/// Where a menu opens: at a point (the pointer), or dropping down from its button.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    At(Point<Pixels>),
    Below(Bounds<Pixels>),
}

impl From<Point<Pixels>> for Place {
    fn from(p: Point<Pixels>) -> Place {
        Place::At(p)
    }
}

impl From<Bounds<Pixels>> for Place {
    fn from(b: Bounds<Pixels>) -> Place {
        Place::Below(b)
    }
}

/// `content` at its `place`.
pub fn place(place: Place, content: impl IntoElement) -> AnyElement {
    match place {
        Place::At(p) => at(p, content),
        Place::Below(b) => below(b, content),
    }
}
