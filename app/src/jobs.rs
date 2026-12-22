//! The focused project's jobs: cards in the right panel (each its command and its output's
//! last lines), one pinned under the chat with its whole terminal, read-only, drawn from the
//! screen loomd keeps (`job/<id>`); a job that ends while the window is elsewhere says so in a
//! desktop notification.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    App, Context, Entity, FontWeight, Hsla, KeyBinding, Role, SharedString, SystemNotification,
    Task, Window, actions, div, prelude::*, px,
};
use loom_core::api::{Body, Op, wire};
use loom_core::window::conn::{self, Sub};
use loom_core::window::feed::Feed;
use loom_ui::fonts;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(jobs, [RunCommand, PeekNewest, ClearFinished, CancelCommand]);

/// The tray's keys.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-j", RunCommand, Some("Agents")),
        KeyBinding::new("ctrl-shift-j", PeekNewest, Some("Agents")),
        KeyBinding::new("ctrl-shift-x", ClearFinished, Some("Agents")),
        KeyBinding::new("escape", CancelCommand, Some("Command")),
    ]);
}

/// A job's terminal, followed while the job is the project's.
struct Screen {
    sub: Sub,
    parser: vt100::Parser,
    /// The byte of its output stream the parser is at.
    offset: u64,
    /// Its last lines as its card shows them, kept as bytes come (not made per frame).
    tail: Vec<String>,
    /// How many times bytes came (the screen changed), and its whole screen's lines as of
    /// `lines_at` (made for the dock under the chat when it is drawn after a change).
    drawn: u64,
    lines: std::rc::Rc<Vec<String>>,
    lines_at: u64,
}

/// The tray asks for the project's browser to be shown (an agent asking the user to look at
/// it): the browser's port. (The user opens it from the globe on the right strip.)
pub struct OpenBrowser(pub u16);

impl gpui::EventEmitter<OpenBrowser> for Tray {}

pub struct Tray {
    jobs: Option<Feed>,
    /// The projects' browsers that run (`browsers`), and how many times each asked to be seen.
    browsers: Option<Feed>,
    shown: HashMap<String, u64>,
    project: Option<PathBuf>,
    project_name: String,
    /// Each of the project's jobs' terminal, by the job's id.
    screens: HashMap<String, Screen>,
    /// The project's jobs, oldest first: kept as the feed changes, not cloned per frame.
    mine: Vec<Value>,
    /// Each job's status as last seen (an exit is noticed once).
    seen: HashMap<String, String>,
    /// Ctrl+J: the command being typed.
    command: Option<Entity<Input>>,
    /// Where the focus goes back to once the command is run or dropped (the shell's).
    return_focus: Option<gpui::FocusHandle>,
    wake: async_channel::Sender<()>,
    /// The job whose whole output shows under the chat (its card clicked).
    pinned: Option<String>,
    /// Its output's scroll, kept at the last row written until the user scrolls up.
    pin_scroll: gpui::UniformListScrollHandle,
    pin_follows: bool,
    /// A job chip's right-click menu, and where.
    menu: loom_ui::menu::Open,
    /// While a job of the project runs: the panel redrawn each second (its running time).
    ticking: Option<Task<()>>,
    /// The Jobs panel's own view (set by the window): the tick notifies it alone, not the
    /// tray's observers (the Widgets panel, the window's job count), which a tick changes
    /// nothing for. GPUI still draws the views around the panel again (a view's notify dirties
    /// its ancestors); other cached views are reused.
    pub panel_view: Option<gpui::EntityId>,
    /// The cards that have just come, and when (they fade in; the rest are drawn at once).
    arrived: HashMap<String, std::time::Instant>,
    _follow: Task<()>,
}

impl Tray {
    pub fn new(cx: &mut Context<Self>) -> Tray {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let jobs = follow_jobs(&wake);
        let browsers_wake = wake.clone();
        let browsers = Feed::new("browsers", move || {
            let _ = browsers_wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |tray, cx| tray.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut tray = Tray { jobs, browsers, shown: HashMap::new(), project: None, project_name: String::new(), screens: HashMap::new(), seen: HashMap::new(), command: None, return_focus: None, wake, pinned: None, pin_scroll: gpui::UniformListScrollHandle::new(), pin_follows: true, menu: None, mine: Vec::new(), ticking: None, panel_view: None, arrived: HashMap::new(), _follow: follow };
        tray.refresh(true, cx);
        tray
    }

    /// The focus goes back to `handle` after a command box closes.
    pub fn return_focus_to(&mut self, handle: gpui::FocusHandle) {
        self.return_focus = Some(handle);
    }

    /// The tray shows `project`'s jobs from now on.
    pub fn set_project(&mut self, project: Option<PathBuf>, name: String, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            self.project_name = name;
            self.screens.clear();
            self.pinned = None;
            // loomd makes `jobs` with a project's first tray: followed again now that one is
            // in front (followed before any project existed, it would stay empty).
            self.jobs = follow_jobs(&self.wake);
            self.refresh(true, cx);
        }
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        self.refresh(false, cx);
    }

    /// What came, taken in; redrawn only when what the tray shows changed (a job's output
    /// arriving while its card's last lines stay the same, or no card shows, wakes nothing).
    fn refresh(&mut self, anew: bool, cx: &mut Context<Self>) {
        let jobs_changed = self.jobs.as_ref().is_some_and(|j| j.update() != loom_core::window::feed::Changed::Nothing) || anew;
        let mut browsers_changed = false;
        if let Some(browsers) = &self.browsers {
            browsers_changed = browsers.update() != loom_core::window::feed::Changed::Nothing;
            // An agent asking the user to look at its browser (a login): shown at once.
            for b in browsers.items().iter() {
                let (id, n) = (b["id"].as_str().unwrap_or_default().to_owned(), b["shown"].as_u64().unwrap_or(0));
                let before = self.shown.insert(id.clone(), n);
                if before.is_some_and(|before| n > before) {
                    cx.emit(OpenBrowser(b["port"].as_u64().unwrap_or(0) as u16));
                }
            }
        }
        if jobs_changed {
            let old = std::mem::take(&mut self.mine);
            self.mine = match (&self.project, &self.jobs) {
                (Some(project), Some(jobs)) => {
                    let project = project.to_string_lossy();
                    jobs.items().iter().filter(|j| j["project_id"].as_str() == Some(project.as_ref())).cloned().collect()
                }
                _ => Vec::new(),
            };
            self.arrived.retain(|_, at| at.elapsed() < FRESH);
            if !anew {
                let at = std::time::Instant::now();
                self.arrived.extend(arrivals(&old, &self.mine, jiff_now()).into_iter().map(|id| (id, at)));
            }
            self.notice_exits(cx);
            self.follow_screens();
        }
        let screens_changed = self.draw_screens();
        if jobs_changed || browsers_changed || screens_changed {
            cx.notify();
        }
    }

    /// How many jobs the project has (the Jobs button's count).
    /// The project's jobs (the palette's list of them).
    pub fn jobs(&self) -> &[Value] {
        &self.mine
    }

    /// Where every project's running jobs run (a worktree there is in use).
    pub fn running_cwds(&self) -> Vec<PathBuf> {
        self.jobs.as_ref().map_or_else(Vec::new, |f| f.items().iter().filter(|j| j["status"] != "exited").filter_map(|j| j["cwd"].as_str().map(PathBuf::from)).collect())
    }

    /// Every project's jobs still running, by name (what quitting would stop).
    pub fn running_all(&self) -> Vec<String> {
        self.jobs.as_ref().map_or_else(Vec::new, |f| f.items().iter().filter(|j| j["status"] != "exited").map(|j| j["name"].as_str().unwrap_or("a job").to_owned()).collect())
    }

    /// Agent `agent`'s job `name`'s progress while it runs, as its last lines show it (cargo's
    /// 494/866, 45%).
    pub fn progress(&self, agent: u32, name: &str) -> Option<String> {
        let job = self.mine.iter().rev().find(|j| j["name"] == name && j["agent"].as_u64() == Some(u64::from(agent)) && j["status"] != "exited")?;
        loom_core::jobs::progress(&self.screens.get(job["id"].as_str()?)?.tail)
    }

    pub fn count(&self) -> usize {
        self.mine.len()
    }

    /// A job that has just exited, told by a desktop notification while no loom window is in
    /// front (and Settings allow it).
    fn notice_exits(&mut self, cx: &mut Context<Self>) {
        let all = self.jobs.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let first_look = self.seen.is_empty();
        for job in &all {
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            let status = job["status"].as_str().unwrap_or_default().to_owned();
            let was = self.seen.insert(id.clone(), status.clone());
            let ended = status == "exited" && was.as_deref().is_some_and(|w| w != "exited");
            if first_look || !ended || cx.active_window().is_some() || !loom_core::settings::get().notify_done {
                continue;
            }
            let name = job["name"].as_str().unwrap_or("A job");
            let how = match job["exit_code"].as_i64() {
                Some(0) => "finished".to_owned(),
                Some(code) => format!("failed (exit {code})"),
                None => "ended".to_owned(),
            };
            let project = job["project_id"].as_str().map(|p| PathBuf::from(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).unwrap_or_default();
            cx.show_system_notification(SystemNotification {
                tag: format!("job-{name}").into(),
                title: format!("{name} {how}").into(),
                body: format!("Job in {project}").into(),
                actions: Vec::new(),
            });
        }
        self.seen.retain(|id, _| all.iter().any(|j| j["id"].as_str() == Some(id.as_str())));
    }

    /// Every job of the project's terminal followed (from its first screen), the gone ones
    /// dropped.
    fn follow_screens(&mut self) {
        let ids: Vec<String> = self.mine.iter().filter_map(|j| j["id"].as_str().map(str::to_owned)).collect();
        self.screens.retain(|id, _| ids.contains(id));
        if self.pinned.as_ref().is_some_and(|p| !ids.contains(p)) {
            self.pinned = None;
        }
        for id in ids {
            if self.screens.contains_key(&id) {
                continue;
            }
            let wake = self.wake.clone();
            if let Some(sub) = conn::subscribe(&format!("job/{id}"), move || {
                let _ = wake.try_send(());
            }) {
                self.screens.insert(id, Screen { sub, parser: vt100::Parser::new(24, 100, 0), offset: 0, tail: Vec::new(), drawn: 0, lines: Default::default(), lines_at: u64::MAX });
            }
        }
    }

    /// Job `id`'s whole output shown under the chat, or hidden when it is the one shown.
    pub fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        self.pinned = if self.pinned.as_deref() == Some(id) { None } else { Some(id.to_owned()) };
        self.pin_follows = true;
        cx.notify();
    }

    /// Ctrl+Shift+X: the project's finished jobs out of the tray.
    pub fn clear_finished(&mut self) {
        for job in self.mine.iter().filter(|j| j["status"] == "exited") {
            conn::command("loom window", "remove_job", json!({ "job": job["id"] }));
        }
    }

    /// Ctrl+J: a box to type a command in; Enter runs it in the project's tray.
    pub fn ask_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        let input = crate::field::new("Command to run", "A command to run in the tray, then Enter", cx);
        cx.subscribe_in(&input, window, move |tray, _, e: &InputEvent, window, cx| {
            let InputEvent::Submit(command) = e else { return };
            conn::command("loom window", "run_job", json!({ "project": project, "command": command.trim() }));
            tray.close_command(window, cx);
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.command = Some(input);
        cx.notify();
    }

    /// The command box closed, the focus back where it came from.
    fn close_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command = None;
        if let Some(handle) = &self.return_focus {
            handle.focus(window, cx);
        }
        cx.notify();
    }

    /// A job chip's right-click menu.
    fn job_menu(&mut self, job: Value, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let id = job["id"].as_str().unwrap_or_default().to_owned();
        let running = job["status"] != "exited";
        let command = job["command"].as_str().unwrap_or_default().to_owned();
        let output = self.screens.get(&id).map(|s| s.parser.screen().contents());
        let this = cx.entity().downgrade();
        let (show, again, stop, remove) = (id.clone(), id.clone(), id.clone(), id.clone());
        let pinned = self.pinned.as_deref() == Some(id.as_str());
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", job["name"].as_str().unwrap_or("The job")), window, cx)
                .item(if pinned { "Hide its output" } else { "Show its output under the chat" }, move |_, cx| {
                    this.update(cx, |t, cx| t.toggle_pin(&show, cx)).ok();
                })
                .item("Run again", move |_, _| conn::command("loom window", "restart_job", json!({ "job": again })))
                .item("Stop", move |_, _| conn::command("loom window", "stop_job", json!({ "job": stop })))
                .enabled_because(running, "It has already stopped")
                .section()
                .item("Copy the command", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone())));
            let menu = match output {
                Some(text) => menu.item("Copy its output", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))),
                None => menu,
            };
            menu.section()
                .item("Remove from the jobs", move |_, _| conn::command("loom window", "remove_job", json!({ "job": remove })))
                .enabled_because(!running, "Stop it first")
                .danger()
        });
        loom_ui::menu::show(self, |v| &mut v.menu, menu, at, window, cx, |v, window, cx| {
            // The keys go back where they were before the menu (the shell's, the chat's).
            if let Some(handle) = &v.return_focus {
                handle.focus(window, cx);
            }
        });
    }

    /// What came for each job's terminal, fed to it: a screen (it starts over), or the bytes it
    /// lacks; bytes past where it is mean some were missed, and a fresh screen is asked for.
    /// True if what shows changed: a card's last lines, or the pinned job's screen.
    fn draw_screens(&mut self) -> bool {
        let mut changed = false;
        for (id, peek) in self.screens.iter_mut() {
            if !draw(peek) {
                continue;
            }
            peek.drawn += 1;
            let tail = tail(peek.parser.screen(), TAIL);
            changed |= tail != peek.tail || self.pinned.as_ref() == Some(id);
            peek.tail = tail;
        }
        changed
    }
}

/// What came for `peek`'s terminal, fed to it; true if anything came.
fn draw(peek: &mut Screen) -> bool {
    let mut ops = Vec::new();
    for message in peek.sub.drain() {
        match message.body {
            Body::Page { items } => ops.extend(items.into_iter().map(Op::from_item)),
            Body::Changes { ops: changes } => ops.extend(changes),
            _ => {}
        }
    }
    let mut missed = false;
    let came = !ops.is_empty();
    for op in ops {
        match op {
            Op::Upsert { item } if item["id"] == "output" => {
                let rows = item["rows"].as_u64().unwrap_or(24).clamp(1, 500) as u16;
                let cols = item["cols"].as_u64().unwrap_or(100).clamp(1, 500) as u16;
                peek.parser = vt100::Parser::new(rows, cols, 0);
                peek.parser.process(&wire::bytes_of(item["screen"].as_str().unwrap_or_default()));
                peek.offset = item["offset"].as_u64().unwrap_or(0);
                missed = false;
            }
            Op::Bytes { offset, data, .. } if !missed => match wire::unseen(peek.offset, offset, &data) {
                Some(bytes) => {
                    peek.parser.process(&bytes);
                    peek.offset += bytes.len() as u64;
                }
                None => missed = true,
            },
            _ => {}
        }
    }
    if missed {
        peek.sub.resync();
    }
    came
}

/// loomd's `jobs`, waking the tray when it changes.
fn follow_jobs(wake: &async_channel::Sender<()>) -> Option<Feed> {
    let wake = wake.clone();
    Feed::new("jobs", move || {
        let _ = wake.try_send(());
    })
}

/// A job's status colour: running, finished well, failed.
fn status_color(job: &Value, theme: &Theme) -> Hsla {
    match (job["status"].as_str(), job["exit_code"].as_i64()) {
        (Some("exited"), Some(0)) => theme.ok,
        (Some("exited"), _) => theme.err,
        _ => theme.accent,
    }
}

/// How many of its output's last lines a job's card shows.
const TAIL: usize = 4;

/// The height of a row of the pinned job's output.
const PIN_ROW: f32 = 18.;

/// The last row of `lines` with something on it.
fn last_written(lines: &[String]) -> usize {
    lines.iter().rposition(|l| !l.trim_end().is_empty()).unwrap_or(0)
}

/// The last `n` rows of `screen` with something on them (a job card's glimpse of its output).
fn tail(screen: &vt100::Screen, n: usize) -> Vec<String> {
    let rows: Vec<String> = screen.rows(0, screen.size().1).map(|r| r.trim_end().to_owned()).filter(|r| !r.is_empty()).collect();
    rows[rows.len().saturating_sub(n)..].to_vec()
}

/// How long a card that has just come counts as new (its fade's time, and some).
const FRESH: std::time::Duration = std::time::Duration::from_secs(1);

/// The jobs in `new` not in `old` that started just now (`now`, Unix seconds): not the ones
/// a first load or a reopened panel finds already there.
fn arrivals(old: &[Value], new: &[Value], now: i64) -> Vec<String> {
    let had = |id: &str| old.iter().any(|j| j["id"].as_str() == Some(id));
    new.iter()
        .filter(|j| loom_core::api::seconds(&j["started"]).is_none_or(|s| now - s < 5))
        .filter_map(|j| j["id"].as_str().filter(|id| !had(id)).map(str::to_owned))
        .collect()
}

/// A small text button of a job's (Stop, Restart…).
/// Now, in Unix seconds.
fn jiff_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// How long something took: "45s", "3m 12s", "1h 04m".
fn took(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// A job's state with its times, at `now`: "running 3m 12s"; "finished 14:32 · took 2m 05s";
/// "failed (exit 1) 14:32 · took 5s" (what is known of a run older than loomd's start: less).
fn timing(job: &Value, now: i64) -> String {
    let at = |key: &str| loom_core::api::seconds(&job[key]);
    let (started, ended) = (at("started"), at("ended"));
    match job["status"].as_str().unwrap_or_default() {
        // Behind a lock (a shared build's): it hasn't started, though its process runs.
        "running" if job["queued"] == true => started.map_or_else(|| loom_core::jobs::QUEUED.to_owned(), |s| format!("{} {}", loom_core::jobs::QUEUED, took(now - s))),
        "running" => started.map_or_else(|| "running".to_owned(), |s| format!("running {}", took(now - s))),
        "exited" => {
            let how = match job["exit_code"].as_i64() {
                Some(0) => "finished".to_owned(),
                Some(code) => format!("failed (exit {code})"),
                None => "stopped".to_owned(),
            };
            let when = ended.map(|e| format!(" {}", loom_core::hub::when(e.max(0) as u64))).unwrap_or_default();
            let length = started.zip(ended).map(|(s, e)| format!(" · took {}", took(e - s))).unwrap_or_default();
            format!("{how}{when}{length}")
        }
        other => other.to_owned(),
    }
}

fn job_button(label: &'static str, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div().id(label).role(Role::Button).aria_label(label).tab_index(0).px(px(8.)).rounded(px(6.)).cursor_pointer().text_color(theme.quiet).hover(|s| s.text_color(theme.fg).bg(theme.hover())).active(|s| s.bg(theme.pressed())).child(label)
}

impl Tray {
    /// The right panel's Jobs: the command box (Ctrl+J), then each job's card, its command and
    /// its output's last lines; a click on one shows its whole output under the chat.
    pub fn panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        // A running job's time goes on: redrawn each second while one runs, not after.
        let running = self.mine.iter().any(|j| j["status"] == "running");
        if running && self.ticking.is_none() {
            self.ticking = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                    let go_on = this.update(cx, |t, cx| {
                        match t.panel_view {
                            // Only the panel shows the time: the tray's observers aren't told.
                            Some(panel) => App::notify(cx, panel),
                            None => cx.notify(),
                        }
                        t.mine.iter().any(|j| j["status"] == "running")
                    });
                    if !matches!(go_on, Ok(true)) {
                        break;
                    }
                }
                this.update(cx, |t, _| t.ticking = None).ok();
            }));
        }
        let now = jiff_now();
        let jobs = &self.mine;
        let mono = fonts::font(fonts::MONO, FontWeight::NORMAL);
        let cards = jobs.iter().map(|job| {
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            let name: SharedString = job["name"].as_str().unwrap_or("job").to_owned().into();
            let status = timing(job, now);
            let shown = self.pinned.as_deref() == Some(id.as_str());
            let mut lines = self.screens.get(&id).map(|s| s.tail.clone()).unwrap_or_default();
            // While it runs, room for all of them: the cards below don't move as they come.
            if job["status"] == "running" && lines.len() < TAIL {
                lines.resize(TAIL, "\u{a0}".to_owned());
            }
            let (click, for_menu) = (id.clone(), job.clone());
            // (on the shown card's selected tint, quiet falls under 4.5:1 in light themes)
            let aside = if shown { theme.on_selected_quiet() } else { theme.quiet };
            let card = div()
                .id(SharedString::from(format!("job-{id}")))
                .role(Role::Button)
                .aria_label(format!("{name}, {status}"))
                .aria_expanded(shown)
                .tab_index(0)
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::transparent_black())
                // Fills, not outlines: the one shown under the chat selected.
                .bg(if shown { theme.selected() } else { theme.fg.opacity(0.04) })
                .cursor_pointer()
                .when(!shown, |d| d.hover(|s| s.bg(theme.hover())))
                .active(|s| s.bg(theme.pressed()))
                .focus_visible(|s| s.border_color(theme.ring()))
                .on_click(cx.listener(move |tray, _, _, cx| tray.toggle_pin(&click, cx)))
                .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |tray, e: &gpui::MouseDownEvent, window, cx| tray.job_menu(for_menu.clone(), e.position, window, cx)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().size(px(7.)).rounded_full().bg(status_color(job, &theme)))
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
                        .child(div().text_size(px(12.)).font(fonts::digits(FontWeight::NORMAL)).text_color(aside).child(status)),
                )
                .child(div().font(mono.clone()).text_size(px(12.)).truncate().text_color(theme.fg.opacity(0.85)).child(format!("$ {}", job["command"].as_str().unwrap_or_default().replace('\n', " "))))
                .when(!lines.is_empty(), |d| {
                    d.child(div().flex().flex_col().font(mono.clone()).text_size(px(12.)).text_color(aside).children(lines.into_iter().map(|l| div().truncate().child(l))))
                });
            // A job's card fades in as it joins (only then: not again as the panel reopens).
            if self.arrived.get(&id).is_some_and(|at| at.elapsed() < FRESH) {
                loom_ui::motion::fade_in(card, SharedString::from(format!("job-in-{id}")), 180).into_any_element()
            } else {
                card.into_any_element()
            }
        }).collect::<Vec<_>>();
        let command = self.command.clone().map(|input| div().key_context("Command").child(input));
        let empty = jobs.is_empty() && command.is_none();
        div()
            .id("jobs-panel")
            .role(Role::Region)
            .aria_label("Jobs")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .overflow_y_scroll()
            .on_action(cx.listener(|t, _: &CancelCommand, window, cx| t.close_command(window, cx)))
            .child(div().flex().items_center().child(div().flex_1().font_weight(FontWeight::MEDIUM).child("Jobs")).child(div().text_size(px(12.)).text_color(theme.quiet).child("Ctrl+J runs a command")))
            .children(command)
            .when(empty, |d| d.child(div().text_size(px(13.)).text_color(theme.quiet).child("No jobs in this project yet.")))
            .children(cards)
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
    }
}

impl Render for Tray {
    /// Under the chat: the pinned job's whole output, when one is.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        // The pinned screen's lines, made again only after its bytes changed it.
        if let Some(screen) = self.pinned.as_ref().and_then(|id| self.screens.get_mut(id))
            && screen.lines_at != screen.drawn
        {
            let cols = screen.parser.screen().size().1;
            screen.lines = std::rc::Rc::new(screen.parser.screen().rows(0, cols).collect());
            screen.lines_at = screen.drawn;
        }
        // At the end of what is written, not of the screen (its rows below are blank).
        if self.pin_follows
            && let Some(screen) = self.pinned.as_ref().and_then(|id| self.screens.get(id))
        {
            self.pin_scroll.scroll_to_item_strict(last_written(&screen.lines), gpui::ScrollStrategy::Bottom);
        }
        let jobs = &self.mine;
        let shown = self.pinned.as_ref().and_then(|id| Some((jobs.iter().find(|j| j["id"].as_str() == Some(id.as_str()))?.clone(), self.screens.get(id)?)));
        let dock = shown.map(|(job, screen)| {
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            let (stop, restart, remove) = (id.clone(), id.clone(), id.clone());
            let running = job["status"] != "exited";
            div()
                .mt(px(8.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(8.))
                // Work, as the chat: its colour and its corners.
                .rounded(px(12.))
                .bg(theme.pane)
                .shadow_md()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().flex_1().font_weight(FontWeight::MEDIUM).truncate().child(format!("{} · {}", job["name"].as_str().unwrap_or("job"), job["command"].as_str().unwrap_or_default().replace('\n', " "))))
                        .when(running, |d| d.child(job_button("Stop", &theme).on_click(move |_, _, _| conn::command("loom window", "stop_job", json!({ "job": stop })))))
                        .child(job_button("Restart", &theme).on_click(move |_, _, _| conn::command("loom window", "restart_job", json!({ "job": restart }))))
                        .when(!running, |d| d.child(job_button("Remove", &theme).on_click(move |_, _, _| conn::command("loom window", "remove_job", json!({ "job": remove })))))
                        .child(job_button("Close", &theme).on_click(cx.listener(move |tray, _, _, cx| tray.toggle_pin(&id, cx)))),
                )
                .child(
                    div()
                        .id("terminal")
                        .role(Role::Terminal)
                        .aria_label("Job output")
                        .h(px(220.))
                        .px(px(12.))
                        .py(px(8.))
                        .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
                        .text_size(px(13.))
                        // Scrolled up, it stays there; back at the end, it follows again.
                        .on_scroll(cx.listener(|t, _, _, _| {
                            let base = t.pin_scroll.0.borrow().base_handle.clone();
                            let bottom = base.bounds().size.height - base.offset().y;
                            let last = t.pinned.as_ref().and_then(|id| t.screens.get(id)).map_or(0, |s| last_written(&s.lines));
                            t.pin_follows = bottom >= px(PIN_ROW * (last + 1) as f32 - 1.);
                        }))
                        // Only the rows in view are drawn (a screen is up to 500).
                        .child({
                            let lines = screen.lines.clone();
                            gpui::uniform_list("job-lines", lines.len(), move |range, _, _| range.map(|i| div().h(px(PIN_ROW)).whitespace_nowrap().child(lines[i].clone())).collect()).track_scroll(&self.pin_scroll).size_full()
                        }),
                )
        });
        div().id("tray").flex_shrink_0().flex().flex_col().children(dock)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_jobs_just_started_count_as_arrived() {
        let t = |s: i64| loom_core::api::time(s);
        let job = |id: &str, started: i64| serde_json::json!({ "id": id, "started": t(started) });
        let old = [job("a", 900)];
        let new = [job("a", 900), job("b", 998), job("c", 100)];
        assert_eq!(super::arrivals(&old, &new, 1000), ["b"]);
        assert!(super::arrivals(&new, &new, 1000).is_empty());
    }

    #[test]
    fn a_job_says_how_long_it_runs_and_ran() {
        use super::{timing, took};
        assert_eq!((took(45), took(192), took(3840)), ("45s".into(), "3m 12s".into(), "1h 04m".into()));
        let t = |s: i64| loom_core::api::time(s);
        let running = serde_json::json!({ "status": "running", "started": t(1000) });
        assert_eq!(timing(&running, 1192), "running 3m 12s");
        assert_eq!(timing(&serde_json::json!({ "status": "running", "queued": true, "started": t(1000) }), 1192), "queued: waiting for a lock 3m 12s");
        let done = serde_json::json!({ "status": "exited", "exit_code": 0, "started": t(1000), "ended": t(1125) });
        let said = timing(&done, 2000);
        assert!(said.starts_with("finished ") && said.ends_with(" · took 2m 05s"), "{said}");
        let failed = serde_json::json!({ "status": "exited", "exit_code": 1, "started": t(1000), "ended": t(1005) });
        assert!(timing(&failed, 2000).starts_with("failed (exit 1) "));
        assert_eq!(timing(&serde_json::json!({ "status": "running" }), 5), "running", "a run older than loomd's start");
    }

    #[test]
    fn the_output_ends_at_its_last_written_row() {
        let lines = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(super::last_written(&lines(&["$ make", "", "done ", "   ", ""])), 2);
        assert_eq!((super::last_written(&lines(&["", ""])), super::last_written(&[])), (0, 0));
    }

    #[test]
    fn a_card_shows_the_last_rows_with_something_on_them() {
        let mut parser = vt100::Parser::new(6, 20, 0);
        parser.process(b"one\r\ntwo\r\n\r\nthree\r\nfour  ");
        assert_eq!(super::tail(parser.screen(), 3), ["two", "three", "four"]);
        assert_eq!(super::tail(parser.screen(), 9).len(), 4);
    }
}
