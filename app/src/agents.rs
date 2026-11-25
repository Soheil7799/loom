//! The agents loomd runs, one row each, kept up to date as they change.

use gpui::{
    Context, FontWeight, Hsla, Role, SharedString, Task, Window, div, prelude::*, px,
};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::fonts;
use loom_ui::theme::Theme;

pub struct Agents {
    feed: Option<Feed>,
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
        Agents { feed, _follow: follow }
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
        let list = div().id("agents").role(Role::List).aria_label("Agents").flex().flex_col().gap(px(2.));
        let list = if agents.is_empty() {
            let note = if synced { "No agents yet" } else { "Connecting to loomd…" };
            list.child(div().p(px(12.)).text_color(theme.quiet).child(note))
        } else {
            list.children(agents.into_iter().map(|a| {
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
                    .hover(|s| s.bg(theme.pane))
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
            .child(div().w(px(300.)).h_full().p(px(8.)).bg(theme.sidebar).border_r_1().border_color(theme.line).child(list))
    }
}
