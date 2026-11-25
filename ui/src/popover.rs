//! Something floating over the window at a point (a menu, a picker): drawn after everything
//! else, kept inside the window.

use gpui::{AnyElement, Pixels, Point, anchored, deferred, prelude::*};

/// `content` floating with its top left at `at` (moved in to stay inside the window).
pub fn at(at: Point<Pixels>, content: impl IntoElement) -> AnyElement {
    deferred(anchored().position(at).snap_to_window().child(content)).with_priority(1).into_any_element()
}
