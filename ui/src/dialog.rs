//! A dialog: a question over the window, with its buttons. Focus stays inside it (Tab and
//! Shift+Tab go round its buttons), Esc closes it; the owner drops it on `Dismissed`.
//!
//! Modelled on gpui-base's `Dialog` (Longbridge gpui-kit, Apache-2.0): drawn deferred over the
//! whole window whoever holds it, modal to assistive technology, and on closing it gives the
//! focus back to what had it when it opened.

use std::rc::Rc;

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, Role, SharedString,
    WeakFocusHandle, Window, actions, anchored, deferred, div, hsla, point, prelude::*, px,
};

use crate::button::Button;
use crate::focus;
use crate::theme::Theme;

actions!(dialog, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Dialog"))]);
}

type Command = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Dialog {
    title: SharedString,
    text: SharedString,
    buttons: Vec<(SharedString, FocusHandle, Command)>,
    focus_handle: FocusHandle,
    /// What had the focus as it opened, given it back as it closes.
    restore: Option<WeakFocusHandle>,
}

impl EventEmitter<DismissEvent> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Dialog {
    pub fn new(title: impl Into<SharedString>, text: impl Into<SharedString>, cx: &mut Context<Self>) -> Dialog {
        Dialog { title: title.into(), text: text.into(), buttons: Vec::new(), focus_handle: cx.focus_handle(), restore: None }
    }

    /// Adds a button; pressing it runs `run` and closes the dialog. The first one added has the
    /// focus when the dialog opens (the safe choice goes first).
    pub fn button(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static, cx: &mut Context<Self>) -> Dialog {
        self.buttons.push((label.into(), cx.focus_handle(), Rc::new(run)));
        self
    }

    /// Gives the focus to its first button (call once it is shown).
    pub fn focus_first(&mut self, window: &mut Window, cx: &mut App) {
        if self.restore.is_none() {
            self.restore = window.focused(cx).map(|h| h.downgrade());
        }
        match self.buttons.first() {
            Some((_, handle, _)) => handle.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// Closes it: the focus back where it was (if that is still there), then `DismissEvent`.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.restore.take().and_then(|h| h.upgrade()) {
            handle.focus(window, cx);
        }
        cx.emit(DismissEvent);
    }

    /// Tab inside the dialog: the next (or previous) of its buttons, round and round.
    fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.buttons.len() as isize;
        if count == 0 {
            return;
        }
        let at = self.buttons.iter().position(|(_, h, _)| h.is_focused(window)).map_or(-1, |i| i as isize);
        let next = (at + by).rem_euclid(count) as usize;
        self.buttons[next].1.focus(window, cx);
        cx.stop_propagation();
    }
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let viewport = window.viewport_size();
        // Over the whole window, above everything else, wherever its owner puts it.
        deferred(anchored().position(point(px(0.), px(0.))).child(div()
            .id("dialog-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.4))
            .occlude()
            .child(
                div()
                    .id("dialog")
                    // A question to confirm: an alert dialog, and the rest of the window
                    // inert to a screen reader while it is open.
                    .role(Role::AlertDialog)
                    .a11y_synthetic_children(|builder| builder.parent_node().set_modal())
                    .aria_label(self.title.clone())
                    .aria_description(self.text.clone())
                    .key_context("Dialog")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(|d, _: &focus::Next, window, cx| d.cycle(1, window, cx)))
                    .on_action(cx.listener(|d, _: &focus::Previous, window, cx| d.cycle(-1, window, cx)))
                    .on_action(cx.listener(|d, _: &Close, window, cx| d.dismiss(window, cx)))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .w(px(420.))
                    .p(px(20.))
                    .rounded(px(12.))
                    .bg(theme.window)
                    .border_1()
                    .border_color(theme.line)
                    .shadow_lg()
                    .child(div().font_weight(gpui::FontWeight::BOLD).child(self.title.clone()))
                    .child(div().text_color(theme.quiet).child(self.text.clone()))
                    .child(div().flex().justify_end().gap(px(8.)).children(self.buttons.iter().enumerate().map(|(i, (label, handle, run))| {
                        let (run, this) = (run.clone(), this.clone());
                        let button = Button::new(("dialog-button", i), label.clone(), handle, move |window, cx| {
                            run(window, cx);
                            this.update(cx, |d, cx| d.dismiss(window, cx)).ok();
                        });
                        if i + 1 == self.buttons.len() { button.primary() } else { button }
                    }))),
            )))
        .with_priority(10)
    }
}
