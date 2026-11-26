//! A toast: a short notice at the bottom of the window, read out by screen readers (an alert),
//! gone after a few seconds.

use std::time::Duration;

use gpui::{Context, DismissEvent, EventEmitter, Role, SharedString, Window, div, prelude::*, px};

use crate::theme::Theme;

/// How long a toast stays.
const SHOWN: Duration = Duration::from_secs(4);

pub struct Toast {
    text: SharedString,
}

impl EventEmitter<DismissEvent> for Toast {}

impl Toast {
    /// A toast saying `text`; it asks to be dropped (`Dismissed`) after a few seconds.
    pub fn new(text: impl Into<SharedString>, cx: &mut Context<Self>) -> Toast {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
        })
        .detach();
        Toast { text: text.into() }
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .absolute()
            .bottom(px(24.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(crate::motion::enter(
                div()
                    .id("toast")
                    .role(Role::Alert)
                    .aria_label(self.text.clone())
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(theme.pane)
                    .border_1()
                    .border_color(theme.line)
                    .shadow_md()
                    .child(self.text.clone()),
                "toast-in",
                180,
                12.,
            ))
    }
}
