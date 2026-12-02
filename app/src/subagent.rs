//! A subagent's conversation, opened from the crew strip in place of its agent's chat: its
//! name above it, and the way back (Back, or Esc) to the agent's own chat.

use gpui::{App, Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyBinding, Role, Window, actions, div, prelude::*, px};
use loom_ui::button::small;
use loom_ui::theme::Theme;

use crate::chat::Chat;

actions!(subagent, [Back]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Back, Some("Subagent"))]);
}

/// Back to the agent's chat.
pub struct Close;

pub struct SubagentPage {
    name: String,
    chat: Entity<Chat>,
    focus: FocusHandle,
}

impl EventEmitter<Close> for SubagentPage {}

impl SubagentPage {
    /// The subagent `id` of `agent`, named `name`, focused (Esc goes back at once).
    pub fn new(agent: u32, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chat = cx.new(|cx| Chat::reading(&format!("subagent/{agent}/{id}"), cx));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        SubagentPage { name: name.to_owned(), chat, focus }
    }
}

impl Render for SubagentPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let name = if self.name.trim().is_empty() { "Subagent".to_owned() } else { self.name.clone() };
        div()
            .id("subagent-page")
            .role(Role::Region)
            .aria_label(format!("Subagent: {name}"))
            .key_context("Subagent")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Back, _, cx| cx.emit(Close)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.pane)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(
                        small("subagent-back", "← Back to the agent", &theme, move |_, cx| {
                            this.update(cx, |_, cx| cx.emit(Close)).ok();
                        })
                        .aria_label("Back to the agent"),
                    )
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Esc goes back")),
            )
            .child(div().flex_1().min_h_0().child(self.chat.clone()))
    }
}
