//! A dialog: a question over the window, with its buttons. Focus stays inside it (Tab and
//! Shift+Tab go round its buttons), Esc closes it; the owner drops it on `Dismissed`.

use std::rc::Rc;

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, Role, SharedString,
    Window, actions, div, hsla, prelude::*, px,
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
}

impl EventEmitter<DismissEvent> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Dialog {
    pub fn new(title: impl Into<SharedString>, text: impl Into<SharedString>, cx: &mut Context<Self>) -> Dialog {
        Dialog { title: title.into(), text: text.into(), buttons: Vec::new(), focus_handle: cx.focus_handle() }
    }

    /// Adds a button; pressing it runs `run` and closes the dialog. The first one added has the
    /// focus when the dialog opens (the safe choice goes first).
    pub fn button(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static, cx: &mut Context<Self>) -> Dialog {
        self.buttons.push((label.into(), cx.focus_handle(), Rc::new(run)));
        self
    }

    /// Gives the focus to its first button (call once it is shown).
    pub fn focus_first(&self, window: &mut Window, cx: &mut App) {
        match self.buttons.first() {
            Some((_, handle, _)) => handle.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        div()
            .id("dialog-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.4))
            .occlude()
            .child(
                div()
                    .id("dialog")
                    .role(Role::Dialog)
                    .aria_label(self.title.clone())
                    .aria_description(self.text.clone())
                    .key_context("Dialog")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(|d, _: &focus::Next, window, cx| d.cycle(1, window, cx)))
                    .on_action(cx.listener(|d, _: &focus::Previous, window, cx| d.cycle(-1, window, cx)))
                    .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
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
                            this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
                        });
                        if i + 1 == self.buttons.len() { button.primary() } else { button }
                    }))),
            )
    }
}
