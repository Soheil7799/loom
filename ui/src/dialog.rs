//! A dialog: a question over the window, with its buttons. Focus stays inside it (Tab and
//! Shift+Tab go round its buttons), Esc closes it; the owner drops it on `Dismissed`.
//!
//! Modelled on gpui-base's `Dialog` (Longbridge gpui-kit, Apache-2.0): drawn deferred over the
//! whole window whoever holds it, modal to assistive technology, and on closing it gives the
//! focus back to what had it when it opened.

use std::rc::Rc;

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, PromptButton,
    PromptHandle, PromptLevel, PromptResponse, RenderablePromptHandle, Role, SharedString, WeakFocusHandle, Window, actions, anchored, deferred, div, point, prelude::*, px,
};

use crate::button::Button;
use crate::focus;
use crate::fonts;
use crate::theme::Theme;

actions!(dialog, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Dialog"))]);
    cx.set_prompt_builder(prompt);
}

/// What `window.prompt` draws (libnevis's editor asks with it): this dialog, not GPUI's bare box.
/// Esc answers with its Cancel, or its last button when it has none.
fn prompt(_: PromptLevel, message: &str, detail: Option<&str>, answers: &[PromptButton], handle: PromptHandle, window: &mut Window, cx: &mut App) -> RenderablePromptHandle {
    let escape = escape_answer(answers);
    let dialog = cx.new(|cx| {
        let this = cx.entity().downgrade();
        let mut dialog = Dialog::new(message.to_owned(), detail.unwrap_or_default().to_owned(), cx);
        dialog.prompt = true;
        answers.iter().enumerate().fold(dialog, |dialog, (i, answer)| {
            let this = this.clone();
            dialog.button(answer.label().clone(), move |_, cx| { this.update(cx, |_, cx| cx.emit(PromptResponse(i))).ok(); }, cx)
        })
    });
    // (after a button's own answer this one is not heard: a prompt is answered once)
    cx.subscribe(&dialog, move |dialog, _: &DismissEvent, cx| dialog.update(cx, |_, cx| cx.emit(PromptResponse(escape)))).detach();
    let shown = handle.with_view(dialog.clone(), window, cx);
    dialog.update(cx, |d, cx| d.focus_first(window, cx));
    shown
}

fn escape_answer(answers: &[PromptButton]) -> usize {
    answers.iter().position(PromptButton::is_cancel).unwrap_or(answers.len().saturating_sub(1))
}

type Command = Rc<dyn Fn(&mut Window, &mut App)>;
/// A dialog's own content in place of its title and text (About's lockup).
type Body = Rc<dyn Fn(&Theme) -> gpui::AnyElement>;

pub struct Dialog {
    title: SharedString,
    text: SharedString,
    buttons: Vec<(SharedString, FocusHandle, Command)>,
    body: Option<Body>,
    focus_handle: FocusHandle,
    /// What had the focus as it opened, given it back as it closes.
    restore: Option<WeakFocusHandle>,
    /// Opened by a key: shown at once, no fade (as the menu).
    keyed: bool,
    /// Dims the window under it (not over an overlay that dims it already).
    scrim: bool,
    /// Its last button destroys something: drawn as `Button::danger`, not primary.
    destructive: bool,
    /// Drawn by the window itself, over its root (`prompt`).
    prompt: bool,
}

impl EventEmitter<DismissEvent> for Dialog {}
impl EventEmitter<PromptResponse> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Dialog {
    pub fn new(title: impl Into<SharedString>, text: impl Into<SharedString>, cx: &mut Context<Self>) -> Dialog {
        Dialog { title: title.into(), text: text.into(), buttons: Vec::new(), body: None, focus_handle: cx.focus_handle(), restore: None, keyed: false, scrim: true, destructive: false, prompt: false }
    }

    /// Shown over an overlay that already dims the window: no second scrim, which would make
    /// it twice as dark.
    #[must_use]
    pub fn over_scrim(mut self) -> Dialog {
        self.scrim = false;
        self
    }

    /// Its last button (the action) destroys something (quit, remove, revert): drawn in the
    /// error colour, not as the safe main action. The first button still has the focus.
    #[must_use]
    pub fn destructive(mut self) -> Dialog {
        self.destructive = true;
        self
    }

    /// Draws `body` instead of the title and text (which still name it for a screen reader):
    /// a dialog that tells rather than asks.
    #[must_use]
    pub fn body(mut self, body: impl Fn(&Theme) -> gpui::AnyElement + 'static) -> Dialog {
        self.body = Some(Rc::new(body));
        self
    }

    /// Adds a button; pressing it runs `run` and closes the dialog. The first one added has the
    /// focus when the dialog opens (the safe choice goes first).
    pub fn button(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static, cx: &mut Context<Self>) -> Dialog {
        // (tab stops: a dialog with a body walks every stop inside it)
        self.buttons.push((label.into(), cx.focus_handle().tab_stop(true), Rc::new(run)));
        self
    }

    /// Gives the focus to its first button (call once it is shown).
    pub fn focus_first(&mut self, window: &mut Window, cx: &mut App) {
        if self.restore.is_none() {
            self.restore = window.focused(cx).map(|h| h.downgrade());
            self.keyed = window.last_input_was_keyboard();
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
        // A body may hold stops of its own (About's link): every stop inside, in order.
        if self.body.is_some() {
            cx.stop_propagation();
            return if by > 0 { focus::next_within(&self.focus_handle, window, cx) } else { focus::previous_within(&self.focus_handle, window, cx) };
        }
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
        // Fading in, scrim and dialog as one surface (an occasional thing: ui-craft's modal);
        // opacity only, nothing laid out again. Opened by a key, it is there at once.
        let scrim = div()
            .id("dialog-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .when(self.scrim, |d| d.bg(theme.scrim()))
            .occlude()
            .child(
                div()
                    .id("dialog")
                    // A question to confirm: an alert dialog, and the rest of the window
                    // inert to a screen reader while it is open.
                    .role(if self.body.is_some() { Role::Dialog } else { Role::AlertDialog })
                    .a11y_synthetic_children(|builder| builder.parent_node().set_modal())
                    .aria_label(self.title.clone())
                    // (a body says its text itself: said once)
                    .when(self.body.is_none(), |d| d.aria_description(self.text.clone()))
                    .key_context("Dialog")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(|d, _: &focus::Next, window, cx| d.cycle(1, window, cx)))
                    .on_action(cx.listener(|d, _: &focus::Previous, window, cx| d.cycle(-1, window, cx)))
                    .on_action(cx.listener(|d, _: &Close, window, cx| d.dismiss(window, cx)))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    // (three buttons want more room in one row than two)
                    .w(px(if self.buttons.len() > 2 { 500. } else { 420. }))
                    .p(px(20.))
                    .rounded(px(12.))
                    .bg(theme.window)
                    .border_1()
                    .border_color(theme.line)
                    .shadow_lg()
                    .map(|d| match self.body.clone() {
                        Some(body) => d.child(body(&theme)),
                        None => d.child(div().font_weight(gpui::FontWeight::BOLD).child(self.title.clone())).child(div().text_color(theme.quiet).child(self.text.clone())),
                    })
                    .child(div().flex().justify_end().gap(px(8.)).children(self.buttons.iter().enumerate().map(|(i, (label, handle, run))| {
                        let (run, this) = (run.clone(), this.clone());
                        let button = Button::new(("dialog-button", i), label.clone(), handle, move |window, cx| {
                            run(window, cx);
                            this.update(cx, |d, cx| d.dismiss(window, cx)).ok();
                        });
                        match (i + 1 == self.buttons.len(), self.destructive) {
                            (true, true) => button.danger(),
                            (true, false) => button.primary(),
                            _ => button,
                        }
                    }))),
            );
        // The window draws a prompt after everything deferred, and outside its root's text style.
        if self.prompt {
            return scrim.font(fonts::font(fonts::SANS, gpui::FontWeight::NORMAL)).text_size(px(14.)).text_color(theme.fg).into_any_element();
        }
        deferred(anchored().position(point(px(0.), px(0.))).child(if self.keyed { scrim.into_any_element() } else { crate::motion::fade_in(scrim, "dialog-in", 180).into_any_element() }))
        .with_priority(10)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_cancels_and_with_no_cancel_is_the_last_button() {
        let answers = |labels: &[&str]| labels.iter().map(|l| PromptButton::from(*l)).collect::<Vec<_>>();
        assert_eq!(escape_answer(&answers(&["Don't Save", "Cancel", "Save"])), 1);
        assert_eq!(escape_answer(&answers(&["OK"])), 0);
        assert_eq!(escape_answer(&[]), 0);
    }
}
