//! The workspace: the projects and the agents open in them, the conversations closed lately,
//! the scheduled prompts, and what happens to agents over time (idle ones suspended, due
//! prompts sent). What is on screen (which agent has focus, the window) is the UI's.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::{Agent, Event, Origin, Status};
use crate::jobs::Jobs;
use crate::schedule::{self, Schedule};
use crate::unattended::Bounds;
use crate::settings;
use crate::state::{self, Layout, Project, Saved};

/// What the workspace needs of the UI.
pub trait Host {
    /// A new agent's view, and its project's jobs.
    fn agent_jobs(&self, project: &Path) -> Jobs;
    /// A new agent, to place in the UI.
    fn agent_added(&self, agent: &Rc<Agent>);
    /// Something happened to an agent.
    fn agent_event(&self, agent: &Rc<Agent>, event: Event);
    /// A word on the desktop about `agent` (None: about loom itself, with `title`).
    fn notify(&self, agent: Option<&Rc<Agent>>, title: &str, body: &str);
    /// The schedules changed (or one ran): worth saving and showing again.
    fn schedules_changed(&self);
}

/// What a schedule's buttons do.
pub enum Act {
    RunNow,
    Pause,
    Remove,
}

/// A turn quiet this long, nothing accounting for it (a tool, subagents, a question), is
/// stalled (the UI says so; `agent::stalled_after`).
pub const STALLED: Duration = Duration::from_secs(180);

/// Whether the user has an agent in front of them (the UI's answer).
pub type Looking = Rc<dyn Fn(&Agent) -> bool>;

/// What a copy made by loom_new_agent keeps when it compacts, before its brief.
pub(crate) const FORK_COMPACT: &str = "/compact You are a copy of this conversation, about to be given a side task. Keep what that needs: decisions made and why, the files and code involved, what is done and what is open.";

pub struct Workspace {
    pub app_id: String,
    pub projects: RefCell<Vec<Project>>,
    pub agents: RefCell<Vec<Rc<Agent>>>,
    /// Conversations closed lately (to reopen).
    pub closed: RefCell<Vec<Saved>>,
    pub schedules: RefCell<Vec<Schedule>>,
    next_id: Cell<u32>,
    /// Whether the user has an agent in front of them in loom (the UI says; a bridge then
    /// stays quiet about it).
    pub looking: RefCell<Option<Looking>>,
    host: RefCell<Option<Weak<dyn Host>>>,
    me: Weak<Workspace>,
}

impl Workspace {
    pub fn new(app_id: &str) -> Rc<Workspace> {
        Rc::new_cyclic(|me| Workspace {
            app_id: app_id.to_owned(),
            projects: RefCell::default(),
            agents: RefCell::default(),
            closed: RefCell::default(),
            schedules: RefCell::default(),
            next_id: Cell::new(1),
            looking: RefCell::default(),
            host: RefCell::default(),
            me: me.clone(),
        })
    }

    pub fn set_host(&self, host: Weak<dyn Host>) {
        *self.host.borrow_mut() = Some(host);
    }

    fn host(&self) -> Option<Rc<dyn Host>> {
        self.host.borrow().as_ref().and_then(Weak::upgrade)
    }

    /// The saved workspace read back: projects, closed conversations, schedules and agents
    /// (the layout returned has what the UI puts back: focus, pinned, the window). Due
    /// schedules are sent from now on.
    pub fn restore(self: &Rc<Self>) -> Layout {
        let mut layout = state::load(&self.app_id);
        *self.projects.borrow_mut() = std::mem::take(&mut layout.projects);
        *self.closed.borrow_mut() = std::mem::take(&mut layout.closed);
        let mut schedules = std::mem::take(&mut layout.schedules);
        let now = schedule::now();
        // Missed by over an hour while loom was closed: the next one comes as usual.
        for s in schedules.iter_mut().filter(|s| s.next.is_some_and(|t| t < now.timestamp().as_second() - 3600)) {
            s.next = match schedule::next_run(&s.when, &now) {
                Ok((t, true)) => Some(t),
                _ => None,
            };
        }
        *self.schedules.borrow_mut() = schedules;
        for saved in std::mem::take(&mut layout.agents) {
            self.add_agent(saved);
        }
        let weak = Rc::downgrade(self);
        let _ = crate::rt::every(Duration::from_secs(20), move || {
            let Some(ws) = weak.upgrade() else { return false };
            ws.send_due();
            // An overlap of edits (`overview`'s) ages out with no event of its own.
            ws.publish_agents();
            true
        });
        layout
    }

    /// The workspace as saved: agents in their order (`focused` and `pinned` among them),
    /// and the window's size.
    pub fn layout(&self, focused: Option<&Rc<Agent>>, pinned: Option<&Rc<Agent>>, (width, height, maximized): (i32, i32, bool)) -> Layout {
        let order = self.ordered(false);
        let at = |agent: Option<&Rc<Agent>>| agent.and_then(|f| order.iter().position(|a| Rc::ptr_eq(a, f)));
        Layout {
            projects: self.projects.borrow().clone(),
            agents: order.iter().map(|a| a.saved()).collect(),
            focused: at(focused).unwrap_or(0),
            pinned: at(pinned),
            closed: self.closed.borrow().clone(),
            width,
            height,
            maximized,
            schedules: self.schedules.borrow().clone(),
        }
    }

    /// `rename_project`, `set_collapsed`: the project's change, if there is that project
    /// (`project`: its folder). The host saves and redraws after.
    pub fn change_project(&self, params: &Value) -> Result<(), crate::api::Error> {
        use crate::api::Error;
        let path = params["project"].as_str().map(PathBuf::from).ok_or_else(|| Error::Invalid("which project (its folder)?".into()))?;
        let mut projects = self.projects.borrow_mut();
        let project = projects.iter_mut().find(|p| p.path == path).ok_or_else(|| Error::NotFound(format!("project {}", path.display())))?;
        if let Some(name) = params.get("name") {
            project.name = name.as_str().ok_or_else(|| Error::Invalid("name: a string (empty: the folder's)".into()))?.trim().to_owned();
        }
        if let Some(collapsed) = params.get("collapsed") {
            project.collapsed = collapsed.as_bool().ok_or_else(|| Error::Invalid("collapsed: true or false".into()))?;
        }
        drop(projects);
        self.publish_agents();
        Ok(())
    }

    /// `move_agent {agent, by}`: one up (-1) or down (1) among its project's agents; false if
    /// it is at that end already (or no such agent).
    pub fn move_agent(&self, id: u32, by: i32) -> bool {
        let mut agents = self.agents.borrow_mut();
        let Some(agent) = agents.iter().find(|a| a.id == id).cloned() else { return false };
        let mine: Vec<usize> = agents.iter().enumerate().filter(|(_, a)| a.project == agent.project).map(|(i, _)| i).collect();
        let Some(at) = mine.iter().position(|&i| agents[i].id == id) else { return false };
        let to = at as i32 + by;
        if to < 0 || to as usize >= mine.len() {
            return false;
        }
        agents.swap(mine[at], mine[to as usize]);
        drop(agents);
        self.publish_agents();
        true
    }

    /// `move_project {project, by}`: one up or down the sidebar; false at that end.
    pub fn move_project(&self, path: &Path, by: i32) -> bool {
        let mut projects = self.projects.borrow_mut();
        let Some(at) = projects.iter().position(|p| p.path == path) else { return false };
        let to = at as i32 + by;
        if to < 0 || to as usize >= projects.len() {
            return false;
        }
        projects.swap(at, to as usize);
        drop(projects);
        self.publish_agents();
        true
    }

    /// `remove_project`: the project's agents, to close before it goes; a conflict while any
    /// works (the window asks first; through the API, stop them first).
    pub fn project_to_remove(&self, params: &Value) -> Result<(PathBuf, Vec<Rc<Agent>>), crate::api::Error> {
        use crate::api::Error;
        let path = params["project"].as_str().map(PathBuf::from).ok_or_else(|| Error::Invalid("which project (its folder)?".into()))?;
        if !self.projects.borrow().iter().any(|p| p.path == path) {
            return Err(Error::NotFound(format!("project {}", path.display())));
        }
        let agents: Vec<Rc<Agent>> = self.agents.borrow().iter().filter(|a| a.project == path).cloned().collect();
        let busy = agents.iter().filter(|a| a.is_busy() || a.background_running()).count();
        if busy > 0 {
            return Err(Error::Conflict(format!("{busy} of its agents working: stop them first")));
        }
        Ok((path, agents))
    }

    /// A project's name: the one given, else its folder's.
    pub fn project_label(&self, path: &Path) -> String {
        let projects = self.projects.borrow();
        let named = projects.iter().find(|p| p.path == path).map(|p| p.name.trim()).filter(|n| !n.is_empty());
        named.map_or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned()), str::to_owned)
    }

    pub fn ensure_project(&self, path: &Path) {
        let mut projects = self.projects.borrow_mut();
        if !projects.iter().any(|p| p.path == path) {
            projects.push(Project { path: path.to_owned(), collapsed: false, name: String::new() });
        }
    }

    /// An agent opened from `saved`, in its project.
    pub fn add_agent(&self, saved: Saved) -> Rc<Agent> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let project = crate::repos::project_of(&saved.cwd);
        self.ensure_project(&project);
        let host = self.host().expect("a workspace with a UI");
        let jobs = host.agent_jobs(&project);
        let agent = Agent::new(id, saved, project, jobs);
        let weak = Rc::downgrade(&host);
        let ws = self.me.clone();
        agent.on_event(move |agent, event| {
            if let Some(ws) = ws.upgrade() {
                ws.publish_agents();
            }
            if let Some(host) = weak.upgrade() {
                host.agent_event(agent, event);
            }
        });
        // Its todo shown at once (one restored rests until opened: its todo is still news).
        crate::todo::show(agent.id, agent.session_id().as_deref());
        self.agents.borrow_mut().push(agent.clone());
        self.publish_agents();
        // Reopened from `closed` (by the window, or `reopen`): not closed any more.
        self.publish_closed();
        host.agent_added(&agent);
        agent
    }

    /// Closes `agent`: it stops, its conversation is remembered to reopen (one that never
    /// started has nothing to reopen), and it goes (`remove_agent`).
    pub fn close_agent(&self, agent: &Rc<Agent>) {
        agent.stop();
        let saved = agent.saved();
        if saved.session_id.is_some() {
            let mut closed = self.closed.borrow_mut();
            closed.retain(|c| c.session_id != saved.session_id);
            closed.insert(0, saved);
            closed.truncate(state::CLOSED_KEPT);
        }
        self.remove_agent(agent);
    }

    /// Takes `agent` out of the workspace (the UI has closed it): its conversation's
    /// subscribers are told it is gone.
    pub fn remove_agent(&self, agent: &Rc<Agent>) {
        self.agents.borrow_mut().retain(|a| !Rc::ptr_eq(a, agent));
        crate::agent::close_resources(agent.id);
        self.publish_agents();
        self.publish_closed();
    }

    /// The core API's `agents` and `projects` resources made what the workspace has now, in
    /// sidebar order (only what changed goes out).
    ///
    /// An agent: `id`, `title`, `project` (its name), `project_id`, `status` (`suspended`,
    /// `starting`, `idle`, `working`, `blocked`, `failed`), `unseen`, `busy`, `questions` (how
    /// many wait for an answer), `used` (when it was last used), `place` (where it works:
    /// repo, branch, changes), `edited` (files it changed), `awake` (never suspended), `phase`
    /// (what it does now: agent/phase.rs) and `heard` (when it last said anything).
    /// A project: `id`, `name`, `collapsed`.
    pub fn publish_agents(&self) {
        let projects = self
            .projects_in_order()
            .iter()
            .map(|p| json!({ "id": p.path.to_string_lossy(), "name": self.project_label(&p.path), "collapsed": p.collapsed }))
            .collect();
        crate::api::hub().store("projects").set(projects);
        let agents = self.agents_in_order();
        let items = agents
            .iter()
            .map(|agent| {
                let phase = agent.phase();
                json!({
                    "id": agent.id.to_string(),
                    "title": agent.title(),
                    "project": self.project_label(&agent.project),
                    "status": agent.status().css(),
                    "unseen": agent.unseen.get(),
                    "busy": agent.is_busy(),
                    "browsing": agent.is_busy() && agent.browsing.get(),
                    "questions": agent.open_questions().len(),
                    "used": crate::api::time(agent.used.get() as i64),
                    "project_id": agent.project.to_string_lossy(),
                    // The open agent that started it (loom_new_agent), if one is.
                    "parent": agent.parent.as_ref().and_then(|s| agents.iter().find(|p| p.id != agent.id && p.session_id().as_deref() == Some(s.as_str()))).map(|p| p.id.to_string()),
                    "cwd": agent.cwd.to_string_lossy(),
                    // Folders it may work in too (a worktree there is in use).
                    "dirs": agent.dirs.borrow().iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>(),
                    "place": agent.place(),
                    "edited": agent.files().len(),
                    "awake": agent.awake.get(),
                    "quiet": agent.quiet.get(),
                    "options": agent.options(),
                    "chosen": agent.chosen_options(),
                    "stalled": agent.stalled(phase.as_ref()),
                    // What it does now, and when it last said anything: only while a quiet
                    // can be a stall (else it would change with every word, for nothing).
                    "heard": phase.as_ref().filter(|p| p.kind.stalls()).map(|_| crate::api::time(agent.heard())),
                    "phase": phase.map(|p| p.json()),
                    "looking": self.looking.borrow().as_ref().is_some_and(|f| f(agent)),
                    "mode": agent.modes().0,
                    "modes": agent.modes().1,
                    // How the last turn ended: `turns` grows with each one.
                    "last_turn": {
                        "turns": agent.turns_ended.get(),
                        "seconds": agent.last_took.get(),
                        "error": agent.last_error.borrow().clone(),
                        "cancelled": agent.last_cancelled.get(),
                    },
                    // Each grows with its event: `times`, and what the last one was.
                    "failed": { "times": agent.failures.borrow().0, "why": agent.failures.borrow().1 },
                    "unsent": { "times": agent.unsent.get().0, "count": agent.unsent.get().1 },
                    "guarded": { "times": agent.guarded.borrow().0, "why": agent.guarded.borrow().1, "stopped_turn": agent.guarded.borrow().2 },
                })
            })
            .collect();
        crate::api::hub().store("agents").set(items);
        // What waits in each one's input: the user's words, so people's alone (not `agents`,
        // which agents and bridges read).
        let inputs = self
            .agents_in_order()
            .iter()
            .map(|a| {
                let (commands, suggestion) = a.composer();
                let commands: Vec<Value> = commands.into_iter().map(|(name, about)| json!({ "name": name, "about": about })).collect();
                json!({ "id": a.id.to_string(), "draft": a.view.draft(), "draft_images": a.view.draft_images(), "returned": a.view.draft_returned(), "session": a.session_id(), "queued": a.queued(), "commands": commands, "suggestion": suggestion })
            })
            .collect();
        crate::api::hub().store("inputs").set(inputs);
        // What the overview's cards show: people's too (an agent's words, its questions, the
        // files it and another open agent both edited lately).
        let agents = self.agents_in_order();
        // (an agent being closed is still alive here: only the listed ones count)
        let open: Vec<u32> = agents.iter().map(|a| a.id).collect();
        let overlapping = crate::aware::overlapping(&open);
        let cards = agents
            .iter()
            .map(|a| {
                let overlaps: Vec<Value> = overlapping.get(&a.id).into_iter().flatten().map(|(other, file)| json!({ "agent": other.to_string(), "file": file.to_string_lossy() })).collect();
                json!({ "id": a.id.to_string(), "waiting": a.questions().into_iter().map(|(_, title, _)| title).collect::<Vec<_>>(), "questions": a.questions_json(), "reply": a.last_reply(240), "session": a.session_id(), "overlaps": overlaps })
            })
            .collect();
        crate::api::hub().store("overview").set(cards);
    }

    /// The API's `schedules`: `{id, title, prompt, when, next, paused, last_run, folder,
    /// session, verify, max_turns, max_minutes, quiet}` (times RFC 3339).
    pub fn publish_schedules(&self) {
        let items = self
            .schedules
            .borrow()
            .iter()
            .map(|s| {
                json!({
                    "id": s.id.to_string(),
                    "title": s.title,
                    "prompt": s.prompt,
                    "when": s.when,
                    "next": s.next.map(crate::api::time),
                    "paused": s.paused,
                    "last_run": s.last_run.map(crate::api::time),
                    "folder": s.cwd.to_string_lossy(),
                    "session": s.session_id,
                    "verify": s.bounds.verify,
                    "max_turns": s.bounds.max_turns,
                    "max_minutes": s.bounds.max_minutes,
                    "quiet": s.bounds.quiet,
                })
            })
            .collect();
        crate::api::hub().store("schedules").set(items);
    }

    pub fn agent(&self, id: u32) -> Option<Rc<Agent>> {
        self.agents.borrow().iter().find(|a| a.id == id).cloned()
    }

    /// The agent whose process is `pid`: its Claude Code, or a job it ran.
    pub fn agent_of_process(&self, pid: u32) -> Option<u32> {
        let agents = self.agents.borrow();
        agents.iter().find(|a| a.claude_pid() == Some(pid)).map(|a| a.id).or_else(|| agents.iter().find_map(|a| a.jobs.agent_of(pid)))
    }

    /// The open agent with conversation `session`.
    pub fn agent_with_session(&self, session: &str) -> Option<Rc<Agent>> {
        self.agents.borrow().iter().find(|a| a.session_id().as_deref() == Some(session)).cloned()
    }

    /// The projects in sidebar order: with sorting on, those with an agent waiting for you
    /// first.
    pub fn projects_in_order(&self) -> Vec<Project> {
        let mut projects = self.projects.borrow().clone();
        if settings::get().sort_by_urgency {
            let agents = self.agents.borrow();
            let needs_you = |p: &Project| agents.iter().any(|a| a.project == p.path && a.status() == Status::Blocked);
            projects.sort_by_key(|p| !needs_you(p));
        }
        projects
    }

    /// Agents in sidebar order: by project, each where it was put; with sorting on, one that
    /// needs you goes up until answered, then back to its place.
    pub fn agents_in_order(&self) -> Vec<Rc<Agent>> {
        self.ordered(settings::get().sort_by_urgency)
    }

    /// `urgent`: those waiting for you first. What is saved is the order without that.
    pub fn ordered(&self, urgent: bool) -> Vec<Rc<Agent>> {
        let projects = if urgent { self.projects_in_order() } else { self.projects.borrow().clone() };
        let agents = self.agents.borrow();
        let mut ordered: Vec<Rc<Agent>> = Vec::new();
        for project in &projects {
            let mut mine: Vec<Rc<Agent>> = agents.iter().filter(|a| a.project == project.path).cloned().collect();
            if urgent {
                mine.sort_by_key(|a| a.status() != Status::Blocked);
            }
            ordered.extend(mine);
        }
        // Any agent whose project is missing from the list still counts.
        ordered.extend(agents.iter().filter(|a| !projects.iter().any(|p| p.path == a.project)).cloned());
        ordered
    }

    /// Agents idle for longer than the settings say, and out of `in_view`, suspended (those
    /// with a long conversation compacted first, so resuming reads less).
    pub fn suspend_idle(&self, in_view: impl Fn(&Rc<Agent>) -> bool) {
        // (LOOM_IDLE_MINUTES: a debug build's, for tests)
        let minutes = std::env::var("LOOM_IDLE_MINUTES").ok().filter(|_| cfg!(debug_assertions)).and_then(|m| m.parse().ok()).unwrap_or(settings::get().idle_minutes);
        if minutes == 0 {
            return;
        }
        let limit = Duration::from_secs(minutes * 60);
        let s = settings::get();
        let agents = self.agents.borrow().clone();
        for agent in agents {
            // A workflow it launched still runs: suspending it would stop the workflow.
            if agent.status() == Status::Idle && !in_view(&agent) && !agent.awake.get() && !agent.background_running() && agent.last_active.get().elapsed() > limit {
                // A draft in its input: something is still being said to it, nothing changes.
                // A command's output waiting for the next message would go in front of /compact.
                if s.rest_compact && agent.view.context_used() >= s.rest_compact_tokens && agent.view.draft().trim().is_empty() && !agent.has_pending() {
                    agent.compact_then_rest();
                } else {
                    agent.suspend();
                }
            }
        }
    }

    // ---- what agents ask (loom's MCP tools) --------------------------------------------------

    /// A request from agent `id`'s MCP tools that needs no UI: its project's jobs, the agents,
    /// the Notes vault. None: one for the UI (opening a file, a notice).
    pub fn answer(&self, id: u32, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let agent = self.agent(id);
        let gone = || "this agent is no longer open in loom".to_owned();
        let name = || params["name"].as_str().filter(|n| !n.is_empty()).map(str::to_owned).ok_or("a job name is needed".to_owned());
        let job = |agent: &Agent, name: &str| agent.jobs.named(name).ok_or_else(|| format!("no job named {name}"));
        Some(match method {
            "run_job" => (|| {
                let agent = agent.as_ref().ok_or_else(gone)?;
                let name = name()?;
                let command = params["command"].as_str().filter(|c| !c.trim().is_empty()).ok_or("a command is needed")?;
                // A folder of its own: a repo inside the project, say (relative to the agent's).
                let cwd = match params["cwd"].as_str().filter(|c| !c.is_empty()) {
                    Some(dir) => {
                        let dir = agent.cwd.join(state::expand(Path::new(dir)));
                        if !dir.is_dir() {
                            return Err(format!("{} is not a folder", dir.display()));
                        }
                        Some(dir)
                    }
                    // A worktree's agent: in its worktree, not the project's main checkout.
                    None => crate::worktrees::made_from(&agent.cwd).map(|_| agent.cwd.clone()),
                };
                agent.jobs.run_named(&name, command, params["restart"].as_bool().unwrap_or(false), cwd, Some(agent.id))?;
                Ok(json!({ "name": name }))
            })(),
            "job_output" => (|| {
                let agent = agent.as_ref().ok_or_else(gone)?;
                let name = name()?;
                let job = job(agent, &name)?;
                let lines = params["lines"].as_u64().unwrap_or(60).clamp(1, 2000) as usize;
                // How long its run has gone on, and whether it waits for a lock: a waiter is
                // told why a job says nothing.
                let seconds = crate::jobs_api::started(job.id).map(|at| (crate::state::now() as i64 - at).max(0));
                Ok(json!({ "name": name, "running": job.running, "exit_code": job.exit_code, "output": agent.jobs.output(job.id, lines), "command": job.command, "seconds": seconds, "queued": job.running && agent.jobs.queued(job.id) }))
            })(),
            "stop_job" => (|| {
                let agent = agent.as_ref().ok_or_else(gone)?;
                agent.jobs.stop(job(agent, &name()?)?.id);
                Ok(json!({}))
            })(),
            "list_jobs" => agent
                .as_ref()
                .ok_or_else(gone)
                .map(|agent| json!(agent.jobs.list().into_iter().map(|j| json!({ "name": j.name, "running": j.running, "exit_code": j.exit_code })).collect::<Vec<_>>())),
            // Its project's board (board.rs), filed as the agent.
            m @ ("board" | "board_add" | "board_move" | "board_edit") => (|| {
                let agent = agent.as_ref().ok_or_else(gone)?;
                if m != "board" {
                    agent.used_board();
                }
                crate::board::act(&agent.project, m, params, &agent.title()).expect("a board command")
            })(),
            // Its todo (todo.rs), or another agent's in its repository (`agent`: its title or id).
            "todo" => (|| {
                let me = agent.as_ref().ok_or_else(gone)?;
                let Some(title) = params["agent"].as_str().filter(|t| !t.is_empty()) else { return Ok(crate::todo::get(id)) };
                let named: Vec<Rc<Agent>> = self.agents_in_order().into_iter().filter(|a| a.id != id && crate::aware::same_repo(a, me) && (a.title() == title || a.id.to_string() == title)).collect();
                match named.as_slice() {
                    [one] => Ok(crate::todo::get(one.id)),
                    [] => Err(format!("no other agent named {title} in this repository or its worktrees")),
                    _ => Err(format!("{} agents are named {title}: give its id, from loom_agents", named.len())),
                }
            })(),
            // A short message to another agent of its repository (aware.rs keeps the pace), sent
            // as a message would be: after its turn if it is working.
            "tell" => agent.as_ref().ok_or_else(gone).and_then(|me| {
                if !settings::get().agent_messages {
                    return Err("The user turned messages between agents off in loom's Settings.".into());
                }
                let to = params["agent"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("which agent? its title or id, from loom_agents")?;
                let named: Vec<Rc<Agent>> = self.agents_in_order().into_iter().filter(|a| a.id != id && crate::aware::same_repo(a, me) && (a.title() == to || a.id.to_string() == to)).collect();
                let other = match named.as_slice() {
                    [one] => one.clone(),
                    [] => return Err(format!("no other agent named {to} in this repository or its worktrees")),
                    _ => return Err(format!("{} agents are named {to}: give its id, from loom_agents", named.len())),
                };
                let text = crate::aware::tell(me, &other, params["message"].as_str().unwrap_or_default())?;
                // (read before it is sent: it gets it when its turn ends)
                let working = other.is_busy();
                other.submit_with(text, Vec::new());
                Ok(json!({ "to": other.title(), "working": working }))
            }),
            // Files or folders it works on, for the others of its project to keep off (aware.rs).
            "claim" => agent.as_ref().ok_or_else(gone).and_then(|me| {
                let paths: Vec<PathBuf> = params["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|p| !p.trim().is_empty()).map(|p| state::expand(Path::new(p.trim()))).collect();
                if params["release"].as_bool() == Some(true) {
                    let gone = crate::aware::release(me, &paths);
                    return Ok(json!({ "said": format!("Let go of {gone} claimed path{}.", if gone == 1 { "" } else { "s" }) }));
                }
                if !settings::get().agent_messages {
                    return Err("The user turned messages between agents off in loom's Settings.".into());
                }
                crate::aware::claim(me, &paths, params["why"].as_str().unwrap_or_default()).map(|said| json!({ "said": said }))
            }),
            "todo_set" => agent.as_ref().ok_or_else(gone).and_then(|a| crate::todo::set(id, a.session_id().as_deref(), params)),
            "todo_step" => agent.as_ref().ok_or_else(gone).and_then(|a| {
                let at = params["step"].as_str().map(str::to_owned).or_else(|| params["step"].as_u64().map(|n| n.to_string())).ok_or("which step? its place, such as 2 or 2.1")?;
                crate::todo::step(id, a.session_id().as_deref(), &at, params, &a.cwd)
            }),
            // What only the user can do, and the files it made for them (lists.rs).
            "your_move" => agent.as_ref().ok_or_else(gone).and_then(|_| crate::lists::add_moves(id, params)),
            "your_move_done" => agent.as_ref().ok_or_else(gone).and_then(|_| crate::lists::move_done(id, params)),
            "made" => agent.as_ref().ok_or_else(gone).and_then(|a| crate::lists::made(id, &crate::lists::existing(&a.cwd, params)?)),
            "widget" => agent.as_ref().ok_or_else(gone).and_then(|_| crate::lists::widget(id, params)),
            // A lasting decision, proposed for the user to confirm (decisions.rs).
            "decision" => agent.as_ref().ok_or_else(gone).and_then(|a| crate::decisions::propose(&a.project, &self.project_label(&a.project), &a.title(), a.session_id().as_deref(), &a.cwd, params)),
            // Another agent (the user allowed it: loom's hook asks every time), new or a copy of
            // this one (compacted first), given `brief` as its first message.
            "new_agent" => agent.as_ref().ok_or_else(gone).and_then(|a| {
                let brief = params["brief"].as_str().map(str::trim).filter(|b| !b.is_empty()).ok_or("the brief: what the new agent is to do, and what it needs to know")?.to_owned();
                let title = params["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
                if params["fork"].as_bool() == Some(true) {
                    a.fork(None, String::new(), title, vec![(FORK_COMPACT.to_owned(), Origin::Loom), (brief, Origin::Agent)]);
                    return Ok(json!({ "started": "a copy of you, compacted, then given the brief" }));
                }
                let folder = match params["folder"].as_str().filter(|f| !f.is_empty()) {
                    None => a.project.clone(),
                    Some(f) => crate::project_files::inside(f, &crate::project_files::projects()).map_err(|_| format!("{f}: not a project of loom's sidebar"))?,
                };
                let mut saved = state::Saved::new(folder);
                if let Some(title) = title {
                    (saved.title, saved.named) = (title, true);
                }
                saved.parent = a.session_id();
                let new = self.add_agent(saved);
                new.submit_with(brief, Vec::new());
                self.publish_agents();
                Ok(json!({ "started": new.title(), "agent": new.id }))
            }),
            // A prompt to itself later, in this conversation (schedule.rs), as the user would set it.
            "schedule" => agent.as_ref().ok_or_else(gone).and_then(|a| {
                let prompt = params["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("what should it say then?")?;
                let when = params["when"].as_str().map(str::trim).filter(|w| !w.is_empty()).ok_or("when? 09:00, weekdays 9:30, every 2h, in 20m…")?;
                // (a check command is the user's to set, never an agent's)
                self.schedule(a, prompt.to_owned(), when.to_owned(), true, Bounds::default(), Origin::Agent).map(|()| json!({}))
            }),
            // Its project's browser (browser.rs), started if it isn't running.
            "browser" => agent.as_ref().ok_or_else(gone).and_then(|agent| crate::browser::open(&agent.project, params["show"].as_bool() == Some(true))),
            // One of the user's own tool servers, switched on for the agent that asks.
            "mcp_on" => agent.as_ref().ok_or_else(gone).and_then(|agent| agent.mcp_wanted(params["server"].as_str().unwrap_or_default()).map(|()| json!({}))),
            // The Notes vault, for the MCP server's note tools (null: Notes is off).
            "notes_info" => Ok(json!({ "vault": crate::vault::current().map(|v| v.to_string_lossy().into_owned()) })),
            // Meaning search as Settings has it, for loom_find and the note search.
            "embed_info" => {
                let s = crate::settings::get();
                Ok(json!({ "code": s.embed_code, "notes": s.embed_notes, "model": s.embed_model, "url": s.embed_url }))
            }
            // An agent's search is about to ask Ollama: seen as use, and Ollama started if loom
            // started it before and it isn't running (`starting`: worth waiting for).
            "embed_wake" => {
                let s = crate::settings::get();
                Ok(json!({ "starting": (s.embed_code || s.embed_notes) && crate::embed::wake_soon(crate::embed::Model::from_settings(&s)) }))
            }
            "list_agents" => Ok(json!(
                self.agents_in_order()
                    .iter()
                    .map(|a| json!({ "id": a.id.to_string(), "title": a.title(), "project": a.project.to_string_lossy(), "status": a.status().css(), "you": a.id == id }))
                    .collect::<Vec<_>>()
            )),
            _ => return None,
        })
    }

    // ---- scheduled prompts --------------------------------------------------------------

    /// A new schedule: `prompt` sent `when` to `agent`'s conversation (`same`) or a new one in
    /// its folder, each run within `bounds`, sent as `origin`'s (a person's `!command` runs).
    /// Err: `when` makes no sense.
    pub fn schedule(&self, agent: &Agent, prompt: String, when: String, same: bool, bounds: Bounds, origin: Origin) -> Result<(), String> {
        let (next, _) = schedule::next_run(&when, &schedule::now())?;
        let id = self.schedules.borrow().iter().map(|s| s.id).max().unwrap_or(0) + 1;
        self.schedules.borrow_mut().push(Schedule {
            id,
            cwd: agent.cwd.clone(),
            session_id: if same { agent.session_id() } else { None },
            title: agent.title(),
            prompt,
            when,
            next: Some(next),
            paused: false,
            last_run: None,
            held: false,
            bounds,
            origin,
        });
        if let Some(host) = self.host() {
            host.schedules_changed();
        }
        Ok(())
    }

    /// `schedules` in the API, and `schedule_act {id, act: run_now | pause | remove}` (pause
    /// toggles), for people.
    pub fn serve_schedules(self: &Rc<Self>) {
        self.publish_schedules();
        let weak = Rc::downgrade(self);
        crate::api::hub().handle("schedule_act", move |who, params| {
            use crate::api::{Error, Principal};
            if !matches!(who, Principal::Window | Principal::Cli) {
                return Err(Error::Forbidden("schedules, but for people".into()));
            }
            let ws = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            let id: u64 = params["id"].as_str().and_then(|i| i.parse().ok()).ok_or_else(|| Error::Invalid("which schedule?".into()))?;
            if !ws.schedules.borrow().iter().any(|s| s.id == id) {
                return Err(Error::NotFound(format!("schedule {id}")));
            }
            let act = match params["act"].as_str() {
                Some("run_now") => Act::RunNow,
                Some("pause") => Act::Pause,
                Some("remove") => Act::Remove,
                _ => return Err(Error::Invalid("act: run_now, pause or remove".into())),
            };
            // Published by the host (`schedules_changed`).
            ws.act(id, act);
            Ok(serde_json::json!({}))
        });
    }

    /// The API's `closed`: conversations closed lately, newest first, `{id: its session, title,
    /// folder, used}`.
    pub fn publish_closed(&self) {
        let items = self
            .closed
            .borrow()
            .iter()
            .filter_map(|c| Some(json!({ "id": c.session_id.clone()?, "title": c.title, "folder": c.cwd.to_string_lossy(), "used": crate::api::time(c.used as i64) })))
            .collect();
        crate::api::hub().store("closed").set(items);
    }

    /// Conversations in the API, for people: `closed` and `reopen {session}` (one closed
    /// lately), `past_conversations {folder?}` (Claude Code's, newest first),
    /// `search_conversations {query, folder?}` (those with a message holding its words) and
    /// `resume {session, folder}` (one of those, as an agent); `schedule_new {agent,
    /// prompt, when, same?, verify?, max_turns?, quiet?}`; and `recent_edits` (who is on what).
    pub fn serve_conversations(self: &Rc<Self>) {
        use crate::api::{Error, Principal};
        let people = |who: &Principal| matches!(who, Principal::Window | Principal::Cli);
        self.publish_closed();
        let hub = crate::api::hub();
        let weak = Rc::downgrade(self);
        hub.handle("reopen", move |who, params| {
            if !people(who) {
                return Err(Error::Forbidden("reopening, but for people".into()));
            }
            let ws = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            let session = params["session"].as_str().ok_or_else(|| Error::Invalid("which conversation (its session)?".into()))?;
            // Open already (resumed meanwhile): that one, never a second agent on it.
            if let Some(open) = ws.agent_with_session(session) {
                ws.closed.borrow_mut().retain(|c| c.session_id.as_deref() != Some(session));
                ws.publish_closed();
                return Ok(json!({ "agent": open.id.to_string() }));
            }
            let saved = ws.closed.borrow().iter().find(|c| c.session_id.as_deref() == Some(session)).cloned();
            let saved = saved.ok_or_else(|| Error::NotFound(format!("closed conversation {session}")))?;
            ws.closed.borrow_mut().retain(|c| *c != saved);
            ws.publish_closed();
            let agent = ws.add_agent(saved);
            Ok(json!({ "agent": agent.id.to_string() }))
        });
        hub.handle_later("past_conversations", move |who, params, reply| {
            if !people(who) {
                return reply(Err(Error::Forbidden("past conversations, but for people".into())));
            }
            let folder = params["folder"].as_str().map(|f| state::expand(Path::new(f)));
            past(move |listed| {
                reply(match listed {
                    Ok(all) => Ok(json!({
                        "conversations": all
                            .iter()
                            .filter(|p| folder.as_ref().is_none_or(|f| p.cwd.starts_with(f)))
                            .take(200)
                            .map(|p| json!({ "session": p.session_id, "title": p.title, "folder": p.cwd.to_string_lossy(), "updated": p.updated }))
                            .collect::<Vec<_>>(),
                    })),
                    Err(why) => Err(Error::Failed(why)),
                });
            });
        });
        hub.handle_later("search_conversations", move |who, params, reply| {
            if !people(who) {
                return reply(Err(Error::Forbidden("searching conversations, but for people".into())));
            }
            let Some(query) = params["query"].as_str().filter(|q| !q.trim().is_empty()).map(str::to_owned) else {
                return reply(Err(Error::Invalid("search_conversations needs words to find".into())));
            };
            // Searched as the user types: each search stops once a newer one is asked.
            static SEARCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let asked = SEARCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let folders = match params["folder"].as_str() {
                Some(folder) => vec![state::expand(Path::new(folder))],
                None => crate::project_files::projects(),
            };
            past(move |listed| {
                let mine: Vec<crate::history::Past> = match listed {
                    Ok(all) => all.into_iter().filter(|p| folders.iter().any(|f| p.cwd.starts_with(f))).collect(),
                    Err(why) => return reply(Err(Error::Failed(why))),
                };
                crate::rt::spawn_local(async move {
                    let sessions: Vec<String> = mine.iter().map(|p| p.session_id.clone()).collect();
                    // Newest first (as listed), 30 at most: enough to pick from, and the search stops there.
                    let superseded = move || SEARCHES.load(std::sync::atomic::Ordering::Relaxed) != asked;
                    let Ok(found) = crate::rt::spawn_blocking(move || crate::provider::search(&sessions, &query, 30, &superseded)).await else {
                        return reply(Err(Error::Failed("the search stopped unexpectedly".into())));
                    };
                    let Some(found) = found else {
                        return reply(Err(Error::Failed("a newer search took its place".into())));
                    };
                    let found: Vec<Value> = found
                        .iter()
                        .filter_map(|(session, snippet)| {
                            let p = mine.iter().find(|p| p.session_id == *session)?;
                            Some(json!({ "session": session, "title": p.title, "folder": p.cwd.to_string_lossy(), "updated": p.updated, "snippet": snippet }))
                        })
                        .collect();
                    reply(Ok(json!({ "found": found })));
                });
            });
        });
        let weak = Rc::downgrade(self);
        hub.handle("resume", move |who, params| {
            if !people(who) {
                return Err(Error::Forbidden("resuming, but for people".into()));
            }
            let ws = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            let session = params["session"].as_str().ok_or_else(|| Error::Invalid("which conversation (its session)?".into()))?;
            let folder = params["folder"].as_str().map(|f| state::expand(Path::new(f))).ok_or_else(|| Error::Invalid("resume needs its folder".into()))?;
            if !folder.is_absolute() {
                return Err(Error::Invalid(format!("{} is not a full path", folder.display())));
            }
            // Not closed any more (were it among them), and never a second agent on it.
            ws.closed.borrow_mut().retain(|c| c.session_id.as_deref() != Some(session));
            if let Some(open) = ws.agent_with_session(session) {
                ws.publish_closed();
                return Ok(json!({ "agent": open.id.to_string() }));
            }
            // A folder gone since: its project, else home (as the window resumes it).
            let saved = Saved { cwd: start_folder(&folder), session_id: Some(session.to_owned()), title: params["title"].as_str().unwrap_or("").to_owned(), named: false, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: state::now(), awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
            let agent = ws.add_agent(saved);
            Ok(json!({ "agent": agent.id.to_string() }))
        });
        let weak = Rc::downgrade(self);
        hub.handle("schedule_new", move |who, params| {
            if !people(who) {
                return Err(Error::Forbidden("schedules, but for people".into()));
            }
            let ws = weak.upgrade().ok_or_else(|| Error::NotFound("loom".into()))?;
            let id = params["agent"].as_str().and_then(|a| a.parse().ok()).ok_or_else(|| Error::Invalid("which agent?".into()))?;
            let agent = ws.agent(id).ok_or_else(|| Error::NotFound(format!("agent {id}")))?;
            let prompt = params["prompt"].as_str().filter(|p| !p.trim().is_empty()).ok_or_else(|| Error::Invalid("schedule_new needs a prompt".into()))?;
            let when = params["when"].as_str().ok_or_else(|| Error::Invalid("when? (09:00, weekdays 9:30, every 2h, in 20m…)".into()))?;
            let bounds = Bounds::from_params(params).map_err(Error::Invalid)?;
            // A check runs a command unattended, later: set in loom's window only (an agent's
            // own process passes for the CLI).
            if bounds.verify.is_some() && *who != Principal::Window {
                return Err(Error::Forbidden("a check command, but from loom's window".into()));
            }
            // Published by the host (`schedules_changed`).
            // A `!command` too, as the check: later and unattended, so the window's only.
            let origin = if *who == Principal::Window { Origin::Person } else { Origin::Agent };
            ws.schedule(&agent, prompt.to_owned(), when.to_owned(), params["same"].as_bool().unwrap_or(true), bounds, origin).map_err(Error::Invalid)?;
            Ok(json!({}))
        });
        // The files each agent edited lately: the agents' words about their work, so people's.
        hub.handle("recent_edits", move |who, _| if people(who) { Ok(crate::aware::recent()) } else { Err(Error::Forbidden("recent edits, but for people".into())) });
    }

    /// A schedule's button pressed.
    pub fn act(&self, id: u64, act: Act) {
        match act {
            // It says so itself.
            Act::RunNow => return self.run_schedule(id, true),
            Act::Pause => {
                if let Some(s) = self.schedules.borrow_mut().iter_mut().find(|s| s.id == id) {
                    s.paused = !s.paused;
                    if !s.paused {
                        s.next = schedule::next_run(&s.when, &schedule::now()).ok().filter(|(_, repeats)| *repeats).map(|(t, _)| t).or(s.next);
                    }
                }
            }
            Act::Remove => self.schedules.borrow_mut().retain(|s| s.id != id),
        }
        if let Some(host) = self.host() {
            host.schedules_changed();
        }
    }

    /// Sends the prompts that are due, and continues turns the usage limit stopped once it resets.
    pub fn send_due(&self) {
        let clock = schedule::now();
        let now = clock.timestamp().as_second();
        // Missed by over an hour (the laptop slept): skipped, the next one comes as usual. Not
        // one the usage brake held: it is owed, and goes now.
        for s in self.schedules.borrow_mut().iter_mut().filter(|s| !s.paused && !s.held && s.next.is_some_and(|t| t < now - 3600)) {
            s.next = schedule::next_run(&s.when, &clock).ok().filter(|(_, repeats)| *repeats).map(|(t, _)| t);
        }
        let due: Vec<u64> = self.schedules.borrow().iter().filter(|s| !s.paused && s.next.is_some_and(|t| t <= now)).map(|s| s.id).collect();
        for id in due {
            self.run_schedule(id, false);
        }
        // Turns the usage limit stopped, whose limit has reset (a closed agent is not here).
        let agents = self.agents.borrow().clone();
        for agent in agents {
            agent.continue_due(now);
        }
    }

    /// Sends a scheduled prompt: to its conversation (reopened if closed), or a new one.
    /// `by_hand`: Run now (the schedule keeps its next time).
    pub fn run_schedule(&self, id: u64, by_hand: bool) {
        let Some(schedule) = self.schedules.borrow().iter().find(|s| s.id == id).cloned() else { return };
        let host = self.host();
        if !schedule.cwd.is_dir() {
            // Its folder is gone: nothing to run in. Paused, and said so.
            if let Some(s) = self.schedules.borrow_mut().iter_mut().find(|s| s.id == id) {
                s.paused = true;
            }
            if let Some(host) = &host {
                host.notify(None, "A scheduled prompt was paused", &format!("Its folder no longer exists: {}", schedule.cwd.display()));
                host.schedules_changed();
            }
            return;
        }
        // Held by the usage brake (Run now never is, being the user's own doing).
        if !by_hand && let Some(brake) = crate::unattended::brake_now() {
            return self.hold_schedule(&schedule, &brake);
        }
        let cwd = schedule.cwd.clone();
        let agent = match &schedule.session_id {
            Some(session) => self.agent_with_session(session).unwrap_or_else(|| {
                self.closed.borrow_mut().retain(|c| c.session_id.as_deref() != Some(session.as_str()));
                self.add_agent(Saved { cwd, session_id: Some(session.clone()), title: schedule.title.clone(), named: false, draft: String::new(), draft_images: Vec::new(), used: state::now(), awake: false, quiet: false, dirs: Vec::new(), options: Value::Null, chosen: json!({}), mode: String::new(), parent: None })
            }),
            None => self.add_agent(Saved::new(cwd)),
        };
        // (one without bounds leaves a run under way in its conversation be)
        if schedule.bounds.is_set() {
            agent.start_run(schedule.bounds.clone());
        }
        agent.submit_from(schedule.prompt.clone(), Vec::new(), schedule.origin);
        let now = schedule::now();
        if let Some(s) = self.schedules.borrow_mut().iter_mut().find(|s| s.id == id) {
            s.last_run = Some(now.timestamp().as_second());
            if !by_hand {
                s.held = false;
                s.next = match schedule::next_run(&s.when, &now) {
                    Ok((t, true)) => Some(t),
                    _ => None,
                };
            }
        }
        if let Some(host) = &host {
            // A quiet one speaks up only if its run has something to report.
            if !by_hand && settings::get().notify_done && !agent.quiet.get() && !schedule.bounds.quiet {
                host.notify(Some(&agent), &agent.title(), "Scheduled prompt sent");
            }
            host.schedules_changed();
        }
    }
}

impl Workspace {
    /// A scheduled prompt the usage brake holds: it fires a minute after the window resets
    /// (its next time moved there, so saved, and no copies pile up meanwhile), said in its
    /// conversation if open (and so on Telegram) and on the desktop as a sent one would be.
    fn hold_schedule(&self, schedule: &Schedule, brake: &crate::unattended::Brake) {
        let at = brake.resets + 60;
        if let Some(s) = self.schedules.borrow_mut().iter_mut().find(|s| s.id == schedule.id) {
            s.next = Some(at);
            s.held = true;
        }
        let resumes = schedule::local(at, "%a %H:%M");
        let agent = schedule.session_id.as_deref().and_then(|s| self.agent_with_session(s));
        if let Some(agent) = &agent {
            agent.guard_stop(&format!("Paused: {}. The scheduled prompt goes at {resumes}, once it resets.", brake.describe()), format!("scheduled prompt paused by the usage brake: {}; it goes at {resumes}", brake.describe()), false);
        }
        if let Some(host) = self.host() {
            // With no conversation open to say it in (nor Telegram), the desktop always does.
            let told = |a: &Rc<Agent>| settings::get().notify_done && !a.quiet.get() && !schedule.bounds.quiet;
            if agent.as_ref().is_none_or(told) {
                let title = agent.as_ref().map_or_else(|| schedule.title.clone(), |a| a.title());
                host.notify(agent.as_ref(), &title, &format!("Scheduled prompt paused: {}. It goes at {resumes}.", brake.describe()));
            }
            host.schedules_changed();
        }
    }
}

/// Claude Code's past conversations, listed once for all who ask meanwhile, and kept a
/// moment (each listing reads every conversation file).
pub fn past(done: impl FnOnce(Result<Vec<crate::history::Past>, String>) + 'static) {
    let fresh = KEPT.with_borrow(|k| k.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(30)).map(|(_, all)| all.clone()));
    if let Some(all) = fresh {
        return done(Ok(all));
    }
    let now = LISTINGS.get();
    // A listing under way since the last change: waited for. One begun before it (stale): its
    // waiters move to a new one.
    let joined = WAITING.with_borrow_mut(|w| match w {
        Some((of, waiting)) if *of == now => {
            waiting.push(Box::new(done));
            None
        }
        stale => {
            let mut waiting = stale.take().map(|(_, w)| w).unwrap_or_default();
            waiting.push(Box::new(done));
            *stale = Some((now, waiting));
            Some(now)
        }
    });
    let Some(of) = joined else { return };
    let _ = crate::history::list(move |listed| {
        // Overtaken (a conversation began meanwhile): not kept; its waiters (if no newer
        // listing took them) ask again, which lists anew.
        if LISTINGS.get() != of {
            let mine = WAITING.with_borrow(|w| w.as_ref().is_some_and(|(at, _)| *at == of));
            if mine {
                for done in WAITING.with_borrow_mut(Option::take).map(|(_, w)| w).unwrap_or_default() {
                    past(done);
                }
            }
            return;
        }
        if let Ok(all) = &listed {
            KEPT.with_borrow_mut(|k| *k = Some((std::time::Instant::now(), all.clone())));
        }
        for done in WAITING.with_borrow_mut(Option::take).map(|(_, w)| w).unwrap_or_default() {
            done(listed.clone());
        }
    });
}

type Waiting = Vec<Box<dyn FnOnce(Result<Vec<crate::history::Past>, String>)>>;

thread_local! {
    /// The last listing of past conversations, and when it was made.
    static KEPT: RefCell<Option<(std::time::Instant, Vec<crate::history::Past>)>> = const { RefCell::new(None) };
    /// The listing under way (begun at which change), and who waits for it.
    static WAITING: RefCell<Option<(u64, Waiting)>> = const { RefCell::new(None) };
    /// Changes so far (a conversation began): a listing begun before the last is stale.
    static LISTINGS: Cell<u64> = const { Cell::new(0) };
}

/// The listing kept is stale (a conversation began): the next `past` lists again, and one
/// under way isn't kept.
pub fn forget_past() {
    KEPT.with_borrow_mut(|k| *k = None);
    LISTINGS.set(LISTINGS.get() + 1);
}

/// Where a folder's conversation can still start: the folder, its project, else home.
pub fn start_folder(cwd: &Path) -> PathBuf {
    [cwd.to_owned(), crate::repos::project_of(cwd), crate::paths::home()].into_iter().find(|d| d.is_dir()).unwrap_or_else(|| cwd.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tell_and_claim_heed_the_setting_and_same_titles_ask_for_the_id() {
        let ws = Workspace::new("loom-test");
        let p = Path::new("/nonexistent/loom-ws-tell/p");
        let agent = |id: u32, title: &str| {
            let mut saved = Saved::new(p.to_owned());
            saved.title = title.to_owned();
            Agent::new(id, saved, p.to_owned(), Jobs::new(p.to_owned()).0)
        };
        ws.agents.borrow_mut().extend([agent(1, "me"), agent(2, "twin"), agent(3, "twin")]);
        let call = |method: &str, params: Value| ws.answer(1, method, &params).expect("answered here");
        settings::adopt(settings::Settings { agent_messages: false, ..settings::get() });
        assert!(call("tell", json!({ "agent": "2", "message": "hi" })).unwrap_err().contains("turned messages between agents off"));
        assert!(call("claim", json!({ "paths": ["src"] })).unwrap_err().contains("turned messages between agents off"));
        assert!(call("claim", json!({ "paths": ["src"], "release": true })).is_ok(), "letting go still works");
        settings::adopt(settings::Settings { agent_messages: true, ..settings::get() });
        assert_eq!(call("tell", json!({ "agent": "twin", "message": "hi" })).unwrap_err(), "2 agents are named twin: give its id, from loom_agents");
        assert!(call("tell", json!({ "agent": "nobody", "message": "hi" })).unwrap_err().contains("no other agent named nobody"));
    }

    #[test]
    fn overview_cards_name_the_files_two_open_agents_both_edited_lately() {
        let ws = Workspace::new("loom-test");
        let p = Path::new("/nonexistent/loom-ws-overlap/p");
        let agent = |id: u32| Agent::new(id, Saved::new(p.to_owned()), p.to_owned(), Jobs::new(p.to_owned()).0);
        let (a, b, c) = (agent(9_951), agent(9_952), agent(9_953));
        ws.agents.borrow_mut().extend([a.clone(), b.clone(), c.clone()]);
        crate::aware::edited(&a, &p.join("src/api.rs"));
        crate::aware::edited(&b, &p.join("src/api.rs"));
        crate::aware::edited(&c, &p.join("README.md"));
        ws.publish_agents();
        let overlaps = |id: u32| crate::api::hub().store("overview").get(&id.to_string()).map(|card| card["overlaps"].clone());
        assert_eq!(overlaps(a.id), Some(json!([{ "agent": "9952", "file": "src/api.rs" }])));
        assert_eq!(overlaps(b.id), Some(json!([{ "agent": "9951", "file": "src/api.rs" }])));
        assert_eq!(overlaps(c.id), Some(json!([])), "no file in common");
        // Aged out: gone at the next publish (the 20 s timer's, with no event of its own).
        crate::aware::age_edits(a.id, Duration::from_secs(31 * 60));
        ws.publish_agents();
        assert_eq!(overlaps(b.id), Some(json!([])), "aged out");
        crate::aware::edited(&a, &p.join("src/api.rs"));
        ws.publish_agents();
        assert_eq!(overlaps(b.id), Some(json!([{ "agent": "9951", "file": "src/api.rs" }])), "edited again");
        // Closed (taken out of the workspace, still alive while it goes): no overlap left.
        ws.agents.borrow_mut().retain(|x| x.id != b.id);
        ws.publish_agents();
        assert_eq!(overlaps(a.id), Some(json!([])));
    }
}
