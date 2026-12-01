//! A toast: a short notice at the top of the window, under its header, announced by screen readers (a polite
//! live region), gone after five seconds. As gpui-kit's toasts and live region (Longbridge,
//! Apache-2.0): its time stops while the pointer rests on it, and a click on it closes it. An
//! error's toast stays until its Close is pressed, and is announced at once (an alert).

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
    /// An error: kept until dismissed.
    error: bool,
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
        Toast { text: text.into(), left: SHOWN, hovered: false, error: false }
    }

    /// A toast saying the error `text`: it stays until its Close is pressed (`Dismissed`).
    pub fn error(text: impl Into<SharedString>) -> Toast {
        Toast { text: text.into(), left: SHOWN, hovered: false, error: true }
    }

    /// An error's toast, kept until dismissed.
    pub fn is_error(&self) -> bool {
        self.error
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let (text, error) = (self.text.clone(), self.error);
        let this = cx.entity().downgrade();
        div()
            .absolute()
            // Under the header, clear of the composer at the window's foot.
            .top(px(56.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(crate::motion::enter(
                div()
                    .id("toast")
                    .role(if error { Role::Alert } else { Role::Status })
                    .aria_label(self.text.clone())
                    // Announced as it appears, without taking the focus or the reader's place
                    // (AT-SPI reads the name, others the value); an error at once.
                    .a11y_synthetic_children(move |b| {
                        let node = b.parent_node();
                        node.set_live(if error { accesskit::Live::Assertive } else { accesskit::Live::Polite });
                        node.set_value(text.to_string());
                    })
                    .on_hover(cx.listener(|t, hovered: &bool, _, _| t.hovered = *hovered))
                    .when(!error, |d| d.cursor_pointer().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .max_w(px(640.))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(theme.pane)
                    .border_1()
                    .border_color(if error { theme.err } else { theme.line })
                    .shadow_md()
                    .child(div().min_w_0().child(self.text.clone()))
                    .when(error, |d| {
                        d.child(crate::button::small("toast-close", "Close", &theme, move |_, cx| {
                            this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
                        }))
                    }),
                "toast-in",
                180,
                -8.,
            ))
    }
}
