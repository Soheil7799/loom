//! `loomd`: loom's core as its own program, with no window. The agents (restored as loom
//! left them), their jobs, the bridges and the core API run here; every face of loom is a
//! client of it: the window, the phone, Telegram, the CLI.
//!
//! One core per app id: loomd doesn't start while a loom of its id answers, and loom's window
//! doesn't while loomd does. It ends on SIGTERM or Ctrl+C, saving the workspace and stopping
//! the agents and their jobs, as the window does when it closes.
//!
//! What a window shows the user, a UI shows instead: the files agents want seen or filled in
//! are the API's `asks` (`ask_done`, `ask_open`); the Notes chat's chats are opened with
//! `notes_open`; Scribe works as in the window (its lists: the `scribe` resource).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

mod notes;
mod notices;

use loom_core::agent::{Agent, Event};
use loom_core::api::{Error, Principal};
use loom_core::jobs::Jobs;
use loom_core::state::{self, Saved};
use loom_core::workspace::{Host, Workspace};
use notices::Kind;
use serde_json::json;

const APP_ID: &str = "dev.shirvani.Loom";
/// The exit code when another core of the app id runs (the service isn't restarted for it).
const ANOTHER_CORE: u8 = 3;

/// What hosts the core here: the agents' parts, and what happens to them.
struct Daemon {
    app_id: String,
    ws: Rc<Workspace>,
    bridges: Rc<loom_core::bridges::Host>,
    scribe: Rc<loom_core::hub::Hub>,
    notes: Rc<notes::Notes>,
    /// Each project's jobs.
    jobs: RefCell<HashMap<PathBuf, Jobs>>,
    /// The window's size as loom last saved it (kept for when the window comes back).
    size: (i32, i32, bool),
    /// A save is due shortly (several changes, one save).
    saving: std::cell::Cell<bool>,
    /// `agents` is due to be published again, once the core's thread is idle.
    publishing: std::cell::Cell<bool>,
    /// What loom's window last said it shows (`set_looking`): whether it is in use, the agents
    /// in view, and when it said so.
    looking: RefCell<(bool, Vec<u32>, std::time::Instant)>,
    /// `loomd_stop`: told to stop, as by SIGTERM (the window restarting an older loomd).
    stop: std::sync::Arc<tokio::sync::Notify>,
    me: Weak<Daemon>,
}

/// How long the window's `set_looking` holds: it says it again more often, so a window that
/// crashed keeps nothing quiet for longer than this.
const LOOKING_FOR: std::time::Duration = std::time::Duration::from_secs(60);

impl Daemon {
    /// Loom's window is in use (it shows its own notices then, not the desktop's).
    fn window_active(&self) -> bool {
        let looking = self.looking.borrow();
        looking.0 && looking.2.elapsed() < LOOKING_FOR
    }

    /// The user has agent `id` in front of them, in loom's window.
    fn looking_at(&self, id: u32) -> bool {
        self.window_active() && self.looking.borrow().1.contains(&id)
    }

    fn save(&self) {
        state::save(&self.app_id, &self.ws.layout(None, None, self.size));
    }

    /// `agents` made what the agents are now (statuses change by `Changed` events alone).
    fn publish_soon(&self) {
        if self.publishing.replace(true) {
            return;
        }
        let me = self.me.clone();
        loom_core::rt::idle_once(move || {
            if let Some(daemon) = me.upgrade() {
                daemon.publishing.set(false);
                daemon.ws.publish_agents();
            }
        });
    }

    fn save_soon(&self) {
        if self.saving.replace(true) {
            return;
        }
        let me = self.me.clone();
        let _ = loom_core::rt::timeout_once(Duration::from_secs(2), move || {
            if let Some(daemon) = me.upgrade() {
                daemon.saving.set(false);
                daemon.save();
            }
        });
    }

    /// Closes `agent`, as the window does: it stops, and its conversation can be reopened.
    fn close(&self, agent: &Rc<Agent>) {
        // Its last words into the notes too.
        if let Some(session) = agent.session_id() {
            self.scribe.check_now(&session, true);
        }
        notices::close(agent.id);
        self.bridges.closed(agent.id);
        self.ws.close_agent(agent);
        self.save_soon();
    }

    /// What an agent's loom tools ask (`tool`): what needs no window, done; the rest said so.
    fn tool(&self, agent: u32, name: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        if let Some(answer) = self.ws.answer(agent, name, params) {
            return answer;
        }
        // What the window would show: an ask, for a UI to show (and a word on the desktop).
        let found = self.ws.agent(agent).or_else(|| self.notes.agents().into_iter().find(|a| a.id == agent));
        let found = found.ok_or("this agent is no longer open in loom")?;
        let asked = loom_core::asks::tool(&found, name, params).ok_or_else(|| format!("unknown request {name}"))?;
        if asked.is_ok() && matches!(name, "request_edit" | "notify" | "open_file" | "show_job") && !found.quiet.get() && !self.window_active() {
            let what = match name {
                "request_edit" => "waits for you to fill in a file",
                "show_job" => "waits for you to type in a job's terminal",
                "open_file" => "wants you to see a file",
                _ => params["message"].as_str().unwrap_or("needs you"),
            };
            desktop(&found.title(), what, Some(&found), Kind::Needs);
        }
        asked
    }
}

impl Host for Daemon {
    fn agent_jobs(&self, project: &Path) -> Jobs {
        self.jobs
            .borrow_mut()
            .entry(project.to_path_buf())
            .or_insert_with(|| {
                let (jobs, events) = Jobs::new(project.to_path_buf());
                // In the API (`jobs`, `job/<id>`); nobody here reads the events again.
                drop(loom_core::jobs_api::published(&jobs, events));
                jobs
            })
            .clone()
    }

    fn agent_added(&self, agent: &Rc<Agent>) {
        // Its conversation readable while it rests (the window replays when it starts).
        agent.read_back_when_followed();
        self.save_soon();
    }

    fn agent_event(&self, agent: &Rc<Agent>, event: Event) {
        let looking = self.looking_at(agent.id);
        // Done while the window shows it: seen there already.
        if looking && matches!(event, Event::Done) {
            agent.mark_seen();
        }
        // Answered (here, in the pill, on Telegram): its notice asking goes.
        if !matches!(event, Event::Asked(_)) && agent.questions().is_empty() {
            notices::answered(agent.id);
        }
        self.bridges.agent_event(agent, &event, looking);
        // A copy (rewind, fork) opens beside it, as in the window.
        if let Event::Forked(saved, send) = &event {
            let copy = self.ws.add_agent((**saved).clone());
            for (text, origin) in send {
                copy.submit_from(text.clone(), Vec::new(), *origin);
            }
        }
        // Scribe reads conversations as in the window: quiet after a turn, before compacting.
        if let Some(session) = agent.session_id() {
            match event {
                Event::TurnEnded => self.scribe.turn_done(&session),
                Event::Compacting => self.scribe.check_now(&session, false),
                _ => {}
            }
        }
        // As the window does: nothing about what the user looks at; a question the window
        // shows itself while in use.
        if let Event::Asked(title) = &event
            && loom_core::settings::get().notify_questions
            && !agent.quiet.get()
            && !self.window_active()
        {
            desktop(&agent.title(), &format!("Wants to: {title}"), Some(agent), Kind::Question);
        }
        if matches!(event, Event::Done) && loom_core::settings::get().notify_done && !agent.quiet.get() && !looking {
            let said = agent.last_reply(140).filter(|r| !r.is_empty());
            desktop(&agent.title(), said.as_deref().unwrap_or("Finished"), Some(agent), Kind::Done);
        }
        self.publish_soon();
        if !matches!(event, Event::Changed) {
            self.save_soon();
        }
    }

    fn notify(&self, agent: Option<&Rc<Agent>>, title: &str, body: &str) {
        match agent {
            Some(agent) => desktop(&agent.title(), body, Some(agent), Kind::Needs),
            None => desktop(title, body, None, Kind::Needs),
        }
    }

    fn schedules_changed(&self) {
        self.ws.publish_schedules();
        self.save_soon();
    }
}

/// Agents whose desktop notice was clicked, for loomd's loop (`asks::show`).
static CLICKED: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<u32>> = std::sync::OnceLock::new();

/// `text` as a notice's body shows it as written (its markup is that of HTML).
fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A word on the desktop (`notify-send`, where there is one), and in loomd's output; with the
/// icon of the project it is about. One about an agent opens it in loom's window when clicked,
/// and takes the place of the agent's notice before (notices.rs). While notices are held, only
/// counted.
fn desktop(title: &str, body: &str, agent: Option<&Agent>, kind: Kind) {
    eprintln!("loomd: {title}: {body}");
    if notices::hold(agent.map(|a| a.id), kind) {
        return;
    }
    if std::env::var_os("LOOM_TEST_INSTANCE").is_some() {
        return;
    }
    if let Some(agent) = agent {
        notices::close(agent.id);
    }
    let mut send = std::process::Command::new("notify-send");
    send.arg("--app-name=loom");
    // Notifications come in the app icon's colours: the dark fox (none the first time, while
    // its logo is looked for: never a wait on loomd's loop).
    match agent.and_then(|a| loom_core::project_icon::ready(&a.project, &loom_core::project_files::projects(), true)) {
        Some(icon) => send.arg("--icon").arg(icon),
        None => send.arg("--icon=dev.shirvani.Loom"),
    };
    // Which app it is from, by its desktop entry (its name and icon in the notices' list).
    send.arg("--hint=string:desktop-entry:dev.shirvani.Loom");
    // Clicked, notify-send prints the action's name (it waits until the notice closes).
    if agent.is_some() {
        send.args(["--action=default=Open", "--wait"]);
    }
    let spawned = send
        // `--`: an agent's text is never an option; its body is text, not the markup notices take.
        .args(["--", title, &plain(body)])
        .stdin(std::process::Stdio::null())
        .stdout(if agent.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stderr(std::process::Stdio::null())
        .spawn();
    // Waited for, off this thread (no zombie left).
    let id = agent.map(|a| a.id);
    if let Ok(mut child) = spawned {
        if let Some(id) = id {
            notices::shown(id, child.id(), kind);
        }
        std::thread::spawn(move || {
            let mut said = String::new();
            if let Some(mut out) = child.stdout.take() {
                let _ = std::io::Read::read_to_string(&mut out, &mut said);
            }
            if let Some(id) = id {
                notices::gone(id, child.id());
            }
            let _ = child.wait();
            let clicked = said.lines().any(|l| l.trim() == "default");
            if clicked && let (Some(id), Some(tell)) = (id, CLICKED.get()) {
                let _ = tell.send(id);
            }
        });
    }
}

/// Pictures sent in, any of the formats phones send (PNG, JPEG, WebP, GIF), as PNG.
fn to_png(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(bytes);
    }
    let picture = image::load_from_memory(&bytes).map_err(|e| format!("not a picture loomd reads: {e}"))?;
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

/// Scribe with no panel: what it does is in the `scribe` resource.
struct Unseen;

impl loom_core::hub::HubView for Unseen {
    fn refresh(&self) {}
    fn refresh_head(&self) {}
    fn status(&self, _text: &str) {}
    fn say(&self, text: &str, error: bool) {
        if error {
            eprintln!("loomd: Scribe: {text}");
        }
    }
    fn attention(&self) {}
    fn history_changed(&self) {}
}

fn main() -> std::process::ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("loomd: {err}");
            return std::process::ExitCode::from(1);
        }
    };
    let local = tokio::task::LocalSet::new();
    std::process::ExitCode::from(local.block_on(&runtime, run()))
}

/// A panic on the core's thread ends loomd with an error code, so systemd starts it again
/// (the agents resume as after any restart). tokio would only drop the task that panicked:
/// loomd would stay up, deaf to its clients or to an agent.
fn end_on_panic() {
    let core = std::thread::current().id();
    let logged = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        logged(info);
        if std::thread::current().id() == core {
            std::process::exit(101);
        }
    }));
}

async fn run() -> u8 {
    // The core's thread: this one, in tokio's local set.
    loom_core::rt::set_host(
        |future| {
            tokio::task::spawn_local(future);
        },
        |after, f| {
            tokio::task::spawn_local(async move {
                tokio::time::sleep(after).await;
                f();
            });
        },
    );
    loom_core::api::set_host_kind("daemon");
    let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| APP_ID.to_owned());
    let socket = loom_core::api::socket::socket_path(&app_id);
    if let Some(host) = loom_core::api::socket::running(&socket) {
        eprintln!("loomd: a loom ({host}) is running for {app_id} already: one core at a time");
        return ANOTHER_CORE;
    }
    loom_core::log::name_for(&app_id);
    loom_core::log::install();
    end_on_panic();
    if let Err(err) = state::make_dir() {
        loom_core::log::error("state", &err);
    }
    // Before anything reads them: the defaults are saved in their place.
    for said in state::set_aside_broken(&app_id) {
        loom_core::log::error("state", &said);
        desktop("A damaged file was set aside", &said, None, Kind::Summary);
    }
    loom_core::settings::init(&app_id);
    loom_core::audit::init(&app_id);
    // As the window starts its core: the log, loom's plugin for the agents (its skills and
    // tools), the journal, the vault.
    loom_core::log::set(loom_core::settings::get().debug_log);
    loom_core::plugin::init(&app_id);
    loom_core::journal::init(&app_id);
    loom_core::todo::init(&app_id);
    loom_core::digest::init(&app_id);
    loom_core::decisions::init(&app_id);
    loom_core::usage_history::init(&app_id);
    // Sessions' settings files (env values) a crash left behind: none of them runs now.
    loom_core::provider::clean_flag_files();
    // Mermaid drawings an older loom cached (it drew them with a headless browser); best effort.
    std::fs::remove_dir_all(loom_core::paths::cache_dir().join("loom").join("diagrams")).ok();
    if let Some(vault) = loom_core::vault::current()
        && let Err(err) = loom_core::vault::prepare(&vault)
    {
        loom_core::log::error("notes", &format!("vault {}: {err}", vault.display()));
    }
    loom_core::asks::serve();
    loom_core::lists::serve();
    loom_core::command_widgets::serve();
    loom_core::library::serve();
    loom_core::project_files::serve();
    loom_core::board::serve();
    loom_core::usage_history::serve();
    if loom_core::paths::loom_program().is_none() {
        eprintln!("loomd: no `loom` program beside loomd: agents will have no loom tools, and the bridges won't start");
    }
    loom_core::notes_api::serve();
    loom_core::api::blobs::serve();
    loom_core::api::blobs::kept_in(state::drafts(&app_id));
    loom_core::agent::commands::serve();
    loom_core::jobs_api::serve();
    // Lists nothing may have filled yet: there from the start, or a window that asks first (a
    // new user's) hears there is no such list and never follows it.
    for list in ["jobs", "usage", "browsers", "widgets", "decisions", "your_move"] {
        loom_core::api::hub().store(list);
    }
    loom_core::bridges::api::serve();
    loom_core::scope::probe();

    let ws = Workspace::new(&app_id);
    let size = {
        let layout = state::load(&app_id);
        (layout.width, layout.height, layout.maximized)
    };
    let bridges = loom_core::bridges::Host::new(&app_id);
    let scribe = loom_core::hub::Hub::new();
    let scribe_view: Rc<dyn loom_core::hub::HubView> = Rc::new(Unseen);
    scribe.set_view(Rc::downgrade(&scribe_view));
    scribe.serve();
    let notes = notes::Notes::new(scribe.clone(), bridges.clone());
    notes::commands(&notes);
    bridges.set_notes(Rc::new(notes::Remote(Rc::downgrade(&notes))));
    let daemon = Rc::new_cyclic(|me| Daemon {
        app_id: app_id.clone(),
        ws: ws.clone(),
        bridges,
        scribe,
        notes: notes.clone(),
        jobs: RefCell::default(),
        size,
        saving: std::cell::Cell::new(false),
        publishing: std::cell::Cell::new(false),
        looking: RefCell::new((false, Vec::new(), std::time::Instant::now())),
        stop: std::sync::Arc::default(),
        me: me.clone(),
    });
    let weak = Rc::downgrade(&daemon);
    *ws.looking.borrow_mut() = Some(Rc::new(move |agent| weak.upgrade().is_some_and(|d| d.looking_at(agent.id))));
    let host: Rc<dyn Host> = daemon.clone();
    ws.set_host(Rc::downgrade(&host));
    commands(&daemon);

    // The API first: the agents are told where it is, the bridges are handed connections.
    // The agent a process is under: the workspace's, or a Notes chat's.
    let owner = {
        let (ws, notes) = (Rc::downgrade(&ws), Rc::downgrade(&notes));
        move |pid| {
            let id = ws.upgrade()?.agent_of_process(pid).or_else(|| notes.upgrade()?.agents().iter().find(|a| a.claude_pid() == Some(pid)).map(|a| a.id))?;
            Some(Principal::Agent(id.to_string()))
        }
    };
    if let Err(err) = loom_core::api::socket::serve(&socket, owner) {
        eprintln!("loomd: no API socket at {}: {err}", socket.display());
        return 1;
    }
    loom_core::control::set_current(socket.clone());
    ws.restore();
    ws.publish_agents();
    ws.serve_schedules();
    ws.serve_conversations();
    // What the agents did while the user was away (loom's home, when they come back).
    let weak = Rc::downgrade(&ws);
    loom_core::digest::serve(move || weak.upgrade().map(|ws| ws.agents_in_order()).unwrap_or_default());
    // Pictures sent in: any format phones send, as PNG.
    daemon.bridges.attach(&ws, std::sync::Arc::new(to_png));
    notes.refresh();
    // Meaning search (Settings): Ollama started and the model pulled when it is on.
    loom_core::embed::serve();
    loom_core::browser::serve();
    // With the debug log on: memory every 3 minutes, loomd's and each agent's (read off the
    // main loop; what the window logged when its agents were its own).
    let (watched, last) = (Rc::downgrade(&daemon), Rc::new(std::cell::Cell::new(None::<u64>)));
    std::mem::forget(loom_core::rt::every(std::time::Duration::from_secs(180), move || {
        let Some(daemon) = watched.upgrade() else { return false };
        if loom_core::log::on() {
            let agents: Vec<loom_core::memory::AgentInfo> = daemon
                .ws
                .agents_in_order()
                .iter()
                .map(|a| (a.id, format!("{} · {}", daemon.ws.project_label(&a.project), a.title()), a.status().css().to_owned(), a.claude_pid()))
                .collect();
            let last = last.clone();
            loom_core::rt::spawn_local(async move {
                let previous = last.get();
                if let Ok((text, total)) = loom_core::rt::spawn_blocking(move || loom_core::memory::snapshot(&agents, previous)).await {
                    last.set(Some(total));
                    loom_core::log::write("memory", &text);
                }
            });
        }
        true
    }));
    let bridges = daemon.bridges.clone();
    loom_core::settings::on_change(move |s| bridges.apply(s));
    // Next-message suggestions switched on or off: the agents running are told (as the
    // window tells its own).
    let (agents, suggesting) = (Rc::downgrade(&ws), std::cell::Cell::new(loom_core::settings::get().suggest_prompts));
    loom_core::settings::on_change(move |s| {
        if suggesting.replace(s.suggest_prompts) != s.suggest_prompts
            && let Some(ws) = agents.upgrade()
        {
            for agent in ws.agents.borrow().iter() {
                agent.set_suggestions(s.suggest_prompts);
            }
        }
    });
    eprintln!("loomd: {} agents, API at {}", ws.agents.borrow().len(), socket.display());

    // Each minute: idle agents suspended (as Settings says; nobody looks at one here), and
    // `stalled` brought up to date.
    let ticking = ws.clone();
    let _tick = loom_core::rt::every(Duration::from_secs(60), move || {
        ticking.suspend_idle(|_| false);
        ticking.publish_agents();
        true
    });
    // Until told to stop.
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term) => term,
        Err(err) => {
            eprintln!("loomd: {err}");
            return 1;
        }
    };
    let stop = daemon.stop.clone();
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = stop.notified() => {}
    }
    eprintln!("loomd: stopping");
    // Stopped first, saved after: what waited to be sent goes back into each agent's draft,
    // and is saved with it (as the window does).
    for agent in ws.agents.borrow().iter() {
        agent.stop();
    }
    notes.stop_all();
    daemon.save();
    loom_core::digest::save();
    drop(scribe_view);
    for jobs in daemon.jobs.borrow().values() {
        jobs.stop_all();
    }
    loom_core::browser::stop_all();
    notices::close_all();
    let _ = std::fs::remove_file(&socket);
    0
}

/// The commands only a host gives: agents started and closed (by people), and agents' tools.
fn commands(daemon: &Rc<Daemon>) {
    let hub = loom_core::api::hub();
    let human = |who: &Principal| matches!(who, Principal::Window | Principal::Cli);
    let weak = Rc::downgrade(daemon);
    hub.handle("loomd_build", |who, _| {
        if !matches!(who, Principal::Window) && !(*who == Principal::Cli && loom_core::api::test_instance()) {
            return Err(Error::Forbidden("loomd's build: loom's window only".into()));
        }
        let replaced = std::fs::read_link("/proc/self/exe").is_ok_and(|link| loom_core::window::conn::exe_replaced(&link));
        Ok(serde_json::json!({ "replaced": replaced }))
    });
    hub.handle("loomd_stop", move |who, _| {
        if !matches!(who, Principal::Window) && !(*who == Principal::Cli && loom_core::api::test_instance()) {
            return Err(Error::Forbidden("stopping loomd: loom's window only".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        // Answered first: a moment for the answer to go out before loomd stops.
        let stop = daemon.stop.clone();
        let _ = loom_core::rt::timeout_once(Duration::from_millis(200), move || stop.notify_one());
        Ok(serde_json::json!({}))
    });
    // Away mode ends at its time, said on the desktop with how many questions were decided.
    let _ = loom_core::rt::every(Duration::from_secs(30), || {
        let until = loom_core::settings::get().away_until;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if until != 0 && until <= now {
            loom_core::settings::update(|s| s.away_until = 0);
            let n = loom_core::settings::AWAY_ANSWERED.swap(0, std::sync::atomic::Ordering::SeqCst);
            let said = match n {
                0 => "No agent asked you anything.".to_owned(),
                1 => "An agent decided a question itself: see its board.".to_owned(),
                n => format!("Agents decided {n} questions themselves: see their boards."),
            };
            desktop("Away mode ended", &said, None, Kind::Summary);
        }
        // Notices held no more (their time past, or ended): what came meanwhile, in one.
        if !loom_core::settings::notices_held() {
            if loom_core::settings::get().notices_held_until != 0 {
                loom_core::settings::update(|s| s.notices_held_until = 0);
            }
            if let Some(said) = notices::release() {
                desktop("While notices were held", &said, None, Kind::Summary);
            }
        }
        true
    });
    // A desktop notice clicked: loom's window shows its agent (`asks`' `show`).
    let (tell, mut clicked) = tokio::sync::mpsc::unbounded_channel::<u32>();
    if CLICKED.set(tell).is_ok() {
        let weak = Rc::downgrade(daemon);
        loom_core::rt::spawn_local(async move {
            while let Some(id) = clicked.recv().await {
                let Some(daemon) = weak.upgrade() else { break };
                let found = daemon.ws.agent(id).or_else(|| daemon.notes.agents().into_iter().find(|a| a.id == id));
                if let Some(agent) = found {
                    loom_core::asks::show(&agent);
                }
            }
        });
    }
    let weak = Rc::downgrade(daemon);
    hub.handle("set_looking", move |who, params| {
        // (the CLI too in a test instance, so the end-to-end tests can say it)
        if !matches!(who, Principal::Window) && !(*who == Principal::Cli && loom_core::api::test_instance()) {
            return Err(Error::Forbidden("set_looking: loom's window only".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let active = params["active"].as_bool().ok_or_else(|| Error::Invalid("set_looking needs active".into()))?;
        let agents: Vec<u32> = params["agents"].as_array().into_iter().flatten().filter_map(|a| a.as_str()?.parse().ok()).collect();
        let before = std::mem::replace(&mut *daemon.looking.borrow_mut(), (active, agents, std::time::Instant::now()));
        // What the window shows in use is seen: its dot goes. One just opened there is used
        // (the palette's and the overview's "last used" order).
        for id in daemon.looking.borrow().1.clone() {
            if let Some(agent) = daemon.ws.agent(id).filter(|_| daemon.looking_at(id)) {
                notices::seen(id);
                agent.mark_seen();
                if !(before.0 && before.1.contains(&id)) {
                    agent.mark_used();
                }
            }
        }
        daemon.publish_soon();
        Ok(serde_json::json!({}))
    });
    let weak = Rc::downgrade(daemon);
    hub.handle("new_agent", move |who, params| {
        if !human(who) {
            return Err(Error::Forbidden("starting agents".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let folder = params["folder"].as_str().map(|f| state::expand(Path::new(f))).ok_or_else(|| Error::Invalid("new_agent needs a folder".into()))?;
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(Error::Invalid(format!("{} is not a folder", folder.display())));
        }
        let mut saved = Saved::new(folder);
        if let Some(title) = params["title"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
            (saved.title, saved.named) = (title.to_owned(), true);
        }
        // Chosen before it starts, so its session opens in it: a mode set a moment later could
        // miss the first message (a review that must not edit).
        match params["mode"].as_str() {
            None => {}
            Some(mode @ ("plan" | "default")) => saved.chosen = json!({ "mode": mode }),
            Some(other) => return Err(Error::Invalid(format!("new_agent starts in plan or default, not {other}"))),
        }
        let brief = params["brief"].as_str().map(str::trim).filter(|b| !b.is_empty());
        // Started from outside the window (an agent passes for the CLI): in plan or default
        // only, never in Settings' default if that is more permissive (a task sent to it at
        // once, or a moment later, runs in it).
        if *who != Principal::Window && saved.chosen["mode"].is_null() {
            saved.chosen = json!({ "mode": "default" });
        }
        let agent = daemon.ws.add_agent(saved);
        if let Some(brief) = brief {
            agent.submit_with(brief.to_owned(), Vec::new());
        }
        daemon.ws.publish_agents();
        Ok(json!({ "agent": agent.id.to_string() }))
    });
    // An agent in a worktree of its own (worktrees.rs): git runs off loomd's thread.
    let weak = Rc::downgrade(daemon);
    hub.handle_later("new_worktree_agent", move |who, params, reply| {
        if !human(who) {
            return reply(Err(Error::Forbidden("starting agents".into())));
        }
        let project = match params["project"].as_str().map(|p| loom_core::project_files::inside(p, &loom_core::project_files::projects())) {
            Some(Ok(project)) => project,
            _ => return reply(Err(Error::Forbidden("only a project of the sidebar's".into()))),
        };
        let branch = params["branch"].as_str().unwrap_or_default().trim().to_owned();
        // (kept under the project's folder as the window names it, as sent)
        let setup = params["project"].as_str().and_then(|p| loom_core::settings::get().worktree_setup.get(p).cloned());
        let weak = weak.clone();
        loom_core::rt::spawn_local(async move {
            let made = loom_core::rt::spawn_blocking(move || loom_core::worktrees::add(&project, &branch)).await.unwrap_or_else(|_| Err("git stopped".into()));
            let Some(daemon) = weak.upgrade() else { return reply(Err(Error::NotFound("loom".into()))) };
            reply(made.map_err(Error::Invalid).map(|dir| {
                let agent = daemon.ws.add_agent(Saved::new(dir.clone()));
                daemon.ws.publish_agents();
                // the project's setup (Settings' worktree_setup), as the new agent's job: in
                // its tray, and its for loom_output and loom_wait
                if let Some(command) = setup {
                    // (the project's agents share its jobs: one job per worktree)
                    let name = format!("setup {}", dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                    if let Err(why) = agent.jobs.run_named(&name, &command, true, Some(dir), Some(agent.id)) {
                        eprintln!("loomd: the worktree's setup didn't start: {why}");
                    }
                }
                json!({ "agent": agent.id.to_string() })
            }));
        });
    });
    for method in ["worktree_merge", "worktree_remove"] {
        let weak = Rc::downgrade(daemon);
        hub.handle_later(method, move |who, params, reply| {
            if !human(who) {
                return reply(Err(Error::Forbidden("an agent's worktree".into())));
            }
            let Some(daemon) = weak.upgrade() else { return reply(Err(Error::NotFound("loom".into()))) };
            let id = params["agent"].as_str().unwrap_or_default();
            let Some(agent) = id.parse().ok().and_then(|id| daemon.ws.agent(id)) else { return reply(Err(Error::NotFound(format!("agent {id}")))) };
            let dir = agent.cwd.clone();
            if loom_core::worktrees::made_from(&dir).is_none() {
                return reply(Err(Error::Invalid("it doesn't work in a worktree of its own".into())));
            }
            if method == "worktree_remove" && agent.is_busy() {
                return reply(Err(Error::Conflict("it is working: stop it first".into())));
            }
            let (weak, agent) = (weak.clone(), Rc::downgrade(&agent));
            loom_core::rt::spawn_local(async move {
                let done = loom_core::rt::spawn_blocking(move || if method == "worktree_merge" { loom_core::worktrees::merge(&dir) } else { loom_core::worktrees::remove(&dir) }).await.unwrap_or_else(|_| Err("git stopped".into()));
                // closed once its folder is gone (refused: it stays open, as it was)
                if let (true, Ok(_), Some(daemon), Some(agent)) = (method == "worktree_remove", &done, weak.upgrade(), agent.upgrade()) {
                    daemon.close(&agent);
                }
                reply(done.map(|said| json!({ "said": said })).map_err(Error::Invalid));
            });
        });
    }
    let weak = Rc::downgrade(daemon);
    hub.handle("board_work", move |who, params| {
        if !human(who) {
            return Err(Error::Forbidden("starting agents".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let project = params["project"].as_str().ok_or_else(|| Error::Invalid("which project?".into()))?;
        let project = loom_core::project_files::inside(project, &loom_core::project_files::projects()).map_err(|_| Error::Forbidden("only a project of the sidebar's".into()))?;
        let id = params["card"].as_u64().ok_or_else(|| Error::Invalid("which card?".into()))? as u32;
        let board = loom_core::board::Board::load(&project).map_err(|e| Error::Failed(e.to_string()))?;
        let card = board.cards().find(|c| c.id == id).ok_or_else(|| Error::NotFound(format!("card c{id}")))?;
        let message = card_message(card, None);
        // An agent of this project's, given (it takes the card after its turn, if working), or a
        // new one; checked before the card moves.
        let given = match params["agent"].as_str() {
            Some(given) => {
                let agent = given.parse().ok().and_then(|n| daemon.ws.agent(n)).ok_or_else(|| Error::NotFound(format!("agent {given}")))?;
                if agent.project != project {
                    return Err(Error::Invalid(format!("agent {given} is in another project")));
                }
                Some(agent)
            }
            None => None,
        };
        loom_core::board::act(&project, "board_move", &json!({ "card": id, "lane": "Doing" }), "you").expect("a board command").map_err(Error::Invalid)?;
        let agent = given.unwrap_or_else(|| daemon.ws.add_agent(Saved::new(project.clone())));
        agent.card.set(Some(id));
        agent.submit_with(message, Vec::new());
        daemon.ws.publish_agents();
        Ok(json!({ "agent": agent.id.to_string() }))
    });
    // The same card tried by two or three agents at once, each in a worktree of its own, for
    // the user to compare and keep one (Merge its branch back, Remove the others' worktrees).
    let weak = Rc::downgrade(daemon);
    hub.handle_later("board_tries", move |who, params, reply| {
        if !human(who) {
            return reply(Err(Error::Forbidden("starting agents".into())));
        }
        let project = match params["project"].as_str().map(|p| loom_core::project_files::inside(p, &loom_core::project_files::projects())) {
            Some(Ok(project)) => project,
            _ => return reply(Err(Error::Forbidden("only a project of the sidebar's".into()))),
        };
        let Some(id) = params["card"].as_u64().map(|id| id as u32) else { return reply(Err(Error::Invalid("which card?".into()))) };
        let choices = match try_choices(params) {
            Ok(choices) => choices,
            Err(why) => return reply(Err(Error::Invalid(why))),
        };
        let tries = choices.len();
        // A check runs a command unattended, later: set in loom's window only (an agent's own
        // process passes for the CLI), as run_recipe's.
        let verify = params["verify"].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        if verify.is_some() && *who != Principal::Window {
            return reply(Err(Error::Forbidden("a check command, but from loom's window".into())));
        }
        let board = match loom_core::board::Board::load(&project) {
            Ok(board) => board,
            Err(e) => return reply(Err(Error::Failed(e.to_string()))),
        };
        let Some(card) = board.cards().find(|c| c.id == id).cloned() else { return reply(Err(Error::NotFound(format!("card c{id}")))) };
        let weak = weak.clone();
        loom_core::rt::spawn_local(async move {
            let at = project.clone();
            // All the tries or none: a later one failing takes the ones made before it back
            // (else their branches would refuse every retry).
            let made = loom_core::rt::spawn_blocking(move || {
                let mut dirs = Vec::new();
                for n in 1..=tries {
                    match loom_core::worktrees::add(&at, &format!("card-{id}-try-{n}")) {
                        Ok(dir) => dirs.push(dir),
                        Err(why) => {
                            take_back(&dirs);
                            return Err(why);
                        }
                    }
                }
                Ok(dirs)
            })
            .await
            .unwrap_or_else(|_| Err("git stopped".into()));
            let Some(daemon) = weak.upgrade() else { return reply(Err(Error::NotFound("loom".into()))) };
            let dirs = match made {
                Ok(dirs) => dirs,
                Err(why) => return reply(Err(Error::Invalid(why))),
            };
            let moved = loom_core::board::act(&project, "board_move", &json!({ "card": id, "lane": "Doing" }), "you").unwrap_or_else(|| Err("no board command".into()));
            if let Err(why) = moved {
                // (awaited: an async fn runs only when awaited)
                let _ = loom_core::rt::spawn_blocking(move || take_back(&dirs)).await;
                return reply(Err(Error::Invalid(why)));
            }
            let agents: Vec<String> = dirs
                .into_iter()
                .enumerate()
                .zip(choices)
                .map(|((n, dir), chosen)| {
                    let mut saved = Saved::new(dir);
                    // Titled with its model, chosen before it starts: its session opens in it.
                    if let Some(title) = try_title(id, n + 1, &chosen) {
                        (saved.title, saved.named) = (title, true);
                    }
                    saved.chosen = serde_json::Value::Object(chosen);
                    let agent = daemon.ws.add_agent(saved);
                    agent.card.set(Some(id));
                    if let Some(verify) = &verify {
                        agent.start_run(loom_core::unattended::Bounds { verify: Some(verify.clone()), ..Default::default() });
                    }
                    agent.submit_with(card_message(&card, Some((n + 1, tries))), Vec::new());
                    agent.id.to_string()
                })
                .collect();
            daemon.ws.publish_agents();
            reply(Ok(json!({ "agents": agents })));
        });
    });
    // The open tries of a project's cards, side by side: what each changed, and whether its
    // check passed; git runs off loomd's thread.
    let weak = Rc::downgrade(daemon);
    hub.handle_later("board_compare", move |who, params, reply| {
        if !human(who) {
            return reply(Err(Error::Forbidden("an agent's worktree".into())));
        }
        let project = match params["project"].as_str().map(|p| loom_core::project_files::inside(p, &loom_core::project_files::projects())) {
            Some(Ok(project)) => project,
            _ => return reply(Err(Error::Forbidden("only a project of the sidebar's".into()))),
        };
        let Some(daemon) = weak.upgrade() else { return reply(Err(Error::NotFound("loom".into()))) };
        let tries: Vec<_> = daemon
            .ws
            .agents_in_order()
            .into_iter()
            .filter(|a| a.project == project)
            .filter_map(|a| try_of(&a.cwd).map(|(card, n)| (card, n, a.id, a.title(), a.checked.get(), a.cwd.clone())))
            .collect();
        loom_core::rt::spawn_local(async move {
            let compared = loom_core::rt::spawn_blocking(move || {
                tries
                    .into_iter()
                    .map(|(card, n, agent, title, checked, dir)| {
                        let mut item = json!({ "card": card, "try": n, "agent": agent.to_string(), "title": title, "checked": checked });
                        match loom_core::worktrees::diffstat(&dir) {
                            Ok(s) => (item["files"], item["added"], item["removed"], item["committed"]) = (json!(s.files), json!(s.added), json!(s.removed), json!(s.committed)),
                            Err(why) => item["error"] = json!(why),
                        }
                        item
                    })
                    .collect::<Vec<_>>()
            })
            .await;
            reply(compared.map(|tries| json!({ "tries": tries })).map_err(|_| Error::Failed("git stopped".into())));
        });
    });
    let weak = Rc::downgrade(daemon);
    hub.handle("close_agent", move |who, params| {
        if !human(who) {
            return Err(Error::Forbidden("closing agents".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let id = params["agent"].as_str().ok_or_else(|| Error::Invalid("which agent?".into()))?;
        let agent = id.parse().ok().and_then(|id| daemon.ws.agent(id)).ok_or_else(|| Error::NotFound(format!("agent {id}")))?;
        daemon.close(&agent);
        Ok(json!({}))
    });
    for (name, needs) in [("rename_project", "name"), ("set_collapsed", "collapsed")] {
        let weak = Rc::downgrade(daemon);
        hub.handle(name, move |who, params| {
            if !human(who) {
                return Err(Error::Forbidden("changing projects".into()));
            }
            if params.get(needs).is_none() {
                return Err(Error::Invalid(format!("{name} needs {needs}")));
            }
            let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            daemon.ws.change_project(params)?;
            daemon.save_soon();
            Ok(json!({}))
        });
    }
    for name in ["move_agent", "move_project"] {
        let weak = Rc::downgrade(daemon);
        hub.handle(name, move |who, params| {
            if !human(who) {
                return Err(Error::Forbidden("reordering the sidebar".into()));
            }
            let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            let by = params["by"].as_i64().filter(|b| *b == 1 || *b == -1).ok_or_else(|| Error::Invalid("by: -1 or 1".into()))? as i32;
            let moved = match name {
                "move_agent" => daemon.ws.move_agent(params["agent"].as_str().and_then(|a| a.parse().ok()).ok_or_else(|| Error::Invalid("which agent?".into()))?, by),
                _ => daemon.ws.move_project(Path::new(params["project"].as_str().ok_or_else(|| Error::Invalid("which project?".into()))?), by),
            };
            if moved {
                daemon.save_soon();
            }
            Ok(json!({}))
        });
    }
    let weak = Rc::downgrade(daemon);
    hub.handle("remove_project", move |who, params| {
        if !human(who) {
            return Err(Error::Forbidden("removing projects".into()));
        }
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let (path, agents) = daemon.ws.project_to_remove(params)?;
        for agent in &agents {
            daemon.close(agent);
        }
        daemon.ws.projects.borrow_mut().retain(|p| p.path != path);
        daemon.ws.publish_agents();
        daemon.save_soon();
        Ok(json!({}))
    });
    let weak = Rc::downgrade(daemon);
    hub.handle("tool", move |who, params| {
        let Principal::Agent(id) = who else { return Err(Error::Forbidden("an agent's tools, but for agents".into())) };
        let id: u32 = id.parse().map_err(|_| Error::Forbidden("an agent's tools, but for agents loom started".into()))?;
        let daemon = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
        let name = params["name"].as_str().ok_or_else(|| Error::Invalid("which tool?".into()))?;
        daemon.tool(id, name, &params["params"]).map_err(Error::Failed)
    });
    // Code search (loom_find, the window's "Find code by meaning"): one index per folder,
    // here, shared by everyone who searches it; searched off loomd's thread.
    let weak = Rc::downgrade(daemon);
    hub.handle_later("find_code", move |who, params, reply| {
        let Some(daemon) = weak.upgrade() else { return reply(Err(Error::NotFound("loom".into()))) };
        let query = params["query"].as_str().unwrap_or("").trim().to_owned();
        if query.is_empty() {
            return reply(Err(Error::Invalid("say what to find".into())));
        }
        let limit = params["limit"].as_u64().unwrap_or(10).clamp(1, 25) as usize;
        let root = PathBuf::from(params["root"].as_str().unwrap_or_default());
        if !root.is_absolute() {
            return reply(Err(Error::Invalid("root: the folder to search, absolute".into())));
        }
        // An agent searches its own folder or one in its project; people, any folder.
        let project = match who {
            Principal::Agent(id) => {
                let found = id.parse().ok().and_then(|id| daemon.ws.agent(id).or_else(|| daemon.notes.agents().into_iter().find(|a| a.id == id)));
                let Some(agent) = found else { return reply(Err(Error::Forbidden("an agent loom doesn't know".into()))) };
                if !(root.starts_with(&agent.cwd) || root.starts_with(&agent.project)) {
                    return reply(Err(Error::Forbidden("code search, but in the agent's own folder or project".into())));
                }
                agent.project.clone()
            }
            Principal::Window | Principal::Cli => params["project"].as_str().map_or_else(|| root.clone(), PathBuf::from),
            Principal::Bridge(_) => return reply(Err(Error::Forbidden("code search, but for agents and people".into()))),
        };
        let s = loom_core::settings::get();
        let model = s.embed_code.then(|| loom_core::embed::Model::from_settings(&s));
        let skip = s.not_indexed.clone();
        loom_core::rt::spawn_local(async move {
            let answer = loom_core::rt::spawn_blocking(move || {
                let a = loom_core::code_search::find(&root, &project, &query, limit, model, &skip);
                let found: Vec<serde_json::Value> = a.found.iter().map(|f| json!({ "path": f.path, "line": f.line, "head": f.head, "doc": f.doc, "also": f.also, "peek": f.peek })).collect();
                let used: Vec<serde_json::Value> = a.used.iter().map(|(path, line, text)| json!({ "path": path, "line": line, "text": text })).collect();
                json!({ "found": found, "note": a.note, "used": used })
            })
            .await;
            reply(answer.map_err(|_| Error::Failed("the search stopped".into())));
        });
    });
}

/// Worktrees made for tries that won't run, removed with their branches (nothing was done
/// in them yet). Blocking: off loomd's thread.
fn take_back(dirs: &[std::path::PathBuf]) {
    for dir in dirs {
        if let Err(why) = loom_core::worktrees::remove(dir) {
            eprintln!("loomd: a try's worktree {} stays: {why}", dir.display());
        }
    }
}

/// Each try's own session settings (`options`: an object per try, model, effort…), else
/// `tries` with none of their own. Never the mode: a try works as Settings say.
fn try_choices(params: &serde_json::Value) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
    let Some(each) = params["options"].as_array() else {
        return Ok(vec![Default::default(); params["tries"].as_u64().unwrap_or(2).clamp(2, 3) as usize]);
    };
    if !(2..=3).contains(&each.len()) {
        return Err("options: one per try, 2 or 3".into());
    }
    each.iter()
        .map(|o| {
            let o = o.as_object().ok_or("options: an object per try (model, effort…)")?;
            Ok(o.iter().filter(|(id, value)| *id != "mode" && value.is_string()).map(|(id, value)| (id.clone(), value.clone())).collect())
        })
        .collect()
}

/// A try's title with the model and effort it was given ("c12 try 1 · opus high"); None
/// with neither (its own title comes as it works).
fn try_title(card: u32, n: usize, chosen: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let given: Vec<&str> = ["model", "effort"].iter().filter_map(|id| chosen.get(*id)?.as_str()).collect();
    (!given.is_empty()).then(|| format!("c{card} try {n} · {}", given.join(" ")))
}

/// The card and try a try's folder is of (`card-<id>-try-<n>`, as board_tries names them).
fn try_of(dir: &Path) -> Option<(u32, usize)> {
    let (card, n) = dir.file_name()?.to_str()?.strip_prefix("card-")?.split_once("-try-")?;
    Some((card.parse().ok()?, n.parse().ok()?))
}

/// What an agent put on a card is told: the card's words, and how to log its work on it. One
/// of several tries (n of all) leaves the card where it is: the user keeps one try.
fn card_message(card: &loom_core::board::Card, of: Option<(usize, usize)>) -> String {
    let id = card.id;
    let mut message = format!("Work on card c{id} of this project's board: {}", card.title);
    if !card.body.trim().is_empty() {
        message.push_str(&format!("\n\n{}", card.body.trim()));
    }
    match of {
        None => message.push_str(&format!("\n\nWhen it is done, note what you did on c{id} and move it to Done (loom_board_note, loom_board_move).")),
        Some((n, all)) => message.push_str(&format!(
            "\n\nYou are try {n} of {all}: other agents work on the same card at once, each in a worktree of its own, and the user keeps the best. Work and commit only in your folder. When it is done, note what you did on c{id} (loom_board_note), starting with \"Try {n}:\"; leave the card in its lane."
        )),
    }
    message
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn tries_take_a_model_each_never_a_mode() {
        let none = super::try_choices(&json!({ "tries": 3 })).unwrap();
        assert_eq!(none.len(), 3);
        assert!(none.iter().all(|c| c.is_empty() && super::try_title(4, 1, c).is_none()), "no settings of their own: untitled");
        let each = super::try_choices(&json!({ "options": [{ "model": "opus", "effort": "high", "mode": "bypassPermissions" }, { "model": "sonnet", "fast": 1 }] })).unwrap();
        assert_eq!(serde_json::Value::Object(each[0].clone()), json!({ "model": "opus", "effort": "high" }), "the mode is dropped");
        assert_eq!(serde_json::Value::Object(each[1].clone()), json!({ "model": "sonnet" }), "only text values");
        assert_eq!(super::try_title(12, 1, &each[0]).as_deref(), Some("c12 try 1 · opus high"));
        assert!(super::try_choices(&json!({ "options": [{ "model": "opus" }] })).is_err(), "one try is no comparison");
        assert!(super::try_choices(&json!({ "options": ["opus", "sonnet"] })).is_err());
    }

    #[test]
    fn a_tries_folder_says_its_card_and_try() {
        use std::path::Path;
        assert_eq!(super::try_of(Path::new("/w/app.worktrees/card-12-try-3")), Some((12, 3)));
        assert_eq!(super::try_of(Path::new("/w/app.worktrees/fix-tooltip")), None);
        assert_eq!(super::try_of(Path::new("/w/app.worktrees/card-x-try-1")), None);
    }

    #[test]
    fn a_notices_body_is_shown_as_written() {
        assert_eq!(super::plain("a < b && <b>c</b>"), "a &lt; b &amp;&amp; &lt;b&gt;c&lt;/b&gt;");
    }

    #[test]
    fn a_jpeg_from_a_phone_becomes_a_png() {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 3, image::Rgb([200, 30, 30])).write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let png = super::to_png(jpeg.into_inner()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(super::to_png(b"not a picture".to_vec()).is_err());
    }
}
