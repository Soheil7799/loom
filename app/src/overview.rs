//! The overview: every agent as a card, those that need the user first (questions waiting, then
//! failed, working, idle, resting), with its questions answerable on the card and the start of
//! its last reply. A click on a card goes to the agent.

use gpui::{Context, EventEmitter, FontWeight, Role, SharedString, Task, Window, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::conn;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// A card was picked: go to its agent.
pub struct Open(pub u32);

impl EventEmitter<Open> for Overview {}

pub struct Overview {
    agents: Option<Feed>,
    overview: Option<Feed>,
    _follow: Task<()>,
}

/// Where an agent's card goes: what needs the user first.
fn urgency(agent: &SideAgent, waiting: usize) -> u8 {
    match (waiting > 0, agent.status) {
        (true, _) => 0,
        (_, Status::Failed) => 1,
        (_, Status::Blocked) => 1,
        (_, Status::Working | Status::Starting) => 2,
        (_, Status::Idle) => 3,
        (_, Status::Suspended) => 4,
    }
}

impl Overview {
    pub fn new(cx: &mut Context<Self>) -> Overview {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let (agents, overview) = (feed("agents"), feed("overview"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let alive = this.update(cx, |o, cx| {
                    for f in [&o.agents, &o.overview].into_iter().flatten() {
                        f.update();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Overview { agents, overview, _follow: follow }
    }
}

impl Render for Overview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let extra: Vec<Value> = self.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let mut cards: Vec<(SideAgent, Value)> = self
            .agents
            .as_ref()
            .map(|f| f.items().iter().filter_map(SideAgent::from).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|a| {
                let more = extra.iter().find(|e| e["id"].as_str() == Some(a.id.to_string().as_str())).cloned().unwrap_or_default();
                (a, more)
            })
            .collect();
        cards.sort_by_key(|(a, more)| urgency(a, more["questions"].as_array().map_or(0, Vec::len)));
        div()
            .id("overview")
            .role(Role::Region)
            .aria_label("Overview of every agent")
            .size_full()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().font_weight(FontWeight::BOLD).child(format!("Overview · {} agents", cards.len())))
            .child(div().flex().flex_wrap().gap(px(10.)).children(cards.into_iter().map(|(agent, more)| {
                let id = agent.id;
                let questions = more["questions"].as_array().cloned().unwrap_or_default();
                let reply = more["reply"].as_str().unwrap_or_default().to_owned();
                let status = agent.status.css();
                div()
                    .id(("card", id as usize))
                    .role(Role::Group)
                    .aria_label(format!("{}, {}, {status}{}", agent.title, agent.project_name, if questions.is_empty() { String::new() } else { format!(", {} questions", questions.len()) }))
                    .w(px(300.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .bg(theme.pane)
                    .border_1()
                    .border_color(if questions.is_empty() { theme.line } else { theme.wait })
                    .child(
                        div()
                            .id(("open", id as usize))
                            .role(Role::Button)
                            .aria_label(format!("Go to {}", agent.title))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .cursor_pointer()
                            .focus_visible(|d| d.text_color(theme.accent))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Open(id))))
                            .child(div().size(px(8.)).rounded_full().bg(match agent.status {
                                Status::Working | Status::Starting => theme.accent,
                                Status::Blocked => theme.wait,
                                Status::Failed => theme.err,
                                Status::Idle => theme.ok,
                                Status::Suspended => theme.quiet,
                            }))
                            .child(div().flex_1().truncate().font_weight(FontWeight::BOLD).child(agent.title.clone()))
                            .child(div().text_size(px(12.)).text_color(theme.quiet).child(agent.project_name.clone())),
                    )
                    .children(questions.into_iter().map(|q| {
                        let entry = q["entry"].as_str().unwrap_or_default().to_owned();
                        let options = q["options"].as_array().cloned().unwrap_or_default();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_size(px(13.)).child(q["title"].as_str().unwrap_or("A question").to_owned()))
                            .child(div().flex().flex_wrap().gap(px(4.)).children(options.into_iter().enumerate().map(|(i, o)| {
                                let option = o["id"].as_str().or(o["optionId"].as_str()).unwrap_or_default().to_owned();
                                let name = o["name"].as_str().unwrap_or(&option).to_owned();
                                let entry = entry.clone();
                                div()
                                    .id(SharedString::from(format!("answer-{id}-{entry}-{i}")))
                                    .role(Role::Button)
                                    .aria_label(name.clone())
                                    .tab_index(0)
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.line)
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .focus_visible(|d| d.border_color(theme.fg))
                                    .on_click(move |_, _, _| conn::command("loom window", "answer", json!({ "agent": id.to_string(), "entry": entry, "option": option })))
                                    .child(name)
                            })))
                    }))
                    .when(!reply.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(reply)))
            })))
    }
}
