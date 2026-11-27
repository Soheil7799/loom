//! The job tray under the chat: the focused project's jobs as chips; one peeked at shows its
//! terminal, read-only, drawn from the screen loomd keeps (`job/<id>`); a job that ends while
//! the window is elsewhere says so in a desktop notification, as the GTK window's does.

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
use loom_ui::text_input::{Submit, TextInput};
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(jobs, [RunCommand, PeekNewest, ClearFinished, CancelCommand]);

/// The tray's keys, as the GTK window's.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-j", RunCommand, Some("Agents")),
        KeyBinding::new("ctrl-shift-j", PeekNewest, Some("Agents")),
        KeyBinding::new("ctrl-shift-x", ClearFinished, Some("Agents")),
        KeyBinding::new("escape", CancelCommand, Some("Command")),
    ]);
}

/// A job's terminal, followed while it is peeked at.
struct Peek {
    id: String,
    sub: Sub,
    parser: vt100::Parser,
    /// The byte of its output stream the parser is at.
    offset: u64,
}

/// The tray asks for the project's browser to be shown (a click on its chip, or an agent
/// asking the user to look at it): the browser's port.
pub struct OpenBrowser(pub u16);

impl gpui::EventEmitter<OpenBrowser> for Tray {}

pub struct Tray {
    jobs: Option<Feed>,
    /// The projects' browsers that run (`browsers`), and how many times each asked to be seen.
    browsers: Option<Feed>,
    shown: HashMap<String, u64>,
    project: Option<PathBuf>,
    project_name: String,
    peek: Option<Peek>,
    /// Each job's status as last seen (an exit is noticed once).
    seen: HashMap<String, String>,
    /// Ctrl+J: the command being typed.
    command: Option<Entity<TextInput>>,
    /// Where the focus goes back to once the command is run or dropped (the shell's).
    return_focus: Option<gpui::FocusHandle>,
    wake: async_channel::Sender<()>,
    /// Where the peeked job's chip was clicked (its output floats up from there).
    peek_at: Option<gpui::Point<gpui::Pixels>>,
    /// The peeked job docked above the tray (it pushes the chat up), not floating over it.
    pinned: bool,
    /// A job chip's right-click menu, and where.
    menu: Option<(Entity<loom_ui::menu::Menu>, gpui::Point<gpui::Pixels>)>,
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
        let mut tray = Tray { jobs, browsers, shown: HashMap::new(), project: None, project_name: String::new(), peek: None, seen: HashMap::new(), command: None, return_focus: None, wake, peek_at: None, pinned: false, menu: None, _follow: follow };
        tray.update(cx);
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
            self.peek = None;
            // loomd makes `jobs` with a project's first tray: followed again now that one is
            // in front (followed before any project existed, it would stay empty).
            self.jobs = follow_jobs(&self.wake);
            self.update(cx);
        }
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        if let Some(jobs) = &self.jobs {
            jobs.update();
        }
        if let Some(browsers) = &self.browsers {
            browsers.update();
            // An agent asking the user to look at its browser (a login): shown at once.
            for b in browsers.items().iter() {
                let (id, n) = (b["id"].as_str().unwrap_or_default().to_owned(), b["shown"].as_u64().unwrap_or(0));
                let before = self.shown.insert(id.clone(), n);
                if before.is_some_and(|before| n > before) {
                    cx.emit(OpenBrowser(b["port"].as_u64().unwrap_or(0) as u16));
                }
            }
        }
        self.notice_exits(cx);
        self.draw_peek();
        cx.notify();
    }

    /// Every job, oldest first.
    fn all(&self) -> Vec<Value> {
        self.jobs.as_ref().map(|f| f.items().clone()).unwrap_or_default()
    }

    /// The focused project's jobs.
    fn mine(&self) -> Vec<Value> {
        let Some(project) = &self.project else { return Vec::new() };
        let project = project.to_string_lossy();
        self.all().into_iter().filter(|j| j["project_id"].as_str() == Some(project.as_ref())).collect()
    }

    /// A job that has just exited, told by a desktop notification while no loom window is in
    /// front (and Settings allow it).
    fn notice_exits(&mut self, cx: &mut Context<Self>) {
        let all = self.all();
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

    /// Peeks at job `id` (or stops peeking when it is the one shown).
    pub fn toggle_peek(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.peek.as_ref().is_some_and(|p| p.id == id) {
            self.peek = None;
            self.pinned = false;
            return cx.notify();
        }
        let wake = self.wake.clone();
        let Some(sub) = conn::subscribe(&format!("job/{id}"), move || {
            let _ = wake.try_send(());
        }) else {
            return;
        };
        self.peek = Some(Peek { id: id.to_owned(), sub, parser: vt100::Parser::new(24, 100, 0), offset: 0 });
        self.draw_peek();
        cx.notify();
    }

    /// Ctrl+Shift+J: the newest job of the project, peeked at.
    pub fn peek_newest(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.mine().last().and_then(|j| j["id"].as_str().map(str::to_owned)) {
            if self.peek.as_ref().is_some_and(|p| p.id == id) {
                return;
            }
            self.toggle_peek(&id, cx);
        }
    }

    /// Job `id`'s output docked above the tray, or floating again (its peek, as GTK's pin).
    pub fn set_pinned(&mut self, id: &str, pin: bool, cx: &mut Context<Self>) {
        if self.peek.as_ref().is_none_or(|p| p.id != id) {
            self.toggle_peek(id, cx);
        }
        self.pinned = pin;
        cx.notify();
    }

    /// Ctrl+Shift+X: the project's finished jobs out of the tray.
    pub fn clear_finished(&mut self) {
        for job in self.mine().iter().filter(|j| j["status"] == "exited") {
            conn::command("loom window", "remove_job", json!({ "job": job["id"] }));
        }
    }

    /// Ctrl+J: a box to type a command in; Enter runs it in the project's tray.
    pub fn ask_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        let input = cx.new(|cx| TextInput::new("Command to run", "A command to run in the tray, then Enter", cx));
        cx.subscribe_in(&input, window, move |tray, _, Submit(command), window, cx| {
            conn::command("loom window", "run_job", json!({ "project": project, "command": command.trim() }));
            tray.close_command(window, cx);
        })
        .detach();
        let focus = input.read(cx).focus_handle.clone();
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

    /// A job chip's right-click menu, as the GTK tray's.
    fn job_menu(&mut self, job: Value, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let id = job["id"].as_str().unwrap_or_default().to_owned();
        let running = job["status"] != "exited";
        let command = job["command"].as_str().unwrap_or_default().to_owned();
        let output = self.peek.as_ref().filter(|p| p.id == id).map(|p| p.parser.screen().contents());
        let this = cx.entity().downgrade();
        let (show, again, stop, remove, pin) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let pinned = self.pinned && self.peek.as_ref().is_some_and(|p| p.id == id);
        let pin_this = cx.entity().downgrade();
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", job["name"].as_str().unwrap_or("The job")), window, cx)
                .item("Show its output", move |_, cx| {
                    this.update(cx, |t, cx| t.toggle_peek(&show, cx)).ok();
                })
                .item(if pinned { "Unpin from above the tray" } else { "Pin above the tray" }, move |_, cx| {
                    pin_this.update(cx, |t, cx| t.set_pinned(&pin, !pinned, cx)).ok();
                })
                .item("Run again", move |_, _| conn::command("loom window", "restart_job", json!({ "job": again })))
                .item("Stop", move |_, _| conn::command("loom window", "stop_job", json!({ "job": stop })))
                .enabled(running)
                .section()
                .item("Copy the command", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone())));
            let menu = match output {
                Some(text) => menu.item("Copy its output", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))),
                None => menu,
            };
            menu.section()
                .item("Remove from the tray", move |_, _| conn::command("loom window", "remove_job", json!({ "job": remove })))
                .enabled(!running)
                .danger()
        });
        loom_ui::menu::show(self, |v| &mut v.menu, menu, at, window, cx, |v, window, cx| {
            // The keys go back where they were before the menu (the shell's, the chat's).
            if let Some(handle) = &v.return_focus {
                handle.focus(window, cx);
            }
        });
    }

    /// What came for the peeked terminal, fed to it: a screen (it starts over), or the bytes it
    /// lacks; bytes past where it is mean some were missed, and a fresh screen is asked for.
    fn draw_peek(&mut self) {
        let Some(peek) = self.peek.as_mut() else { return };
        let mut ops = Vec::new();
        for message in peek.sub.drain() {
            match message.body {
                Body::Page { items } => ops.extend(items.into_iter().map(Op::from_item)),
                Body::Changes { ops: changes } => ops.extend(changes),
                _ => {}
            }
        }
        let mut missed = false;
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
    }
}

impl Tray {
    /// The project's browser, when one runs: a chip that shows it.
    fn browser_chip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let project = self.project.as_ref()?.to_string_lossy().into_owned();
        let item = self.browsers.as_ref()?.items().iter().find(|b| b["id"].as_str() == Some(project.as_str())).cloned()?;
        let port = item["port"].as_u64().unwrap_or(0) as u16;
        let name = item["name"].as_str().unwrap_or("Browser").to_owned();
        Some(
            div()
                .id("browser-chip")
                .role(Role::Button)
                .aria_label(format!("Show the project's browser ({name})"))
                .tab_index(0)
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(theme.accent)
                .text_color(theme.accent)
                .cursor_pointer()
                .focus_visible(|s| s.border_color(theme.accent.opacity(0.7)))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenBrowser(port))))
                .child(format!("Browser · {name}")),
        )
    }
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

impl Render for Tray {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let jobs = self.mine();
        let peeked = self.peek.as_ref().map(|p| p.id.clone());
        let chips = jobs.iter().map(|job| {
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            let name: SharedString = job["name"].as_str().unwrap_or("job").to_owned().into();
            let status = job["status"].as_str().unwrap_or_default();
            let open = peeked.as_deref() == Some(id.as_str());
            let click = id.clone();
            let for_menu = job.clone();
            let came = SharedString::from(format!("job-in-{id}"));
            let chip = div()
                .id(SharedString::from(format!("job-{id}")))
                .role(Role::Button)
                .aria_label(format!("{name}, {status}"))
                .aria_expanded(open)
                .tab_index(0)
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(2.))
                .rounded_full()
                .text_size(px(12.))
                // Fills, not outlines: the open one selected.
                .bg(if open { theme.selected() } else { theme.fg.opacity(0.06) })
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .hover(|s| s.bg(theme.fg.opacity(0.1))).active(|s| s.bg(theme.fg.opacity(0.14)))
                .focus_visible(|s| s.border_color(theme.accent.opacity(0.7)))
                .on_click(cx.listener(move |tray, e: &gpui::ClickEvent, _, cx| {
                    tray.peek_at = Some(e.position());
                    tray.toggle_peek(&click, cx);
                }))
                .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |tray, e: &gpui::MouseDownEvent, window, cx| tray.job_menu(for_menu.clone(), e.position, window, cx)))
                .child(div().size(px(7.)).rounded_full().bg(status_color(job, &theme)))
                .child(name);
            // A job's chip fades in as it joins the tray.
            loom_ui::motion::fade_in(chip, came, 180)
        });
        let peek = self.peek.as_ref().and_then(|p| jobs.iter().find(|j| j["id"].as_str() == Some(p.id.as_str())).map(|job| (p, job.clone())));
        let pinned = self.pinned;
        let panel = peek.map(|(p, job)| {
            let id = p.id.clone();
            let (stop, restart, remove, pin) = (id.clone(), id.clone(), id.clone(), id.clone());
            let running = job["status"] != "exited";
            let button = |label: &'static str| div().id(label).role(Role::Button).aria_label(label).tab_index(0).px(px(8.)).rounded(px(6.)).cursor_pointer().text_color(theme.quiet).hover(|s| s.text_color(theme.fg).bg(theme.fg.opacity(0.08))).active(|s| s.bg(theme.fg.opacity(0.14))).child(label);
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(8.))
                // Work, as the chat: its colour; rounder docked, a shadow floating.
                .rounded(px(if pinned { 12. } else { 8. }))
                .bg(theme.pane)
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().flex_1().font_weight(FontWeight::MEDIUM).truncate().child(format!("{} · {}", job["name"].as_str().unwrap_or("job"), job["command"].as_str().unwrap_or_default())))
                        .when(running, |d| d.child(button("Stop").on_click(move |_, _, _| conn::command("loom window", "stop_job", json!({ "job": stop })))))
                        .child(button("Restart").on_click(move |_, _, _| conn::command("loom window", "restart_job", json!({ "job": restart }))))
                        .when(!running, |d| d.child(button("Remove").on_click(move |_, _, _| conn::command("loom window", "remove_job", json!({ "job": remove })))))
                        .child(button(if pinned { "Unpin" } else { "Pin" }).on_click(cx.listener(move |tray, _, _, cx| tray.set_pinned(&pin, !pinned, cx))))
                        .child(button("Close").on_click(cx.listener(move |tray, _, _, cx| tray.toggle_peek(&id, cx)))),
                )
                .child(
                    div()
                        .id("terminal")
                        .role(Role::Terminal)
                        .aria_label("Job output")
                        .h(px(220.))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(8.))
                        .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
                        .text_size(px(13.))
                        .children(p.parser.screen().rows(0, p.parser.screen().size().1).map(|row| div().h(px(18.)).whitespace_nowrap().child(row))),
                )
        });
        // A peek or the command box float over the chat above the bar (the chat stays where
        // it is, as GTK's popovers); a pinned peek takes its own place above the bar.
        let (docked, floating) = if pinned { (panel, None) } else { (None, panel) };
        let floating = floating.or_else(|| {
            self.command.clone().map(|input| div().p(px(8.)).rounded(px(8.)).bg(theme.pane).shadow_lg().key_context("Command").child(input))
        });
        div()
            .id("tray")
            .on_action(cx.listener(|t, _: &CancelCommand, window, cx| t.close_command(window, cx)))
            .role(Role::Region)
            .aria_label("Jobs")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .children(docked.map(|d| div().pt(px(8.)).child(d)))
            .child(
                // The tray's own place, always there: chips added or gone don't move the chat.
                div()
                    .relative()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    // Many jobs: the chips scroll sideways, none out of reach.
                    .child(div().id("tray-chips").flex_1().min_w_0().h_full().flex().items_center().gap(px(6.)).overflow_x_scroll().children(chips).children(self.browser_chip(&theme, cx)))
                    // Over the messages, clear of the composer (about 110 px above the bar), so
                    // typing goes on while the output shows.
                    // Floating up from its chip (clicked there), else from the bar's start.
                    .children(floating.map(|f| match self.peek_at.filter(|_| self.peek.is_some()) {
                        Some(at) => gpui::deferred(
                            gpui::anchored()
                                .anchor(gpui::Anchor::BottomLeft)
                                .position(gpui::point(at.x - px(24.), at.y - px(18.)))
                                .snap_to_window()
                                .child(loom_ui::motion::enter(div().w(px(620.)).occlude().child(f), "peek-in", 160, 8.)),
                        )
                        .with_priority(1)
                        .into_any_element(),
                        None => loom_ui::motion::enter(div().absolute().bottom(px(36.)).left(px(8.)).w(px(620.)).max_w(gpui::relative(0.9)).occlude().child(f), "peek-in", 160, 8.).into_any_element(),
                    })),
            )
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::at(*at, menu.clone())))
    }
}
