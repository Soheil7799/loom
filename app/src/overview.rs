//! The overview: a calm home of what needs the user, always in this order, nothing to arrange.
//! While you were away (what happened during a long absence, until dismissed: digest.rs),
//! Waiting on you (questions and permission asks, answered on the card), Since you were away
//! (agents that finished with a reply not seen yet, with its start, and those that failed),
//! Running (working agents and running jobs), Today (the other agents' todos, how far each
//! is, and the prompts scheduled for today; those for later after them), the plan's usage,
//! and who is on what (the files each agent of a shared project edited lately). A section
//! with nothing in it is left out; with nothing anywhere, one line says all is quiet. A click
//! on an agent goes to it.

use std::collections::HashMap;
use std::time::Duration;

use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use gpui::{Context, Entity, EventEmitter, FontWeight, Hsla, Role, SharedString, Task, Window, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::schedule::Schedule;
use loom_core::window::conn;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::button::small;
use loom_ui::fonts;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// A card was picked: go to its agent.
pub struct Open(pub u32);

impl EventEmitter<Open> for Overview {}

/// How often who is on what is asked again (its "minutes ago" kept true with it).
const EDITS_EVERY: Duration = Duration::from_secs(30);

pub struct Overview {
    agents: Option<Feed>,
    overview: Option<Feed>,
    schedules: Option<Feed>,
    jobs: Option<Feed>,
    usage: Option<Feed>,
    /// Each agent's todo (`todo/<agent>`), by its id.
    todos: HashMap<u32, Feed>,
    /// Who is on what, as loomd last said (`recent_edits`; Null: nothing known).
    edits: Value,
    wake: async_channel::Sender<()>,
    /// Schedule… asked (from the palette): for which agent, what and when.
    asking: Option<Asking>,
    /// What happened while the user was away (the window's, kept across overviews).
    digest: Entity<crate::digest::Digest>,
    _follow: Task<()>,
    _edits: Task<()>,
}

/// A schedule being made: for which agent (its id and title), the prompt and when, and
/// whether it goes on the agent's conversation (when it has one).
struct Asking {
    agent: u32,
    title: String,
    prompt: Entity<Input>,
    when: Entity<Input>,
    same: bool,
    /// Its runs' bounds (unattended.rs): the check, the turn cap, and quiet when there is
    /// nothing to report.
    verify: Entity<Input>,
    turns: Entity<Input>,
    quiet: bool,
}

/// The home's sections an agent can be in, in their order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Section {
    Waiting,
    Away,
    Running,
    Today,
}

/// Where `agent` goes on the home (None: nowhere, nothing to say about it); `asks`: its
/// questions waiting, `todo`: whether it keeps a todo.
fn section(agent: &SideAgent, asks: usize, todo: bool) -> Option<Section> {
    match agent.status {
        _ if asks > 0 => Some(Section::Waiting),
        Status::Blocked => Some(Section::Waiting),
        Status::Failed => Some(Section::Away),
        Status::Working | Status::Starting => Some(Section::Running),
        _ if agent.unseen => Some(Section::Away),
        _ if todo => Some(Section::Today),
        _ => None,
    }
}

/// The first paragraph, Markdown marks dropped, on one line.
fn one_paragraph(text: &str) -> String {
    let first = text.trim().split("\n\n").next().unwrap_or("");
    first.replace(['#', '*', '`'], "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A todo in a line: its step and what it does now ("step 2/4 · retry on 401"), its goal when
/// it says nothing of now; None with neither.
fn todo_line(todo: &Value) -> Option<String> {
    let (done, all) = loom_core::todo::progress(todo);
    let said = |key: &str| todo[key].as_str().map(str::trim).filter(|s| !s.is_empty());
    let what = said("now").or(said("goal"));
    match (what, all) {
        (Some(what), 0) => Some(what.to_owned()),
        (Some(what), all) => Some(format!("{done}/{all} done · {what}")),
        (None, 0) => None,
        (None, all) => Some(format!("{done}/{all} done")),
    }
}

/// The plan's limits from the `usage` feed's account item: (which, percent used).
fn plan_used(account: &Value) -> Vec<(String, f64)> {
    let windows = account["windows"].as_array().map(Vec::as_slice).unwrap_or_default();
    windows.iter().map(|w| (w["kind"].as_str().unwrap_or("limit").replace('_', " "), w["utilization"].as_f64().map_or(0.0, |u| if u <= 1.0 { u * 100.0 } else { u }))).collect()
}

/// An agent's status as a colour (its dot).
fn status_color(status: Status, theme: &Theme) -> Hsla {
    match status {
        Status::Working | Status::Starting => theme.accent,
        Status::Blocked => theme.wait,
        Status::Failed => theme.err,
        Status::Idle => theme.ok,
        Status::Suspended => theme.quiet,
    }
}

impl Overview {
    pub fn new(digest: Entity<crate::digest::Digest>, cx: &mut Context<Self>) -> Overview {
        cx.observe(&digest, |_, _, cx| cx.notify()).detach();
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let (agents, overview, schedules, jobs, usage) = (feed("agents"), feed("overview"), feed("schedules"), feed("jobs"), feed("usage"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |o, cx| o.update(cx)).is_err() {
                    break;
                }
            }
        });
        // Asked now and then, not followed: loomd keeps it in memory and publishes nothing.
        let edits = cx.spawn(async move |this, cx| {
            loop {
                let (done, answer) = async_channel::bounded::<Value>(1);
                conn::command_result("loom window", "recent_edits", json!({}), move |result| {
                    let _ = done.try_send(result.unwrap_or(Value::Null));
                });
                let edits = answer.recv().await.unwrap_or(Value::Null);
                let alive = this.update(cx, |o, cx| {
                    o.edits = edits;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(EDITS_EVERY).await;
            }
        });
        let mut o = Overview { agents, overview, schedules, jobs, usage, todos: HashMap::new(), edits: Value::Null, wake, asking: None, digest, _follow: follow, _edits: edits };
        o.follow_todos();
        o
    }

    /// What came, taken in.
    fn update(&mut self, cx: &mut Context<Self>) {
        for f in [&self.agents, &self.overview, &self.schedules, &self.jobs, &self.usage].into_iter().flatten() {
            f.update();
        }
        for f in self.todos.values() {
            f.update();
        }
        self.follow_todos();
        cx.notify();
    }

    /// Each agent's todo followed; a closed one's dropped.
    fn follow_todos(&mut self) {
        let ids: Vec<u32> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).map(|a| a.id).collect()).unwrap_or_default();
        self.todos.retain(|id, _| ids.contains(id));
        for id in ids {
            if !self.todos.contains_key(&id) {
                let wake = self.wake.clone();
                if let Some(feed) = Feed::new(&loom_core::todo::resource(id), move || {
                    let _ = wake.try_send(());
                }) {
                    self.todos.insert(id, feed);
                }
            }
        }
    }

    fn todo_of(&self, id: u32) -> Option<Value> {
        self.todos.get(&id)?.items().first().cloned()
    }

    /// Schedule… for `agent` (from the palette): what to send it, and when, asked.
    pub fn ask_schedule(&mut self, agent: u32, title: String, window: &mut Window, cx: &mut Context<Self>) {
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
        self.asking = Some(Asking { agent, title, prompt, when, same: true, verify, turns, quiet: false });
        cx.notify();
    }

    /// Whether agent `agent` has a conversation to go on: its card's `session` (the `overview`
    /// feed's, people's alone; `agents` doesn't carry it). Asked as the form is drawn and sent,
    /// not when it opens: the feed of a fresh overview arrives a moment later.
    fn has_conversation(&self, agent: u32) -> bool {
        let id = agent.to_string();
        self.overview.as_ref().is_some_and(|f| f.items().iter().any(|c| c["id"].as_str() == Some(id.as_str()) && c["session"].is_string()))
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
        conn::command_result("loom window", "schedule_new", json!({ "agent": a.agent.to_string(), "prompt": prompt, "when": when, "same": a.same && self.has_conversation(a.agent), "verify": Some(verify).filter(|v| !v.is_empty()), "max_turns": max_turns, "quiet": a.quiet }), move |result| {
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
                Ok(Err(why)) => conn::tell_error(&format!("Not scheduled: {why}")),
                Err(_) => {}
            }
        })
        .detach();
    }

    /// The form Schedule… opened.
    fn asking_form(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let a = self.asking.as_ref()?;
        let this = cx.entity().downgrade();
        let (cancel, switch, hush) = (this.clone(), this.clone(), this.clone());
        Some(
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
                .child(small("schedule-quiet", if a.quiet { "Quiet when nothing changed and the check passed ✓" } else { "Tell me after every run" }, theme, move |_, cx| {
                    hush.update(cx, |o, cx| {
                        if let Some(a) = &mut o.asking {
                            a.quiet = !a.quiet;
                        }
                        cx.notify();
                    })
                    .ok();
                }))
                .when(self.has_conversation(a.agent), |d| {
                    d.child(small("schedule-same", if a.same { "In its conversation ✓" } else { "In a new conversation each time" }, theme, move |_, cx| {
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
                        .child(small("schedule-cancel", "Cancel", theme, move |_, cx| {
                            cancel
                                .update(cx, |o, cx| {
                                    o.asking = None;
                                    cx.notify();
                                })
                                .ok();
                        }))
                        .child(small("schedule-ok", "Schedule", theme, move |_, cx| {
                            this.update(cx, |o, cx| o.schedule(None, cx)).ok();
                        })),
                ),
        )
    }

    /// An agent's line: its status dot, title and project, going to it on a click; `detail`
    /// under it.
    fn agent_line(&self, agent: &SideAgent, detail: Option<String>, detail_color: Hsla, theme: &Theme, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let id = agent.id;
        div()
            .id(("home-agent", id as usize))
            .role(Role::ListItem)
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id(("open", id as usize))
                    .role(Role::Button)
                    .aria_label(format!("Go to {}, {}, {}", agent.title, agent.project_name, agent.status.css()))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Open(id))))
                    .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(status_color(agent.status, theme)))
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(agent.title.clone()))
                    .child(div().min_w_0().max_w(px(180.)).truncate().text_size(px(12.)).text_color(theme.quiet).child(agent.project_name.clone())),
            )
            .when_some(detail.filter(|d| !d.is_empty()), |d, text| d.child(div().pl(px(16.)).text_size(px(13.)).text_color(detail_color).child(text)))
    }

    /// A waiting agent's card: its line, and its questions answerable here.
    fn waiting_card(&self, agent: &SideAgent, questions: Vec<Value>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = agent.id;
        let said = if questions.is_empty() { Some("Waits for you in its conversation".to_owned()) } else { None };
        let this = cx.entity().downgrade();
        self.agent_line(agent, said, theme.quiet, theme, cx)
            .aria_label(format!("{} waits for you{}", agent.title, if questions.is_empty() { String::new() } else { format!(", {} questions", questions.len()) }))
            .p(px(10.))
            .gap(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.wait)
            .children(questions.into_iter().map(|q| {
                let entry = q["entry"].as_str().unwrap_or_default().to_owned();
                let options = q["options"].as_array().cloned().unwrap_or_default();
                // A form (no options to pick here) is answered in the conversation.
                let in_chat = options.is_empty().then(|| {
                    let this = this.clone();
                    small(SharedString::from(format!("answer-in-chat-{id}-{entry}")), "Answer in the conversation", theme, move |_, cx| {
                        this.update(cx, |_, cx| cx.emit(Open(id))).ok();
                    })
                    // (its own width, not the column's)
                    .self_start()
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pl(px(16.))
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
                            // (theme.line is under 3:1 against the pane: a control's edge needs it)
                            .border_color(theme.fg.opacity(0.45))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .focus_visible(|d| d.border_color(theme.accent.opacity(0.7)))
                            .on_click(move |_, _, _| conn::command("loom window", "answer", json!({ "agent": id.to_string(), "entry": entry, "option": option })))
                            .child(name)
                    })))
                    .children(in_chat)
            }))
    }

    /// A scheduled prompt: its start, its agent and when, and its buttons.
    fn schedule_row(&self, i: usize, s: &Value, theme: &Theme) -> impl IntoElement + use<> {
        let id = s["id"].as_str().unwrap_or_default().to_owned();
        let folder = s["folder"].as_str().unwrap_or_default();
        let target = if s["session"].is_string() { s["title"].as_str().unwrap_or_default().to_owned() } else { format!("a new conversation in {}", folder.rsplit('/').next().unwrap_or(folder)) };
        let when = format!("{target} · {}", Schedule::from_item(s).map(|s| s.describe()).unwrap_or_default());
        let act = |what: &'static str| {
            let id = id.clone();
            move |_: &mut Window, _: &mut gpui::App| conn::command("loom window", "schedule_act", json!({ "id": id, "act": what }))
        };
        div()
            .id(("schedule", i))
            .role(Role::ListItem)
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().truncate().child(one_paragraph(s["prompt"].as_str().unwrap_or_default())))
            .child(div().text_size(px(12.)).text_color(theme.quiet).child(when))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(small(("run-now", i), "Run now", theme, act("run_now")))
                    .when(s["next"].is_string() || s["paused"] == true, |d| d.child(small(("pause", i), if s["paused"] == true { "Resume" } else { "Pause" }, theme, act("pause"))))
                    .child(small(("remove-schedule", i), "Remove", theme, act("remove"))),
            )
    }

    /// The plan's usage, small: each limit's share used (the warning colour from 80 %).
    fn usage_meter(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let account = self.usage.as_ref()?.items().iter().find(|i| i["id"] == "account").cloned()?;
        let limits = plan_used(&account);
        if limits.is_empty() {
            return None;
        }
        Some(div().id("home-usage").role(Role::Status).aria_label("The plan's usage").flex().flex_wrap().gap(px(16.)).text_size(px(12.)).text_color(theme.quiet).children(limits.into_iter().map(|(which, used)| {
            let color = if used >= 100.0 { theme.err } else if used >= 80.0 { theme.wait } else { theme.quiet };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(which)
                .child(div().w(px(64.)).h(px(4.)).rounded_full().bg(theme.fg.opacity(0.08)).child(div().h_full().rounded_full().bg(color).w(px(64. * used.clamp(0.0, 100.0) as f32 / 100.))))
                .child(div().text_color(if used >= 80.0 { color } else { theme.quiet }).child(format!("{used:.0} %")))
        })))
    }

    /// While you were away: per project, its commits and what each agent did, an agent going
    /// to it on a click; Dismiss folds it away.
    fn away_digest(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        use crate::digest::{Tone, agent_lines, away_for, commits_line};
        let (away, projects) = self.digest.read(cx).shown.clone()?;
        let digest = self.digest.downgrade();
        let tone = |t: Tone| match t {
            Tone::Plain => theme.fg,
            Tone::Waiting => theme.wait,
            Tone::Failed => theme.err,
        };
        let lines = |a: &Value| div().pl(px(16.)).flex().flex_col().gap(px(2.)).text_size(px(13.)).children(agent_lines(a).into_iter().map(|(text, t)| div().text_color(tone(t)).child(text)));
        let title = format!("While you were away ({})", away_for(away));
        let projects: Vec<gpui::AnyElement> = projects
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let id = p["project"].as_str().unwrap_or_default();
                let name = agents.iter().find(|a| a.project.to_string_lossy() == id).map_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned(), |a| a.project_name.clone());
                let rows = p["agents"].as_array().into_iter().flatten().map(|a| {
                    let open = a["agent"].as_str().and_then(|id| id.parse::<u32>().ok()).and_then(|id| agents.iter().find(|s| s.id == id));
                    match open {
                        // (still open: its line goes to it)
                        Some(agent) => self.agent_line(agent, None, theme.quiet, theme, cx).child(lines(a)).into_any_element(),
                        None => div().flex().flex_col().gap(px(2.)).child(div().font_weight(FontWeight::SEMIBOLD).child(a["title"].as_str().unwrap_or_default().to_owned())).child(lines(a)).into_any_element(),
                    }
                });
                div()
                    .id(("digest-project", i))
                    .role(Role::Group)
                    .aria_label(format!("While you were away in {name}"))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_color(theme.quiet).child(name))
                    .when_some(commits_line(p), |d, line| d.child(div().text_size(px(13.)).child(line)))
                    .children(rows)
                    .into_any_element()
            })
            .collect();
        Some(
            div()
                .id("home-digest")
                .role(Role::Region)
                .aria_label(title.clone())
                .flex()
                .flex_col()
                .gap(px(14.))
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(theme.line)
                .child(
                    div().flex().items_center().gap(px(8.)).child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(title)).child(small("digest-dismiss", "Dismiss", theme, move |_, cx| {
                        digest.update(cx, |d, cx| d.dismiss(cx)).ok();
                    })),
                )
                .children(projects)
                .into_any_element(),
        )
    }

    /// Who is on what: per shared project, each agent's files edited lately.
    fn who_is_on_what(&self, agents: &[SideAgent], theme: &Theme) -> Vec<gpui::AnyElement> {
        let projects = self.edits["projects"].as_array().map(Vec::as_slice).unwrap_or_default();
        projects
            .iter()
            .filter_map(|p| {
                let edits = p["edits"].as_array().filter(|e| !e.is_empty())?;
                let id = p["project_id"].as_str().unwrap_or_default();
                let name = agents.iter().find(|a| a.project.to_string_lossy() == id).map_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned(), |a| a.project_name.clone());
                Some(
                    div()
                        .id(SharedString::from(format!("who-{id}")))
                        .role(Role::Group)
                        .aria_label(format!("Who is on what in {name}"))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .text_size(px(13.))
                        .child(div().text_color(theme.quiet).child(name))
                        .children(edits.iter().map(|e| {
                            let ago = loom_core::paths::ago(e["minutes"].as_u64().unwrap_or(0) * 60);
                            div()
                                .flex()
                                .gap(px(8.))
                                .min_w_0()
                                .child(div().flex_shrink_0().max_w(px(180.)).truncate().child(e["title"].as_str().unwrap_or_default().to_owned()))
                                .child(div().flex_1().min_w_0().truncate().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(12.)).text_color(theme.quiet).child(e["file"].as_str().unwrap_or_default().to_owned()))
                                .child(div().flex_shrink_0().text_color(theme.quiet).child(ago))
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

/// A section of the home: its name over its rows; None when it has none.
fn block(id: &'static str, name: &'static str, rows: Vec<gpui::AnyElement>, theme: &Theme) -> Option<gpui::AnyElement> {
    if rows.is_empty() {
        return None;
    }
    // Quieter than the agents' names under it, and apart from the section above.
    let heading = div().pt(px(8.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.quiet).child(name);
    Some(div().id(id).role(Role::List).aria_label(name).flex().flex_col().gap(px(10.)).child(heading).children(rows).into_any_element())
}

impl Render for Overview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let extra: Vec<Value> = self.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let more_of = |id: u32| extra.iter().find(|e| e["id"].as_str() == Some(id.to_string().as_str())).cloned().unwrap_or_default();
        let agents: Vec<SideAgent> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).collect()).unwrap_or_default();
        let mut placed: Vec<(Section, SideAgent, Value, Option<Value>)> = agents
            .iter()
            .filter_map(|a| {
                let (more, todo) = (more_of(a.id), self.todo_of(a.id));
                let asks = more["questions"].as_array().map_or(0, Vec::len);
                Some((section(a, asks, todo.is_some())?, a.clone(), more, todo))
            })
            .collect();
        // Since you were away: the latest first.
        placed.sort_by_key(|(s, a, ..)| (*s == Section::Away).then_some(std::cmp::Reverse(a.used)));
        let mut rows: HashMap<&'static str, Vec<gpui::AnyElement>> = HashMap::new();
        for (s, agent, more, todo) in placed {
            let row = match s {
                Section::Waiting => self.waiting_card(&agent, more["questions"].as_array().cloned().unwrap_or_default(), &theme, cx).into_any_element(),
                Section::Away if agent.status == Status::Failed => {
                    let why = if agent.failed.is_empty() { "Its turn failed".to_owned() } else { format!("Failed: {}", one_paragraph(&agent.failed)) };
                    self.agent_line(&agent, Some(why), theme.quiet, &theme, cx).into_any_element()
                }
                Section::Away => self.agent_line(&agent, Some(one_paragraph(more["reply"].as_str().unwrap_or_default())), theme.quiet, &theme, cx).into_any_element(),
                Section::Running | Section::Today => self.agent_line(&agent, todo.as_ref().and_then(todo_line), theme.quiet, &theme, cx).into_any_element(),
            };
            let key = match s {
                Section::Waiting => "waiting",
                Section::Away => "away",
                Section::Running => "running",
                Section::Today => "today",
            };
            rows.entry(key).or_default().push(row);
        }
        // Running jobs, with the agents that work.
        let jobs: Vec<Value> = self.jobs.as_ref().map(|f| f.items().iter().filter(|j| j["status"] != "exited").cloned().collect()).unwrap_or_default();
        for (i, job) in jobs.iter().enumerate() {
            let project = job["project_id"].as_str().unwrap_or_default();
            let project = agents.iter().find(|a| a.project.to_string_lossy() == project).map_or_else(|| project.rsplit('/').next().unwrap_or(project).to_owned(), |a| a.project_name.clone());
            let name = job["name"].as_str().filter(|n| !n.is_empty()).or(job["command"].as_str()).unwrap_or("A job").to_owned();
            rows.entry("running").or_default().push(
                div()
                    .id(("home-job", i))
                    .role(Role::ListItem)
                    .aria_label(format!("Job {name}, {project}, {}", job["status"].as_str().unwrap_or_default()))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().size(px(8.)).flex_shrink_0().rounded(px(2.)).bg(theme.accent))
                    .child(div().min_w_0().truncate().child(name))
                    .child(div().min_w_0().max_w(px(180.)).truncate().text_size(px(12.)).text_color(theme.quiet).child(project))
                    .into_any_element(),
            );
        }
        // Today's scheduled prompts with the agents' todos; the later ones after them.
        let now = loom_core::schedule::now();
        let schedules: Vec<Value> = self.schedules.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let (today, later): (Vec<(usize, &Value)>, Vec<(usize, &Value)>) = schedules.iter().enumerate().partition(|(_, s)| Schedule::from_item(s).is_some_and(|s| loom_core::schedule::due_today(&s, &now)));
        for (i, s) in today {
            rows.entry("today").or_default().push(self.schedule_row(i, s, &theme).into_any_element());
        }
        if !later.is_empty() {
            rows.entry("today").or_default().push(div().text_size(px(12.)).text_color(theme.quiet).child("Scheduled for later").into_any_element());
            for (i, s) in later {
                rows.entry("today").or_default().push(self.schedule_row(i, s, &theme).into_any_element());
            }
        }
        let who = self.who_is_on_what(&agents, &theme);
        let mut take = |key: &str| rows.remove(key).unwrap_or_default();
        let sections: Vec<gpui::AnyElement> = [
            block("home-waiting", "Waiting on you", take("waiting"), &theme),
            block("home-away", "Since you were away", take("away"), &theme),
            block("home-running", "Running", take("running"), &theme),
            block("home-today", "Today", take("today"), &theme),
            block("home-who", "Who's on what", who, &theme),
        ]
        .into_iter()
        .flatten()
        .collect();
        let digest = self.away_digest(&agents, &theme, cx);
        let quiet = (sections.is_empty() && digest.is_none()).then(|| div().text_color(theme.quiet).child("All quiet: nothing waits for you, nothing runs."));
        let asking = self.asking_form(&theme, cx);
        let usage = self.usage_meter(&theme);
        div()
            .id("overview")
            .role(Role::Region)
            .aria_label("Overview: what needs you")
            .size_full()
            .overflow_y_scroll()
            .p(px(24.))
            .child(div().max_w(px(720.)).mx_auto().flex().flex_col().gap(px(24.)).children(asking).children(digest).children(quiet).children(sections).children(usage))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(status: Status, unseen: bool) -> SideAgent {
        SideAgent { id: 1, title: "a".into(), project: "/p".into(), project_name: "p".into(), status, unseen, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new() }
    }

    #[test]
    fn each_agent_goes_where_it_needs_the_user_most() {
        assert_eq!(section(&agent(Status::Working, false), 1, true), Some(Section::Waiting), "a question beats all");
        assert_eq!(section(&agent(Status::Blocked, false), 0, false), Some(Section::Waiting), "a permission ask");
        assert_eq!(section(&agent(Status::Failed, false), 0, true), Some(Section::Away));
        assert_eq!(section(&agent(Status::Working, true), 0, true), Some(Section::Running), "unseen while working: running");
        assert_eq!(section(&agent(Status::Idle, true), 0, true), Some(Section::Away), "finished, not seen");
        assert_eq!(section(&agent(Status::Idle, false), 0, true), Some(Section::Today), "its todo");
        assert_eq!(section(&agent(Status::Suspended, false), 0, false), None, "nothing to say");
    }

    #[test]
    fn a_todo_says_how_far_and_what_now() {
        let steps = json!([{ "status": "done" }, { "status": "doing" }, { "status": "todo" }]);
        assert_eq!(todo_line(&json!({ "goal": "Ship", "now": "retry on 401", "steps": steps })).as_deref(), Some("1/3 done · retry on 401"));
        assert_eq!(todo_line(&json!({ "goal": "Ship", "now": " ", "steps": [] })).as_deref(), Some("Ship"));
        assert_eq!(todo_line(&json!({ "goal": "", "now": "", "steps": steps })).as_deref(), Some("1/3 done"));
        assert_eq!(todo_line(&json!({ "goal": "", "now": "", "steps": [] })), None);
    }

    #[test]
    fn plan_limits_read_as_percent_either_way() {
        let account = json!({ "windows": [{ "kind": "five_hour", "utilization": 0.42 }, { "kind": "seven_day", "utilization": 87.0 }] });
        let read: Vec<(String, i64)> = plan_used(&account).into_iter().map(|(which, used)| (which, used.round() as i64)).collect();
        assert_eq!(read, vec![("five hour".to_owned(), 42), ("seven day".to_owned(), 87)]);
        assert!(plan_used(&json!({})).is_empty());
    }
}
