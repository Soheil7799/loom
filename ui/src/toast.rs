//! A toast: a short notice at the bottom of the window, announced by screen readers (a polite
//! live region), gone after five seconds. As gpui-kit's toasts and live region (Longbridge,
//! Apache-2.0): its time stops while the pointer rests on it, and a click on it closes it.

use std::time::Duration;

use gpui::{Context, DismissEvent, EventEmitter, Role, SharedString, Window, accesskit, div, prelude::*, px};

use crate::theme::Theme;

/// How long a toast stays, not counting the time the pointer rests on it.
const SHOWN: Duration = Duration::from_secs(5);
/// How often its time is counted down.
const TICK: Duration = Duration::from_millis(250);

pub struct Toast {
    text: SharedString,
    left: Duration,
    hovered: bool,
}

impl EventEmitter<DismissEvent> for Toast {}

impl Toast {
    /// A toast saying `text`; it asks to be dropped (`Dismissed`) when its time is up.
    pub fn new(text: impl Into<SharedString>, cx: &mut Context<Self>) -> Toast {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let done = this.update(cx, |t, _| {
                    if !t.hovered {
                        t.left = t.left.saturating_sub(TICK);
                    }
                    t.left.is_zero()
                });
                match done {
                    Ok(false) => {}
                    Ok(true) => break this.update(cx, |_, cx| cx.emit(DismissEvent)).ok(),
                    Err(_) => break None,
                };
            }
        })
        .detach();
        Toast { text: text.into(), left: SHOWN, hovered: false }
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let text = self.text.clone();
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
                    .role(Role::Status)
                    .aria_label(self.text.clone())
                    // Announced as it appears, without taking the focus or the reader's place
                    // (AT-SPI reads the name, others the value).
                    .a11y_synthetic_children(move |b| {
                        let node = b.parent_node();
                        node.set_live(accesskit::Live::Polite);
                        node.set_value(text.to_string());
                    })
                    .on_hover(cx.listener(|t, hovered: &bool, _, _| t.hovered = *hovered))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
                    .cursor_pointer()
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
