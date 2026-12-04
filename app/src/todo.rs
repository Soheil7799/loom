//! The Todo widget: each agent of the project in front, where it is in its work (the todo it
//! keeps with its loom tools, `todo/<agent>`): its goal, what it does now, what stops it, its
//! steps done and to come. Read at a glance, without its conversation, as several work at once.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui::{Context, Hsla, Role, SharedString, Task, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::theme::Theme;
use serde_json::Value;

/// A picture of a step's evidence was clicked: shown in loom's viewer.
pub struct OpenFile(pub PathBuf);

impl gpui::EventEmitter<OpenFile> for Todos {}

pub struct Todos {
    /// Every agent's asks of the user (`your_move`) and files made for them (`made`): the
    /// focused agent's pinned over the cards.
    moves: Option<Feed>,
    made: Option<Feed>,
    /// Every project's decisions, and the agents' conversations (`overview`): the focused
    /// agent's decisions of this conversation listed.
    decisions: Option<Feed>,
    sessions: Option<Feed>,
    /// Where loomd keeps the steps' pictures (their evidence).
    pictures: PathBuf,
    agents: Option<Feed>,
    /// The project's jobs: a step tied to one shows its progress.
    tray: gpui::Entity<crate::jobs::Tray>,
    /// Each agent's todo, by its id: followed while it is in the project in front.
    feeds: HashMap<u32, Feed>,
    project: Option<PathBuf>,
    focused: Option<u32>,
    /// The other agents' cards opened to their every step (the focused one's always is).
    open: HashSet<u32>,
    wake: async_channel::Sender<()>,
    _follow: Task<()>,
    /// Redrawn every 30 s: how long a doing step has run.
    _tick: Task<()>,
    /// Each made file's state as last looked at (off the UI thread): (there, a folder, its
    /// folder there), by path.
    made_state: HashMap<String, (bool, bool, bool)>,
    _look: Option<Task<()>>,
}

/// How often the widget is redrawn for the doing steps' running time.
const TICK: std::time::Duration = std::time::Duration::from_secs(30);

impl Todos {
    pub fn new(tray: gpui::Entity<crate::jobs::Tray>, cx: &mut Context<Self>) -> Todos {
        // A job's output moving: its step's progress redrawn.
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let alive = this.update(cx, |t, cx| {
                    t.look_at_made(cx);
                    if t.feeds.values().any(|f| f.items().first().is_some_and(doing)) {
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
        let (agents, moves, made, decisions, sessions) = (feed("agents"), feed("your_move"), feed("made"), feed("decisions"), feed("overview"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |t, cx| t.update(cx)).is_err() {
                    break;
                }
            }
        });
        let pictures = loom_core::todo::folder(&std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned()));
        Todos { moves, made, decisions, sessions, pictures, agents, tray, feeds: HashMap::new(), project: None, focused: None, open: HashSet::new(), wake, _follow: follow, _tick: tick, made_state: HashMap::new(), _look: None }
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

    fn update(&mut self, cx: &mut Context<Self>) {
        self.refresh(false, cx);
    }

    /// What came, taken in; redrawn only when an agent or a todo changed (`anew`: the project
    /// or the focus changed).
    fn refresh(&mut self, anew: bool, cx: &mut Context<Self>) {
        use loom_core::window::feed::Changed;
        let mut changed = anew;
        for f in [&self.agents, &self.moves, &self.decisions, &self.sessions].into_iter().flatten() {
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
        cx.notify();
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

    pub fn panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        // Each job the todos' steps wait on, its progress (read before the cards: they take cx).
        // (by agent and job name: the agent's own job of that name)
        let progress: HashMap<(u32, String), String> = {
            let tray = self.tray.read(cx);
            let todos: Vec<(u32, Value)> = self.feeds.iter().filter_map(|(id, f)| Some((*id, f.items().first().cloned()?))).collect();
            let jobs = todos.iter().flat_map(|(id, t)| t["steps"].as_array().into_iter().flatten().flat_map(|s| std::iter::once(s).chain(s["steps"].as_array().into_iter().flatten())).map(move |s| (*id, s)));
            jobs.filter_map(|(id, s)| s["job"].as_str().filter(|j| !j.is_empty()).map(|j| (id, j))).filter_map(|(id, j)| Some(((id, j.to_owned()), tray.progress(id, j)?))).collect()
        };
        let look = Look { now: loom_core::state::now(), progress: &progress, pictures: &self.pictures, me: cx.entity().downgrade() };
        let agents = self.mine();
        let (with, without): (Vec<_>, Vec<_>) = agents.into_iter().map(|a| (self.todo_of(a.id), a)).partition(|(t, _)| t.is_some());
        let cards: Vec<_> = with
            .into_iter()
            .filter_map(|(todo, a)| {
                let todo = todo?;
                let open = Some(a.id) == self.focused || self.open.contains(&a.id);
                let id = a.id;
                Some(card(&a, &todo, open, Some(a.id) == self.focused, &theme, &look).on_click(cx.listener(move |t, _, _, cx| {
                    if !t.open.remove(&id) {
                        t.open.insert(id);
                    }
                    cx.notify();
                })))
            })
            .collect();
        let empty = cards.is_empty();
        // The focused agent's asks of the user and what it made, pinned on top.
        let focused = self.focused.and_then(|id| self.mine().into_iter().find(|a| a.id == id));
        let pinned: Vec<gpui::AnyElement> = focused
            .map(|a| {
                let of = |feed: &Option<Feed>| -> Vec<Value> { feed.as_ref().map(|f| f.items().iter().filter(|i| i["agent"].as_str() == Some(a.id.to_string().as_str())).cloned().collect()).unwrap_or_default() };
                let me = cx.entity().downgrade();
                let open: OpenAgent = std::rc::Rc::new(|_, _, _| {});
                // (in the agent's order: loom_your_move_done numbers them so)
                let moves: Vec<gpui::AnyElement> = of(&self.moves).iter().filter(|m| m["done"] != true).map(|m| move_row(m, None, &theme, open.clone())).collect();
                let made: Vec<gpui::AnyElement> = of(&self.made).iter().rev().map(|m| made_row(m, self.made_state.get(m["path"].as_str().unwrap_or_default()).copied(), &me, &theme)).collect();
                // (its conversation: the `overview` card's, people's alone)
                let id = a.id.to_string();
                let session = self.sessions.as_ref().and_then(|f| f.items().iter().find(|c| c["id"].as_str() == Some(id.as_str())).and_then(|c| c["session"].as_str().map(str::to_owned)));
                let decisions: Vec<gpui::AnyElement> = match (&self.decisions, session) {
                    (Some(f), Some(session)) => f.items().iter().filter(|d| d["session"].as_str() == Some(session.as_str())).map(|d| decision_row(d, false, &theme)).collect(),
                    _ => Vec::new(),
                };
                [section("todo-your-move", &format!("Your move for {}", a.title), moves, &theme), section("todo-decisions", "Decisions", decisions, &theme), section("todo-made", "Made", made, &theme)].into_iter().flatten().collect()
            })
            .unwrap_or_default();
        div()
            .id("todos")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .pb(px(4.))
                    .child(div().text_size(px(14.)).text_color(theme.fg).child("Todo"))
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Where each agent is")),
            )
            .children(pinned)
            .when(self.project.is_none(), |d| d.child(quiet("Open an agent: its project's todos show here.", &theme)))
            .when(self.project.is_some() && empty, |d| d.child(quiet("No agent here keeps a todo yet. Agents start one for any task of more than a few steps.", &theme)))
            .children(cards)
            .when(!without.is_empty() && !empty, |d| {
                let names: Vec<String> = without.iter().map(|(_, a)| a.title.clone()).collect();
                d.child(quiet(&format!("No todo: {}", names.join(", ")), &theme))
            })
    }
}

/// Goes to an agent (its id): Home's rows open their agent; the widget's are its own.
pub type OpenAgent = std::rc::Rc<dyn Fn(u32, &mut gpui::Window, &mut gpui::App)>;

/// A list under its name (None when empty).
fn section(id: &'static str, name: &str, rows: Vec<gpui::AnyElement>, theme: &Theme) -> Option<gpui::AnyElement> {
    if rows.is_empty() {
        return None;
    }
    Some(div().id(id).role(Role::List).aria_label(name.to_owned()).flex().flex_col().gap(px(6.)).pb(px(4.)).child(div().text_size(px(12.)).text_color(theme.quiet).child(name.to_owned())).children(rows).into_any_element())
}

/// One thing an agent asked the user to do (a `your_move` item): its box to tick off, its
/// text, the user's time, its agent (`agent`: on Home, going to it) and what to copy.
pub fn move_row(item: &Value, agent: Option<(u32, String)>, theme: &Theme, open: OpenAgent) -> gpui::AnyElement {
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let said = |field: &str| item[field].as_str().unwrap_or_default().to_owned();
    let (text, eta, copy) = (said("text"), said("eta"), said("copy"));
    let tick = id.clone();
    div()
        .id(SharedString::from(format!("move-{id}")))
        .role(Role::ListItem)
        .flex()
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            loom_ui::focus::ring(div(), theme)
                .id(SharedString::from(format!("move-tick-{id}")))
                .role(Role::CheckBox)
                .aria_label(format!("Done: {text}"))
                .aria_toggled(gpui::Toggled::False)
                .tab_index(0)
                .mt(px(1.))
                .size(px(16.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(theme.fg.opacity(0.08))
                .cursor_pointer()
                .hover(|d| d.bg(theme.accent.opacity(0.3)))
                .on_click(move |_, _, _| loom_core::window::conn::command("loom window", "your_move_done", serde_json::json!({ "id": tick }))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .min_w_0()
                .flex_1()
                .child(div().text_color(theme.fg).child(text))
                .when(!eta.is_empty() || agent.is_some(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(theme.quiet)
                            .when(!eta.is_empty(), |d| d.child(eta))
                            .when_some(agent, |d, (agent, title)| {
                                d.child(loom_ui::button::small(SharedString::from(format!("move-agent-{id}")), title.clone(), theme, move |window, cx| open(agent, window, cx)).aria_label(format!("Go to {title}")))
                            }),
                    )
                })
                .when(!copy.is_empty(), |d| {
                    let copied = copy.clone();
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(div().flex_1().min_w_0().truncate().px(px(6.)).py(px(2.)).rounded(px(4.)).bg(theme.fg.opacity(0.06)).font(loom_ui::fonts::font(loom_ui::fonts::MONO, gpui::FontWeight::NORMAL)).text_size(px(12.)).child(copy.clone()))
                            .child(loom_ui::button::small(SharedString::from(format!("move-copy-{id}")), "Copy", theme, move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()))).aria_label(format!("Copy {copy}"))),
                    )
                }),
        )
        .into_any_element()
}

/// A decision (`decisions`): what, then why (and, with `by`, which agent proposed it and
/// when); proposed, Confirm and Drop; confirmed, Remove.
pub fn decision_row(d: &Value, by: bool, theme: &Theme) -> gpui::AnyElement {
    let said = |field: &str| d[field].as_str().unwrap_or_default().to_owned();
    let (what, why, id) = (said("what"), said("why"), said("id"));
    let proposed = d["state"] != "confirmed";
    let act = |command: &'static str| {
        let id = id.clone();
        move |_: &mut gpui::Window, _: &mut gpui::App| loom_core::window::conn::command("loom window", command, serde_json::json!({ "id": id }))
    };
    let buttons = div()
        .flex()
        .gap(px(6.))
        .when(proposed, |d| {
            d.child(loom_ui::button::small(SharedString::from(format!("decision-confirm-{id}")), "Confirm", theme, act("decision_confirm")).aria_label(format!("Confirm the decision: {what}")))
                .child(loom_ui::button::small(SharedString::from(format!("decision-drop-{id}")), "Drop", theme, act("decision_remove")).aria_label(format!("Drop the proposed decision: {what}")))
        })
        .when(!proposed, |d| d.child(loom_ui::button::small(SharedString::from(format!("decision-remove-{id}")), "Remove", theme, act("decision_remove")).aria_label(format!("Remove the decision: {what}"))));
    let date: String = said("at").chars().take(10).collect();
    let under = [why.clone(), if by { format!("{} · {date}", said("agent")) } else { String::new() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    div()
        .id(SharedString::from(format!("decision-{}", said("id"))))
        .role(Role::ListItem)
        .aria_label(format!("{}: {what}{}", if proposed { "Proposed decision" } else { "Decision" }, if why.is_empty() { String::new() } else { format!(", because {why}") }))
        .flex()
        .flex_col()
        .gap(px(2.))
        .text_size(px(13.))
        .child(div().flex().gap(px(6.)).when(proposed, |d| d.child(div().text_color(theme.wait).child("Proposed"))).child(div().text_color(theme.fg).child(what.clone())))
        .when(!under.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(under)))
        .child(buttons)
        .into_any_element()
}

/// A file the agent made for the user: its name, folder and when; a click opens it in loom's
/// viewer (a folder in the file manager), Folder opens where it is. Gone: struck out.
/// `state`: (there, a folder, its folder there), as last looked at (None: not yet).
fn made_row(item: &Value, state: Option<(bool, bool, bool)>, me: &gpui::WeakEntity<Todos>, theme: &Theme) -> gpui::AnyElement {
    let path = PathBuf::from(item["path"].as_str().unwrap_or_default());
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let when = loom_core::api::seconds(&item["at"]).map(|at| loom_core::paths::ago(loom_core::state::now().saturating_sub(at.max(0) as u64))).unwrap_or_default();
    let (there, is_dir, folder_there) = state.unwrap_or((true, false, false));
    let (me, open) = (me.clone(), path.clone());
    let row = loom_ui::focus::ring(div(), theme)
        .id(SharedString::from(format!("made-{id}")))
        .role(Role::Button)
        .aria_label(if there { format!("Open {name}, made {when}") } else { format!("{name}, made {when}, no longer there") })
        .tab_index(0)
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .px(px(4.))
        .rounded(px(4.))
        .when(there, |d| {
            d.cursor_pointer().hover(|d| d.bg(theme.fg.opacity(0.06))).on_click(move |_, _, cx| {
                if is_dir {
                    cx.open_with_system(&open);
                } else {
                    me.update(cx, |_, cx| cx.emit(OpenFile(open.clone()))).ok();
                }
            })
        })
        .child(div().text_size(px(13.)).truncate().text_color(if there { theme.fg } else { theme.quiet }).when(!there, |d| d.line_through()).child(name))
        .child(div().text_size(px(11.)).truncate().text_color(theme.quiet).child(format!("{} · {when}", folder.display())));
    div()
        .id(SharedString::from(format!("made-row-{id}")))
        .role(Role::ListItem)
        .flex()
        .items_center()
        .gap(px(6.))
        .child(row)
        .when(folder_there, |d| d.child(loom_ui::button::small(SharedString::from(format!("made-folder-{id}")), "Folder", theme, move |_, cx| cx.open_with_system(&folder)).aria_label("Open its folder in the file manager")))
        .into_any_element()
}

fn quiet(text: &str, theme: &Theme) -> impl IntoElement + use<> {
    div().text_size(px(12.)).text_color(theme.quiet).child(text.to_owned())
}

fn status_colour(status: Status, theme: &Theme) -> Hsla {
    match status {
        Status::Working | Status::Starting => theme.accent,
        Status::Blocked => theme.wait,
        Status::Failed => theme.err,
        Status::Idle => theme.ok,
        Status::Suspended => theme.quiet,
    }
}

/// A step's mark and its colour.
fn mark(status: &str, theme: &Theme) -> (&'static str, Hsla) {
    match status {
        "done" => ("✓", theme.ok),
        "doing" => ("●", theme.accent),
        "blocked" => ("!", theme.err),
        "skipped" => ("–", theme.quiet),
        _ => ("○", theme.quiet),
    }
}

/// Whether a todo has a step (or a step's step) being done.
fn doing(todo: &Value) -> bool {
    todo["steps"].as_array().into_iter().flatten().any(|s| s["status"] == "doing" || s["steps"].as_array().into_iter().flatten().any(|s| s["status"] == "doing"))
}

/// A step's time, in a line: how long it takes and whose time, how long it has run (a doing
/// step), and its job's progress ("~10 min · running 4 min · build 494/866").
fn step_time(s: &Value, now: u64, progress: &dyn Fn(&str) -> Option<String>) -> String {
    let mut said = Vec::new();
    let eta = s["eta"].as_str().unwrap_or_default();
    match (eta.is_empty(), s["who"] == "user") {
        (false, true) => said.push(format!("{eta} of your time")),
        (false, false) => said.push(eta.to_owned()),
        (true, true) => said.push("your time".to_owned()),
        (true, false) => {}
    }
    if let Some(started) = s["started"].as_u64().filter(|_| s["status"] == "doing") {
        let ran = now.saturating_sub(started);
        said.push(match ran {
            r if r < 60 => "started just now".to_owned(),
            r if r < 3600 => format!("running {} min", r / 60),
            r => format!("running {}", loom_core::paths::elapsed(r)),
        });
    }
    let job = s["job"].as_str().unwrap_or_default();
    if !job.is_empty() && s["status"] == "doing" {
        said.push(match progress(job) {
            Some(p) => format!("{job} {p}"),
            None => format!("job {job}"),
        });
    }
    said.join(" · ")
}

/// What the cards need beyond the todo: the time now, the jobs' progress, where the pictures
/// are, and the widget (a picture clicked goes through it).
struct Look<'a> {
    now: u64,
    progress: &'a HashMap<(u32, String), String>,
    pictures: &'a Path,
    me: gpui::WeakEntity<Todos>,
}

/// A step's evidence: its numbers as chips, its pictures as thumbnails (a click opens one in
/// loom's viewer); None without any.
fn evidence(s: &Value, place: &str, look: &Look, theme: &Theme) -> Option<gpui::Div> {
    let numbers = s["evidence"]["numbers"].as_object().filter(|n| !n.is_empty());
    let images: Vec<&str> = s["evidence"]["images"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if numbers.is_none() && images.is_empty() {
        return None;
    }
    let chips = numbers.into_iter().flatten().map(|(label, value)| {
        div()
            .flex()
            .gap(px(4.))
            .px(px(6.))
            .py(px(1.))
            .rounded(px(4.))
            .bg(theme.fg.opacity(0.06))
            .text_size(px(11.))
            .child(div().text_color(theme.quiet).child(label.clone()))
            .child(div().text_color(theme.fg).child(value.as_str().unwrap_or_default().to_owned()))
    });
    let title = s["title"].as_str().unwrap_or_default().to_owned();
    let count = images.len();
    let thumbs = images.into_iter().enumerate().map(|(i, name)| {
        let path = look.pictures.join(name);
        let me = look.me.clone();
        let open = path.clone();
        loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("evidence-{place}-{i}")))
            .role(Role::Button)
            .aria_label(format!("Open picture {} of {count} for {title}", i + 1))
            .tab_index(0)
            .w(px(72.))
            .h(px(48.))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(theme.fg.opacity(0.06))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                // (not the card's click: that folds it)
                cx.stop_propagation();
                me.update(cx, |_, cx| cx.emit(OpenFile(open.clone()))).ok();
            })
            .child(gpui::img(path).size_full().object_fit(gpui::ObjectFit::Cover))
    });
    Some(div().flex().flex_wrap().gap(px(4.)).pt(px(2.)).children(chips).children(thumbs))
}

/// One agent's card: its title and progress, goal, now, what blocks it, and its steps
/// (`open`: every step; else the next two to come).
fn card(a: &SideAgent, todo: &Value, open: bool, focused: bool, theme: &Theme, look: &Look) -> gpui::Stateful<gpui::Div> {
    let progress = |job: &str| look.progress.get(&(a.id, job.to_owned())).cloned();
    let text = |field: &str| todo[field].as_str().unwrap_or_default().to_owned();
    let steps = todo["steps"].as_array().cloned().unwrap_or_default();
    let done = steps.iter().filter(|s| matches!(s["status"].as_str(), Some("done" | "skipped"))).count();
    let share = if steps.is_empty() { 0. } else { done as f32 / steps.len() as f32 };
    let (goal, now, blocked) = (text("goal"), text("now"), text("blocked"));
    let step_row = |s: &Value, place: String, inner: bool| {
        let status = s["status"].as_str().unwrap_or("todo");
        let (glyph, colour) = mark(status, theme);
        let note = s["note"].as_str().unwrap_or_default().to_owned();
        let time = step_time(s, look.now, &progress);
        div()
            .flex()
            .gap(px(8.))
            .when(inner, |d| d.pl(px(18.)))
            .text_size(px(12.))
            .child(div().w(px(10.)).flex_shrink_0().text_color(colour).child(glyph))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(div().text_color(if status == "doing" { theme.fg } else if matches!(status, "done" | "skipped") { theme.quiet } else { theme.fg.opacity(0.85) }).when(status == "skipped", |d| d.line_through()).child(s["title"].as_str().unwrap_or_default().to_owned()))
                    .when(!time.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(if status == "doing" { theme.accent } else { theme.quiet }).child(time)))
                    .when(!note.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(note)))
                    .children(evidence(s, &format!("{}-{place}", a.id), look, theme)),
            )
    };
    let mut body = div().flex().flex_col().gap(px(4.));
    if open {
        for (i, s) in steps.iter().enumerate() {
            body = body.child(step_row(s, format!("{}", i + 1), false));
            for (j, inner) in s["steps"].as_array().into_iter().flatten().enumerate() {
                body = body.child(step_row(inner, format!("{}.{}", i + 1, j + 1), true));
            }
        }
    } else {
        let next: Vec<&str> = steps.iter().filter(|s| matches!(s["status"].as_str(), Some("todo" | "blocked"))).filter_map(|s| s["title"].as_str()).take(2).collect();
        if !next.is_empty() {
            body = body.child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("Next: {}", next.join(" · "))));
        }
    }
    div()
        .id(SharedString::from(format!("todo-{}", a.id)))
        .role(Role::Button)
        .aria_label(format!("{}, {done} of {} steps done{}", a.title, steps.len(), if now.is_empty() { String::new() } else { format!(", now: {now}") }))
        .aria_expanded(open)
        .tab_index(0)
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(if focused { theme.fg.opacity(0.06) } else { theme.fg.opacity(0.035) })
        .cursor_pointer()
        .hover(|s| s.bg(theme.fg.opacity(0.08)))
        .focus_visible(|s| s.border_color(theme.accent.opacity(0.7)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(status_colour(a.status, theme)))
                .child(div().flex_1().min_w_0().truncate().text_color(theme.fg).child(a.title.clone()))
                .child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("{done}/{}", steps.len()))),
        )
        .child(div().h(px(3.)).w_full().rounded_full().bg(theme.fg.opacity(0.08)).child(div().h_full().rounded_full().bg(theme.ok).w(gpui::relative(share))))
        .when(!goal.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.fg.opacity(0.85)).child(goal)))
        .when(!now.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.accent).child(format!("▸ {now}"))))
        .when(!blocked.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.wait).child(format!("Blocked: {blocked}"))))
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_step_says_its_time_whose_and_its_job() {
        let none = |_: &str| None;
        let built = |job: &str| (job == "build").then(|| "494/866".to_owned());
        assert_eq!(step_time(&json!({ "status": "todo", "eta": "~10 min", "who": "agent" }), 1000, &none), "~10 min");
        assert_eq!(step_time(&json!({ "status": "todo", "eta": "~1 min", "who": "user" }), 1000, &none), "~1 min of your time");
        let doing = json!({ "status": "doing", "eta": "~10 min", "started": 1000 - 240, "job": "build" });
        assert_eq!(step_time(&doing, 1000, &built), "~10 min · running 4 min · build 494/866");
        assert_eq!(step_time(&doing, 1000, &none), "~10 min · running 4 min · job build");
        assert_eq!(step_time(&json!({ "status": "done", "started": 1, "job": "build" }), 1000, &built), "", "a finished step says nothing of it");
    }
}
