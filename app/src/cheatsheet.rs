//! The cheatsheet (Ctrl+/): every shortcut, by what it is for (loom-proto's table, the GTK
//! window's too). Esc or Ctrl+/ closes it.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, KeyBinding, Role, Window, actions, div, prelude::*, px};
use loom_proto::shortcuts::SECTIONS;
use loom_ui::theme::Theme;

actions!(cheatsheet, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Cheatsheet"))]);
}

pub struct Cheatsheet {
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for Cheatsheet {}

impl Cheatsheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Cheatsheet {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Cheatsheet { focus_handle }
    }
}

impl Render for Cheatsheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .id("cheatsheet")
            .role(Role::Dialog)
            .aria_label("Keyboard shortcuts")
            .key_context("Cheatsheet")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .w(px(860.))
            .max_h(px(640.))
            .overflow_y_scroll()
            .p(px(20.))
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .flex()
            .flex_wrap()
            .gap(px(24.))
            .children(SECTIONS.iter().map(|(title, shortcuts)| {
                div()
                    .id(*title)
                    .role(Role::List)
                    .aria_label(*title)
                    .w(px(390.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().pb(px(4.)).font_weight(gpui::FontWeight::SEMIBOLD).child(*title))
                    .children(shortcuts.iter().map(|(keys, what)| {
                        div()
                            .flex()
                            .gap(px(12.))
                            .text_size(px(13.))
                            .child(div().w(px(150.)).flex_shrink_0().text_color(theme.accent).child(*keys))
                            .child(div().flex_1().min_w_0().text_color(theme.fg).child(*what))
                    }))
            }))
    }
}
