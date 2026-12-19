//! loom's button: a label in a rounded box, pressed by click, Enter or Space when focused.

use std::rc::Rc;

use gpui::{App, Div, ElementId, FocusHandle, KeyBinding, Role, SharedString, Stateful, Window, actions, div, prelude::*, px};

use crate::theme::Theme;

actions!(button, [Press]);

/// The keys a focused button answers.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", Press, Some("Button")), KeyBinding::new("space", Press, Some("Button"))]);
}

type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    focus: FocusHandle,
    primary: bool,
    on_press: OnPress,
}

impl Button {
    /// A button reading `label`; `focus` is its place in the Tab order (the view owning it keeps
    /// it, from `cx.focus_handle().tab_stop(true)`).
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, focus: &FocusHandle, on_press: impl Fn(&mut Window, &mut App) + 'static) -> Button {
        Button { id: id.into(), label: label.into(), focus: focus.clone(), primary: false, on_press: Rc::new(on_press) }
    }

    /// The window's main action: in the accent colour.
    pub fn primary(mut self) -> Button {
        self.primary = true;
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::of(cx);
        // (the focus ring in the text's colour on the accent fill, where an accent one vanishes)
        let (bg, fg, hover, ring) = if self.primary {
            (theme.accent, theme.on_accent, theme.accent.opacity(0.85), theme.on_accent)
        } else {
            (theme.pane, theme.fg, theme.bubble, theme.accent.opacity(0.7))
        };
        let (on_key, on_click) = (self.on_press.clone(), self.on_press);
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label.clone())
            .key_context("Button")
            .track_focus(&self.focus)
            .on_action(move |_: &Press, window, cx| on_key(window, cx))
            .on_click(move |_, window, cx| on_click(window, cx))
            .px(px(14.))
            .py(px(6.))
            .rounded(px(8.))
            .border_2()
            .border_color(gpui::transparent_black())
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover)).active(|s| s.opacity(0.85))
            .focus_visible(move |s| s.border_color(ring))
            .child(self.label)
    }
}

/// A small outlined button with no focus handle of its own to keep (lists, settings rows):
/// its `id`, what it says, and what a click, Enter or Space does.
pub fn small(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: &Theme, press: impl Fn(&mut Window, &mut App) + 'static) -> Stateful<Div> {
    let label = label.into();
    let press = Rc::new(press);
    let on_key = press.clone();
    // The window's one focus ring (2 px), over the outline it has at rest.
    crate::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .key_context("Button")
        .on_action(move |_: &Press, window, cx| on_key(window, cx))
        .on_click(move |_, window, cx| press(window, cx))
        .flex_shrink_0()
        .px(px(9.))
        .py(px(2.))
        .rounded(px(6.))
        .border_color(theme.line)
        .cursor_pointer()
        // A step lighter than whatever it sits on (most often the pane colour itself).
        .hover(|d| d.bg(theme.hover())).active(|d| d.bg(theme.pressed()))
        .child(label)
}
