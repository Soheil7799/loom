//! A scroll area: its content scrolls vertically inside it, by wheel or touchpad.

use gpui::{Div, ElementId, Role, SharedString, Stateful, div, prelude::*};

/// A vertical scroll area called `label` (for screen readers); children go in it.
pub fn area(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).role(Role::ScrollView).aria_label(label).overflow_y_scroll()
}
