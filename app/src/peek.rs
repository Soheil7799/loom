//! A peek at an agent from the sidebar (Space on its row, or Peek in its menu): the start of
//! its last reply and a box that sends it a message with Enter, the view in front left as it
//! is. Esc, or a click outside it, closes the peek.

use gpui::{App, Context, DismissEvent, Entity, EventEmitter, Focusable as _, FontWeight, KeyBinding, Role, Task, Window, actions, div, prelude::*, px};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::theme::Theme;
use serde_json::json;

use crate::field::{Input, InputEvent};

actions!(peek, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Peek"))]);
}

pub struct Peek {
    agent: u32,
    title: String,
    /// The overview's cards: each agent's last reply as it comes.
    overview: Option<Feed>,
    input: Entity<Input>,
    /// Opened by a key (Alt+P): shown at once, no fade (as the menu).
    keyed: bool,
    _follow: Task<()>,
}

impl EventEmitter<DismissEvent> for Peek {}

impl Peek {
    /// A peek at agent `agent`, called `title`, its box focused.
    pub fn new(agent: u32, title: String, window: &mut Window, cx: &mut Context<Self>) -> Peek {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let overview = Feed::new("overview", move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let alive = this.update(cx, |p, cx| {
                    if let Some(f) = &p.overview {
                        f.update();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let input = crate::field::new(format!("A message to {title}"), "Reply, then Enter", cx);
        // (the box empties itself on Enter: what was in it comes with the event)
        cx.subscribe(&input, move |_, _, e: &InputEvent, cx| {
            if let InputEvent::Submit(typed) = e
                && !typed.trim().is_empty()
            {
                conn::command("loom window", "send", json!({ "agent": agent.to_string(), "text": typed.trim() }));
                cx.emit(DismissEvent);
            }
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        Peek { agent, title, overview, input, keyed: window.last_input_was_keyboard(), _follow: follow }
    }
}

impl Render for Peek {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let id = self.agent.to_string();
        let reply = self.overview.as_ref().and_then(|f| f.items().iter().find(|i| i["id"].as_str() == Some(id.as_str())).and_then(|i| i["reply"].as_str().map(str::to_owned))).unwrap_or_default();
        let peek = div()
                .id("peek")
                .role(Role::Dialog)
                .aria_label(format!("A peek at {}", self.title))
                .key_context("Peek")
                .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
                .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
                .w(px(360.))
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.fg.opacity(0.12))
                .bg(theme.pane)
                .shadow_lg()
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                .child(if reply.is_empty() { div().text_size(px(13.)).text_color(theme.quiet).child("No reply yet.") } else { div().text_size(px(13.)).child(reply) })
                .child(self.input.clone());
        if self.keyed { peek.into_any_element() } else { loom_ui::motion::fade_in(peek, "peek-in", 120).into_any_element() }
    }
}
