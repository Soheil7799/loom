//! Home: a deck of widgets in the main view (deck.rs), like a tablet's home screen. Above it,
//! while there is one: a notice when loomd isn't the loom installed (with a restart that asks
//! first), the Schedule… form, Where you left off and While you were away (until dismissed:
//! digest.rs). Repos' git is read by loomd, again when an agent's files change and every
//! minute. It is the workshop's empty state too; with no project yet, the welcome instead.

mod deck;
mod grid;

pub(crate) use deck::arrange_rows;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use gpui::{Context, Entity, EventEmitter, FocusHandle, FontWeight, Hsla, Role, SharedString, Task, Window, accesskit, actions, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::conn;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::button::small;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(
    overview,
    [
        /// The row before, in a widget of Home's.
        DeckUp,
        /// The row after, in a widget of Home's.
        DeckDown,
        /// Edit Home: move, size, add and remove its widgets.
        EditHome,
        /// Editing Home: the widget one place earlier.
        DeckEarlier,
        /// Editing Home: the widget one place later.
        DeckLater,
        /// Editing Home: the widget to the place of the one above it.
        DeckAbove,
        /// Editing Home: the widget to the place of the one below it.
        DeckBelow,
        /// Editing Home: the widget one size smaller.
        DeckSmaller,
        /// Editing Home: the widget one size larger.
        DeckLarger,
        /// Editing Home: the widget removed, into the catalog.
        DeckRemove,
        /// Editing Home: a drag cancelled, else editing ended.
        DeckEscape
    ]
);

/// Edit Home began or ended (the window shows or hides the catalog).
pub struct EditingChanged;

impl EventEmitter<EditingChanged> for Overview {}

/// A card was picked: go to its agent.
pub struct Open(pub u32);

impl EventEmitter<Open> for Overview {}

/// Space on a row of Home's: a peek at its agent, under the row (its bounds).
pub struct Peek(pub u32, pub gpui::Bounds<gpui::Pixels>);

impl EventEmitter<Peek> for Overview {}

/// The loomd notice's button: restart it (the window asks first).
pub struct RestartLoomd;

impl EventEmitter<RestartLoomd> for Overview {}

/// How often who is on what is asked again (its "minutes ago" kept true with it).
const EDITS_EVERY: Duration = Duration::from_secs(30);

/// How often the projects' git (and loomd's build) are read again, beside an agent's change.
const REPOS_EVERY: Duration = Duration::from_secs(60);

/// How often Claude Code's own sessions are asked for while Home is in view.
const OUTSIDE_EVERY: Duration = Duration::from_secs(120);

/// How often the deck is drawn again while in view (its clock, the jobs' times), on the minute
/// and the half; what got done today is asked every 4th time, the week's tokens every 20th
/// (`usage_history` reads its file).
const TICK: Duration = Duration::from_secs(30);

/// The time to the next `TICK` counted from the minute (the clock turns as the minute does;
/// 10 ms over, never a moment before it).
fn to_next_tick() -> Duration {
    let tick = TICK.as_millis() as u64;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    Duration::from_millis(tick - now % tick + 10)
}

pub struct Overview {
    agents: Option<Feed>,
    overview: Option<Feed>,
    schedules: Option<Feed>,
    usage: Option<Feed>,
    /// What agents need the user to do (`your_move`), every agent's.
    moves: Option<Feed>,
    projects: Option<Feed>,
    jobs: Option<Feed>,
    /// The agents' own cards (`loom_widget`).
    widgets: Option<Feed>,
    /// Every project's decisions (the Decisions widget).
    decisions: Option<Feed>,
    /// loomd's settings (the deck's order and the widgets hidden).
    settings: Option<Feed>,
    /// Where each card of the deck was last placed: a change moves cards under the pointer, and a
    /// click there waits the settle delay.
    layout: RefCell<Vec<(&'static str, grid::Cell)>>,
    /// Edit Home, while on (deck/edit.rs).
    edit: Option<deck::Edit>,
    /// A widget's menu in edit mode, and where.
    menu: loom_ui::menu::Open,
    /// The last days' usage (`usage_history`'s days, today first; None: not answered yet).
    days: Option<Vec<Value>>,
    /// What got done since midnight (`digest`'s projects; None: not answered yet).
    done: Option<Value>,
    /// When Home came into view: a widget still loading shows its placeholder after a moment.
    shown_at: Option<std::time::Instant>,
    /// The deck's rows that go somewhere, each one's focus handle (made as first drawn): a
    /// widget is one Tab stop, ↑/↓ move inside it.
    handles: RefCell<HashMap<SharedString, FocusHandle>>,
    /// Where each of those rows was last laid out (a peek opens under it).
    bounds: Rc<RefCell<HashMap<SharedString, gpui::Bounds<gpui::Pixels>>>>,
    /// Each widget's row last stepped to (where Tab enters it again).
    cursor: HashMap<&'static str, SharedString>,
    /// Each agent's permission Needs you shows (its question's entry), and since when: its
    /// Allow and Deny wait the pill's settle delay, never a click meant for the row before.
    asks: HashMap<u32, (String, std::time::Instant)>,
    /// What else keeps those buttons (and Alt+Y / Alt+N) waiting: an answer, the rows moving,
    /// a key still held from an answer; and the permissions answered here.
    settle: RefCell<crate::pill::Settle>,
    /// Needs you's rows as last drawn (a change moves rows under the pointer).
    needs_order: RefCell<Vec<SharedString>>,
    /// Needs you under the pointer, or just answered from (until then): it keeps its height
    /// (`needs_height`, as last laid out), never pulling the deck from under the pointer.
    needs_hovered: bool,
    needs_held_until: Option<std::time::Instant>,
    needs_height: Rc<Cell<f32>>,
    /// What had the keyboard as the deck was last drawn (that row is filled).
    focused: Option<FocusHandle>,
    /// The deck's width, as last drawn (its columns follow it; 0 until first laid out).
    width: Rc<Cell<f32>>,
    pub(crate) branches: crate::branches::Branches,
    /// loomd runs an older build than the one installed (its `loomd_build`).
    loomd_older: bool,
    /// Home is in view: only then are git, loomd's build and who is on what asked.
    shown: bool,
    /// Each agent's todo (`todo/<agent>`), by its id.
    todos: HashMap<u32, Feed>,
    /// Who is on what, as loomd last said (`recent_edits`; Null: not answered yet).
    edits: Value,
    wake: async_channel::Sender<()>,
    /// Schedule… asked (from the palette): for which agent, what and when.
    asking: Option<Asking>,
    /// Claude Code's own sessions, outside loom (`provider::outside_sessions`, each with when
    /// its conversation's file last changed, `updated`; None: its CLI has no `claude agents
    /// --json`, or not asked yet), and when they were last asked.
    outside: Option<Vec<Value>>,
    outside_at: Option<std::time::Instant>,
    /// What happened while the user was away (the window's, kept across overviews).
    digest: Entity<crate::digest::Digest>,
    _follow: Task<()>,
    _edits: Task<()>,
    _repos: Task<()>,
    _tick: Task<()>,
    _outside: Task<()>,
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

/// Agents of one name in one project numbered, as Go to agent does ("New agent (2)").
fn numbered(mut agents: Vec<SideAgent>) -> Vec<SideAgent> {
    let labels = crate::agents::go_to_labels(agents.iter().map(|a| (a.title.as_str(), a.project_name.as_str())));
    for (a, label) in agents.iter_mut().zip(labels) {
        if let Some(title) = label.strip_suffix(&format!(" · {}", a.project_name)) {
            a.title = title.to_owned();
        }
    }
    agents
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
        let (jobs, widgets, settings, decisions) = (feed("jobs"), feed("widgets"), feed("settings"), feed("decisions"));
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
                    let _ = done.try_send(result.unwrap_or_else(|_| json!({})));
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
        let tick = cx.spawn(async move |this, cx| {
            let mut n: u32 = 0;
            loop {
                cx.background_executor().timer(to_next_tick()).await;
                n = n.wrapping_add(1);
                let alive = this.update(cx, |o, cx| {
                    if o.shown {
                        o.ask_day(n.is_multiple_of(4), n.is_multiple_of(20), cx);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let outside = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(OUTSIDE_EVERY).await;
                if this.update(cx, |o, cx| if o.shown { o.ask_outside(cx) }).is_err() {
                    break;
                }
            }
        });
        let mut o = Overview { agents, overview, schedules, usage, projects, moves, jobs, widgets, decisions, settings, layout: RefCell::default(), edit: None, menu: None, days: None, done: None, shown_at: None, handles: RefCell::default(), bounds: Rc::default(), cursor: HashMap::new(), asks: HashMap::new(), settle: RefCell::default(), needs_order: RefCell::default(), needs_hovered: false, needs_held_until: None, needs_height: Rc::default(), focused: None, width: Rc::new(Cell::new(0.)), branches: Default::default(), loomd_older: false, shown: false, todos: HashMap::new(), edits: Value::Null, wake, asking: None, outside: None, outside_at: None, digest, _follow: follow, _edits: edits, _repos: repos, _tick: tick, _outside: outside };
        o.follow_todos();
        o
    }

    /// Home came into view (git, loomd's build and who is on what asked at once) or went.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        // (gone from view, the pointer's leaving isn't seen)
        self.needs_hovered = false;
        if shown {
            self.shown_at = Some(std::time::Instant::now());
            // (drawn again then: what is still loading shows its placeholder)
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(deck::LATE).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
            self.branches.ask_all(cx);
            self.check_loomd(cx);
            self.ask_edits(cx);
            self.ask_day(true, true, cx);
            if self.outside_at.is_none_or(|at| at.elapsed() >= OUTSIDE_EVERY) {
                self.ask_outside(cx);
            }
        }
    }

    /// Claude Code's own sessions asked for again (its CLI run off the UI's thread).
    fn ask_outside(&mut self, cx: &mut Context<Self>) {
        self.outside_at = Some(std::time::Instant::now());
        let asked = cx.background_spawn(async {
            let mut sessions = loom_core::provider::outside_sessions()?;
            // (`claude agents --json` says when a session started, not when it last did
            // something: its conversation's file does)
            for s in &mut sessions {
                let modified = s["session"].as_str().and_then(loom_core::state::claude_file).and_then(|f| std::fs::metadata(f).ok()?.modified().ok());
                s["updated"] = modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).into();
            }
            Some(sessions)
        });
        cx.spawn(async move |this, cx| {
            let outside = asked.await;
            this.update(cx, |o, cx| {
                o.outside = outside;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What got done since midnight (`done`) and the last days' tokens (`week`) asked again.
    fn ask_day(&self, done: bool, week: bool, cx: &mut Context<Self>) {
        let ask = |command: &'static str, params: Value, cx: &mut Context<Self>, keep: fn(&mut Overview, Value)| {
            let (sent, answer) = async_channel::bounded::<Value>(1);
            // (an older loomd without it: the widget stays calm)
            conn::command_result("loom window", command, params, move |result| {
                let _ = sent.try_send(result.unwrap_or(Value::Null));
            });
            cx.spawn(async move |this, cx| {
                if let Ok(said) = answer.recv().await {
                    this.update(cx, |o, cx| {
                        keep(o, said);
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        };
        if done {
            let midnight = loom_core::schedule::now().start_of_day().map_or(0, |d| d.timestamp().as_second());
            ask("digest", json!({ "since": loom_core::api::time(midnight) }), cx, |o, said| o.done = Some(said["projects"].clone()));
        }
        if week {
            ask("usage_history", json!({}), cx, |o, said| o.days = Some(said["days"].as_array().cloned().unwrap_or_default()));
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
            let _ = done.try_send(result.unwrap_or_else(|_| json!({})));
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
        for f in [&self.agents, &self.overview, &self.schedules, &self.usage, &self.projects, &self.moves, &self.jobs, &self.widgets, &self.decisions, &self.settings].into_iter().flatten() {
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
        // A permission new in Needs you: drawn again once its buttons take clicks.
        let asks: HashMap<u32, String> = self.overview.as_ref().map(|f| f.items().iter().filter_map(|c| Some((c["id"].as_str()?.parse().ok()?, crate::pill::permission(&c["questions"][0])?.0))).collect()).unwrap_or_default();
        self.asks.retain(|id, (entry, _)| asks.get(id) == Some(entry));
        let fresh = asks.iter().any(|(id, _)| !self.asks.contains_key(id));
        self.settle.borrow_mut().gone(&asks);
        for (id, entry) in asks {
            self.asks.entry(id).or_insert_with(|| (entry, std::time::Instant::now()));
        }
        if fresh {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::pill::SETTLE).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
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
                .rounded(px(loom_ui::scale::RADIUS_LG))
                .bg(theme.pane)
                .border_1()
                .border_color(theme.accent)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Schedule a prompt for {}", a.title)))
                .child(a.prompt.clone())
                .child(a.when.clone())
                .child(a.verify.clone())
                .child(div().flex().gap(px(6.)).child(div().flex_1().child(a.turns.clone())).child(div().flex_1().child(a.minutes.clone())))
                .child(small("schedule-quiet", if a.quiet { "Quiet when nothing changed and the check passed" } else { "Tell me after every run" }, theme, move |_, cx| {
                    hush.update(cx, |o, cx| {
                        if let Some(a) = &mut o.asking {
                            a.quiet = !a.quiet;
                        }
                        cx.notify();
                    })
                    .ok();
                }).when(a.quiet, |b| ticked(b, theme)))
                .when(self.has_conversation(a.agent), |d| {
                    d.child(small("schedule-same", if a.same { "In its conversation" } else { "In a new conversation each time" }, theme, move |_, cx| {
                        switch
                            .update(cx, |o, cx| {
                                if let Some(a) = &mut o.asking {
                                    a.same = !a.same;
                                }
                                cx.notify();
                            })
                            .ok();
                    }).when(a.same, |b| ticked(b, theme)))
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

    /// An agent's line: its state's mark, title and project, going to it on a click; `detail`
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
                    .aria_label(format!("Go to {}, {}, {}", agent.title, agent.project_name, crate::agents::Mark::of(agent).name()))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(loom_ui::scale::RADIUS_SM))
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Open(id))))
                    .child(crate::agents::status_mark(agent, theme, true))
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(agent.title.clone()))
                    .child(div().min_w_0().max_w(px(180.)).truncate().text_size(px(loom_ui::scale::TEXT_SM)).text_color(theme.quiet).child(agent.project_name.clone())),
            )
            .when_some(detail.filter(|d| !d.is_empty()), |d, text| d.child(div().pl(px(16.)).text_size(px(loom_ui::scale::TEXT_MD)).text_color(detail_color).child(text)))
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
        let lines = |a: &Value| div().pl(px(16.)).flex().flex_col().gap(px(2.)).text_size(px(loom_ui::scale::TEXT_MD)).children(agent_lines(a).into_iter().map(|(text, t)| div().text_color(tone(t)).child(text)));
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
                    .when_some(commits_line(p), |d, line| d.child(div().text_size(px(loom_ui::scale::TEXT_MD)).child(line)))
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
                .rounded(px(loom_ui::scale::RADIUS_LG))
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
                    .when(agent.status == Status::Suspended, |d| d.child(div().pl(px(16.)).text_size(px(loom_ui::scale::TEXT_SM)).text_color(theme.quiet).child("Resting: it starts when you open it or send to it")))
                    .when(in_view, |d| d.child(div().pl(px(16.)).text_size(px(loom_ui::scale::TEXT_SM)).text_color(theme.quiet).child("Was in view: Ctrl+Alt+1 brings it back")))
                    .when_some(todo, |d, todo| d.child(div().pl(px(16.)).text_size(px(loom_ui::scale::TEXT_SM)).text_color(theme.quiet).child(format!("Todo: {todo}"))))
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
                // (a card, as the deck's: fills, not outlines)
                .p(px(loom_ui::scale::SPACE_LG))
                .rounded(px(loom_ui::scale::RADIUS_MD))
                .bg(theme.bubble)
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
            "blocked" => ("loom's background service runs another version than this window: restart it.", "Restart it…"),
            "done" if self.loomd_older => ("loom's background service runs an older build: restart it.", "Restart it…"),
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
                .rounded(px(loom_ui::scale::RADIUS_SM))
                .bg(theme.wait.opacity(0.12))
                .text_size(px(loom_ui::scale::TEXT_MD))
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

/// `button`, on: a check after its label.
fn ticked(button: gpui::Stateful<gpui::Div>, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    button.flex().items_center().gap(px(6.)).child(crate::icons::icon(crate::icons::MARK_CHECK, theme.fg, loom_ui::scale::MARK))
}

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
            .rounded(px(loom_ui::scale::RADIUS_MD))
            .cursor_pointer()
            .map(|d| if primary { d.bg(theme.accent).text_color(theme.on_accent).hover(|d| d.bg(Theme::filled_hover(theme.accent, theme.on_accent))) } else { d.hover(|d| d.bg(theme.hover())).active(|d| d.bg(theme.pressed())) })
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
        .child(div().id("welcome-title").pt(px(12.)).role(Role::Heading).aria_label("Welcome to loom").aria_level(1).text_size(px(loom_ui::scale::TEXT_XL)).font_weight(FontWeight::MEDIUM).child("Welcome to loom"))
        .child(div().pb(px(16.)).text_size(px(loom_ui::scale::TEXT_MD)).text_color(theme.quiet).child(crate::agents::TAGLINE))
        .child(row("welcome-open", "Open a project folder", "Ctrl+Shift+N", true, || Box::new(crate::agents::OpenFolder)))
        .child(row("welcome-palette", "Every command", "Ctrl+Shift+P", false, || Box::new(crate::agents::Palette)))
        .child(row("welcome-keys", "Every key", "Ctrl+/", false, || Box::new(crate::agents::ShowCheatsheet)))
        .into_any_element()
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        self.focused = window.focused(cx);
        let agents: Vec<SideAgent> = {
            let cards = self.overview.as_ref().map(|f| f.items());
            let cards = cards.as_deref().map(Vec::as_slice).unwrap_or_default();
            self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).map(|a| a.with_overlaps(cards)).collect()).map(numbered).unwrap_or_default()
        };
        let notice = self.loomd_notice(&theme, cx);
        let asking = self.asking_form(&theme, cx);
        // (on the deck, While you were away is its widget)
        let digest = if self.on_deck("digest") { None } else { self.away_digest(&agents, &theme, cx) };
        // (on the deck, under Needs you: what needs the user comes first)
        let left_off = self.left_off(&agents, &theme, cx);
        // No project yet (as loomd says, not before it has): the welcome, centred, in place
        // of the deck.
        let first_run = self.projects.as_ref().is_some_and(|f| f.synced() && f.items().is_empty());
        self.edit_frame(cx);
        let cols = deck::columns(self.width.get());
        let (deck, left_off) = if first_run { (None, left_off) } else { (Some(self.deck(&agents, cols, left_off, &theme, cx)), None) };
        let editing = self.edit.is_some();
        let edit_bar = self.edit_bar(&theme, cx);
        // The deck's width, measured as it is laid out: other columns, drawn again.
        let (width, this) = (self.width.clone(), cx.entity().downgrade());
        let measure = gpui::canvas(
            move |bounds, _, cx| {
                let was = width.replace(bounds.size.width / px(1.));
                if was <= 0. || deck::columns(was) != deck::columns(width.get()) {
                    // (asked for after this frame: one asked for while it is drawn is dropped)
                    let this = this.clone();
                    cx.defer(move |cx| drop(this.update(cx, |_, cx| cx.notify())));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        div()
            .id("overview")
            .role(Role::Region)
            .aria_label("Home")
            // (a key let go: Alt+Y answers again, once settled; a held one's repeats don't)
            .on_key_up(cx.listener(|o, _: &gpui::KeyUpEvent, _, _| o.settle.borrow_mut().released()))
            .size_full()
            .overflow_y_scroll()
            .p(px(24.))
            .when(first_run, |d| d.flex().flex_col().items_center().justify_center())
            .child(
                div()
                    .w_full()
                    .max_w(px(deck::WIDEST))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .children(notice)
                    .children(asking)
                    .children(left_off)
                    .children(digest)
                    .children(edit_bar)
                    .when_some(deck, |d, deck| {
                        d.child(
                            div()
                                .id("deck")
                                .relative()
                                .w_full()
                                .grid()
                                .grid_cols(cols)
                                .gap(px(deck::GAP))
                                // Editing: a card or a catalog row dragged over the deck, its
                                // placeholder where it would land; dropped there (between cards
                                // too), it lands.
                                .when(editing, |d| {
                                    d.on_drag_move(cx.listener(|o, e: &gpui::DragMoveEvent<deck::DraggedWidget>, _, cx| {
                                        let (key, at) = (e.drag(cx).key(), e.event.position);
                                        o.drag_to(key, false, at, e.bounds.contains(&at), cx)
                                    }))
                                    .on_drag_move(cx.listener(|o, e: &gpui::DragMoveEvent<deck::DraggedNew>, _, cx| {
                                        let (key, at) = (e.drag(cx).key(), e.event.position);
                                        o.drag_to(key, true, at, e.bounds.contains(&at), cx)
                                    }))
                                    .on_drop(cx.listener(|o, card: &deck::DraggedWidget, window, cx| o.drop_dragged(Some(card), window, cx)))
                                    .on_drop(cx.listener(|o, _: &deck::DraggedNew, window, cx| o.drop_dragged(None, window, cx)))
                                })
                                .child(measure)
                                .children(deck),
                        )
                    })
                    .when(!first_run, |d| d.children(self.arrange(&theme, cx))),
            )
            .when(first_run, |d| d.child(welcome(&theme)))
            .when(editing, |d| d.key_context("DeckEditing").on_action(cx.listener(|o, _: &DeckEscape, window, cx| o.escape(window, cx))))
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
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
    fn agents_of_one_name_are_numbered_in_their_project() {
        let agent = |id: &str, project: &str| SideAgent::from(&json!({ "id": id, "title": "New agent", "project_id": "/p", "project": project, "status": "idle" })).unwrap();
        let titles: Vec<String> = numbered(vec![agent("1", "a"), agent("2", "a"), agent("3", "b")]).into_iter().map(|a| a.title).collect();
        assert_eq!(titles, ["New agent", "New agent (2)", "New agent"]);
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
}

