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

use gpui::{AnyElement, Context, FocusHandle, KeyBinding, Role, SharedString, Task, accesskit, actions, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::theme::Theme;
use serde_json::Value;

pub use rows::{OpenAgent, decision_row, move_row};
pub(crate) use todo::mark as step_mark;
use state::{Folds, Kind, Lists, Model, Watch};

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
    /// What the boxes hold, built when a list changes (not at each redraw).
    model: Model,
    /// The folded boxes and those showing every row: this session only.
    folds: Folds,
    /// What was seen of the lists: what comes after is new.
    watch: Watch,
    /// When each new row came (it fades in).
    arrived: HashMap<String, Instant>,
    /// Each box's focus handles: the box's (the focus inside it) and its header's.
    handles: HashMap<Kind, (FocusHandle, FocusHandle)>,
    /// The panel's own: the focus goes there when its box goes.
    focus: FocusHandle,
    /// Whether the panel shows: new asks are announced only then.
    shown: bool,
    /// The announcement of new asks, numbered (each a new live node, heard once), cleared
    /// after a few seconds.
    said: Option<(usize, String)>,
    _said: Option<Task<()>>,
}

/// How often the widget is redrawn for running and waiting times.
const TICK: Duration = Duration::from_secs(30);
/// How long an announcement stays in the tree.
const SAID: Duration = Duration::from_secs(5);

impl Todos {
    pub fn new(tray: gpui::Entity<crate::jobs::Tray>, cx: &mut Context<Self>) -> Todos {
        // A job's output moving: its step's progress redrawn.
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let alive = this.update(cx, |t, cx| {
                    t.look_at_made(cx);
                    if !t.model.asks.is_empty() || t.model.todo.as_ref().is_some_and(|(_, todo)| todo::doing(todo)) {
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
            model: Model::default(),
            folds: Folds::default(),
            watch: Watch::default(),
            arrived: HashMap::new(),
            handles: HashMap::new(),
            focus: cx.focus_handle(),
            shown: false,
            said: None,
            _said: None,
        }
    }

    /// Whether the made files are (still) there, looked at off the UI thread; redrawn if that
    /// changed.
    fn look_at_made(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.model.made.iter().filter_map(|i| i["path"].as_str().map(str::to_owned)).collect();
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

    /// Whether the panel shows (the window tells): hidden, nothing is announced.
    pub fn set_shown(&mut self, shown: bool) {
        self.shown = shown;
        if !shown {
            self.said = None;
        }
    }

    /// What came, taken in; the boxes built again only when an agent or a list changed
    /// (`anew`: the project or the focus changed).
    fn refresh(&mut self, anew: bool, cx: &mut Context<Self>) {
        use loom_core::window::feed::Changed;
        let mut changed = anew;
        for f in [&self.agents, &self.moves, &self.decisions, &self.made].into_iter().flatten() {
            changed |= f.update() != Changed::Nothing;
        }
        for feed in self.feeds.values() {
            changed |= feed.update() != Changed::Nothing;
        }
        if !changed {
            return;
        }
        let agents = self.mine();
        // Each agent of the project followed; the others' feeds dropped.
        self.feeds.retain(|id, _| agents.iter().any(|a| a.id == *id));
        for a in &agents {
            if !self.feeds.contains_key(&a.id) {
                let wake = self.wake.clone();
                if let Some(feed) = Feed::new(&format!("todo/{}", a.id), move || {
                    let _ = wake.try_send(());
                }) {
                    self.feeds.insert(a.id, feed);
                }
            }
        }
        let project = self.project.as_ref().map(|p| p.to_string_lossy().into_owned());
        let todos: HashMap<u32, Value> = self.feeds.iter().filter_map(|(id, f)| Some((*id, f.items().first()?.clone()))).collect();
        fn synced(f: &Option<Feed>) -> Option<std::cell::Ref<'_, Vec<Value>>> {
            f.as_ref().filter(|f| f.synced()).map(Feed::items)
        }
        let (moves, decisions, made) = (synced(&self.moves), synced(&self.decisions), synced(&self.made));
        let lists = Lists { agents: &agents, focused: self.focused, project: project.as_deref(), moves: moves.as_deref().map(Vec::as_slice), decisions: decisions.as_deref().map(Vec::as_slice), made: made.as_deref().map(Vec::as_slice), todos: &todos };
        let news = self.watch.take(&lists);
        self.model = state::build(&lists);
        drop((moves, decisions, made));
        self.arrived.retain(|_, at| at.elapsed() < FRESH);
        let now = Instant::now();
        for id in news.fresh {
            self.arrived.insert(id, now);
        }
        if news.reopen_decisions
            && let Some(decisions) = self.model.shown.iter().find(|s| matches!(s.kind, Kind::Decisions(_)))
        {
            self.folds.unfold(decisions.kind);
        }
        if let Some(said) = news.said.filter(|_| self.shown) {
            let number = self.said.as_ref().map_or(0, |(n, _)| n + 1);
            self.said = Some((number, said));
            self._said = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SAID).await;
                this.update(cx, |t, cx| {
                    t.said = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        self.look_at_made(cx);
        cx.notify();
    }

    /// The project's agents, the focused one first, then the working, then the rest.
    fn mine(&self) -> Vec<SideAgent> {
        let Some(project) = &self.project else { return Vec::new() };
        let mut agents: Vec<SideAgent> = self.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).filter(|a| &a.project == project).collect()).unwrap_or_default();
        agents.sort_by_key(|a| (Some(a.id) != self.focused, !matches!(a.status, Status::Working | Status::Blocked), std::cmp::Reverse(a.used)));
        agents
    }

    fn print_of(&self, kind: Kind) -> u64 {
        self.model.shown.iter().find(|s| s.kind == kind).map_or(0, |s| s.print)
    }

    fn toggle(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.folds.toggle(kind, self.print_of(kind));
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

    /// Every box folded (Your move stays open), or every one unfolded.
    pub fn fold_all(&mut self, folded: bool, cx: &mut Context<Self>) {
        if folded {
            for s in &self.model.shown {
                self.folds.fold(s.kind, s.print);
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

    /// The focus kept in sight: inside a box that folded, to its header; inside a box that
    /// went, to the panel. (as last drawn; moved once this frame is done)
    fn keep_focus(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let mut to = None;
        for (kind, (inside, head)) in &self.handles {
            let gone = !self.model.shown.iter().any(|s| s.kind == *kind);
            if !inside.contains_focused(window, cx) || head.is_focused(window) {
                continue;
            }
            if gone {
                to = Some(self.focus.clone());
            } else if self.folds.folded(*kind) {
                to = Some(head.clone());
            }
        }
        if let Some(to) = to {
            window.defer(cx, move |window, cx| to.focus(window, cx));
        }
        let shown: Vec<Kind> = self.model.shown.iter().map(|s| s.kind).collect();
        self.handles.retain(|kind, _| shown.contains(kind));
        for kind in shown {
            self.handles.entry(kind).or_insert_with(|| (cx.focus_handle(), cx.focus_handle().tab_stop(true)));
        }
    }

    pub fn panel(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        self.keep_focus(window, cx);
        let boxes: Vec<AnyElement> = (0..self.model.shown.len()).map(|i| self.widget_box(i, &theme, cx)).collect();
        let empty = boxes.is_empty();
        div()
            .id("widgets")
            .key_context("Widgets")
            .track_focus(&self.focus)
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

    /// The rows of box `kind`, as lists (a screen reader hears each one's name and size).
    fn body(&self, kind: Kind, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let list = |id: SharedString, name: String, rows: Vec<AnyElement>| div().id(id).role(Role::List).aria_label(name).flex().flex_col().gap(px(6.)).children(rows).into_any_element();
        let mut body = Vec::new();
        match kind {
            // Each agent's asks under its name; the focused agent's first.
            Kind::YourMove => {
                let all = self.folds.more(kind);
                let sizes: Vec<usize> = self.model.asks.iter().map(|(_, _, a)| a.len()).collect();
                let (shown, hidden) = state::cap_asks(&sizes, MOVES_SHOWN, all);
                let noop: OpenAgent = std::rc::Rc::new(|_, _, _| {});
                for ((id, title, asks), take) in self.model.asks.iter().zip(shown).filter(|(_, take)| *take > 0) {
                    let rtl = rows::rtl(title);
                    body.push(div().id(("asks-of", *id as usize)).role(Role::Heading).aria_label(title.clone()).pt(px(2.)).text_size(px(12.)).text_color(theme.quiet).when(rtl, |d| d.text_right()).child(title.clone()).into_any_element());
                    let rows = asks.iter().take(take).map(|m| self.fresh(m["id"].as_str().unwrap_or_default(), move_row(m, None, theme, noop.clone()))).collect();
                    body.push(list(SharedString::from(format!("asks-{id}")), format!("{title}'s asks"), rows));
                }
                if hidden > 0 || (all && sizes.iter().sum::<usize>() > MOVES_SHOWN) {
                    body.push(self.more_row(kind, hidden, theme, cx));
                }
            }
            // The proposed listed; the confirmed behind one row.
            Kind::Decisions(_) => {
                let (proposed, confirmed): (Vec<&Value>, Vec<&Value>) = self.model.decisions.iter().partition(|d| d["state"] != "confirmed");
                if !proposed.is_empty() {
                    body.push(list("decisions-proposed".into(), "Proposed decisions".to_owned(), proposed.iter().map(|d| self.fresh(d["id"].as_str().unwrap_or_default(), decision_row(d, true, theme))).collect()));
                }
                if !confirmed.is_empty() {
                    let shown = self.folds.more(kind);
                    let me = cx.entity().downgrade();
                    body.push(
                        loom_ui::button::small("decisions-confirmed", format!("{} confirmed", confirmed.len()), theme, move |_, cx| {
                            me.update(cx, |t, cx| t.toggle_more(kind, cx)).ok();
                        })
                        .self_start()
                        .text_size(px(12.))
                        .aria_label(format!("{} the {} confirmed decisions", if shown { "Hide" } else { "Show" }, confirmed.len()))
                        .aria_expanded(shown)
                        .into_any_element(),
                    );
                    if shown {
                        body.push(list("decisions-confirmed-list".into(), "Confirmed decisions".to_owned(), confirmed.iter().map(|d| decision_row(d, true, theme)).collect()));
                    }
                }
            }
            Kind::Todo(id) => {
                if let Some((_, todo)) = &self.model.todo {
                    // Each job its steps wait on, its progress.
                    let tray = self.tray.read(cx);
                    let steps = todo["steps"].as_array().into_iter().flatten().flat_map(|s| std::iter::once(s).chain(s["steps"].as_array().into_iter().flatten()));
                    let progress: HashMap<(u32, String), String> = steps.filter_map(|s| s["job"].as_str().filter(|j| !j.is_empty())).filter_map(|j| Some(((id, j.to_owned()), tray.progress(id, j)?))).collect();
                    let look = todo::Look { now: loom_core::state::now(), progress: &progress, pictures: &self.pictures, me: cx.entity().downgrade() };
                    body.push(list("todo-steps".into(), "The todo".to_owned(), todo::body(id, todo, self.folds.more(kind), theme, &look)));
                }
            }
            Kind::Made(_) => {
                let all = self.folds.more(kind);
                let (shown, hidden) = state::capped(self.model.made.len(), MADE_SHOWN, all);
                let me = cx.entity().downgrade();
                let rows = self.model.made.iter().take(shown).map(|m| self.fresh(m["id"].as_str().unwrap_or_default(), rows::made_row(m, self.made_state.get(m["path"].as_str().unwrap_or_default()).copied(), &me, theme))).collect();
                body.push(list("made-files".into(), "Files made".to_owned(), rows));
                if hidden > 0 || (all && self.model.made.len() > MADE_SHOWN) {
                    body.push(self.more_row(kind, hidden, theme, cx));
                }
            }
            // A row each with a todo; the rest named on one line.
            Kind::Others(_) => {
                let rows = self.model.others.iter().filter_map(|(a, t)| Some(self.other_row(a, t.as_ref()?, theme, cx))).collect();
                body.push(list("others".into(), "Other agents".to_owned(), rows));
                let rest: Vec<&str> = self.model.others.iter().filter(|(_, t)| t.is_none()).map(|(a, _)| a.title.as_str()).collect();
                if !rest.is_empty() {
                    let names = rest.join(", ");
                    let rtl = rows::rtl(&names);
                    body.push(div().text_size(px(12.)).text_color(theme.quiet).when(rtl, |d| d.text_right()).child(format!("Without a todo: {names}")).into_any_element());
                }
            }
        }
        body
    }

    /// Box `i` of the model: its header (folding it, but Your move's), then its rows unless
    /// folded. Left and Right anywhere in it fold and unfold it.
    fn widget_box(&self, i: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(shown) = self.model.shown.get(i) else { return div().into_any_element() };
        let (kind, head) = (shown.kind, &shown.head);
        let folded = self.folds.folded(kind);
        let news = self.folds.news(kind, shown.print);
        let label = [head.title.to_owned(), head.count.clone(), head.summary.clone(), if news { "something new".to_owned() } else { String::new() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let (inside, header_focus) = self.handles.get(&kind).cloned().unwrap_or_else(|| (cx.focus_handle(), cx.focus_handle()));
        let rtl = rows::rtl(&head.summary);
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
                    .track_focus(&header_focus)
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.hover()))
                    .on_click(cx.listener(move |t, _, _, cx| t.toggle(kind, cx)))
                    .child(crate::icons::icon(if folded { crate::icons::CHEVRON_RIGHT } else { crate::icons::CHEVRON_DOWN }, theme.quiet, loom_ui::scale::ICON_SM))
            })
            .when(!kind.folds(), |d| d.role(Role::Heading))
            .child(div().flex_shrink_0().text_color(theme.fg).child(head.title))
            .child(div().flex_1().min_w_0().truncate().when(rtl, |d| d.text_right()).text_size(px(12.)).text_color(theme.quiet).child(head.summary.clone()))
            .when(news, |d| d.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(theme.accent)))
            .child(div().flex_shrink_0().text_size(px(12.)).text_color(theme.quiet).child(head.count.clone()));
        let body = if folded { Vec::new() } else { self.body(kind, theme, cx) };
        div()
            .id(SharedString::from(format!("widget-box-{}", kind.key())))
            .track_focus(&inside)
            .on_action(cx.listener(move |t, _: &FoldWidget, _, cx| t.set_folded(kind, true, cx)))
            .on_action(cx.listener(move |t, _: &UnfoldWidget, _, cx| t.set_folded(kind, false, cx)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme.fg.opacity(0.035))
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// Another agent of the project, in a 24 px row: its state, title, progress and what it
    /// does now; a click puts it in front.
    fn other_row(&self, a: &SideAgent, todo: &Value, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (count, now) = state::todo_head(todo);
        let doing = todo["now"].as_str().unwrap_or_default().to_owned();
        let rtl = rows::rtl(&doing);
        let id = a.id;
        loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("other-{id}")))
            .role(Role::Button)
            .aria_label(format!("Go to {}, {}, {count} steps done{}", a.title, crate::agents::Mark::of(a).name(), if now.is_empty() { String::new() } else { format!(", {now}") }))
            .tab_index(0)
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(2.))
            .rounded(px(6.))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(GoTo(id))))
            .child(crate::agents::status_mark(a, theme, true))
            .child(div().min_w_0().max_w(gpui::relative(0.5)).truncate().text_color(theme.fg).child(a.title.clone()))
            .child(div().flex_shrink_0().text_color(theme.quiet).child(count))
            .child(div().flex_1().min_w_0().truncate().when(rtl, |d| d.text_right()).text_color(theme.accent).child(doing))
            .into_any_element()
    }
}
