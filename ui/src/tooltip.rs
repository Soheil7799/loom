//! A tooltip: a line of text shown while the pointer rests on an element
//! (`.tooltip(tooltip::text("…"))`).

use gpui::{AnyView, App, Context, Role, SharedString, Window, div, prelude::*, px};

use crate::theme::Theme;

pub struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .id("tooltip")
            .role(Role::Tooltip)
            .aria_label(self.0.clone())
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(theme.pane)
            .border_1()
            .border_color(theme.line)
            .text_color(theme.fg)
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

/// For `.tooltip(…)`: a tooltip reading `text`.
pub fn text(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}
