//! The Todo widget: each agent of the project in front, where it is in its work (the todo it
//! keeps with its loom tools, `todo/<agent>`): its goal, what it does now, what stops it, its
//! steps done and to come. Read at a glance, without its conversation, as several work at once.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{Context, Hsla, Role, SharedString, Task, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::window::feed::{Feed, SideAgent};
use loom_ui::theme::Theme;
use serde_json::Value;

pub struct Todos {
    agents: Option<Feed>,
    /// Each agent's todo, by its id: followed while it is in the project in front.
    feeds: HashMap<u32, Feed>,
    project: Option<PathBuf>,
    focused: Option<u32>,
    /// The other agents' cards opened to their every step (the focused one's always is).
    open: HashSet<u32>,
    wake: async_channel::Sender<()>,
    _follow: Task<()>,
}

impl Todos {
    pub fn new(cx: &mut Context<Self>) -> Todos {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let agents_wake = wake.clone();
        let agents = Feed::new("agents", move || {
            let _ = agents_wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |t, cx| t.update(cx)).is_err() {
                    break;
                }
            }
        });
        Todos { agents, feeds: HashMap::new(), project: None, focused: None, open: HashSet::new(), wake, _follow: follow }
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
        if let Some(f) = &self.agents {
            changed |= f.update() != Changed::Nothing;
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
        let agents = self.mine();
        let (with, without): (Vec<_>, Vec<_>) = agents.into_iter().map(|a| (self.todo_of(a.id), a)).partition(|(t, _)| t.is_some());
        let cards: Vec<_> = with
            .into_iter()
            .filter_map(|(todo, a)| {
                let todo = todo?;
                let open = Some(a.id) == self.focused || self.open.contains(&a.id);
                let id = a.id;
                Some(card(&a, &todo, open, Some(a.id) == self.focused, &theme).on_click(cx.listener(move |t, _, _, cx| {
                    if !t.open.remove(&id) {
                        t.open.insert(id);
                    }
                    cx.notify();
                })))
            })
            .collect();
        let empty = cards.is_empty();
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
            .when(self.project.is_none(), |d| d.child(quiet("Open an agent: its project's todos show here.", &theme)))
            .when(self.project.is_some() && empty, |d| d.child(quiet("No agent here keeps a todo yet. Agents start one for any task of more than a few steps.", &theme)))
            .children(cards)
            .when(!without.is_empty() && !empty, |d| {
                let names: Vec<String> = without.iter().map(|(_, a)| a.title.clone()).collect();
                d.child(quiet(&format!("No todo: {}", names.join(", ")), &theme))
            })
    }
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

/// One agent's card: its title and progress, goal, now, what blocks it, and its steps
/// (`open`: every step; else the next two to come).
fn card(a: &SideAgent, todo: &Value, open: bool, focused: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    let text = |field: &str| todo[field].as_str().unwrap_or_default().to_owned();
    let steps = todo["steps"].as_array().cloned().unwrap_or_default();
    let done = steps.iter().filter(|s| matches!(s["status"].as_str(), Some("done" | "skipped"))).count();
    let share = if steps.is_empty() { 0. } else { done as f32 / steps.len() as f32 };
    let (goal, now, blocked) = (text("goal"), text("now"), text("blocked"));
    let step_row = |s: &Value, inner: bool| {
        let status = s["status"].as_str().unwrap_or("todo");
        let (glyph, colour) = mark(status, theme);
        let note = s["note"].as_str().unwrap_or_default().to_owned();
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
                    .when(!note.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(theme.quiet).child(note))),
            )
    };
    let mut body = div().flex().flex_col().gap(px(4.));
    if open {
        for s in &steps {
            body = body.child(step_row(s, false));
            for inner in s["steps"].as_array().into_iter().flatten() {
                body = body.child(step_row(inner, true));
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
