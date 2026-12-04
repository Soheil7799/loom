//! The Widgets panel (the right panel's Widgets tool): what the agents of the project in front
//! keep for the user, one box per widget in a fixed order: Your move (every agent's asks),
//! Decisions, the focused agent's Todo, Made, Other agents. Boxes but Your move fold and keep a
//! live summary in their header; one outer scroll, long boxes capped with "Show N more".

mod rows;
mod state;
mod todo;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, KeyBinding, Role, SharedString, Task, accesskit, actions, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::theme::Theme;
use serde_json::Value;

pub use rows::{OpenAgent, decision_row, move_row};
use state::{Folds, Kind, Seen};

actions!(
    widgets,
    [
        /// Every widget box folded, but Your move.
        FoldWidgets,
        /// Every widget box unfolded.
        UnfoldWidgets,
        /// The widget box whose header has the focus folded (Left).
        FoldWidget,
        /// The widget box whose header has the focus unfolded (Right).
        UnfoldWidget,
    ]
);

/// The panel's keys, in its own context.
pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("left", FoldWidget, Some("Widgets")),
        KeyBinding::new("right", UnfoldWidget, Some("Widgets")),
        KeyBinding::new("ctrl-shift-left", FoldWidgets, Some("Widgets")),
        KeyBinding::new("ctrl-shift-right", UnfoldWidgets, Some("Widgets")),
    ]);
}

/// A picture of a step's evidence was clicked: shown in loom's viewer.
pub struct OpenFile(pub PathBuf);

/// An agent's row in Other agents was pressed: that agent goes in front.
pub struct GoTo(pub u32);

impl gpui::EventEmitter<OpenFile> for Todos {}
impl gpui::EventEmitter<GoTo> for Todos {}

/// The rows Your move and Made show before "Show N more".
const MOVES_SHOWN: usize = 5;
const MADE_SHOWN: usize = 3;
/// A new row fades in this long, and counts as just come for a little longer.
const FADE_MS: u64 = 180;
const FRESH: Duration = Duration::from_secs(1);

pub struct Todos {
    /// Every agent's asks of the user (`your_move`) and files made for them (`made`).
    moves: Option<Feed>,
    made: Option<Feed>,
    /// Every project's decisions.
    decisions: Option<Feed>,
    /// Where loomd keeps the steps' pictures (their evidence).
    pictures: PathBuf,
    agents: Option<Feed>,
    /// The project's jobs: a step tied to one shows its progress.
    tray: gpui::Entity<crate::jobs::Tray>,
    /// Each agent's todo, by its id: followed while it is in the project in front.
    feeds: HashMap<u32, Feed>,
    project: Option<PathBuf>,
    focused: Option<u32>,
    wake: async_channel::Sender<()>,
    _follow: Task<()>,
    /// Redrawn every 30 s: how long a doing step has run, how long an ask has waited.
    _tick: Task<()>,
    /// Each made file's state as last looked at (off the UI thread): (there, a folder, its
    /// folder there), by path.
    made_state: HashMap<String, (bool, bool, bool)>,
    _look: Option<Task<()>>,
    /// The folded boxes and those showing every row: this session only.
    folds: Folds,
    /// Each box's content as last drawn, as a print (a fold keeps it to mark what came since).
    prints: HashMap<Kind, u64>,
    /// The asks, proposed decisions and made files seen so far: what comes after is new.
    seen_moves: Seen,
    seen_proposed: Seen,
    seen_made: Seen,
    /// When each new row came (it fades in).
    arrived: HashMap<String, Instant>,
    /// The last announcement of new asks, numbered: each a new live node, heard once.
    said: Option<(usize, String)>,
}

/// How often the widget is redrawn for running and waiting times.
const TICK: Duration = Duration::from_secs(30);

/// A box's header: its name, a live summary, and its count on the right.
struct Head {
    title: &'static str,
    summary: String,
    count: String,
}

impl Todos {
    pub fn new(tray: gpui::Entity<crate::jobs::Tray>, cx: &mut Context<Self>) -> Todos {
        // A job's output moving: its step's progress redrawn.
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let alive = this.update(cx, |t, cx| {
                    t.look_at_made(cx);
                    let asks = t.moves.as_ref().is_some_and(|f| f.items().iter().any(|m| m["done"] != true));
                    if asks || t.feeds.values().any(|f| f.items().first().is_some_and(todo::doing)) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let (agents, moves, made, decisions) = (feed("agents"), feed("your_move"), feed("made"), feed("decisions"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |t, cx| t.refresh(false, cx)).is_err() {
                    break;
                }
            }
        });
        let pictures = loom_core::todo::folder(&std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned()));
        Todos {
            moves,
            made,
            decisions,
            pictures,
            agents,
            tray,
            feeds: HashMap::new(),
            project: None,
            focused: None,
            wake,
            _follow: follow,
            _tick: tick,
            made_state: HashMap::new(),
            _look: None,
            folds: Folds::default(),
            prints: HashMap::new(),
            seen_moves: Seen::default(),
            seen_proposed: Seen::default(),
            seen_made: Seen::default(),
            arrived: HashMap::new(),
            said: None,
        }
    }

    /// Whether the made files are (still) there, looked at off the UI thread; redrawn if that
    /// changed.
    fn look_at_made(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.made.as_ref().map(|f| f.items().iter().filter_map(|i| i["path"].as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let look = cx.background_spawn(async move {
            paths
                .into_iter()
                .map(|p| {
                    let path = Path::new(&p);
                    let state = (path.exists(), path.is_dir(), path.parent().is_some_and(Path::is_dir));
                    (p, state)
                })
                .collect::<HashMap<_, _>>()
        });
        self._look = Some(cx.spawn(async move |this, cx| {
            let state = look.await;
            this.update(cx, |t, cx| {
                if t.made_state != state {
                    t.made_state = state;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The widget shows `project`'s agents from now on, `focused` first.
    pub fn set_project(&mut self, project: Option<PathBuf>, focused: Option<u32>, cx: &mut Context<Self>) {
        if (&self.project, self.focused) != (&project, focused) {
            self.project = project;
            self.focused = focused;
            self.refresh(true, cx);
        }
    }

    /// What came, taken in; redrawn only when an agent or a list changed (`anew`: the project
    /// or the focus changed).
    fn refresh(&mut self, anew: bool, cx: &mut Context<Self>) {
        use loom_core::window::feed::Changed;
        let mut changed = anew;
        for f in [&self.agents, &self.moves, &self.decisions].into_iter().flatten() {
            changed |= f.update() != Changed::Nothing;
        }
        if self.made.as_ref().is_some_and(|f| f.update() != Changed::Nothing) || anew {
            changed = true;
            self.look_at_made(cx);
        }
        for feed in self.feeds.values() {
            changed |= feed.update() != Changed::Nothing;
        }
        if !changed {
            return;
        }
        // Each agent of the project followed; the others' feeds dropped.
        let ids: Vec<u32> = self.mine().iter().map(|a| a.id).collect();
        self.feeds.retain(|id, _| ids.contains(id));
        for id in ids {
            if !self.feeds.contains_key(&id) {
                let wake = self.wake.clone();
                if let Some(feed) = Feed::new(&format!("todo/{id}"), move || {
                    let _ = wake.try_send(());
                }) {
                    self.feeds.insert(id, feed);
                }
            }
        }
        self.take_news();
        cx.notify();
    }

    /// What arrived since last looked: new rows fade in; a new proposed decision reopens its
    /// box; new asks and decisions of the project in front are announced, with their agents.
    fn take_news(&mut self) {
        let ids = |feed: &Option<Feed>, keep: fn(&Value) -> bool| feed.as_ref().filter(|f| f.synced()).map(|f| f.items().iter().filter(|i| keep(i)).filter_map(|i| i["id"].as_str().map(str::to_owned)).collect::<Vec<_>>());
        let new_moves = self.seen_moves.news(ids(&self.moves, |m| m["done"] != true));
        let new_proposed = self.seen_proposed.news(ids(&self.decisions, |d| d["state"] != "confirmed"));
        let new_made = self.seen_made.news(ids(&self.made, |_| true));
        self.arrived.retain(|_, at| at.elapsed() < FRESH);
        let now = Instant::now();
        for id in new_moves.iter().chain(&new_proposed).chain(&new_made) {
            self.arrived.insert(id.clone(), now);
        }
        let mine = self.mine();
        let project = self.project.as_ref().map(|p| p.to_string_lossy().into_owned());
        // How many new by agent, the project's own only.
        let by = |feed: &Option<Feed>, new: &[String], agent: &dyn Fn(&Value) -> Option<String>| {
            let mut by: Vec<(String, usize)> = Vec::new();
            let items = feed.as_ref().map(|f| f.items().clone()).unwrap_or_default();
            for name in items.iter().filter(|i| i["id"].as_str().is_some_and(|id| new.iter().any(|n| n == id))).filter_map(agent) {
                match by.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, count)) => *count += 1,
                    None => by.push((name, 1)),
                }
            }
            by
        };
        let moves_by = by(&self.moves, &new_moves, &|m| mine.iter().find(|a| m["agent"].as_str() == Some(a.id.to_string().as_str())).map(|a| a.title.clone()));
        let decisions_by = by(&self.decisions, &new_proposed, &|d| (d["project"].as_str() == project.as_deref()).then(|| d["agent"].as_str().unwrap_or("an agent").to_owned()));
        if !decisions_by.is_empty() {
            self.folds.unfold(Kind::Decisions);
        }
        let said: Vec<String> = [state::announcement("Your move", &moves_by), state::announcement("Decisions", &decisions_by)].into_iter().flatten().collect();
        if !said.is_empty() {
            let number = self.said.as_ref().map_or(0, |(n, _)| n + 1);
            self.said = Some((number, said.join("; ")));
        }
    }

    /// The project's agents, the focused one first, then the working, then the rest.
    fn mine(&self) -> Vec<SideAgent> {
        let Some(project) = &self.project else { return Vec::new() };
        let mut agents: Vec<SideAgent> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).filter(|a| &a.project == project).collect()).unwrap_or_default();
        agents.sort_by_key(|a| (Some(a.id) != self.focused, !matches!(a.status, Status::Working | Status::Blocked), std::cmp::Reverse(a.used)));
        agents
    }

    fn todo_of(&self, id: u32) -> Option<Value> {
        self.feeds.get(&id)?.items().first().cloned()
    }

    /// The items of `feed` agent `id` keeps.
    fn of_agent(feed: &Option<Feed>, id: u32) -> Vec<Value> {
        let id = id.to_string();
        feed.as_ref().map(|f| f.items().iter().filter(|i| i["agent"].as_str() == Some(id.as_str())).cloned().collect()).unwrap_or_default()
    }

    fn toggle(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.folds.toggle(kind, self.prints.get(&kind).copied().unwrap_or_default());
        cx.notify();
    }

    fn set_folded(&mut self, kind: Kind, folded: bool, cx: &mut Context<Self>) {
        if folded != self.folds.folded(kind) {
            self.toggle(kind, cx);
        }
    }

    fn toggle_more(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.folds.toggle_more(kind);
        cx.notify();
    }

    /// Every box shown folded (Your move stays open), or every one unfolded.
    pub fn fold_all(&mut self, folded: bool, cx: &mut Context<Self>) {
        if folded {
            for (&kind, &print) in &self.prints {
                self.folds.fold(kind, print);
            }
        } else {
            self.folds.unfold_all();
        }
        cx.notify();
    }

    /// `row` fading in if it (its item `id`) has just come.
    fn fresh(&self, id: &str, row: AnyElement) -> AnyElement {
        if self.arrived.get(id).is_some_and(|at| at.elapsed() < FRESH) {
            loom_ui::motion::fade_in(div().child(row), SharedString::from(format!("in-{id}")), FADE_MS).into_any_element()
        } else {
            row
        }
    }

    /// "Show N more" under a capped box (with all shown, "Show fewer").
    fn more_row(&self, kind: Kind, hidden: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let label = if hidden > 0 { format!("Show {hidden} more") } else { "Show fewer".to_owned() };
        loom_ui::button::small(SharedString::from(format!("more-{}", kind.key())), label, theme, move |_, cx| {
            me.update(cx, |t, cx| t.toggle_more(kind, cx)).ok();
        })
        .self_start()
        .text_size(px(12.))
        .into_any_element()
    }

    pub fn panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        // Each job the todos' steps wait on, its progress (read before the boxes: they take cx).
        // (by agent and job name: the agent's own job of that name)
        let progress: HashMap<(u32, String), String> = {
            let tray = self.tray.read(cx);
            let todos: Vec<(u32, Value)> = self.feeds.iter().filter_map(|(id, f)| Some((*id, f.items().first().cloned()?))).collect();
            let jobs = todos.iter().flat_map(|(id, t)| t["steps"].as_array().into_iter().flatten().flat_map(|s| std::iter::once(s).chain(s["steps"].as_array().into_iter().flatten())).map(move |s| (*id, s)));
            jobs.filter_map(|(id, s)| s["job"].as_str().filter(|j| !j.is_empty()).map(|j| (id, j))).filter_map(|(id, j)| Some(((id, j.to_owned()), tray.progress(id, j)?))).collect()
        };
        let pictures = self.pictures.clone();
        let look = todo::Look { now: loom_core::state::now(), progress: &progress, pictures: &pictures, me: cx.entity().downgrade() };
        let agents = self.mine();
        let focused = self.focused.and_then(|id| agents.iter().find(|a| a.id == id).cloned());
        let mut boxes: Vec<(Kind, Head, Vec<AnyElement>, u64)> = Vec::new();

        // Your move: every agent's open asks, the focused agent's first, under each agent's name.
        let asks: Vec<(&SideAgent, Vec<Value>)> = agents.iter().map(|a| (a, Self::of_agent(&self.moves, a.id).into_iter().filter(|m| m["done"] != true).collect::<Vec<_>>())).filter(|(_, m)| !m.is_empty()).collect();
        let open: usize = asks.iter().map(|(_, m)| m.len()).sum();
        if open > 0 {
            let all = self.folds.more(Kind::YourMove);
            let (mut left, hidden) = state::capped(open, MOVES_SHOWN, all);
            let noop: OpenAgent = std::rc::Rc::new(|_, _, _| {});
            let mut rows = Vec::new();
            for (a, moves) in &asks {
                if left == 0 {
                    break;
                }
                rows.push(rows::text(a.title.clone()).pt(px(2.)).text_size(px(12.)).text_color(theme.quiet).into_any_element());
                for m in moves.iter().take(left) {
                    rows.push(self.fresh(m["id"].as_str().unwrap_or_default(), move_row(m, None, &theme, noop.clone())));
                }
                left = left.saturating_sub(moves.len());
            }
            if hidden > 0 || (all && open > MOVES_SHOWN) {
                rows.push(self.more_row(Kind::YourMove, hidden, &theme, cx));
            }
            let summary = state::total_eta(asks.iter().flat_map(|(_, m)| m.iter().filter_map(|m| m["eta"].as_str()))).unwrap_or_default();
            let ids: Vec<&str> = asks.iter().flat_map(|(_, m)| m.iter().filter_map(|m| m["id"].as_str())).collect();
            boxes.push((Kind::YourMove, Head { title: "Your move", summary, count: format!("{open} open") }, rows, state::print(&ids)));
        }

        // Decisions: the project's; the proposed listed, the confirmed in one row.
        let here = self.project.as_ref().map(|p| p.to_string_lossy().into_owned());
        let decisions: Vec<Value> = self.decisions.as_ref().map(|f| f.items().iter().filter(|d| here.is_some() && d["project"].as_str() == here.as_deref()).cloned().collect()).unwrap_or_default();
        if !decisions.is_empty() {
            let (proposed, confirmed): (Vec<&Value>, Vec<&Value>) = decisions.iter().partition(|d| d["state"] != "confirmed");
            let mut rows: Vec<AnyElement> = proposed.iter().map(|d| self.fresh(d["id"].as_str().unwrap_or_default(), decision_row(d, true, &theme))).collect();
            if !confirmed.is_empty() {
                let shown = self.folds.more(Kind::Decisions);
                let me = cx.entity().downgrade();
                rows.push(
                    loom_ui::button::small("decisions-confirmed", format!("{} confirmed", confirmed.len()), &theme, move |_, cx| {
                        me.update(cx, |t, cx| t.toggle_more(Kind::Decisions, cx)).ok();
                    })
                    .self_start()
                    .text_size(px(12.))
                    .aria_label(format!("{} the {} confirmed decisions", if shown { "Hide" } else { "Show" }, confirmed.len()))
                    .aria_expanded(shown)
                    .into_any_element(),
                );
                if shown {
                    rows.extend(confirmed.iter().map(|d| decision_row(d, true, &theme)));
                }
            }
            let (summary, count) = match proposed.first() {
                Some(d) => (d["what"].as_str().unwrap_or_default().to_owned(), format!("{} to confirm", proposed.len())),
                None => (String::new(), format!("{} confirmed", confirmed.len())),
            };
            let print = state::print(&decisions.iter().map(|d| (d["id"].as_str(), d["state"].as_str())).collect::<Vec<_>>());
            boxes.push((Kind::Decisions, Head { title: "Decisions", summary, count }, rows, print));
        }

        // Todo: the focused agent's.
        if let Some(a) = &focused
            && let Some(t) = self.todo_of(a.id)
        {
            let (count, summary) = state::todo_head(&t);
            let rows = todo::body(a.id, &t, self.folds.more(Kind::Todo(a.id)), &theme, &look);
            boxes.push((Kind::Todo(a.id), Head { title: "Todo", summary, count }, rows, state::print(&t.to_string())));
        }

        // Made: the focused agent's files, the newest first.
        if let Some(a) = &focused {
            let made: Vec<Value> = Self::of_agent(&self.made, a.id).into_iter().rev().collect();
            if !made.is_empty() {
                let all = self.folds.more(Kind::Made);
                let (shown, hidden) = state::capped(made.len(), MADE_SHOWN, all);
                let me = cx.entity().downgrade();
                let mut rows: Vec<AnyElement> = made.iter().take(shown).map(|m| self.fresh(m["id"].as_str().unwrap_or_default(), rows::made_row(m, self.made_state.get(m["path"].as_str().unwrap_or_default()).copied(), &me, &theme))).collect();
                if hidden > 0 || (all && made.len() > MADE_SHOWN) {
                    rows.push(self.more_row(Kind::Made, hidden, &theme, cx));
                }
                let newest = made.first().and_then(|m| Path::new(m["path"].as_str()?).file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
                let ids: Vec<&str> = made.iter().filter_map(|m| m["id"].as_str()).collect();
                boxes.push((Kind::Made, Head { title: "Made", summary: newest, count: state::count(made.len(), "file", "files") }, rows, state::print(&ids)));
            }
        }

        // Other agents: one row each with a todo; the rest named on one line.
        let others: Vec<(&SideAgent, Option<Value>)> = agents.iter().filter(|a| Some(a.id) != self.focused).map(|a| (a, self.todo_of(a.id))).collect();
        if !others.is_empty() {
            let mut rows: Vec<AnyElement> = others.iter().filter_map(|(a, t)| Some(self.other_row(a, t.as_ref()?, &theme, cx))).collect();
            let idle: Vec<&str> = others.iter().filter(|(_, t)| t.is_none()).map(|(a, _)| a.title.as_str()).collect();
            if !idle.is_empty() {
                rows.push(rows::text(format!("Idle: {}", idle.join(", "))).text_size(px(12.)).text_color(theme.quiet).into_any_element());
            }
            let working = others.iter().filter(|(a, _)| matches!(a.status, Status::Working | Status::Starting)).count();
            let summary = if working > 0 { format!("{working} working") } else { String::new() };
            let print = state::print(&others.iter().map(|(a, t)| (a.id, t.as_ref().map(Value::to_string))).collect::<Vec<_>>());
            boxes.push((Kind::Others, Head { title: "Other agents", summary, count: state::count(others.len(), "agent", "agents") }, rows, print));
        }

        boxes.sort_by_key(|(kind, ..)| kind.rank());
        self.prints = boxes.iter().map(|(kind, _, _, print)| (*kind, *print)).collect();
        let empty = boxes.is_empty();
        let boxes: Vec<AnyElement> = boxes.into_iter().map(|(kind, head, rows, print)| self.widget_box(kind, head, rows, print, &theme, cx)).collect();
        div()
            .id("widgets")
            .key_context("Widgets")
            .on_action(cx.listener(|t, _: &FoldWidgets, _, cx| t.fold_all(true, cx)))
            .on_action(cx.listener(|t, _: &UnfoldWidgets, _, cx| t.fold_all(false, cx)))
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .overflow_y_scroll()
            .child(div().pb(px(4.)).text_size(px(14.)).text_color(theme.fg).child("Widgets"))
            .children(boxes)
            .when(empty, |d| d.child(rows::quiet("Nothing from your agents yet", &theme)))
            // New asks, announced once without taking the focus (as the picker's count).
            .children(self.said.clone().map(|(number, said)| {
                div()
                    .id(("widgets-said", number))
                    .role(Role::Status)
                    .aria_label(said.clone())
                    .a11y_synthetic_children(move |b| {
                        let node = b.parent_node();
                        node.set_live(accesskit::Live::Polite);
                        node.set_value(said.clone());
                    })
                    .absolute()
                    .size_0()
                    .overflow_hidden()
            }))
    }

    /// One widget's box: its header (folding it, but Your move's), then its rows unless folded.
    fn widget_box(&self, kind: Kind, head: Head, rows: Vec<AnyElement>, print: u64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let folded = self.folds.folded(kind);
        let news = self.folds.news(kind, print);
        let label = [head.title.to_owned(), head.count.clone(), head.summary.clone(), if news { "something new".to_owned() } else { String::new() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let header = loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("widget-{}", kind.key())))
            .aria_label(label)
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(2.))
            .rounded(px(6.))
            .text_size(px(13.))
            .when(kind.folds(), |d| {
                d.role(Role::Button)
                    .aria_expanded(!folded)
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.fg.opacity(0.05)))
                    .on_click(cx.listener(move |t, _, _, cx| t.toggle(kind, cx)))
                    .on_action(cx.listener(move |t, _: &FoldWidget, _, cx| t.set_folded(kind, true, cx)))
                    .on_action(cx.listener(move |t, _: &UnfoldWidget, _, cx| t.set_folded(kind, false, cx)))
                    .child(crate::icons::icon(if folded { crate::icons::CHEVRON_RIGHT } else { crate::icons::CHEVRON_DOWN }, theme.quiet, 12.))
            })
            .when(!kind.folds(), |d| d.role(Role::Heading))
            .child(div().flex_shrink_0().text_color(theme.fg).child(head.title))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(theme.quiet).child(head.summary))
            .when(news, |d| d.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(theme.accent)))
            .child(div().flex_shrink_0().text_size(px(12.)).text_color(theme.quiet).child(head.count));
        div()
            .id(SharedString::from(format!("widget-box-{}", kind.key())))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme.fg.opacity(0.035))
            .child(header)
            .when(!folded, |d| d.child(div().id(SharedString::from(format!("widget-rows-{}", kind.key()))).role(Role::List).aria_label(head.title).flex().flex_col().gap(px(6.)).children(rows)))
            .into_any_element()
    }

    /// Another agent of the project, in a 24 px row: its state, title, progress and what it
    /// does now; a click puts it in front.
    fn other_row(&self, a: &SideAgent, todo: &Value, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (count, now) = state::todo_head(todo);
        let id = a.id;
        loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("other-{id}")))
            .role(Role::Button)
            .aria_label(format!("Go to {}, {count} steps done{}", a.title, if now.is_empty() { String::new() } else { format!(", {now}") }))
            .tab_index(0)
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(2.))
            .rounded(px(6.))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|d| d.bg(theme.fg.opacity(0.05)))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(GoTo(id))))
            .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(todo::status_colour(a.status, theme)))
            .child(div().min_w_0().max_w(gpui::relative(0.5)).truncate().text_color(theme.fg).child(a.title.clone()))
            .child(div().flex_shrink_0().text_color(theme.quiet).child(count))
            .child(div().flex_1().min_w_0().truncate().text_color(theme.accent).child(todo["now"].as_str().unwrap_or_default().to_owned()))
            .into_any_element()
    }
}
