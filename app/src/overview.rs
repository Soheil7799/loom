//! The overview: every agent as a card, those that need the user first (questions waiting, then
//! failed, working, idle, resting), with its questions answerable on the card and the start of
//! its last reply. A click on a card goes to the agent. On the right, the prompts scheduled to
//! be sent; Schedule… on a card makes one.

use gpui::{Context, Entity, EventEmitter, FontWeight, Role, SharedString, Task, Window, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::conn;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::button::small;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// A card was picked: go to its agent.
pub struct Open(pub u32);

impl EventEmitter<Open> for Overview {}

pub struct Overview {
    agents: Option<Feed>,
    overview: Option<Feed>,
    schedules: Option<Feed>,
    /// Schedule… asked on a card (for which agent, what and when).
    asking: Option<Asking>,
    _follow: Task<()>,
}

/// A schedule being made: for which agent (its id, title, whether it has a conversation to go
/// on), the prompt and when, and whether it goes on that conversation; and its runs' bounds
/// (unattended.rs): the check, the turn cap, and quiet when there is nothing to report.
struct Asking {
    agent: u32,
    title: String,
    has_conversation: bool,
    prompt: Entity<Input>,
    when: Entity<Input>,
    same: bool,
    verify: Entity<Input>,
    turns: Entity<Input>,
    quiet: bool,
}

/// The first paragraph, Markdown marks dropped, on one line.
fn one_paragraph(text: &str) -> String {
    let first = text.trim().split("\n\n").next().unwrap_or("");
    first.replace(['#', '*', '`'], "").split_whitespace().collect::<Vec<_>>().join(" ")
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
        let (agents, overview, schedules) = (feed("agents"), feed("overview"), feed("schedules"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let alive = this.update(cx, |o, cx| {
                    for f in [&o.agents, &o.overview, &o.schedules].into_iter().flatten() {
                        f.update();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Overview { agents, overview, schedules, asking: None, _follow: follow }
    }

    /// Schedule… on `agent`'s card: what to send it, and when, asked.
    pub fn ask_schedule(&mut self, agent: u32, title: String, has_conversation: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = crate::field::new("The prompt", "What to send it", cx);
        let when = crate::field::new("When", "09:00, weekdays 9:30, every 2h, in 20m… then Enter", cx);
        // (the box empties itself on Enter: what was in it comes with the event)
        cx.subscribe(&when, |o, _, e: &InputEvent, cx| {
            if let InputEvent::Submit(typed) = e {
                o.schedule(Some(typed.clone()), cx);
            }
        })
        .detach();
        let verify = crate::field::kept("Check with", "Optional: a command run in its folder after each run, e.g. cargo test (exit 0 passes)", cx);
        let turns = crate::field::kept("Turn cap", "Optional: at most this many turns a run", cx);
        for field in [&verify, &turns] {
            cx.subscribe(field, |o, _, e: &InputEvent, cx| {
                if let InputEvent::Submit(_) = e {
                    o.schedule(None, cx);
                }
            })
            .detach();
        }
        prompt.read(cx).focus_handle(cx).focus(window, cx);
        self.asking = Some(Asking { agent, title, has_conversation, prompt, when, same: has_conversation, verify, turns, quiet: false });
        cx.notify();
    }

    /// The prompt asked for, scheduled (loomd says if "when" can't be read); `typed`: "when"
    /// as just entered.
    fn schedule(&mut self, typed: Option<String>, cx: &mut Context<Self>) {
        let Some(a) = &self.asking else { return };
        let prompt = a.prompt.read(cx).text().trim().to_owned();
        let when = typed.unwrap_or_else(|| a.when.read(cx).text().to_string()).trim().to_owned();
        if prompt.is_empty() || when.is_empty() {
            conn::tell("A schedule needs a prompt and when to send it.");
            return;
        }
        let verify = a.verify.read(cx).text().trim().to_owned();
        let turns = a.turns.read(cx).text().trim().to_owned();
        let max_turns = match turns.parse::<u32>() {
            _ if turns.is_empty() => None,
            Ok(n) if n > 0 => Some(n),
            _ => {
                conn::tell("The turn cap is a number of turns, such as 6 (or leave it empty).");
                return;
            }
        };
        // Closed once loomd took it; refused ("when" unreadable), the form stays with what was typed.
        let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
        conn::command_result("loom window", "schedule_new", json!({ "agent": a.agent.to_string(), "prompt": prompt, "when": when, "same": a.same && a.has_conversation, "verify": Some(verify).filter(|v| !v.is_empty()), "max_turns": max_turns, "quiet": a.quiet }), move |result| {
            let _ = done.try_send(result.map(|_| ()).map_err(|e| e.to_string()));
        });
        cx.spawn(async move |this, cx| {
            match answer.recv().await {
                Ok(Ok(())) => {
                    this.update(cx, |o, cx| {
                        o.asking = None;
                        cx.notify();
                    })
                    .ok();
                }
                Ok(Err(why)) => conn::tell(&format!("Not scheduled: {why}")),
                Err(_) => {}
            }
        })
        .detach();
    }

    fn schedules_column(&self, theme: &Theme) -> impl IntoElement {
        let schedules: Vec<Value> = self.schedules.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let mut column = div().id("schedules").role(Role::List).aria_label("Scheduled prompts").w(px(300.)).flex_shrink_0().flex().flex_col().gap(px(8.)).child(div().font_weight(FontWeight::SEMIBOLD).child("Scheduled"));
        if schedules.is_empty() {
            column = column.child(div().text_size(px(13.)).text_color(theme.quiet).child("None yet. On a card, Schedule… sends that agent a prompt at a time you pick: every day at 9, every 2h, in 20m."));
        }
        for (i, s) in schedules.iter().enumerate() {
            let id = s["id"].as_str().unwrap_or_default().to_owned();
            let folder = s["folder"].as_str().unwrap_or_default();
            let target = if s["session"].is_string() { s["title"].as_str().unwrap_or_default().to_owned() } else { format!("a new conversation in {}", folder.rsplit('/').next().unwrap_or(folder)) };
            let when = format!("{target} · {}", loom_core::schedule::Schedule::from_item(s).map(|s| s.describe()).unwrap_or_default());
            let act = |what: &'static str| {
                let id = id.clone();
                move |_: &mut Window, _: &mut gpui::App| conn::command("loom window", "schedule_act", json!({ "id": id, "act": what }))
            };
            column = column.child(
                div()
                    .id(("schedule", i))
                    .role(Role::ListItem)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.pane)
                    .child(div().truncate().child(one_paragraph(s["prompt"].as_str().unwrap_or_default())))
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child(when))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(small(("run-now", i), "Run now", theme, act("run_now")))
                            .when(s["next"].is_string() || s["paused"] == true, |d| d.child(small(("pause", i), if s["paused"] == true { "Resume" } else { "Pause" }, theme, act("pause"))))
                            .child(small(("remove-schedule", i), "Remove", theme, act("remove"))),
                    ),
            );
        }
        column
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
        let asking = self.asking.as_ref().map(|a| {
            let this = cx.entity().downgrade();
            let (cancel, switch, hush) = (this.clone(), this.clone(), this.clone());
            div()
                .id("schedule-ask")
                .role(Role::Group)
                .aria_label(format!("Schedule a prompt for {}", a.title))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .rounded(px(10.))
                .bg(theme.pane)
                .border_1()
                .border_color(theme.accent)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Schedule a prompt for {}", a.title)))
                .child(a.prompt.clone())
                .child(a.when.clone())
                .child(a.verify.clone())
                .child(a.turns.clone())
                .child(small("schedule-quiet", if a.quiet { "Quiet when nothing changed and the check passed ✓" } else { "Tell me after every run" }, &theme, move |_, cx| {
                    hush.update(cx, |o, cx| {
                        if let Some(a) = &mut o.asking {
                            a.quiet = !a.quiet;
                        }
                        cx.notify();
                    })
                    .ok();
                }))
                .when(a.has_conversation, |d| {
                    d.child(small("schedule-same", if a.same { "In its conversation ✓" } else { "In a new conversation each time" }, &theme, move |_, cx| {
                        switch
                            .update(cx, |o, cx| {
                                if let Some(a) = &mut o.asking {
                                    a.same = !a.same;
                                }
                                cx.notify();
                            })
                            .ok();
                    }))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(small("schedule-cancel", "Cancel", &theme, move |_, cx| {
                            cancel
                                .update(cx, |o, cx| {
                                    o.asking = None;
                                    cx.notify();
                                })
                                .ok();
                        }))
                        .child(small("schedule-ok", "Schedule", &theme, move |_, cx| {
                            this.update(cx, |o, cx| o.schedule(None, cx)).ok();
                        })),
                )
        });
        let schedules = self.schedules_column(&theme);
        div()
            .id("overview")
            .role(Role::Region)
            .aria_label("Overview of every agent")
            .size_full()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .gap(px(16.))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(10.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Overview · {} agents", cards.len())))
            .children(asking)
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
                        loom_ui::focus::ring(div(), &theme)
                            .id(("open", id as usize))
                            .role(Role::Button)
                            .aria_label(format!("Go to {}", agent.title))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Open(id))))
                            .child(div().size(px(8.)).rounded_full().bg(match agent.status {
                                Status::Working | Status::Starting => theme.accent,
                                Status::Blocked => theme.wait,
                                Status::Failed => theme.err,
                                Status::Idle => theme.ok,
                                Status::Suspended => theme.quiet,
                            }))
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(agent.title.clone()))
                            .child(div().min_w_0().max_w(px(140.)).truncate().text_size(px(12.)).text_color(theme.quiet).child(agent.project_name.clone())),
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
                                    .focus_visible(|d| d.border_color(theme.accent.opacity(0.7)))
                                    .on_click(move |_, _, _| conn::command("loom window", "answer", json!({ "agent": id.to_string(), "entry": entry, "option": option })))
                                    .child(name)
                            })))
                    }))
                    .when(!reply.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(reply)))
                    .child({
                        let (title, has_conversation) = (agent.title.clone(), more["session"].is_string());
                        let this = cx.entity().downgrade();
                        small(("schedule-for", id as usize), "Schedule…", &theme, move |window, cx| {
                            this.update(cx, |o, cx| o.ask_schedule(id, title.clone(), has_conversation, window, cx)).ok();
                        })
                        .self_start()
                        .aria_label(format!("Schedule a prompt for {}", agent.title))
                    })
            }))))
            .child(schedules)
    }
}
