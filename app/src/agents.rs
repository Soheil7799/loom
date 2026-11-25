//! The agents loomd runs, one row each, kept up to date as they change.

use gpui::{
    Context, Entity, FontWeight, Hsla, Role, SharedString, Task, Window, div, prelude::*, px,
};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::fonts;
use loom_ui::theme::Theme;

use crate::chat::Chat;

pub struct Agents {
    feed: Option<Feed>,
    /// The agent in focus (its id).
    focused: Option<u32>,
    /// The conversation shown: the focused agent's (or a fixture's, in tests).
    chat: Option<Entity<Chat>>,
    /// Applies what loomd sends while the view lives.
    _follow: Task<()>,
}

impl Agents {
    pub fn new(cx: &mut Context<Self>) -> Agents {
        // The feed's `ready` comes from the core with no access to the view: it wakes a task
        // that does.
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = Feed::new("agents", move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let alive = this.update(cx, |agents, cx| {
                    if let Some(feed) = &agents.feed {
                        feed.update();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Agents { feed, focused: None, chat: None, _follow: follow }
    }

    /// The agent in focus, if it is still there.
    pub fn focused(&self) -> Option<u32> {
        self.focused.filter(|id| self.agents().iter().any(|a| a.id == *id))
    }

    /// Focuses the agent at place `n` (from 0).
    pub fn focus_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let agent = self.agents().get(n).map(|a| a.id).ok_or("no such agent")?;
        self.focus(agent, window, cx);
        Ok(())
    }

    /// Focuses `agent`, showing its conversation.
    fn focus(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.focused != Some(agent) || self.chat.is_none() {
            self.chat = Some(cx.new(|cx| Chat::follow(agent, window, cx)));
        }
        self.focused = Some(agent);
        cx.notify();
    }

    /// Shows `chat` instead of an agent's (debug: a fixture).
    pub fn show_chat(&mut self, items: Vec<serde_json::Value>, cx: &mut Context<Self>) {
        self.chat = Some(cx.new(|cx| Chat::fixed(items, cx)));
        cx.notify();
    }

    /// The conversation shown.
    pub fn chat(&self) -> Option<Entity<Chat>> {
        self.chat.clone()
    }

    fn agents(&self) -> Vec<SideAgent> {
        self.feed.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).collect()).unwrap_or_default()
    }
}

/// The colour of `status`'s dot, as the GTK sidebar's.
fn dot(status: Status, theme: &Theme) -> Hsla {
    match status {
        Status::Working | Status::Starting => theme.accent,
        Status::Blocked => theme.wait,
        Status::Failed => theme.err,
        Status::Idle => theme.ok,
        Status::Suspended => theme.quiet,
    }
}

impl Render for Agents {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let synced = self.feed.as_ref().is_some_and(Feed::synced);
        let agents = self.agents();
        let focused = self.focused();
        let list = div().id("agents").role(Role::List).aria_label("Agents").flex().flex_col().gap(px(2.));
        let list = if agents.is_empty() {
            let note = if synced { "No agents yet" } else { "Connecting to loomd…" };
            list.child(div().p(px(12.)).text_color(theme.quiet).child(note))
        } else {
            list.children(agents.into_iter().map(|a| {
                let id = a.id;
                let label: SharedString = format!("{}, {}, {}", a.title, a.project_name, a.status.css()).into();
                div()
                    .id(("agent", a.id as usize))
                    .role(Role::ListItem)
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .when(focused == Some(a.id), |row| row.bg(theme.bubble))
                    .hover(|s| s.bg(theme.pane))
                    .cursor_pointer()
                    .on_click(cx.listener(move |agents, _, window, cx| agents.focus(id, window, cx)))
                    .child(div().size(px(8.)).rounded_full().bg(dot(a.status, &theme)))
                    .child(div().flex_1().truncate().child(a.title))
                    .child(div().text_color(theme.quiet).text_size(px(12.)).child(a.project_name))
            }))
        };
        div()
            .id("loom")
            .role(Role::Application)
            .aria_label("loom")
            .size_full()
            .flex()
            .bg(theme.window)
            .text_color(theme.fg)
            .font(fonts::font(fonts::SANS, FontWeight::NORMAL))
            .text_size(px(14.))
            .child(div().w(px(300.)).flex_shrink_0().h_full().p(px(8.)).bg(theme.sidebar).border_r_1().border_color(theme.line).child(list))
            .child(div().flex_1().min_w_0().h_full().children(self.chat.clone()))
    }
}
