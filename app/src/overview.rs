//! Home: what only it shows, calm and in this order, nothing to arrange. While you were away
//! (what happened during a long absence, until dismissed: digest.rs), Today (each agent's
//! todo, how far it is, and the prompts scheduled for today; those for later after them), the
//! plan's usage, who is on what (the files each agent of a shared project edited lately), and
//! each project's repos with something to say (branch, changes, commits not pushed: git read
//! by loomd, again when an agent's files change and every minute). Above it all, a notice
//! when loomd isn't the loom installed, with a restart that asks first.
//! What waits for the user, runs or finished is the sidebar's and the needs-you pill's, not
//! repeated here. A section with nothing in it is left out; with nothing anywhere, one line
//! says so. A click on an agent goes to it. It is the workshop's empty state too.

use std::collections::HashMap;
use std::time::Duration;

use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use gpui::{Context, Entity, EventEmitter, FontWeight, Hsla, Role, SharedString, Task, Window, accesskit, div, prelude::*, px};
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

/// The loomd notice's button: restart it (the window asks first).
pub struct RestartLoomd;

impl EventEmitter<RestartLoomd> for Overview {}

/// How often who is on what is asked again (its "minutes ago" kept true with it).
const EDITS_EVERY: Duration = Duration::from_secs(30);

/// How often the projects' git (and loomd's build) are read again, beside an agent's change.
const REPOS_EVERY: Duration = Duration::from_secs(60);

pub struct Overview {
    agents: Option<Feed>,
    overview: Option<Feed>,
    schedules: Option<Feed>,
    usage: Option<Feed>,
    /// What agents need the user to do (`your_move`), every agent's.
    moves: Option<Feed>,
    projects: Option<Feed>,
    pub(crate) branches: crate::branches::Branches,
    /// loomd runs an older build than the one installed (its `loomd_build`).
    loomd_older: bool,
    /// Home is in view: only then are git, loomd's build and who is on what asked.
    shown: bool,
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
    _repos: Task<()>,
}

/// A schedule being made: for which agent (its id and title), the prompt and when, and
/// whether it goes on the agent's conversation (when it has one).
struct Asking {
    agent: u32,
    title: String,
    prompt: Entity<Input>,
    when: Entity<Input>,
    same: bool,
    /// Its runs' bounds (unattended.rs): the check, the turn cap, the time cap, and quiet
    /// when there is nothing to report.
    verify: Entity<Input>,
    turns: Entity<Input>,
    minutes: Entity<Input>,
    quiet: bool,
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
    windows.iter().map(|w| (w["kind"].as_str().unwrap_or("limit").replace('_', " "), w["utilization"].as_f64().map_or(0.0, loom_core::unattended::percent))).collect()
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
        let (agents, overview, schedules, usage, projects, moves) = (feed("agents"), feed("overview"), feed("schedules"), feed("usage"), feed("projects"), feed("your_move"));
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
                if !this.update(cx, |o, _| o.shown).unwrap_or(false) {
                    if this.upgrade().is_none() {
                        break;
                    }
                    cx.background_executor().timer(EDITS_EVERY).await;
                    continue;
                }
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
        let repos = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REPOS_EVERY).await;
                let alive = this.update(cx, |o, cx| {
                    if o.shown {
                        o.branches.ask_all(cx);
                        o.check_loomd(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let mut o = Overview { agents, overview, schedules, usage, projects, moves, branches: Default::default(), loomd_older: false, shown: false, todos: HashMap::new(), edits: Value::Null, wake, asking: None, digest, _follow: follow, _edits: edits, _repos: repos };
        o.follow_todos();
        o
    }

    /// Home came into view (git, loomd's build and who is on what asked at once) or went.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        if shown {
            self.branches.ask_all(cx);
            self.check_loomd(cx);
            self.ask_edits(cx);
        }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Whether loomd runs an older build: loomd says (its own program's file replaced).
    pub fn check_loomd(&self, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<bool>(1);
        conn::command_result("loom window", "loomd_build", json!({}), move |result| {
            // (an older loomd, without the command, is told by its version already)
            let _ = done.try_send(result.ok().and_then(|r| r["replaced"].as_bool()).unwrap_or(false));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(older) = answer.recv().await {
                this.update(cx, |o, cx| {
                    if o.loomd_older != older {
                        o.loomd_older = older;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Who is on what asked again now.
    fn ask_edits(&self, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Value>(1);
        conn::command_result("loom window", "recent_edits", json!({}), move |result| {
            let _ = done.try_send(result.unwrap_or(Value::Null));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(edits) = answer.recv().await {
                this.update(cx, |o, cx| {
                    o.edits = edits;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// What came, taken in.
    fn update(&mut self, cx: &mut Context<Self>) {
        for f in [&self.agents, &self.overview, &self.schedules, &self.usage, &self.projects, &self.moves].into_iter().flatten() {
            f.update();
        }
        // An agent's files changed (its place moved: loomd read its repo again), or the
        // projects did: their git read again.
        let agents: Vec<SideAgent> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).collect()).unwrap_or_default();
        let projects = self.projects.as_ref().map(|f| f.items().iter().filter_map(|p| Some((p["id"].as_str()?.to_owned(), p["name"].as_str().unwrap_or_default().to_owned()))).collect()).unwrap_or_default();
        let shown = self.shown;
        self.branches.seen(&agents, projects, shown, cx);
        for f in self.todos.values() {
            f.update();
        }
        // An agent closed: who is on what asked again now, not at the next poll.
        if self.follow_todos() && self.shown {
            self.ask_edits(cx);
        }
        cx.notify();
    }

    /// Each agent's todo followed; a closed one's dropped (true: one was).
    fn follow_todos(&mut self) -> bool {
        let ids: Vec<u32> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).map(|a| a.id).collect()).unwrap_or_default();
        let known = self.todos.len();
        self.todos.retain(|id, _| ids.contains(id));
        let gone = self.todos.len() < known;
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
        gone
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
        let minutes = crate::field::kept("Time cap", "Optional: stop a run after this many minutes", cx);
        for field in [&verify, &turns, &minutes] {
            cx.subscribe(field, |o, _, e: &InputEvent, cx| {
                if let InputEvent::Submit(_) = e {
                    o.schedule(None, cx);
                }
            })
            .detach();
        }
        prompt.read(cx).focus_handle(cx).focus(window, cx);
        self.asking = Some(Asking { agent, title, prompt, when, same: true, verify, turns, minutes, quiet: false });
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
        let minutes = a.minutes.read(cx).text().trim().to_owned();
        let max_minutes = match minutes.parse::<u32>() {
            _ if minutes.is_empty() => None,
            Ok(n) if n > 0 => Some(n),
            _ => {
                conn::tell("The time cap is a number of minutes, such as 30 (or leave it empty).");
                return;
            }
        };
        // Closed once loomd took it; refused ("when" unreadable), the form stays with what was typed.
        let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
        conn::command_result("loom window", "schedule_new", json!({ "agent": a.agent.to_string(), "prompt": prompt, "when": when, "same": a.same && self.has_conversation(a.agent), "verify": Some(verify).filter(|v| !v.is_empty()), "max_turns": max_turns, "max_minutes": max_minutes, "quiet": a.quiet }), move |result| {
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
                .child(div().flex().gap(px(6.)).child(div().flex_1().child(a.turns.clone())).child(div().flex_1().child(a.minutes.clone())))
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

    /// Where you left off (after a start, until dismissed): the agents Open came back with,
    /// each with the start of its last reply and its todo's progress; a click opens it (and
    /// wakes it).
    fn left_off(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let digest = self.digest.read(cx);
        let left = digest.left_off.as_ref()?;
        let rows: Vec<(SideAgent, String, bool)> = left.agents.iter().filter_map(|(id, reply)| Some((agents.iter().find(|a| a.id == *id)?.clone(), reply.clone(), left.in_view == Some(*id)))).collect();
        if rows.is_empty() {
            return None;
        }
        let dismiss = self.digest.downgrade();
        let rows: Vec<gpui::AnyElement> = rows
            .into_iter()
            .map(|(agent, reply, in_view)| {
                let todo = self.todo_of(agent.id).and_then(|t| todo_line(&t));
                let reply = Some(one_paragraph(&reply)).filter(|r| !r.is_empty());
                self.agent_line(&agent, reply, theme.fg.opacity(0.8), theme, cx)
                    .when(agent.status == Status::Suspended, |d| d.child(div().pl(px(16.)).text_size(px(12.)).text_color(theme.quiet).child("Resting: it starts when you open it or send to it")))
                    .when(in_view, |d| d.child(div().pl(px(16.)).text_size(px(12.)).text_color(theme.quiet).child("Was in view: Ctrl+Alt+1 brings it back")))
                    .when_some(todo, |d, todo| d.child(div().pl(px(16.)).text_size(px(12.)).text_color(theme.quiet).child(format!("Todo: {todo}"))))
                    .into_any_element()
            })
            .collect();
        Some(
            div()
                .id("home-left-off")
                .role(Role::Region)
                .aria_label("Where you left off")
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(theme.line)
                .child(
                    div().flex().items_center().gap(px(8.)).child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Where you left off")).child(small("left-off-dismiss", "Dismiss", theme, move |_, cx| {
                        dismiss.update(cx, |d, cx| d.dismiss_left_off(cx)).ok();
                    })),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// loomd isn't the loom installed (another version, or an older build of this one), or a
    /// newer loom is installed than this window: said (a screen reader hears it as it comes),
    /// with a button that restarts it after asking. None while all is current.
    fn loomd_notice(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (state, _, _) = conn::loomd_state(env!("CARGO_PKG_VERSION"))?;
        let (said, button) = match state {
            "blocked" if conn::update_installed() => ("A newer loom is installed: restart loom to use it.", "Restart loom…"),
            "blocked" => ("loomd runs another version than this window: restart it.", "Restart loomd…"),
            "done" if self.loomd_older => ("loomd runs an older build: restart it.", "Restart loomd…"),
            _ => return None,
        };
        let this = cx.entity().downgrade();
        Some(
            div()
                .id("home-loomd")
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(theme.wait.opacity(0.12))
                .text_size(px(13.))
                .child(
                    div()
                        .id("home-loomd-said")
                        .role(Role::Status)
                        .aria_label(said)
                        .a11y_synthetic_children(move |b| {
                            let node = b.parent_node();
                            node.set_live(accesskit::Live::Polite);
                            node.set_value(said.to_owned());
                        })
                        .flex_1()
                        .min_w_0()
                        .child(said),
                )
                .child(small("home-loomd-restart", button, theme, move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(RestartLoomd)).ok();
                }))
                .into_any_element(),
        )
    }

    /// Who is on what: first a warning for each two agents that both edited files lately,
    /// then per shared project, each agent's files edited lately.
    fn who_is_on_what(&self, agents: &[SideAgent], theme: &Theme) -> Vec<gpui::AnyElement> {
        let warnings = overlap_pairs(agents).into_iter().map(|((a, b), said, files)| {
            div()
                .id(SharedString::from(format!("who-overlap-{a}-{b}")))
                .role(Role::ListItem)
                .aria_label(format!("Warning: {said} both edited {files}"))
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(theme.wait.opacity(0.12))
                .text_size(px(13.))
                .child(crate::icons::icon(crate::icons::CHANGES, theme.wait, 14.))
                .child(div().flex_shrink_0().max_w(px(260.)).truncate().child(format!("{said} both edited")))
                .child(div().flex_1().min_w_0().truncate().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(12.)).child(files))
                .into_any_element()
        });
        let projects = self.edits["projects"].as_array().map(Vec::as_slice).unwrap_or_default();
        warnings.chain(projects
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
            }))
            .collect()
    }
}

/// Each two agents that both edited files lately (their `overlaps`), once: ("auth and docs",
/// the files), in the agents' order.
fn overlap_pairs(agents: &[SideAgent]) -> Vec<((u32, u32), String, String)> {
    let mut pairs: Vec<((u32, u32), Vec<&str>)> = Vec::new();
    // (from both sides: a card may say it before the other's does)
    for a in agents {
        for (other, file) in &a.overlaps {
            let pair = (a.id.min(*other), a.id.max(*other));
            match pairs.iter_mut().find(|(p, _)| *p == pair) {
                Some((_, files)) if !files.contains(&file.as_str()) => files.push(file),
                Some(_) => {}
                None => pairs.push((pair, vec![file])),
            }
        }
    }
    let title = |id: u32| agents.iter().find(|a| a.id == id).map_or_else(|| format!("agent {id}"), |a| a.title.clone());
    pairs.into_iter().map(|((a, b), files)| ((a, b), format!("{} and {}", title(a), title(b)), loom_core::aware::named_few(&files, ", "))).collect()
}

/// A section of the home: its name over its rows; None when it has none.
/// First run, no project yet: who loom is and the three ways in, the first one the way to
/// start (GNOME's placeholder page; Zed's welcome).
fn welcome(theme: &Theme) -> gpui::AnyElement {
    let row = |id: &'static str, label: &'static str, keys: &'static str, primary: bool, action: fn() -> Box<dyn gpui::Action>| {
        loom_ui::focus::ring_filled(div(), primary, theme)
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .aria_keyshortcuts(keys)
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(8.))
            .cursor_pointer()
            .map(|d| if primary { d.bg(theme.accent).text_color(theme.on_accent).hover(|d| d.bg(theme.accent.opacity(0.85))) } else { d.hover(|d| d.bg(theme.hover())).active(|d| d.bg(theme.pressed())) })
            .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
            .child(div().flex_1().child(label))
            .child(div().text_size(px(loom_ui::scale::TEXT_SM)).text_color(if primary { theme.on_accent.opacity(0.8) } else { theme.quiet }).child(keys))
    };
    div()
        .id("welcome")
        .role(Role::Group)
        .aria_label("Welcome to loom")
        .w_full()
        .max_w(px(480.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(gpui::img(crate::agents::mark(theme.window.l < 0.5)).size(px(48.)).object_fit(gpui::ObjectFit::Contain))
        .child(div().id("welcome-title").pt(px(12.)).role(Role::Heading).aria_level(1).text_size(px(loom_ui::scale::TEXT_XL)).font_weight(FontWeight::MEDIUM).child("Welcome to loom"))
        .child(div().pb(px(16.)).text_size(px(loom_ui::scale::TEXT_MD)).text_color(theme.quiet).child(crate::agents::TAGLINE))
        .child(row("welcome-open", "Open a project folder", "Ctrl+Shift+N", true, || Box::new(crate::agents::OpenFolder)))
        .child(row("welcome-palette", "Every command", "Ctrl+Shift+P", false, || Box::new(crate::agents::Palette)))
        .child(row("welcome-keys", "Every key", "Ctrl+/", false, || Box::new(crate::agents::ShowCheatsheet)))
        .into_any_element()
}

fn block(id: &'static str, name: &'static str, rows: Vec<gpui::AnyElement>, theme: &Theme) -> Option<gpui::AnyElement> {
    if rows.is_empty() {
        return None;
    }
    // Quieter than the agents' names under it, and apart from the section above.
    let heading = div().id(gpui::SharedString::from(format!("{id}-heading"))).role(Role::Heading).aria_label(name).aria_level(2).pt(px(8.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.quiet).child(name);
    Some(div().id(id).role(Role::List).aria_label(name).flex().flex_col().gap(px(10.)).child(heading).children(rows).into_any_element())
}

impl Render for Overview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let agents: Vec<SideAgent> = {
            let cards = self.overview.as_ref().map(|f| f.items());
            let cards = cards.as_deref().map(Vec::as_slice).unwrap_or_default();
            self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).map(|a| a.with_overlaps(cards)).collect()).unwrap_or_default()
        };
        // Today: every agent's todo (what waits, runs or finished is the sidebar's and the
        // needs-you pill's: not repeated here).
        let mut rows: HashMap<&'static str, Vec<gpui::AnyElement>> = HashMap::new();
        for agent in &agents {
            if let Some(todo) = self.todo_of(agent.id) {
                rows.entry("today").or_default().push(self.agent_line(agent, todo_line(&todo), theme.quiet, &theme, cx).into_any_element());
            }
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
        // Your move: what every agent needs of the user, newest first, each going to its agent.
        let me = cx.entity().downgrade();
        let open: crate::widgets::OpenAgent = std::rc::Rc::new(move |id, _, cx| {
            me.update(cx, |_, cx| cx.emit(Open(id))).ok();
        });
        let moves: Vec<Value> = self.moves.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let moves: Vec<gpui::AnyElement> = moves
            .iter()
            .rev()
            .filter(|m| m["done"] != true)
            .filter_map(|m| {
                let agent = agents.iter().find(|a| m["agent"].as_str() == Some(a.id.to_string().as_str()))?;
                Some(crate::widgets::move_row(m, Some((agent.id, agent.title.clone())), &theme, open.clone()))
            })
            .collect();
        let who = self.who_is_on_what(&agents, &theme);
        let branches = self.branches.rows(&theme);
        let notice = self.loomd_notice(&theme, cx);
        let mut take = |key: &str| rows.remove(key).unwrap_or_default();
        let sections: Vec<gpui::AnyElement> = [
            block("home-your-move", "Needs you", moves, &theme),
            block("home-today", "Today", take("today"), &theme),
            block("home-who", "Who's on what", who, &theme),
            block("home-branches", "Branches", branches, &theme),
        ]
        .into_iter()
        .flatten()
        .collect();
        let digest = self.away_digest(&agents, &theme, cx);
        let left_off = self.left_off(&agents, &theme, cx);
        let quiet = (sections.is_empty() && digest.is_none() && left_off.is_none()).then(|| div().text_color(theme.quiet).child("Nothing planned for today. What waits for you is in the sidebar."));
        let asking = self.asking_form(&theme, cx);
        let usage = self.usage_meter(&theme);
        // No project yet (as loomd says, not before it has): the welcome, centred, in place
        // of the quiet line.
        let first_run = self.projects.as_ref().is_some_and(|f| f.synced() && f.items().is_empty());
        div()
            .id("overview")
            .role(Role::Region)
            .aria_label("Home: today, usage, who is on what and branches")
            .size_full()
            .overflow_y_scroll()
            .p(px(24.))
            .when(first_run, |d| d.flex().flex_col().items_center().justify_center())
            .child(div().max_w(px(720.)).mx_auto().flex().flex_col().gap(px(24.)).children(notice).children(asking).children(left_off).children(digest).when(!first_run, |d| d.children(quiet)).children(sections).children(usage))
            .when(first_run, |d| d.child(welcome(&theme)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_todo_says_how_far_and_what_now() {
        let steps = json!([{ "status": "done" }, { "status": "doing" }, { "status": "todo" }]);
        assert_eq!(todo_line(&json!({ "goal": "Ship", "now": "retry on 401", "steps": steps })).as_deref(), Some("1/3 done · retry on 401"));
        assert_eq!(todo_line(&json!({ "goal": "Ship", "now": " ", "steps": [] })).as_deref(), Some("Ship"));
        assert_eq!(todo_line(&json!({ "goal": "", "now": "", "steps": steps })).as_deref(), Some("1/3 done"));
        assert_eq!(todo_line(&json!({ "goal": "", "now": "", "steps": [] })), None);
    }

    #[test]
    fn two_agents_overlapping_make_one_warning_with_their_files() {
        let agent = |id: u32, title: &str, overlaps: &[(u32, &str)]| SideAgent { id, title: title.into(), project: Default::default(), project_name: String::new(), status: Status::Idle, unseen: false, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new(), questions: 0, overlaps: overlaps.iter().map(|(o, f)| (*o, (*f).to_owned())).collect(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None };
        let agents = [agent(1, "auth", &[(2, "src/api.rs"), (2, "README.md")]), agent(2, "docs", &[(1, "src/api.rs"), (1, "README.md")]), agent(3, "alone", &[])];
        assert_eq!(overlap_pairs(&agents), vec![((1, 2), "auth and docs".to_owned(), "src/api.rs, README.md".to_owned())]);
        assert!(overlap_pairs(&agents[2..]).is_empty());
        // Only the higher id's card says it yet: still one warning, the pair the same way round.
        let later = [agent(1, "auth", &[]), agent(2, "docs", &[(1, "a"), (1, "b"), (1, "c"), (1, "d"), (1, "e")])];
        assert_eq!(overlap_pairs(&later), vec![((1, 2), "auth and docs".to_owned(), "a, b, c, d and 1 more".to_owned())]);
    }

    #[test]
    fn plan_limits_read_as_percent_either_way() {
        let account = json!({ "windows": [{ "kind": "five_hour", "utilization": 0.42 }, { "kind": "seven_day", "utilization": 87.0 }] });
        let read: Vec<(String, i64)> = plan_used(&account).into_iter().map(|(which, used)| (which, used.round() as i64)).collect();
        assert_eq!(read, vec![("five hour".to_owned(), 42), ("seven day".to_owned(), 87)]);
        assert!(plan_used(&json!({})).is_empty());
    }
}
