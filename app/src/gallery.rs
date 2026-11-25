//! `loom-gpui --gallery` (debug builds): every loom-ui widget in one window, to click through,
//! check keyboard focus and type Persian into.

use gpui::{Context, Entity, FocusHandle, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use loom_ui::button::Button;
use loom_ui::text_input::{Submit, TextInput};
use loom_ui::theme::Theme;
use loom_ui::{focus, fonts, scroll};

pub struct Gallery {
    input: Entity<TextInput>,
    send: FocusHandle,
    cancel: FocusHandle,
    /// What the last press or Enter did.
    said: SharedString,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Gallery {
        let input = cx.new(|cx| TextInput::new("Message", "پیامی بنویسید… or type in English", cx));
        cx.subscribe(&input, |gallery, _, Submit(text), cx| {
            gallery.said = format!("Submitted: {text}").into();
            cx.notify();
        })
        .detach();
        let focus = input.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        Gallery { input, send: cx.focus_handle().tab_stop(true), cancel: cx.focus_handle().tab_stop(true), said: "Nothing yet".into() }
    }

    fn pressed(&mut self, what: &str, cx: &mut Context<Self>) {
        self.said = format!("Pressed: {what}").into();
        cx.notify();
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let press = move |what: &'static str| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |g, cx| g.pressed(what, cx)).ok();
            }
        };
        let heading = |text: &'static str| div().id(text).role(Role::Heading).font_weight(FontWeight::BOLD).child(text);
        div()
            .id("gallery")
            .role(Role::Application)
            .aria_label("loom widget gallery")
            .on_action(focus::next)
            .on_action(focus::previous)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(24.))
            .bg(theme.window)
            .text_color(theme.fg)
            .font(fonts::font(fonts::SANS, FontWeight::NORMAL))
            .text_size(px(14.))
            .child(heading("Text input (Enter submits, Shift+Enter: a new line)"))
            .child(self.input.clone())
            .child(heading("Buttons (Tab moves focus; Enter or Space presses)"))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(Button::new("send", "Send", &self.send, press("Send")).primary())
                    .child(Button::new("cancel", "Cancel", &self.cancel, press("Cancel"))),
            )
            .child(div().id("said").role(Role::Status).text_color(theme.quiet).child(self.said.clone()))
            .child(heading("Scroll area"))
            .child(
                scroll::area("rows", "Rows")
                    .h(px(220.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .children((1..=60).map(|i| {
                        let text = if i % 3 == 0 { format!("ردیف {i}: متن فارسی") } else { format!("Row {i}") };
                        div().px(px(12.)).py(px(6.)).child(text)
                    })),
            )
    }
}
