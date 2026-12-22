//! A toast: a short notice at the top of the window, under its header, announced by screen readers (a polite
//! live region), gone after five seconds. As gpui-kit's toasts and live region (Longbridge,
//! Apache-2.0): its time stops while the pointer rests on it or its window is not in front,
//! and a click on it closes it. An
//! error's toast stays until its Close is pressed, and is announced at once (an alert). One
//! may carry an action (Undo): then it stays longer, and only its buttons close it early.

use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Context, DismissEvent, EventEmitter, Role, SharedString, Window, accesskit, div, prelude::*, px};

use crate::theme::Theme;

/// How long a toast stays, not counting the time the pointer rests on it.
const SHOWN: Duration = Duration::from_secs(5);
/// One with an action (Undo): time to read it and reach the button (ui-craft's toast-stack).
const SHOWN_WITH_ACTION: Duration = Duration::from_secs(6);
/// How often its time is counted down.
const TICK: Duration = Duration::from_millis(250);

pub struct Toast {
    text: SharedString,
    left: Duration,
    hovered: bool,
    /// Drawn in the window in front (as last drawn: GPUI draws a window again as it comes to
    /// the front or leaves it). Not yet drawn: not seen, so not counting.
    seen: bool,
    /// An error: kept until dismissed.
    error: bool,
    /// Its button's label and what it does (then the toast closes).
    action: Option<(SharedString, Rc<dyn Fn(&mut Window, &mut App)>)>,
}

impl EventEmitter<DismissEvent> for Toast {}

impl Toast {
    /// A toast saying `text`; it asks to be dropped (`Dismissed`) when its time is up.
    pub fn new(text: impl Into<SharedString>, cx: &mut Context<Self>) -> Toast {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let done = this.update(cx, |t, _| {
                    if !t.hovered && t.seen {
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
        Toast { text: text.into(), left: SHOWN, hovered: false, seen: false, error: false, action: None }
    }

    /// With a button `label` doing `run`, then closing the toast (Undo).
    #[must_use]
    pub fn action(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Toast {
        self.action = Some((label.into(), Rc::new(run)));
        self.left = self.left.max(SHOWN_WITH_ACTION);
        self
    }

    /// A toast saying the error `text`: it stays until its Close is pressed (`Dismissed`).
    pub fn error(text: impl Into<SharedString>) -> Toast {
        Toast { text: text.into(), left: SHOWN, hovered: false, seen: false, error: true, action: None }
    }

    /// It has a button (Undo): not to be replaced before its time is over.
    pub fn has_action(&self) -> bool {
        self.action.is_some()
    }

    /// An error's toast, kept until dismissed.
    pub fn is_error(&self) -> bool {
        self.error
    }
}

impl Render for Toast {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // (a toast read in no window in front was never read: its time waits)
        self.seen = window.is_window_active();
        let theme = Theme::of(cx);
        let (text, error, action) = (self.text.clone(), self.error, self.action.clone());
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
                    // (with a button, a click beside it is no "close": only the button acts)
                    .when(!error && action.is_none(), |d| d.cursor_pointer().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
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
                    .when_some(action, |d, (label, run)| {
                        let this = this.clone();
                        d.child(crate::button::small("toast-action", label, &theme, move |window, cx| {
                            run(window, cx);
                            this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
                        }))
                    })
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
