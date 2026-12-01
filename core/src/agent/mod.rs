//! One agent: its Claude Code process, its session, and what it shows (chat, jobs, files).
//!
//! An agent can be suspended (no process, just the session id) and resumed:
//! `session/load` replays the conversation, so closing loom or idling frees the memory without
//! losing anything but a turn in flight.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::jobs::Jobs;
use crate::provider::{self, Conn, Incoming};
use crate::rt::Timer;
use crate::state::Saved;
use crate::unattended::{Bounds, Run};

pub mod commands;
pub mod form;
pub mod transcript;
pub mod view;

use view::{Card, Crew, Form, Png, View, Workflow};

/// How a file the agent wrote is marked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Created,
    Changed,
}

/// A turn's start in git (see `note_shell_files`).
enum TurnChanges {
    None,
    Reading,
    /// still reading, and the turn is over
    ReadingEnded,
    Read(Vec<Stamped>),
}

/// A change git shows: its two letters, its path, when the file was last written (ms; 0 if
/// gone): one changed again shows the same letters, but not the same time.
type Stamped = (String, String, u64);

/// The repo's changes as `Stamped` (None: git can't read it).
fn stamped(repo: &Path) -> Option<(PathBuf, Vec<Stamped>)> {
    let status = crate::repos::status(repo)?;
    let written = |path: &str| std::fs::metadata(status.path.join(path.rsplit(" -> ").next().unwrap_or(path))).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    let changes = status.changes.iter().map(|(code, path)| (code.clone(), path.clone(), written(path))).collect();
    Some((status.path, changes))
}

/// What git shows changed at a turn's end that it didn't at its start: new files (`??`)
/// created, the rest changed; deleted ones and untracked folders left out.
fn shell_writes(repo: &Path, before: &[Stamped], now: &[Stamped]) -> Vec<(PathBuf, Mark)> {
    now.iter()
        .filter(|change| !before.contains(change) && !change.0.contains('D') && !change.1.ends_with('/'))
        .map(|(code, path, _)| {
            let path = path.rsplit(" -> ").next().unwrap_or(path);
            (repo.join(path), if code == "??" { Mark::Created } else { Mark::Changed })
        })
        .collect()
}

/// An agent's title until Claude names it: its first message's first words (at most six, up to
/// 40 characters, "…" when cut), on one line; empty for nothing but spaces.
fn first_words(text: &str) -> String {
    let mut title = String::new();
    for word in text.split_whitespace() {
        if title.split(' ').count() >= 6 || !title.is_empty() && title.chars().count() + 1 + word.chars().count() > 40 {
            return format!("{title}…");
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title
}

/// A tool's title for people: no Markdown ticks, and "mcp__server__tool" as "server · tool".
/// One line: a multi-line command (a heredoc) shows its first line and "…"; the rest
/// would spill over the card around it.
pub fn tool_title(title: &str) -> String {
    let title = title.replace('`', "");
    let title = match title.trim().split_once('\n') {
        Some((first, _)) => format!("{} …", first.trim_end()),
        None => title.trim().to_owned(),
    };
    if let Some(rest) = title.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
    {
        let tool = tool.strip_prefix(&format!("{server}_")).unwrap_or(tool);
        return format!("{server} · {}", tool.replace('_', " "));
    }
    title
}
/// How long after its background work has ended Claude is given to go on by itself before
/// the turn counts as done.
const SETTLE: Duration = Duration::from_secs(8);
/// A self-started turn with no word of its end is taken as over after this long quiet.
const QUIET_END: Duration = Duration::from_secs(300);
/// At most this many messages from before a compaction are shown when a conversation is
/// opened again (the newest).
const EARLIER: usize = 400;

/// The permission modes Claude Code offers, for an agent that hasn't started yet (it says its
/// own once it has).
const RESTING_MODES: [&str; 5] = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"];

/// " (28 Oct, 12:15)" for a file's ISO time, in local time; nothing if unreadable.
fn when_said(iso: &str) -> String {
    iso.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%e %b, %H:%M").to_string())
        .map(|t| format!(" ({})", t.trim()))
        .unwrap_or_default()
}

/// What compacting before resting keeps: what the next session needs to carry on.
pub const REST_COMPACT: &str = "/compact Keep what is still open: unfinished tasks, decisions made and why, the files involved, and anything asked for that is not done yet.";

/// What a turn the usage limit stopped is sent once the limit resets.
const CONTINUE: &str = "The usage limit has reset: please continue where you left off.";


#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Suspended,
    Starting,
    Idle,
    Working,
    Blocked,
    Failed,
}

impl Status {
    /// The status `css` gave (a bridge reads it back).
    pub fn from_css(css: &str) -> Status {
        match css {
            "suspended" => Status::Suspended,
            "starting" => Status::Starting,
            "working" => Status::Working,
            "blocked" => Status::Blocked,
            "failed" => Status::Failed,
            _ => Status::Idle,
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            Status::Suspended => "suspended",
            Status::Starting => "starting",
            Status::Idle => "idle",
            Status::Working => "working",
            Status::Blocked => "blocked",
            Status::Failed => "failed",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Status::Suspended => "suspended",
            Status::Starting => "starting…",
            Status::Idle => "",
            Status::Working => "working…",
            Status::Blocked => "needs you",
            Status::Failed => "stopped",
        }
    }
}

/// What the app hears about.
pub enum Event {
    /// Status, title or anything else the sidebar shows.
    Changed,
    /// The session id is known (or changed): worth saving.
    Session,
    /// Its own choices changed (a mode picked): worth saving, nothing else.
    Chosen,
    Files,
    /// A permission question came in (its title).
    Asked(String),
    /// A turn ended (its reply whole): the bridges relay it.
    TurnEnded,
    /// The work asked for is over: the turn ended and nothing it left going runs (background
    /// agents, workflows). Notifications, "done, not seen".
    Done,
    /// Messages that never went out (the turn was stopped first): how many.
    Unsent(usize),
    /// The agent stopped on an error (what it said).
    Failed(String),
    /// A copy of the conversation was made (fork, rewind): to open beside it.
    /// A copy (rewind, fork) to open, and what to send it once open (in order).
    Forked(Saved, Vec<String>),
    /// The conversation is being compacted (what came before is about to be summarised).
    Compacting,
}

/// An open question, as told outside the window.
#[derive(Clone)]
pub struct Asking {
    pub title: String,
    pub detail: Option<String>,
    /// A permission's options: (name, kind).
    pub options: Vec<(String, String)>,
    /// A form's choices: (question, option names, several allowed, which are picked).
    pub fields: Vec<(String, Vec<String>, bool, Vec<bool>)>,
    pub is_form: bool,
    /// A form with one text field: an answer of one's own can be written.
    pub writable: bool,
    /// A form as filled in so far ("→ Colour: Blue · Other: …").
    pub summary: String,
    /// A form with nothing filled in yet.
    pub blank: bool,
}

/// The latest repo's status as last read (None: git could not), and when.
#[derive(Clone)]
struct RepoCache {
    path: PathBuf,
    repo: Option<crate::repos::Repo>,
    /// None: out of date (an edit or command finished since).
    read_at: Option<Instant>,
}

/// A subagent with a session of its own (Claude Code's Agent/Task), which Claude Code reports
/// apart from the main conversation: its state, and its conversation to read.
pub struct Sub {
    pub id: String,
    pub title: RefCell<String>,
    /// "running", "requires_action", "idle" (None: not said yet).
    state: RefCell<Option<String>>,
    started: Instant,
    ended: Cell<Option<Instant>>,
    at: Cell<Instant>,
    step: RefCell<String>,
    pub view: Rc<dyn View>,
    /// Its launches in the main conversation (cards there): each card, what it asked, and
    /// whether its answer came back.
    cards: RefCell<Vec<(String, String, bool)>>,
}

struct Pending {
    serial: u64,
    rpc: Value,
    options: Vec<(String, String, String)>,
    card: Rc<dyn Card>,
    title: String,
    /// What it is about: the command, file, URL or plan.
    detail: Option<String>,
    /// A question form rather than a permission (answered with its content).
    form: Option<Rc<dyn Form>>,
    /// A step in the browser rather than a permission (answered accept/decline).
    url: Option<String>,
}

/// How long an unattended run's check may take before it is stopped (unattended.rs).
const VERIFY_LONGEST: Duration = Duration::from_secs(30 * 60);

pub struct Agent {
    pub id: u32,
    pub cwd: PathBuf,
    /// The repository it works in (see app::project_of).
    pub project: PathBuf,
    pub view: Rc<dyn View>,
    /// The same view, keeping the conversation as data too (for `history`).
    recorded: Rc<transcript::Recorded>,
    /// `history` already started it once to read it back.
    history_woke: Cell<bool>,
    /// Its project's jobs.
    pub jobs: Jobs,
    session_id: RefCell<Option<String>>,
    title: RefCell<String>,
    /// The title was given by hand.
    named: Cell<bool>,
    /// The session's settings (model, effort…) as the agent describes them.
    config: RefCell<Value>,
    /// Its own choices of those settings (option id → value): applied whenever it starts.
    chosen: RefCell<Value>,
    status: Cell<Status>,
    conn: RefCell<Option<Rc<Conn>>>,
    ready: Cell<bool>,
    turn: Cell<bool>,
    replaying: Cell<bool>,
    /// Compactions seen since loom opened this conversation.
    compactions: Cell<u32>,
    /// Counts starts and read-backs: a read-back whose number moved on (it started, or was
    /// read back again, meanwhile) drops what it read.
    readings: Cell<u64>,
    /// `replaying` is a read-back's (not a start's).
    reading_back: Cell<bool>,
    /// The view holds the whole conversation (replayed, read back, or new): only then may a
    /// start resume it without replaying (the view may hold just what was sent since).
    whole: Cell<bool>,
    /// What Claude has said this turn (for the journal, written when the turn ends).
    reply: RefCell<String>,
    /// Messages waiting to be sent: text and attached images (PNG).
    queue: RefCell<VecDeque<(String, Vec<Png>)>>,
    /// The user's own tool servers switched on for this agent (by it, or by the user): the
    /// rest start off (Settings: mcp_on_demand).
    mcp_on: RefCell<std::collections::BTreeSet<String>>,
    /// A recipe's steps still to go: the next is sent when a turn ends (Esc ends the recipe).
    recipe: RefCell<VecDeque<String>>,
    /// The unattended run under way (a schedule's or a recipe's, with bounds settled).
    run: RefCell<Option<Run>>,
    /// `!command` runs and their output, for Claude with the next message (as Claude Code's
    /// own `!` does).
    context: RefCell<Vec<String>>,
    /// Messages typed while a turn runs: sent together when it ends (Ctrl+Enter: now). An
    /// empty one stands for a `!command`'s output, which goes with them.
    waiting: RefCell<Vec<(String, Vec<Png>)>>,
    shells: Cell<u64>,
    /// The running `!command` was stopped by the user.
    shell_stopped: Cell<bool>,
    /// Claude Code can resume a session without replaying it.
    can_resume: Cell<bool>,
    /// The provider tells when a background task ends, and stops one when asked.
    tasks: Cell<bool>,
    /// The running turn changed files (its footer offers to undo them).
    wrote: Cell<bool>,
    /// Kept out of Scribe's journal (the Notes chat changes the notes itself).
    pub no_journal: Cell<bool>,
    /// Session options of its own (a model, instructions), beside loom's.
    pub extra_options: RefCell<Value>,
    /// Told of every tool call, its own and its subagents' (before it runs, then its updates).
    pub on_tool: RefCell<Option<Rc<dyn Fn(&Value)>>>,
    /// Its subagents' edit calls not finished yet.
    sub_edits: RefCell<std::collections::HashSet<String>>,
    /// Commands running in the background, shown in the strip: key → since when.
    commands: RefCell<HashMap<String, Instant>>,
    /// Folders beyond `cwd` it may work in.
    dirs: RefCell<Vec<PathBuf>>,
    /// A turn Claude started by itself (a background task ended): since when, and the timer
    /// that ends it once quiet.
    autonomous: Cell<Option<Instant>>,
    quiet_timer: RefCell<Option<Timer>>,
    /// A turn ended with work Claude left going (background agents, commands, workflows):
    /// "done" is owed, said once all of it has ended and Claude hasn't gone on by itself.
    done_owed: Cell<bool>,
    owed_timer: RefCell<Option<Timer>>,
    /// The plan's usage limit stopped its last turn: when it goes on by itself (Unix seconds;
    /// the workspace's clock sends it, `continue_due`).
    continue_at: Cell<Option<i64>>,
    /// Waiting for a login in the tray to end.
    login_watch: RefCell<Option<Timer>>,
    /// The `!command` running, if one is (its process group).
    shell_pid: Cell<Option<i32>>,
    modes: RefCell<Vec<String>>,
    mode: RefCell<String>,
    pending: RefCell<Vec<Pending>>,
    /// The workflows it launched (their cards in the conversation).
    workflows: RefCell<Vec<Rc<dyn Workflow>>>,
    /// Subagents met in this conversation (live and replayed).
    subs: RefCell<Vec<Rc<Sub>>>,
    asked: Cell<u64>,
    files: RefCell<Vec<(PathBuf, Mark)>>,
    /// The files this turn changed (for the board), and whether it used the board itself.
    turn_files: RefCell<Vec<PathBuf>>,
    board_used: Cell<bool>,
    /// The board card it was started from (Work on this), until its work is logged on it.
    pub card: Cell<Option<u32>>,
    /// Whether its last unattended run's check passed (None: none was checked).
    pub checked: Cell<Option<bool>>,
    /// Its folder's git changes when the turn began (read in the background): what a shell
    /// command wrote is what differs at the turn's end.
    turn_changes: RefCell<TurnChanges>,
    /// The git repos it has read or changed files in, latest first.
    repos: RefCell<Vec<PathBuf>>,
    /// The latest repo's git status, and when it was read.
    repo_status: RefCell<Option<RepoCache>>,
    /// A git status read is under way (off the main thread).
    reading_repo: Cell<bool>,
    /// Commands in the tray still running for this agent.
    /// Files a tool call will write, kept until it completes (a refused edit writes nothing).
    planned: RefCell<HashMap<String, Vec<(PathBuf, Mark)>>>,
    /// A turn ended while someone looked elsewhere.
    pub unseen: Cell<bool>,
    pub last_active: Cell<Instant>,
    /// When the agent last said anything (any session update): how long a turn has been quiet.
    pub last_heard: Cell<Instant>,
    /// When a turn last ended (or the agent was opened): how long it has been quiet.
    pub last_turn: Cell<Instant>,
    /// How long the last turn took (seconds).
    pub last_took: Cell<u64>,
    /// Turns ended (each `Done`): a client sees a new one end when it grows.
    pub turns_ended: Cell<u64>,
    /// Times its process failed, and why the last time.
    pub failures: RefCell<(u64, String)>,
    /// Times queued messages never went out, and how many the last time.
    pub unsent: Cell<(u64, u64)>,
    /// When it was last used (Unix seconds): the overview's order.
    pub used: Cell<u64>,
    /// Kept awake (the ☕ in the Running list): never suspended for being idle.
    pub awake: Cell<bool>,
    /// Its desktop notices muted.
    pub quiet: Cell<bool>,
    /// It said its project's commands were turned off (trust.rs), once.
    trust_said: Cell<bool>,
    /// Compacting on its way to being suspended (opening it keeps it awake).
    pub resting: Cell<bool>,
    /// The last turn was stopped (Esc, Stop), not finished.
    pub last_cancelled: Cell<bool>,
    /// The last turn ended on an error (what it said).
    pub last_error: RefCell<Option<String>>,
    pub focused: Cell<bool>,
    on_event: RefCell<Option<Rc<dyn Fn(&Rc<Agent>, Event)>>>,
}

/// The core API's name for agent `id`'s conversation.
pub fn conversation(id: u32) -> String {
    format!("conversation/{id}")
}

/// Agent `id`'s resources closed (it is closed): its conversation, subagents' list and their
/// conversations, plan and workflows; their subscribers are told they are gone.
pub fn close_resources(id: u32) {
    crate::api::close(&conversation(id));
    crate::api::close(&format!("crew/{id}"));
    crate::api::close(&format!("plan/{id}"));
    crate::api::close(&crate::todo::resource(id));
    crate::api::close(&format!("workflows/{id}"));
    crate::api::close_under(&format!("subagent/{id}/"));
}

impl Agent {
    /// Agent `id` from `saved`, in `project` (see repos::project_of).
    pub fn new(id: u32, saved: Saved, project: PathBuf, jobs: Jobs) -> Rc<Agent> {
        let draft = saved.draft.clone();
        // Its own mode (a choice kept with its others, or one saved before choices were kept),
        // else none: it follows Settings' default.
        let mut saved = saved;
        let mode = own_mode(&saved.chosen, &saved.mode, &crate::settings::get().default_mode);
        if let Some(mode) = &mode {
            if !saved.chosen.is_object() {
                saved.chosen = json!({});
            }
            saved.chosen["mode"] = json!(mode);
        }
        // Saved before loom kept it: when its conversation was last written.
        let used = if saved.used > 0 { saved.used } else { saved.session_id.as_deref().and_then(crate::state::session_written).unwrap_or(0) };
        // A conversation to come: its view will hold it whole.
        let new_conversation = saved.session_id.is_none();
        let recorded = Rc::new(transcript::Recorded::new());
        recorded.publish(id);
        let agent = Rc::new(Agent {
            id,
            project,
            cwd: saved.cwd,
            view: recorded.clone(),
            recorded,
            history_woke: Cell::new(false),
            jobs,
            session_id: RefCell::new(saved.session_id),
            title: RefCell::new(saved.title),
            named: Cell::new(saved.named),
            // as last known: shown (and changed) while it rests
            config: RefCell::new(saved.options),
            chosen: RefCell::new(saved.chosen),
            status: Cell::new(Status::Suspended),
            conn: RefCell::default(),
            ready: Cell::new(false),
            turn: Cell::new(false),
            replaying: Cell::new(false),
            compactions: Cell::new(0),
            readings: Cell::new(0),
            reading_back: Cell::new(false),
            whole: Cell::new(new_conversation),
            workflows: RefCell::default(),
            reply: RefCell::default(),
            queue: RefCell::default(),
            mcp_on: RefCell::default(),
            recipe: RefCell::default(),
            run: RefCell::default(),
            context: RefCell::default(),
            waiting: RefCell::default(),
            shells: Cell::new(0),
            shell_stopped: Cell::new(false),
            shell_pid: Cell::new(None),
            can_resume: Cell::new(false),
            tasks: Cell::new(false),
            commands: RefCell::default(),
            wrote: Cell::new(false),
            no_journal: Cell::new(false),
            extra_options: RefCell::new(Value::Null),
            on_tool: RefCell::default(),
            sub_edits: RefCell::default(),
            dirs: RefCell::new(saved.dirs.clone()),
            autonomous: Cell::new(None),
            quiet_timer: RefCell::default(),
            done_owed: Cell::new(false),
            owed_timer: RefCell::default(),
            continue_at: Cell::new(None),
            login_watch: RefCell::default(),
            modes: RefCell::default(),
            // Shown while it rests (its own, else Settings'), and asked of its session as it
            // starts (a resumed session starts in Claude Code's default otherwise).
            mode: RefCell::new(mode.clone().or_else(|| Some(crate::settings::get().default_mode).filter(|m| !m.is_empty())).unwrap_or_else(|| "default".to_owned())),
            pending: RefCell::default(),
            subs: RefCell::default(),
            asked: Cell::new(0),
            files: RefCell::default(),
            turn_files: RefCell::default(),
            board_used: Cell::new(false),
            card: Cell::new(None),
            checked: Cell::new(None),
            turn_changes: RefCell::new(TurnChanges::None),
            repos: RefCell::default(),
            repo_status: RefCell::default(),
            reading_repo: Cell::new(false),
            planned: RefCell::default(),
            unseen: Cell::new(false),
            last_active: Cell::new(Instant::now()),
            last_heard: Cell::new(Instant::now()),
            last_turn: Cell::new(Instant::now()),
            last_took: Cell::new(0),
            turns_ended: Cell::new(0),
            failures: RefCell::default(),
            unsent: Cell::new((0, 0)),
            used: Cell::new(used),
            awake: Cell::new(saved.awake),
            quiet: Cell::new(saved.quiet),
            trust_said: Cell::new(false),
            resting: Cell::new(false),
            last_cancelled: Cell::new(false),
            last_error: RefCell::default(),
            focused: Cell::new(false),
            on_event: RefCell::default(),
        });
        agent.view.set_cwd(&agent.cwd);
        agent.view.set_draft(&draft);
        // Started inside a repo: that is where it works until it touches another.
        if let Some(repo) = crate::repos::repo_of(&agent.cwd) {
            agent.repos.borrow_mut().push(repo);
        }
        agent.refresh_header();
        commands::register(&agent);
        crate::aware::join(&agent);
        agent
    }

    // ---- what the UI asks ----------------------------------------------------------------

    /// A row of the subagents strip opened: that subagent's conversation, or (a background
    /// command's row) its tool call.
    pub fn open_crew(self: &Rc<Self>, key: &str) {
        if !self.open_sub(key) {
            // "task:<id>:<call>".
            let call = key.strip_prefix("task:").and_then(|rest| rest.split_once(':')).map_or(key, |(_, call)| call);
            self.view.go_to_tool(call);
        }
    }

    /// A row's Stop: that subagent alone.
    pub fn stop_crew(&self, key: &str) {
        if let Some(conn) = self.conn.borrow().clone() {
            conn.notify("session/cancel", json!({ "sessionId": key }));
        }
    }

    /// Message `index` of those waiting for the turn's end, back into the input.
    pub fn unqueue(self: &Rc<Self>, index: usize) {
        let taken = {
            let mut waiting = self.waiting.borrow_mut();
            (index < waiting.len()).then(|| waiting.remove(index))
        };
        if let Some((text, images)) = taken {
            self.view.unqueue(&text, images);
            self.show_waiting();
        }
    }

    /// Rewind to a message: a copy of the conversation up to `at` (the agent's message before
    /// it), with `text` in its input. `before`: Claude said something before, without an id.
    pub fn rewind(self: &Rc<Self>, at: Option<String>, before: bool, text: String) {
        match at {
            Some(at) => self.fork(Some(at), text, None, Vec::new()),
            // Claude said something before, but it can't be pointed at: refuse rather than
            // drop what came before.
            None if before => self.view.notice("Can't rewind to here: the agent gave no id for its message before it. Fork the whole conversation instead (palette).", "dim"),
            // Before Claude said anything: a fresh conversation with it.
            None => {
                let mut saved = Saved::new(self.cwd.clone());
                saved.draft = text;
                saved.dirs = self.dirs.borrow().clone();
                self.emit(Event::Forked(saved, Vec::new()));
            }
        }
    }

    /// Rewind to a message, the files Claude changed from there on too.
    pub fn rewind_files_at(self: &Rc<Self>, at: Option<String>, before: bool, text: String) {
        match at {
            Some(at) => self.rewind_with_files(at, text),
            None if before => self.view.notice("Can't rewind to here: the agent gave no id for its message before it.", "dim"),
            None => self.view.notice("Nothing to rewind before the first message: start a new conversation instead.", "dim"),
        }
    }

    pub fn on_event(&self, f: impl Fn(&Rc<Agent>, Event) + 'static) {
        *self.on_event.borrow_mut() = Some(Rc::new(f));
    }

    fn emit(self: &Rc<Self>, event: Event) {
        match &event {
            Event::TurnEnded => {
                self.turns_ended.set(self.turns_ended.get() + 1);
                crate::digest::note(self.id, crate::digest::Noted::Turn(self.turn_files_shown()));
            }
            Event::Failed(why) => {
                let mut failures = self.failures.borrow_mut();
                *failures = (failures.0 + 1, why.clone());
                crate::digest::note(self.id, crate::digest::Noted::Failed(why.clone()));
            }
            Event::Unsent(count) => self.unsent.set((self.unsent.get().0 + 1, *count as u64)),
            // A new conversation (or a new title for one): the past ones are listed again.
            Event::Session => {
                crate::workspace::forget_past();
                crate::todo::show(self.id, self.session_id().as_deref());
            }
            _ => {}
        }
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(self, event);
        }
    }

    pub fn title(&self) -> String {
        let title = self.title.borrow();
        if title.is_empty() { "New agent".to_owned() } else { title.clone() }
    }

    /// Messages that never went out: back in the input, and told (the phone, if they came from it).
    fn restore_unsent(self: &Rc<Self>, unsent: Vec<(String, Vec<Png>)>) {
        let count = unsent.iter().filter(|(t, i)| !t.is_empty() || !i.is_empty()).count();
        self.view.restore_unsent(unsent);
        if count > 0 {
            self.emit(Event::Unsent(count));
        }
    }

    /// The Claude Code process, while it runs.
    pub fn claude_pid(&self) -> Option<u32> {
        // 0: its process is not running (yet), so there is none to measure.
        self.conn.borrow().as_ref().map(|c| c.pid()).filter(|pid| *pid != 0)
    }

    pub fn status(&self) -> Status {
        self.status.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.status.get(), Status::Working | Status::Blocked | Status::Starting)
    }

    pub fn session_id(&self) -> Option<String> {
        self.session_id.borrow().clone()
    }

    /// Its usage as last told: `{used, size, cost}` (any of them missing until told).
    pub fn usage(&self) -> Value {
        self.recorded.usage.borrow().clone()
    }

    /// Its conversation as data: what changed after revision `after` of `epoch` (see
    /// transcript.rs), and `loading` while it is being read back. One loom restored but nobody
    /// opened yet has not been read back: it is started, as opening it does.
    pub fn history(self: &Rc<Self>, epoch: &str, after: u64) -> Value {
        let unread = !self.history_woke.get() && self.recorded.transcript.borrow().is_empty() && self.session_id().is_some() && self.status() == Status::Suspended;
        if unread {
            self.history_woke.set(true);
            self.start();
        }
        let mut answer = self.recorded.transcript.borrow().since(epoch, after);
        answer["loading"] = json!(unread || self.replaying.get());
        answer
    }

    pub fn saved(&self) -> Saved {
        Saved {
            cwd: self.cwd.clone(),
            session_id: self.session_id.borrow().clone(),
            title: self.title.borrow().clone(),
            named: self.named.get(),
            draft: self.view.draft(),
            dirs: self.dirs.borrow().clone(),
            used: self.used.get(),
            awake: self.awake.get(),
            quiet: self.quiet.get(),
            options: self.config.borrow().clone(),
            chosen: self.chosen.borrow().clone(),
            // Its own choice only: a mode that came from Settings follows them again next time.
            mode: self.chosen.borrow()["mode"].as_str().unwrap_or_default().to_owned(),
        }
    }

    /// Used now (opened, written to, a turn ended).
    pub fn mark_used(&self) {
        self.used.set(crate::state::now());
    }

    /// Names the agent by hand (empty: back to the agent's own titles).
    pub fn rename(self: &Rc<Self>, title: &str) {
        *self.title.borrow_mut() = title.trim().to_owned();
        self.named.set(!title.trim().is_empty());
        self.refresh_header();
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// The start of its last reply (at most `chars` characters, one line), for a card.
    pub fn last_reply(&self, chars: usize) -> Option<String> {
        let transcript = self.recorded.transcript.borrow();
        let text = transcript.last_reply()?.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(match text.char_indices().nth(chars) {
            Some((at, _)) => format!("{}…", &text[..at]),
            None => text,
        })
    }

    /// Seen by the user (a page opened it): nothing new in it any more.
    pub fn mark_seen(self: &Rc<Self>) {
        if self.unseen.replace(false) {
            self.emit(Event::Changed);
        }
    }

    /// Its slash commands (name, what it does) and the next message it suggests.
    pub fn composer(&self) -> (Vec<(String, String)>, Option<String>) {
        (self.recorded.commands.borrow().clone(), self.recorded.suggestion.borrow().clone())
    }

    /// The conversation as Markdown, titled.
    pub fn markdown(&self) -> String {
        format!("# {}\n\n{}", self.title(), self.recorded.transcript.borrow().markdown())
    }

    /// Stops its workflow `id` (the workflow's tool call); false if there is none such.
    pub fn stop_workflow_named(self: &Rc<Self>, id: &str) -> bool {
        let run = self.workflows.borrow().iter().find(|w| w.tool_id() == id).cloned();
        run.map(|run| self.stop_workflow(&run)).is_some()
    }

    /// Presses the button of notice `entry` in its conversation; false if it has none.
    pub fn press(&self, entry: &str) -> bool {
        self.recorded.press(entry)
    }

    /// What waits in its input, said from elsewhere (a page that sent it, or took it).
    pub fn set_draft(self: &Rc<Self>, text: &str) {
        self.view.set_draft(text);
        self.emit(Event::Changed);
    }

    /// Kept awake (never suspended for being idle), or not.
    pub fn set_awake(self: &Rc<Self>, on: bool) {
        self.awake.set(on);
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// Its desktop notices muted, or not.
    pub fn set_quiet(self: &Rc<Self>, on: bool) {
        self.quiet.set(on);
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// Stops the process and starts it again, resuming the conversation.
    pub fn restart(self: &Rc<Self>) {
        self.stop();
        self.start();
    }

    /// The repos it worked in, latest first.
    pub fn repos(&self) -> Vec<PathBuf> {
        self.repos.borrow().clone()
    }

    /// Where it works, in a few words: the repo it last touched (its name when it isn't the
    /// project itself), branch and changes; else the subfolder it runs in.
    pub fn place(self: &Rc<Self>) -> String {
        match self.repo() {
            Some(repo) if repo.path == self.project => repo.summary(),
            Some(repo) => format!("{} · {}", repo.name(), repo.summary()),
            None => self.cwd.strip_prefix(&self.project).ok().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    /// The latest repo's status as last read. Never waits on git: a stale or missing one is
    /// read again in the background, and the agent reports Changed when it arrives.
    pub fn repo(self: &Rc<Self>) -> Option<crate::repos::Repo> {
        let path = self.repos.borrow().first().cloned()?;
        let cached = self.repo_status.borrow().clone().filter(|c| c.path == path);
        let fresh = cached.as_ref().and_then(|c| c.read_at).is_some_and(|at| at.elapsed().as_secs() < 5);
        // A suspended agent changes nothing: what was read last stays.
        if !fresh && !self.reading_repo.get() && (self.status.get() != Status::Suspended || cached.is_none()) {
            self.reading_repo.set(true);
            let weak = Rc::downgrade(self);
            let reading = path.clone();
            crate::rt::spawn_local(async move {
                let found = crate::rt::spawn_blocking(move || crate::repos::status(&reading)).await.ok().flatten();
                let Some(agent) = weak.upgrade() else { return };
                agent.reading_repo.set(false);
                let before = agent.repo_status.borrow().as_ref().filter(|c| c.path == path).map(|c| c.repo.clone());
                let changed = before.as_ref() != Some(&found);
                *agent.repo_status.borrow_mut() = Some(RepoCache { path, repo: found, read_at: Some(Instant::now()) });
                if changed {
                    agent.emit(Event::Changed);
                }
            });
        }
        cached.and_then(|c| c.repo)
    }

    /// The repo's status is out of date (kept on screen until the new one is read).
    fn repo_changed(&self) {
        if let Some(cache) = self.repo_status.borrow_mut().as_mut() {
            cache.read_at = None;
        }
    }

    /// Notes that it touched `path`; its repo moves to the front.
    fn touched(self: &Rc<Self>, path: &Path) {
        let Some(repo) = crate::repos::repo_of(path) else { return };
        // Only the project's repos (a note read in another one doesn't make it "where it works").
        if !repo.starts_with(&self.project) && !self.project.starts_with(&repo) {
            return;
        }
        let mut repos = self.repos.borrow_mut();
        if repos.first() == Some(&repo) {
            return;
        }
        repos.retain(|r| *r != repo);
        repos.insert(0, repo);
        repos.truncate(8);
        drop(repos);
        if !self.replaying.get() {
            self.emit(Event::Changed);
        }
    }

    pub fn files(&self) -> Vec<(PathBuf, Mark)> {
        self.files.borrow().clone()
    }

    /// The files its latest turn (or the one under way) created or changed.
    pub fn turn_files(&self) -> Vec<PathBuf> {
        self.turn_files.borrow().clone()
    }

    /// It used its project's board this turn (its own cards say what it did).
    pub(crate) fn used_board(&self) {
        self.board_used.set(true);
    }

    /// The turn's work on its project's board (if it has one), unless it kept the board itself.
    fn log_on_board(&self) {
        let files = self.turn_files.borrow().clone();
        let Some(session) = self.session_id().filter(|_| !self.board_used.get() && !files.is_empty()) else { return };
        let shown: Vec<String> = files.iter().map(|f| f.strip_prefix(&self.project).unwrap_or(f).to_string_lossy().into_owned()).collect();
        match crate::board::log_turn(&self.project, &session, self.card.get(), &self.title(), &shown, &crate::board::now()) {
            // tied to its conversation now: found by that from here on
            Ok(()) => self.card.set(None),
            Err(err) => crate::log::debug!(format!("agent {}", self.id), "board: {err}"),
        }
    }

    /// The files changed this turn, relative to its folder, each once (the turn's footer).
    fn turn_files_shown(&self) -> Vec<String> {
        let mut shown: Vec<String> = Vec::new();
        for file in self.turn_files.borrow().iter() {
            let name = file.strip_prefix(&self.cwd).unwrap_or(file).to_string_lossy().into_owned();
            if !shown.contains(&name) {
                shown.push(name);
            }
        }
        shown
    }

    /// Its folder's git changes now, kept for the turn's end (off the main loop).
    fn read_turn_changes(self: &Rc<Self>) {
        let Some(repo) = crate::repos::repo_of(&self.cwd) else { return };
        *self.turn_changes.borrow_mut() = TurnChanges::Reading;
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let found = crate::rt::spawn_blocking(move || stamped(&repo)).await.ok().flatten();
            let Some(agent) = weak.upgrade() else { return };
            let ended = matches!(*agent.turn_changes.borrow(), TurnChanges::ReadingEnded);
            *agent.turn_changes.borrow_mut() = found.map_or(TurnChanges::None, |(_, changes)| TurnChanges::Read(changes));
            // the turn ended before git answered: its end is looked at now
            if ended {
                agent.note_shell_files();
            }
        });
    }

    /// The files a shell command wrote this turn (`printf > x`, `sed -i`): the edit tools'
    /// diffs miss them, git doesn't (with when each was written: one changed before the turn
    /// and again in it counts too). Added once git has answered.
    fn note_shell_files(self: &Rc<Self>) {
        let before = match self.turn_changes.replace(TurnChanges::None) {
            TurnChanges::Read(before) => before,
            TurnChanges::Reading => {
                *self.turn_changes.borrow_mut() = TurnChanges::ReadingEnded;
                return;
            }
            _ => return,
        };
        let Some(repo) = crate::repos::repo_of(&self.cwd) else { return };
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let Some((top, now)) = crate::rt::spawn_blocking(move || stamped(&repo)).await.ok().flatten() else { return };
            let Some(agent) = weak.upgrade() else { return };
            let new = shell_writes(&top, &before, &now);
            let mut files = agent.files.borrow_mut();
            let mut added = false;
            for (path, mark) in new {
                // this turn's, even one it wrote in an earlier turn too
                let mut turn = agent.turn_files.borrow_mut();
                if !turn.contains(&path) {
                    crate::aware::edited(&agent, &path);
                    turn.push(path.clone());
                    added = true;
                }
                drop(turn);
                if !files.iter().any(|(p, _)| *p == path) {
                    files.insert(0, (path, mark));
                    added = true;
                }
            }
            drop(files);
            if added {
                if let Some(run) = agent.run.borrow_mut().as_mut() {
                    run.saw(&agent.turn_files.borrow());
                }
                agent.view.turn_files(&agent.turn_files_shown());
                agent.log_on_board();
                agent.emit(Event::Files);
                // its count in `agents` too (the edit tools' files arrive before the turn's end)
                agent.emit(Event::Changed);
            }
        });
    }

    /// Permission questions waiting, oldest first: (serial, title, option names and kinds).
    pub fn questions(&self) -> Vec<(u64, String, Vec<(String, String)>)> {
        self.pending
            .borrow()
            .iter()
            .map(|p| (p.serial, p.title.clone(), p.options.iter().map(|(_, name, kind)| (name.clone(), kind.clone())).collect()))
            .collect()
    }

    /// Answers the question numbered `serial` (if still open) with option `option`.
    pub fn answer_serial(self: &Rc<Self>, serial: u64, option: usize) -> bool {
        if self.is_form(serial) {
            return false;
        }
        let index = self.pending.borrow().iter().position(|p| p.serial == serial);
        index.is_some_and(|index| self.answer(index, option))
    }

    pub(crate) fn set_status(self: &Rc<Self>, status: Status) {
        let before = self.status.replace(status);
        if before != status {
            crate::log::debug!(format!("agent {}", self.id), "{before:?} → {status:?} ({})", self.title());
            self.refresh_header();
            self.emit(Event::Changed);
        }
    }

    /// Works the status out from the process, the turn and the questions.
    fn refresh_status(self: &Rc<Self>) {
        let status = if self.conn.borrow().is_none() {
            match self.status.get() {
                Status::Failed => Status::Failed,
                _ => Status::Suspended,
            }
        } else if !self.ready.get() {
            Status::Starting
        } else if !self.pending.borrow().is_empty() {
            Status::Blocked
        } else if self.turn.get() || self.autonomous.get().is_some() || (self.done_owed.get() && self.background_busy()) {
            // working too while what it left going runs: it goes on when that ends
            Status::Working
        } else {
            Status::Idle
        };
        self.set_status(status);
    }

    fn refresh_header(&self) {
        let full = self.cwd.to_string_lossy().into_owned();
        // "project / subfolder", else the folder name: the full path is the tooltip.
        let project = self.project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let place = match self.cwd.strip_prefix(&self.project) {
            Ok(rest) if !rest.as_os_str().is_empty() => format!("{project} / {}", rest.display()),
            _ => project,
        };
        let status = self.status.get();
        self.view.set_title(&self.title(), &place, &full.replace(&*crate::paths::home().to_string_lossy(), "~"));
        let state = if status == Status::Suspended && self.session_id().is_none() { "" } else { status.describe() };
        self.view.set_state(state, status.css());
        self.view.set_mode(&self.mode.borrow());
        let note = format!("Starting Claude in {place}…");
        self.view.set_starting((status == Status::Starting).then_some(note.as_str()));
    }

    // ---- lifecycle ------------------------------------------------------------------------

    /// Starts the process and opens (or resumes) the session. Nothing if already running.
    pub fn start(self: &Rc<Self>) {
        if self.conn.borrow().is_some() {
            return;
        }
        // quiet from now, not since it last spoke before resting (stalled)
        self.last_heard.set(Instant::now());
        crate::log::debug!(format!("agent {}", self.id), "start in {} (session {:?})", self.cwd.display(), self.session_id());
        // A read-back under way is not this start's: its replay mark goes with it (the start
        // sets its own when it replays; one that fails here leaves none behind).
        if self.reading_back.replace(false) {
            self.replaying.set(false);
        }
        // A project whose own settings would run what loom can't turn off: not started
        // until the user trusts it (trust.rs).
        if let Some(crate::trust::Guard::Refuse(why)) = crate::trust::guard(&self.cwd) {
            return self.fail(&why);
        }
        self.readings.set(self.readings.get() + 1);
        let weak = Rc::downgrade(self);
        let conn = match Conn::spawn(&self.cwd, Some(self.id), move |incoming| {
            if let Some(agent) = weak.upgrade() {
                agent.incoming(incoming);
            }
        }) {
            Ok(conn) => conn,
            Err(err) => {
                // Spawning in a folder that is gone fails like a missing program: say which.
                let text = if !self.cwd.is_dir() {
                    format!("Could not start: this agent's folder no longer exists ({}). Its conversation is kept; resume it from the project page in a folder that exists.", self.cwd.display())
                } else {
                    format!("Could not start Claude Code ({}): {err}", provider::program())
                };
                if self.cwd.is_dir() {
                    self.offer_retry(&text);
                } else {
                    self.view.notice(&text, "error");
                }
                self.set_status(Status::Failed);
                return;
            }
        };
        *self.conn.borrow_mut() = Some(conn.clone());
        self.ready.set(false);
        self.status.set(Status::Starting);
        self.refresh_header();
        self.emit(Event::Changed);
        let params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
                // Commands' output comes as display terminals (shown in the job tray).
                "_meta": { "terminal_output_delta": true },
                // Retries, warnings and compaction come as their own updates, not as text.
                "session": { "notices": {}, "compaction": {} },
                // Claude Code's questions (AskUserQuestion) and MCP servers' come as forms.
                "elicitation": { "form": {}, "url": {} },
                // Each subagent as a session of its own: its state, its conversation, its stop.
                "subagents": {}
            },
            "clientInfo": { "name": "loom", "version": env!("CARGO_PKG_VERSION") }
        });
        let weak = Rc::downgrade(self);
        conn.request("initialize", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    agent.can_resume.set(!result["agentCapabilities"]["sessionCapabilities"]["resume"].is_null());
                    agent.tasks.set(result["agentCapabilities"]["_meta"]["loom"]["tasks"].as_bool() == Some(true));
                    agent.open_session();
                }
                Err(err) => agent.fail(&format!("The agent did not start: {}", message(&err))),
            }
        });
    }

    /// The session's parameters: folder, loom's MCP server, the extra folders.
    fn session_params(&self) -> Value {
        // loom's own Claude folder (skills, agents, commands, hooks for its agents only).
        // Claude Code's own compaction of an idle session is off: loom compacts only when it
        // suspends an agent, never one the user keeps awake or has open (Settings → Agents).
        let mut params = json!({
            "cwd": self.cwd.to_string_lossy(),
            "mcpServers": self.mcp_servers(),
            "_meta": { "claudeCode": { "options": {
                "plugins": crate::plugin::session_plugins(),
                "settings": { "idleCompaction": false },
                // Claude Code's guess of the next message, only when it is to be shown.
                "promptSuggestions": crate::settings::get().suggest_prompts,
            } } },
        });
        if let Some(extra) = self.extra_options.borrow().as_object() {
            for (key, value) in extra {
                params["_meta"]["claudeCode"]["options"][key] = value.clone();
            }
        }
        // A project nobody trusted: what its own settings would run turned off (trust.rs),
        // said once to whoever reads this conversation.
        if let Some(crate::trust::Guard::Off(off, said)) = crate::trust::guard(&self.cwd) {
            let options = &mut params["_meta"]["claudeCode"]["options"];
            if !options["settings"].is_object() {
                options["settings"] = json!({});
            }
            if let Some(settings) = options["settings"].as_object_mut() {
                // merged into what is there (an env or permissions of its own stays)
                for (key, value) in off {
                    match (settings.get_mut(&key).and_then(Value::as_object_mut), value) {
                        (Some(mine), Value::Object(more)) => mine.extend(more),
                        (_, value) => {
                            settings.insert(key, value);
                        }
                    }
                }
            }
            if !self.trust_said.replace(true) {
                self.view.notice(&said, "warning");
            }
        }
        // The session starts in its mode (--permission-mode), not in Claude Code's own config's
        // to be switched a moment later (a message sent meanwhile would run in that one).
        let mode = self.start_mode();
        if !mode.is_empty() {
            params["_meta"]["claudeCode"]["options"]["permissionMode"] = json!(mode);
        }
        let dirs = self.dirs.borrow();
        if !dirs.is_empty() {
            params["additionalDirectories"] = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>().into();
        }
        params
    }

    fn open_session(self: &Rc<Self>) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let session = self.session_id.borrow().clone();
        let weak = Rc::downgrade(self);
        // Woken from an idle suspend, the view still holds the conversation: resume it as it
        // is (no replay, nothing cleared).
        if let Some(session) = session.clone().filter(|_| self.can_resume.get() && self.view.has_messages() && self.whole.get()) {
            let mut params = self.session_params();
            params["sessionId"] = session.into();
            conn.request("session/resume", params, move |result| {
                let Some(agent) = weak.upgrade() else { return };
                match result {
                    Ok(result) => agent.session_ready(&result),
                    Err(_) => {
                        agent.can_resume.set(false);
                        agent.open_session();
                    }
                }
            });
            return;
        }
        if let Some(session) = session {
            // The conversation comes back as updates; start from an empty view.
            self.empty_view();
            self.replaying.set(true);
            // A compacted conversation is replayed from its summary on: what came before is
            // read from Claude Code's own file of it and shown first (off the main thread).
            let (weak, id, asked) = (Rc::downgrade(self), session.clone(), Rc::downgrade(&conn));
            crate::rt::spawn_local(async move {
                let earlier = crate::rt::spawn_blocking(move || crate::compacted::earlier(&id, EARLIER)).await.unwrap_or_default();
                let Some(agent) = weak.upgrade() else { return };
                // Restarted meanwhile, or another conversation opened: not this one's any more.
                let same = asked.upgrade().is_some_and(|c| agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &c)));
                if !same || agent.session_id().as_deref() != Some(session.as_str()) {
                    return;
                }
                agent.show_earlier(earlier);
                agent.load_session(session);
            });
            return;
        }
        self.replaying.set(false);
        conn.request("session/new", self.session_params(), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    agent.whole.set(true);
                    *agent.session_id.borrow_mut() = result["sessionId"].as_str().map(str::to_owned);
                    agent.emit(Event::Session);
                    agent.session_ready(&result);
                }
                Err(err) => agent.fail(&format!("Could not open a session: {}", message(&err))),
            }
        });
    }

    /// What a compacted conversation said before (it is not in its replay).
    fn show_earlier(&self, (earlier, left_out): (Vec<crate::compacted::Said>, usize)) {
        use crate::compacted::Said;
        if earlier.is_empty() {
            return;
        }
        if left_out > 0 {
            self.view.notice(&format!("{left_out} earlier messages are not shown (they are kept in Claude Code's own file of this conversation)."), "dim");
        }
        for said in earlier {
            match said {
                Said::User(text) => self.view.user(&text),
                Said::Agent(text) => self.view.agent_text_with(&text, None),
                Said::Compacted(when) => self.view.notice(&format!("Compacted here{}.", when_said(&when)), "dim"),
            }
        }
        self.view.notice("Compacted: Claude carries on with a summary of the above (it does not see the above itself).", "dim");
    }

    /// Its conversation read back into its view (and so into the API) without starting it: a
    /// client following a resting agent sees what was said (loomd; the window replays when an
    /// agent starts). Nothing if it runs, has no conversation, or shows it already. Started
    /// later, it resumes over what was read back.
    pub fn read_back(self: &Rc<Self>) {
        if self.conn.borrow().is_some() || self.replaying.get() || self.view.has_messages() {
            return;
        }
        let Some(session) = self.session_id() else { return };
        self.replaying.set(true);
        self.reading_back.set(true);
        let reading = self.readings.get() + 1;
        self.readings.set(reading);
        let (weak, cwd) = (Rc::downgrade(self), self.cwd.clone());
        crate::rt::spawn_local(async move {
            let read = session.clone();
            let back = crate::rt::spawn_blocking(move || {
                let back = (crate::compacted::earlier(&read, EARLIER), provider::read_back(&read, &cwd));
                // Reading a long conversation's file peaks at hundreds of MB; glibc keeps what
                // was freed unless asked to give it back.
                #[cfg(target_env = "gnu")]
                // SAFETY: malloc_trim only returns free memory to the system.
                unsafe {
                    libc::malloc_trim(0);
                }
                back
            })
            .await;
            let Some(agent) = weak.upgrade() else { return };
            // Started meanwhile (even if stopped since), or read back again: not this one's.
            if agent.readings.get() != reading || agent.conn.borrow().is_some() {
                return;
            }
            agent.reading_back.set(false);
            let Ok((earlier, Some(updates))) = back else {
                agent.replaying.set(false);
                return;
            };
            // Fed in as a replay (nothing in it is news: no unseen mark, no notification).
            agent.show_earlier(earlier);
            for update in updates {
                agent.route(&json!({ "sessionId": session, "update": update }));
            }
            agent.replaying.set(false);
            agent.whole.set(true);
            // What was streaming when it was said is whole now.
            agent.recorded.transcript.borrow_mut().settle();
            agent.emit(Event::Files);
        });
    }

    /// Reads its conversation back whenever a client follows it while it rests (`read_back`).
    pub fn read_back_when_followed(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        crate::api::hub().store(&conversation(self.id)).on_subscribe(move |_| {
            if let Some(agent) = weak.upgrade() {
                crate::rt::idle_once(move || agent.read_back());
            }
        });
    }

    fn load_session(self: &Rc<Self>, session: String) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let (weak, asked) = (Rc::downgrade(self), Rc::downgrade(&conn));
        {
            let mut params = self.session_params();
            params["sessionId"] = session.into();
            conn.request("session/load", params, move |result| {
                let Some(agent) = weak.upgrade() else { return };
                // Stopped meanwhile (or its process ended): that already dealt with the view.
                if !asked.upgrade().is_some_and(|c| agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &c))) {
                    return;
                }
                let result = match result {
                    // A session that never got a prompt is never saved: nothing was lost.
                    Err(err) if !message(&err).contains("not found") => {
                        // Anything else keeps the session, to try again later (fail drops what
                        // was read back, so that start reads it back whole).
                        agent.fail(&format!("Could not resume this conversation: {}", message(&err)));
                        return;
                    }
                    other => other,
                };
                agent.replaying.set(false);
                agent.whole.set(true);
                agent.emit(Event::Files);
                // The view was cleared for the replay: what was typed meanwhile goes back.
                for (text, images) in agent.queue.borrow().iter() {
                    agent.view.user(text);
                    agent.view.user_images(images);
                }
                match result {
                    Ok(result) => agent.session_ready(&result),
                    Err(_) => {
                        *agent.session_id.borrow_mut() = None;
                        agent.open_session();
                    }
                }
            });
        }
    }

    /// loom's own MCP server (`loom mcp`), told how to reach this app and which agent it
    /// serves: its tools run jobs in the tray, open files for the user, notify.
    /// With Settings' DevTools choice, also Chrome's DevTools MCP, for the project's browser
    /// (browser.rs: it connects when first used, once loom_browser started it).
    fn mcp_servers(&self) -> Value {
        let (Some(socket), Some(exe)) = (crate::control::current(), crate::paths::loom_program()) else { return json!([]) };
        let mut servers = vec![json!({
            "name": "loom",
            "command": exe.to_string_lossy(),
            "args": ["mcp"],
            "env": [
                { "name": "LOOM_SOCKET", "value": socket.to_string_lossy() },
                { "name": "LOOM_AGENT", "value": self.id.to_string() }
            ]
        })];
        if crate::settings::get().browser_devtools {
            let url = format!("http://127.0.0.1:{}", crate::browser::port_of(&self.project));
            // Pinned (what runs is what was checked), and nothing sent to Google.
            servers.push(json!({ "name": "loom-browser", "command": "npx", "args": ["-y", "chrome-devtools-mcp@1.13.0", "--browser-url", url, "--no-usage-statistics", "--no-performance-crux"], "env": [] }));
            servers[0]["env"].as_array_mut().expect("env").push(json!({ "name": "LOOM_BROWSER_DEVTOOLS", "value": "1" }));
        }
        json!(servers)
    }

    /// Shows the session's settings (model, effort…) as pickers in the header.
    fn set_config(self: &Rc<Self>, options: &Value) {
        if !options.is_array() {
            return;
        }
        *self.config.borrow_mut() = options.clone();
        self.view.set_options(options);
        self.emit(Event::Changed);
    }

    /// The session's settings (configOptions: model, effort…): as the agent gave them while
    /// it runs; resting, as it will start (`as_it_starts`), so what shows is what it gets.
    pub fn options(&self) -> Value {
        let config = self.config.borrow().clone();
        if self.ready.get() { config } else { as_it_starts(config, &self.chosen.borrow(), &crate::settings::get().default_options) }
    }

    /// The messages waiting for the turn's end (`unqueue` takes one back).
    pub fn queued(&self) -> Vec<String> {
        self.waiting.borrow().iter().map(|(t, _)| t.clone()).collect()
    }

    /// A turn under way that has said nothing for `quiet` (a tool running is not quiet).
    pub fn stalled(&self, quiet: Duration) -> bool {
        self.is_busy() && self.last_heard.get().elapsed() >= quiet && !crate::api::hub().store(&conversation(self.id)).items().iter().any(|e| e["kind"] == "tool" && matches!(e["status"].as_str(), Some("pending" | "streaming")))
    }

    /// The user's choice of a session setting: kept as this agent's own (back at the settings'
    /// default, it follows the default again), and applied now if it runs, else when it starts.
    pub fn set_option(self: &Rc<Self>, id: &str, value: &str) {
        let default = crate::settings::get().default_options.get(id).cloned();
        {
            let mut chosen = self.chosen.borrow_mut();
            if !chosen.is_object() {
                *chosen = json!({});
            }
            if default.as_deref() == Some(value) {
                chosen.as_object_mut().map(|c| c.remove(id));
            } else {
                chosen[id] = json!(value);
            }
        }
        let running = self.ready.get() && self.conn.borrow().is_some();
        if running {
            self.apply_option(id, value);
        } else {
            // Resting: the setting shown as chosen now; the session gets it as it starts.
            let mut config = self.config.borrow().clone();
            for option in config.as_array_mut().into_iter().flatten() {
                if option["id"] == id {
                    option["currentValue"] = json!(value);
                }
            }
            self.set_config(&config);
        }
    }

    /// Its own choices (or else the settings' defaults) given to the session that just
    /// started, where they differ from what it has and it offers them.
    fn apply_chosen(self: &Rc<Self>) {
        let defaults = crate::settings::get().default_options;
        let chosen = self.chosen.borrow().clone();
        let config = self.config.borrow().clone();
        for option in config.as_array().into_iter().flatten() {
            // (the mode goes by set_mode, as session_ready asks it)
            let Some(id) = option["id"].as_str().filter(|id| *id != "mode") else { continue };
            let wanted = chosen[id].as_str().map(str::to_owned).or_else(|| defaults.get(id).cloned());
            let Some(wanted) = wanted.filter(|w| option["currentValue"].as_str() != Some(w)) else { continue };
            if option_values(option).contains(&wanted) {
                self.apply_option(id, &wanted);
            }
        }
    }

    /// The ids of the settings it has a choice of its own for.
    pub fn chosen_options(&self) -> Vec<String> {
        self.chosen.borrow().as_object().map(|c| c.keys().cloned().collect()).unwrap_or_default()
    }

    fn apply_option(self: &Rc<Self>, id: &str, value: &str) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else { return };
        let weak = Rc::downgrade(self);
        let name = id.to_owned();
        conn.request("session/set_config_option", json!({ "sessionId": session, "configId": id, "value": value }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => agent.set_config(&result["configOptions"]),
                Err(err) => agent.view.notice(&format!("Could not change {name}: {}", message(&err)), "error"),
            }
        });
    }

    fn session_ready(self: &Rc<Self>, result: &Value) {
        self.set_config(&result["configOptions"]);
        self.apply_chosen();
        if let Some(modes) = result.get("modes").filter(|m| !m.is_null()) {
            *self.modes.borrow_mut() = modes["availableModes"]
                .as_array()
                .map(|all| all.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            if let Some(current) = modes["currentModeId"].as_str() {
                *self.mode.borrow_mut() = current.to_owned();
            }
        }
        self.ready.set(true);
        self.refresh_header();
        self.refresh_status();
        // Every start (new, woken, retried): its own mode, else Settings' default (given at
        // launch too; asked again here should the session not have taken it).
        let wanted = self.start_mode();
        if !wanted.is_empty() && *self.mode.borrow() != wanted && self.modes.borrow().contains(&wanted) {
            self.set_mode(&wanted);
        }
        self.mcp_start_off();
        self.send_next();
    }

    /// The user's own tool servers (set for every project) switched off for this agent, but
    /// those it wants: each agent runs only what it needs (Settings: mcp_on_demand). Claude
    /// Code keeps "off" for the folder, so later sessions there don't start them at all.
    fn mcp_start_off(self: &Rc<Self>) {
        if !crate::settings::get().mcp_on_demand {
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let optional = crate::provider::user_mcp_servers();
        if optional.is_empty() {
            return;
        }
        let wanted = self.mcp_on.borrow().clone();
        let asker = conn.clone();
        conn.request("_session/mcp", json!({ "sessionId": session, "action": "status" }), move |result| {
            let Ok(status) = result else { return };
            for server in status["mcpServers"].as_array().into_iter().flatten() {
                let Some(name) = server["name"].as_str().filter(|n| optional.iter().any(|o| o == n)) else { continue };
                let on = server["status"].as_str() != Some("disabled");
                let want = wanted.contains(name);
                if on != want {
                    asker.request("_session/mcp", json!({ "sessionId": session, "action": "toggle", "server": name, "enabled": want }), |_| {});
                }
            }
        });
    }

    /// One of the user's own tool servers switched on for this agent (it asked: loom_mcp_on),
    /// kept on when it starts again.
    pub fn mcp_wanted(self: &Rc<Self>, server: &str) -> Result<(), String> {
        let optional = crate::provider::user_mcp_servers();
        if !optional.iter().any(|s| s == server) {
            return Err(format!("no tool server named {server} (the user's are: {})", optional.join(", ")));
        }
        self.mcp("toggle", server, true);
        Ok(())
    }

    /// Switches the session's mode (the agent's own is kept by `choose_mode`, not here).
    fn set_mode(self: &Rc<Self>, mode: &str) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else { return };
        let weak = Rc::downgrade(self);
        let next = mode.to_owned();
        conn.request("session/set_mode", json!({ "sessionId": session, "modeId": next }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(_) => {
                    // Its options say so too (session/set_mode answers with none).
                    let mut config = agent.config.borrow().clone();
                    for option in config.as_array_mut().into_iter().flatten().filter(|o| o["id"] == "mode") {
                        option["currentValue"] = json!(next);
                    }
                    *agent.config.borrow_mut() = config;
                    *agent.mode.borrow_mut() = next.clone();
                    agent.refresh_header();
                    // In `agents` too.
                    agent.emit(Event::Changed);
                }
                Err(err) => agent.view.notice(&format!("Could not change mode: {}", message(&err)), "error"),
            }
        });
    }

    /// An error with a way on: Retry starts the agent again (the conversation is kept).
    fn offer_retry(self: &Rc<Self>, text: &str) {
        let weak = Rc::downgrade(self);
        self.view.notice_action(
            text,
            "Retry",
            Rc::new(move || {
                // An old card clicked later must not restart an agent that runs again.
                if let Some(agent) = weak.upgrade()
                    && agent.status() == Status::Failed
                {
                    agent.restart();
                }
            }),
        );
    }

    /// An empty conversation view: nothing of the one shown before stays (its subagents,
    /// workflows and files neither).
    fn empty_view(&self) {
        self.view.clear();
        self.whole.set(false);
        self.forget_subs();
        self.workflows.borrow_mut().clear();
        self.view.set_workflow_note(None);
        self.files.borrow_mut().clear();
    }

    /// A replay cut short (stopped, failed): what was read back is only part of the
    /// conversation, so it goes; the next start reads it back whole instead of resuming over it.
    fn drop_partial_replay(self: &Rc<Self>) {
        if self.replaying.replace(false) {
            self.empty_view();
            self.emit(Event::Files);
        }
    }

    fn fail(self: &Rc<Self>, text: &str) {
        crate::log::debug!(format!("agent {}", self.id), "failed: {text}");
        // An unattended run ends with the agent (the failure is told as ever).
        if let Some(checking) = self.run.take().and_then(|r| r.checking) {
            checking.remove();
        }
        self.drop_partial_replay();
        self.end_autonomous(false);
        self.offer_retry(text);
        if let Some(conn) = self.conn.borrow_mut().take() {
            conn.stop();
        }
        self.ready.set(false);
        self.turn.set(false);
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        self.drop_questions("The agent stopped");
        self.view.crew_clear();
        self.view.set_working(None);
        self.set_status(Status::Failed);
        // Not logged in: a way to log in, in the tray (Claude Code's own login).
        let lower = text.to_lowercase();
        if ["not logged in", "log in", "/login", "authenticat", "unauthorized", "401", "credential", "api key"].iter().any(|w| lower.contains(w)) {
            let weak = Rc::downgrade(self);
            self.view.notice_action("Claude Code needs you to log in.", "Log in", Rc::new(move || {
                if let Some(agent) = weak.upgrade() {
                    agent.login();
                }
            }));
        }
        self.emit(Event::Failed(text.to_owned()));
    }

    /// Claude is at work without a prompt from loom (it went on by itself after a background
    /// task): shown as working until that turn ends (self_turn_ended).
    fn note_activity(self: &Rc<Self>) {
        if self.replaying.get() || self.turn.get() {
            return;
        }
        if self.autonomous.get().is_none() {
            // Past an unattended run's cap, a turn Claude starts by itself is stopped.
            if self.run.borrow().as_ref().is_some_and(|r| r.capped && r.checking.is_none())
                && let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id())
            {
                conn.notify("session/cancel", json!({ "sessionId": session }));
                self.view.notice("Stopped a turn Claude began by itself: the run is at its turn cap.", "warning");
            }
            let now = Instant::now();
            self.autonomous.set(Some(now));
            self.view.set_working(Some(now));
            self.refresh_status();
        }
        if let Some(timer) = self.quiet_timer.take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        // Only a fallback: the turn's end is said (self_turn_ended). A tool may run minutes
        // in between (a build, loom_wait), so quiet alone is no end.
        let timer = crate::rt::timeout_once(QUIET_END, move || {
            let Some(agent) = weak.upgrade() else { return };
            agent.quiet_timer.take();
            agent.end_autonomous(true);
        });
        *self.quiet_timer.borrow_mut() = Some(timer);
    }

    /// The self-started turn is over (`done`: it finished, rather than a prompt took over).
    fn end_autonomous(self: &Rc<Self>, done: bool) {
        if let Some(timer) = self.quiet_timer.take() {
            timer.remove();
        }
        let Some(started) = self.autonomous.take() else { return };
        if done {
            self.last_took.set(started.elapsed().as_secs());
            self.last_cancelled.set(false);
            self.last_error.borrow_mut().take();
            self.view.set_working(None);
            self.view.turn_done(started.elapsed().as_secs(), &self.turn_files_shown());
            self.last_turn.set(Instant::now());
            self.note_shell_files();
            self.log_on_board();
            self.run_turn_ended();
            self.emit(Event::TurnEnded);
            self.done_owed.set(true);
            self.settle_done(true);
        }
        self.refresh_status();
    }

    /// Work Claude left going past a turn that it goes on from once it ends: background
    /// subagents and workflows. Not background commands: a dev server never ends.
    pub fn background_busy(&self) -> bool {
        self.workflow_running() || self.subs.borrow().iter().any(|s| s.ended.get().is_none() && s.state.borrow().as_deref() == Some("running"))
    }

    /// "Done", if owed and nothing is left going: at once at a turn's end (`now`); after a
    /// pause once background work has ended, since Claude usually goes on by itself then.
    fn settle_done(self: &Rc<Self>, now: bool) {
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        let idle = |a: &Agent| !a.turn.get() && a.autonomous.get().is_none() && !a.background_busy();
        if !self.done_owed.get() || !idle(self) {
            self.refresh_status();
            return;
        }
        let say = |agent: &Rc<Agent>| {
            agent.done_owed.set(false);
            // An unattended run's "done" waits for its check, and may stay quiet.
            if agent.run.borrow().as_ref().is_some_and(|r| r.checking.is_none()) {
                return agent.check_run();
            }
            agent.say_done(false);
        };
        if now {
            return say(self);
        }
        let weak = Rc::downgrade(self);
        let timer = crate::rt::timeout_once(SETTLE, move || {
            let Some(agent) = weak.upgrade() else { return };
            agent.owed_timer.take();
            if agent.done_owed.get() && idle(&agent) {
                say(&agent);
            }
        });
        *self.owed_timer.borrow_mut() = Some(timer);
    }

    /// "Done": marked unseen (unless in view) and announced; `quiet`: marked seen, only shown.
    fn say_done(self: &Rc<Self>, quiet: bool) {
        if quiet {
            self.unseen.set(false);
        } else if !self.focused.get() {
            self.unseen.set(true);
        }
        self.refresh_status();
        self.emit(if quiet { Event::Changed } else { Event::Done });
    }

    /// A copy of this conversation (at `at`, the agent message to end on; None: all of it),
    /// announced as Forked with `draft` in its input.
    /// `title`: the copy's (none: this one's, marked a copy); `send`: messages it is sent once
    /// open, in order.
    pub fn fork(self: &Rc<Self>, at: Option<String>, draft: String, title: Option<String>, send: Vec<String>) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else {
            self.view.notice("Nothing to copy yet: send a message first.", "dim");
            return;
        };
        let mut params = self.session_params();
        params["sessionId"] = session.into();
        if let Some(at) = &at {
            params["_meta"]["jetbrains"] = json!({ "air": { "fork": { "version": 1, "messageId": at } } });
        }
        let weak = Rc::downgrade(self);
        let title = title.unwrap_or_else(|| format!("{} (copy)", self.title()));
        conn.request("session/fork", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    let Some(id) = result["sessionId"].as_str() else { return };
                    let mut saved = agent.saved();
                    saved.session_id = Some(id.to_owned());
                    saved.title = title.clone();
                    saved.named = true;
                    saved.draft = draft.clone();
                    // The fork's own process opens it; this one is not needed for it.
                    let _ = conn_close(&agent, id);
                    agent.emit(Event::Forked(saved, send.clone()));
                }
                Err(err) => agent.view.notice(&format!("Could not copy the conversation: {}", message(&err)), "error"),
            }
        });
    }

    /// /clear: this agent starts a new conversation (the old one stays in the history).
    pub fn clear_conversation(self: &Rc<Self>) {
        self.stop();
        self.stop_shell();
        // Nothing of the old conversation goes into the new one.
        self.context.borrow_mut().clear();
        self.files.borrow_mut().clear();
        self.emit(Event::Files);
        *self.session_id.borrow_mut() = None;
        if !self.named.get() {
            self.title.borrow_mut().clear();
        }
        self.empty_view();
        self.view.set_plan(&Value::Null);
        self.emit(Event::Session);
        self.start();
    }

    /// Lets it work in `dir` too (from the next start of its session: restarted now).
    pub fn add_dir(self: &Rc<Self>, dir: PathBuf) {
        if dir == self.cwd || self.dirs.borrow().contains(&dir) {
            return;
        }
        self.dirs.borrow_mut().push(dir.clone());
        self.view.notice(&format!("Claude may work in {} too.", dir.display()), "dim");
        self.emit(Event::Session);
        self.restart();
    }

    /// Runs Claude Code's login in the tray, then starts the agent again once it is done.
    fn login(self: &Rc<Self>) {
        match self.jobs.run_named("login", "claude /login", true, Some(self.cwd.clone()), None) {
            Ok(job) => {
                self.view.show_job(job);
                // Once the login has worked, the agent starts again (one watch at a time).
                if let Some(old) = self.login_watch.take() {
                    old.remove();
                }
                let (weak, jobs) = (Rc::downgrade(self), self.jobs.clone());
                let watch = crate::rt::every(Duration::from_secs(1), move || {
                    let Some(agent) = weak.upgrade() else { return false };
                    let info = jobs.info(job);
                    if info.as_ref().is_some_and(|i| i.running) {
                        return true;
                    }
                    agent.login_watch.take();
                    // 0, or closed from the tray after logging in (killed): start again. A real
                    // failure (1–127) says so instead.
                    match info.and_then(|i| i.exit_code) {
                        Some(code) if (1..=127).contains(&code) => {
                            agent.view.notice("The login did not finish; Log in again when ready.", "dim");
                        }
                        _ => agent.restart(),
                    }
                    false
                });
                *self.login_watch.borrow_mut() = Some(watch);
            }
            Err(err) => self.view.notice(&err, "error"),
        }
    }

    /// Stops the process, keeping the session to resume. False (and nothing done) while busy.
    pub fn suspend(self: &Rc<Self>) -> bool {
        if self.is_busy() {
            return false;
        }
        self.stop();
        true
    }

    /// Stops the process, busy or not.
    pub fn stop(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "stop");
        if let Some(conn) = self.conn.borrow_mut().take() {
            conn.stop();
        }
        self.drop_partial_replay();
        self.end_autonomous(false);
        self.done_owed.set(false);
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        self.ready.set(false);
        self.turn.set(false);
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        self.drop_questions("Stopped");
        self.view.crew_clear();
        self.view.set_working(None);
        self.status.set(Status::Suspended);
        self.refresh_header();
        self.emit(Event::Changed);
    }

    // ---- turns ----------------------------------------------------------------------------

    /// Something waits to go with the next message (a `!command`'s output) or to be sent.
    pub fn has_pending(&self) -> bool {
        !self.context.borrow().is_empty() || !self.queue.borrow().is_empty() || !self.waiting.borrow().is_empty()
    }

    /// About to be suspended: first sums up the conversation (the prompt cache is still warm,
    /// so it costs little, and resuming reads the summary instead of everything), then rests.
    pub fn compact_then_rest(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "compacts before resting: {} tokens", self.view.context_used());
        self.resting.set(true);
        self.view.notice("Suspending: compacting the conversation first (open it and press Esc to keep it all).", "dim");
        self.queue.borrow_mut().push_back((REST_COMPACT.to_owned(), Vec::new()));
        self.send_next();
    }

    /// A recipe: its first step sent as a message (now, or when this turn ends), each next
    /// one when the turn before it ends; run within `bounds`.
    pub fn run_recipe(self: &Rc<Self>, steps: Vec<String>, bounds: Bounds) {
        let mut steps: VecDeque<String> = steps.into_iter().filter(|s| !s.trim().is_empty()).collect();
        let Some(first) = steps.pop_front() else { return };
        *self.recipe.borrow_mut() = steps;
        self.start_run(bounds);
        self.submit_with(first, Vec::new());
    }

    /// What comes next is an unattended run within `bounds` (none set: an ordinary one). It
    /// takes the place of one under way, as a new recipe takes the old one's steps.
    pub fn start_run(&self, bounds: Bounds) {
        let new = bounds.is_set().then(|| Run::new(bounds));
        if let Some(checking) = self.run.replace(new).and_then(|old| old.checking) {
            checking.remove();
        }
    }

    /// An unattended run's turn ended: counted, with the files it changed; at its cap, the
    /// recipe's steps still to go are dropped.
    fn run_turn_ended(&self) {
        let dropped = {
            let mut run = self.run.borrow_mut();
            let Some(run) = run.as_mut().filter(|r| r.checking.is_none()) else { return };
            run.saw(&self.turn_files.borrow());
            if !run.turn_ended() {
                return;
            }
            self.recipe.borrow_mut().drain(..).count()
        };
        let left = match dropped {
            0 => String::new(),
            1 => ": 1 step left out".to_owned(),
            n => format!(": {n} steps left out"),
        };
        self.view.notice(&format!("The run reached its turn cap{left}."), "warning");
    }

    /// An unattended run's last turn is over: its check runs in the tray (if it has one), then
    /// its outcome is told.
    fn check_run(self: &Rc<Self>) {
        let Some(verify) = self.run.borrow().as_ref().map(|r| r.bounds.verify.clone()) else { return };
        let job = verify.map(|command| {
            self.view.notice(&format!("Checking the run: `{command}`, in the tray."), "dim");
            self.jobs.run_named(&format!("verify: {} ({})", self.title(), self.id), &command, true, Some(self.cwd.clone()), None)
        });
        let (weak, jobs) = (Rc::downgrade(self), self.jobs.clone());
        // A check that never ends (a test runner left watching) is stopped and said, not
        // waited on for ever.
        let deadline = Instant::now() + VERIFY_LONGEST;
        // Watched as the login is (the tray's events have their reader). The first look comes
        // a second on even with no check, so the files a shell command wrote (git, read in the
        // background) are counted before "nothing changed" is decided.
        let watch = crate::rt::every(Duration::from_secs(1), move || {
            let Some(agent) = weak.upgrade() else { return false };
            let checked = match &job {
                None => None,
                Some(Err(why)) => Some(Err(why.clone())),
                Some(Ok(id)) => match jobs.info(*id) {
                    Some(info) if info.running && Instant::now() < deadline => return true,
                    Some(info) if info.running => {
                        jobs.stop(*id);
                        Some(Err(format!("the check still ran after {} minutes: stopped", VERIFY_LONGEST.as_secs() / 60)))
                    }
                    info => Some(crate::unattended::checked(info.and_then(|i| i.exit_code))),
                },
            };
            agent.end_run(checked);
            false
        });
        if let Some(run) = self.run.borrow_mut().as_mut() {
            run.checking = Some(watch);
        }
    }

    /// An unattended run's outcome (`checked`: its check's): said in the chat and on its board
    /// card, then "done" told, or kept quiet when there is nothing to report.
    fn end_run(self: &Rc<Self>, checked: Option<Result<(), String>>) {
        let Some(mut run) = self.run.take() else { return };
        run.saw(&self.turn_files.borrow());
        let outcome = run.outcome(checked.as_ref());
        if let Some(checked) = &checked {
            self.checked.set(Some(checked.is_ok()));
        }
        self.view.notice(&outcome.text, if outcome.failed { "error" } else { "dim" });
        crate::digest::note(self.id, crate::digest::Noted::Run { text: outcome.text.clone(), failed: outcome.failed });
        if let Some(session) = self.session_id()
            && let Err(err) = crate::board::note_run(&self.project, &session, self.card.get(), &outcome.text)
        {
            crate::log::debug!(format!("agent {}", self.id), "board: {err}");
        }
        // The user wrote meanwhile: that turn's own end says "done".
        if !self.turn.get() && self.autonomous.get().is_none() {
            self.say_done(outcome.quiet);
        }
    }

    /// A message, with images attached (PNG).
    pub fn submit_with(self: &Rc<Self>, text: String, images: Vec<Png>) {
        // Told something after the usage limit stopped it: that goes on instead.
        self.continue_at.set(None);
        self.last_active.set(Instant::now());
        self.mark_used();
        // /clear: a fresh conversation in this place (the old one stays in the history).
        if images.is_empty() && text.trim() == "/clear" {
            self.clear_conversation();
            return;
        }
        if images.is_empty()
            && let Some(command) = text.trim_start().strip_prefix('!').map(str::trim).filter(|c| !c.is_empty())
        {
            self.shell(command.to_owned());
            return;
        }
        // Claude is working: it waits for the turn to end, as in Claude Code (Ctrl+Enter sends
        // it in now).
        if self.turn.get() && self.ready.get() {
            crate::log::debug!(format!("agent {}", self.id), "queued for the turn's end: {} chars, {} images", text.len(), images.len());
            self.waiting.borrow_mut().push((text, images));
            self.show_waiting();
            return;
        }
        // No name yet (Claude names it after its first turn): its first words meanwhile; not
        // a command's (/model).
        // (nor a message of loom's own, such as another agent's: "[loom] …")
        if self.title.borrow().is_empty() && !self.named.get() && !text.trim_start().starts_with('/') && !text.starts_with("[loom]") {
            let title = first_words(&text);
            if !title.is_empty() {
                *self.title.borrow_mut() = title;
                self.refresh_header();
                self.emit(Event::Session);
                self.emit(Event::Changed);
            }
        }
        self.recorded.message_starts();
        if !text.is_empty() {
            self.view.user(&text);
        }
        self.view.user_images(&images);
        if !self.ready.get() {
            self.queue.borrow_mut().push_back((text, images));
            self.start();
            return;
        }
        self.queue.borrow_mut().push_back((text, images));
        self.send_next();
    }

    /// The plan's usage limit stopped its turn: it goes on by itself a minute after the limit
    /// resets at `resets` (Unix seconds), unless Settings say not to; the notice can call it off.
    fn continue_after(self: &Rc<Self>, resets: i64) {
        // A reset already past (a stale time) would only meet the limit again, over and over.
        if !crate::settings::get().continue_after_limit || resets <= crate::state::now() as i64 {
            return;
        }
        let at = resets + 60;
        self.continue_at.set(Some(at));
        let weak = Rc::downgrade(self);
        let text = format!("Usage limit reached: this agent continues at {}, once it resets.", crate::schedule::local(at, "%a %H:%M"));
        self.view.notice_choice(&text, "Don't continue", Rc::new(move || {
            // Only the wait this notice told of: a later one has a notice of its own.
            if let Some(agent) = weak.upgrade().filter(|a| a.continue_at.get() == Some(at)) {
                agent.continue_at.set(None);
                // What waited for the reset doesn't wait on: a recipe's steps end, messages
                // queued go back to the input (sent now, they would only fail on the limit).
                agent.recipe.borrow_mut().clear();
                let queued: Vec<_> = agent.queue.borrow_mut().drain(..).collect();
                if !queued.is_empty() {
                    agent.restore_unsent(queued);
                }
                agent.view.notice("It won't continue by itself.", "dim");
            }
        }));
    }

    /// Sends the message that continues a turn the usage limit stopped, once `now` (Unix
    /// seconds) is past its time; it wakes a suspended agent.
    pub fn continue_due(self: &Rc<Self>, now: i64) {
        if self.continue_at.get().is_some_and(|at| at <= now) {
            crate::log::debug!(format!("agent {}", self.id), "continues after the usage limit");
            self.submit_with(CONTINUE.to_owned(), Vec::new());
        }
    }

    /// `!command`: runs it here, shows what it printed, and hands both to Claude with the
    /// next message.
    fn shell(self: &Rc<Self>, command: String) {
        if self.shell_pid.get().is_some() {
            self.view.notice("A command is still running here (Esc stops it).", "dim");
            return;
        }
        let n = self.shells.get() + 1;
        self.shells.set(n);
        let id = format!("shell-{n}");
        self.view.tool(&json!({
            "toolCallId": id, "title": command, "kind": "shell",
            "status": "in_progress", "content": [{ "type": "terminal" }]
        }));
        self.view.open_tool(&id);
        let mut shell = std::process::Command::new("bash");
        shell
            .arg("-c")
            .arg(&command)
            .current_dir(&self.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("HERDR_") {
                shell.env_remove(name);
            }
        }
        if let Some(socket) = crate::control::current() {
            shell.env("LOOM_SOCKET", socket);
        }
        let mut child = match shell.spawn() {
            Ok(child) => child,
            Err(err) => {
                self.view.tool_output(&id, &format!("could not run it: {err}"));
                self.view.tool(&json!({ "toolCallId": id, "status": "failed" }));
                return;
            }
        };
        self.shell_pid.set(Some(child.id() as i32));
        self.shell_stopped.set(false);
        enum Out {
            Stdout(String),
            Stderr(String),
            Done(Option<i32>),
        }
        let (tx, rx) = async_channel::unbounded::<Out>();
        let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)]
            .into_iter()
            .enumerate()
            .filter_map(|(i, stream)| {
                let mut stream = stream?;
                let tx = tx.clone();
                Some(std::thread::spawn(move || {
                    let mut buffer = [0u8; 8192];
                    // A character cut by a read waits for the rest of it (Persian is 2 bytes).
                    let mut carry: Vec<u8> = Vec::new();
                    while let Ok(n) = stream.read(&mut buffer) {
                        if n == 0 {
                            break;
                        }
                        carry.extend_from_slice(&buffer[..n]);
                        // Through each stray byte (shown as �), keeping only an incomplete last
                        // character for the next read.
                        let mut text = String::new();
                        let mut at = 0;
                        loop {
                            match std::str::from_utf8(&carry[at..]) {
                                Ok(rest) => {
                                    text.push_str(rest);
                                    at = carry.len();
                                    break;
                                }
                                Err(e) => {
                                    let valid = at + e.valid_up_to();
                                    text.push_str(std::str::from_utf8(&carry[at..valid]).unwrap_or_default());
                                    match e.error_len() {
                                        Some(bad) => {
                                            text.push('\u{fffd}');
                                            at = valid + bad;
                                        }
                                        None => {
                                            at = valid;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        carry.drain(..at);
                        let _ = tx.send_blocking(if i == 0 { Out::Stdout(text) } else { Out::Stderr(text) });
                    }
                    if !carry.is_empty() {
                        let text = String::from_utf8_lossy(&carry).into_owned();
                        let _ = tx.send_blocking(if i == 0 { Out::Stdout(text) } else { Out::Stderr(text) });
                    }
                }))
            })
            .collect();
        std::thread::spawn(move || {
            for reader in readers {
                let _ = reader.join();
            }
            let code = child.wait().ok().and_then(|s| s.code());
            let _ = tx.send_blocking(Out::Done(code));
        });
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let (mut stdout, mut stderr) = (String::new(), String::new());
            while let Ok(out) = rx.recv().await {
                let Some(agent) = weak.upgrade() else { return };
                match out {
                    Out::Stdout(text) | Out::Stderr(text) if text.is_empty() => {}
                    Out::Stdout(text) => {
                        agent.view.tool_output(&id, &text.replace('\n', "\r\n"));
                        stdout.push_str(&text);
                    }
                    Out::Stderr(text) => {
                        agent.view.tool_output(&id, &text.replace('\n', "\r\n"));
                        stderr.push_str(&text);
                    }
                    Out::Done(code) => {
                        crate::log::debug!(format!("agent {}", agent.id), "! {command} ended: {code:?}, {} + {} bytes", stdout.len(), stderr.len());
                        agent.shell_pid.set(None);
                        agent.view.tool_exit(&id, code.map(i64::from));
                        let status = if code == Some(0) { "completed" } else { "failed" };
                        agent.view.tool(&json!({ "toolCallId": id, "status": status }));
                        agent.view.open_tool(&id);
                        let clip = |text: &str| -> String {
                            if text.chars().count() > 30_000 {
                                format!("{}\n[… cut, {} characters in all]", text.chars().take(30_000).collect::<String>(), text.chars().count())
                            } else {
                                text.trim_end().to_owned()
                            }
                        };
                        if agent.shell_stopped.take() {
                            agent.view.notice("Stopped: its output is not sent to Claude.", "dim");
                            return;
                        }
                        let stopped = if code.is_none() { "\n[stopped by the user]" } else { "" };
                        agent.context.borrow_mut().push(format!(
                            "<bash-input>{command}</bash-input>\n<bash-stdout>{}{stopped}</bash-stdout><bash-stderr>{}</bash-stderr>",
                            clip(&stdout),
                            clip(&stderr)
                        ));
                        // To Claude now; mid-turn, when the turn ends (with what else waits).
                        if agent.turn.get() && agent.ready.get() {
                            agent.waiting.borrow_mut().push((String::new(), Vec::new()));
                            agent.show_waiting();
                        } else {
                            agent.queue.borrow_mut().push_back((String::new(), Vec::new()));
                            if agent.ready.get() {
                                agent.send_next();
                            } else {
                                agent.start();
                            }
                        }
                        return;
                    }
                }
            }
        });
    }

    /// Esc while a `!command` runs: it stops (its whole process group).
    fn stop_shell(self: &Rc<Self>) -> bool {
        let Some(pid) = self.shell_pid.get() else { return false };
        // Stopped (Esc, /clear): what it printed is not sent.
        self.shell_stopped.set(true);
        // SAFETY: plain kill(2) on the group the command leads.
        unsafe { libc::kill(-pid, libc::SIGTERM) };
        // What ignores SIGTERM gets SIGKILL after 3 s: the whole group, children that outlived
        // the shell too (a group id is not reused while any member lives). Not if another `!`
        // command started meanwhile, which could have got the freed pid.
        let (weak, run) = (Rc::downgrade(self), self.shells.get());
        let _ = crate::rt::timeout_once(Duration::from_secs(3), move || {
            if let Some(agent) = weak.upgrade()
                && agent.shells.get() == run
            {
                // SAFETY: as above.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        });
        true
    }

    /// A message as prompt blocks: `!command` runs first (as Claude Code puts them before the
    /// message), then the images, then the text.
    fn prompt_blocks(&self, text: &str, images: &[Png]) -> Vec<Value> {
        let mut prompt: Vec<Value> = self.context.borrow().iter().map(|c| json!({ "type": "text", "text": c })).collect();
        for png in images {
            prompt.push(json!({ "type": "image", "mimeType": "image/png", "data": data_encoding::BASE64.encode(png) }));
        }
        if !text.is_empty() || prompt.is_empty() {
            prompt.push(json!({ "type": "text", "text": text }));
        }
        prompt
    }

    /// Sends a message into the turn that is running. If the turn ended meanwhile, it goes as
    /// a prompt of its own; if steering fails, it waits for the turn's end (nothing is lost).
    /// A message of this conversation, for the note agent (only with Notes on).
    fn journal(&self, role: &str, text: &str) {
        if self.no_journal.get() {
            return;
        }
        if let Some(session) = self.session_id.borrow().as_deref() {
            crate::journal::append(session, role, text, &self.title(), &self.cwd);
        }
    }

    fn steer(self: &Rc<Self>, text: String, images: Vec<Png>) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else {
            self.queue.borrow_mut().push_back((text, images));
            return;
        };
        let prompt = self.prompt_blocks(&text, &images);
        let weak = Rc::downgrade(self);
        let params = json!({ "sessionId": session, "prompt": prompt, "_meta": { "steering": { "idleBehavior": "promptRequired" } } });
        conn.request("_session/steering", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            crate::log::debug!(format!("agent {}", agent.id), "steer: {result:?}");
            match result {
                Ok(answer) if answer["outcome"].as_str() == Some("promptRequired") => {
                    agent.queue.borrow_mut().push_back((text, images));
                    agent.send_next();
                }
                Ok(answer) => {
                    let sent_context = std::mem::take(&mut *agent.context.borrow_mut());
                    agent.journal("user", &text);
                    // Claude may not have taken it yet: it can be taken back until then (with
                    // its pictures and the command outputs that went with it).
                    if let Some(message) = answer["messageId"].as_str().map(str::to_owned) {
                        let weak = Rc::downgrade(&agent);
                        let back = (text.clone(), images.clone(), sent_context);
                        agent.view.notice_choice("Sent into the running turn.", "Take back", Rc::new(move || {
                            if let Some(agent) = weak.upgrade() {
                                agent.take_back(message.clone(), back.clone());
                            }
                        }));
                    }
                }
                Err(_) => {
                    agent.view.notice("Queued: sent when this turn ends.", "dim");
                    agent.queue.borrow_mut().push_back((text, images));
                    agent.send_next();
                }
            }
        });
    }

    /// What waits shown over the input.
    fn show_waiting(self: &Rc<Self>) {
        let texts: Vec<String> = self.waiting.borrow().iter().map(|(t, _)| t.clone()).collect();
        self.view.show_queued(&texts);
        self.emit(Event::Changed);
    }

    /// A message waits for the turn to end.
    pub fn has_waiting(&self) -> bool {
        !self.waiting.borrow().is_empty()
    }

    /// What waited for the turn, as one message: (text, images).
    fn take_waiting(self: &Rc<Self>) -> Option<(String, Vec<Png>)> {
        let waiting: Vec<_> = self.waiting.borrow_mut().drain(..).collect();
        if waiting.is_empty() {
            return None;
        }
        self.show_waiting();
        let text = waiting.iter().map(|(t, _)| t.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        let images: Vec<Png> = waiting.into_iter().flat_map(|(_, i)| i).collect();
        self.recorded.message_starts();
        if !text.is_empty() {
            self.view.user(&text);
        }
        self.view.user_images(&images);
        Some((text, images))
    }

    /// Ctrl+Enter: what waits goes into the running turn now (or as the next prompt).
    pub fn send_waiting_now(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "send now (Ctrl+Enter): {} waiting", self.waiting.borrow().len());
        let Some((text, images)) = self.take_waiting() else { return };
        // Nothing to say (a command output already went with an earlier message).
        if text.is_empty() && images.is_empty() && self.context.borrow().is_empty() {
            return;
        }
        if self.turn.get() && self.ready.get() {
            self.steer(text, images);
        } else {
            self.queue.borrow_mut().push_back((text, images));
            self.send_next();
        }
    }

    fn send_next(self: &Rc<Self>) {
        if self.turn.get() || !self.ready.get() {
            return;
        }
        // The turn ended with messages waiting: they are next.
        if let Some(message) = self.take_waiting() {
            self.queue.borrow_mut().push_back(message);
        }
        // Then a recipe's next step, once nothing else waits.
        let step = if self.queue.borrow().is_empty() { self.recipe.borrow_mut().pop_front() } else { None };
        if let Some(step) = step {
            self.recorded.message_starts();
            self.view.user(&step);
            self.queue.borrow_mut().push_back((step, Vec::new()));
        }
        let Some((text, images)) = self.queue.borrow_mut().pop_front() else { return };
        // Nothing to say (a command's output already went with an earlier message).
        if text.is_empty() && images.is_empty() && self.context.borrow().is_empty() {
            self.send_next();
            return;
        }
        self.end_autonomous(false);
        let Some(conn) = self.conn.borrow().clone() else { return };
        let Some(session) = self.session_id.borrow().clone() else { return };
        self.turn.set(true);
        self.read_turn_changes();
        self.last_heard.set(Instant::now());
        self.done_owed.set(false);
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        crate::log::debug!(format!("agent {}", self.id), "turn starts: {} chars, {} images, {} command outputs", text.len(), images.len(), self.context.borrow().len());
        let started = Instant::now();
        self.view.set_working(Some(started));
        self.refresh_status();
        let weak = Rc::downgrade(self);
        let prompt = self.prompt_blocks(&text, &images);
        self.context.borrow_mut().clear();
        self.reply.borrow_mut().clear();
        self.wrote.set(false);
        self.turn_files.borrow_mut().clear();
        self.board_used.set(false);
        // Compacting before resting is loom's doing, not the conversation's.
        let quiet = self.resting.get();
        if !quiet {
            self.journal("user", &text);
        }
        conn.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt }),
            move |result| {
                let Some(agent) = weak.upgrade() else { return };
                crate::log::debug!(format!("agent {}", agent.id), "turn ends after {:.1}s: {}", started.elapsed().as_secs_f64(), match &result {
                    Ok(result) => result["stopReason"].as_str().unwrap_or("?").to_owned(),
                    Err(err) => format!("error {err}"),
                });
                agent.turn.set(false);
                agent.view.set_working(None);
                let reply = agent.reply.take();
                if !quiet {
                    agent.journal("assistant", &reply);
                }
                // The process died with the turn: fail() has said so already.
                if agent.conn.borrow().is_none() {
                    return;
                }
                agent.last_active.set(Instant::now());
                // Files it changed can be undone back to its message (a provider that keeps
                // file checkpoints says which).
                let undo = match &result {
                    Ok(r) | Err(r) => r["_meta"]["loom"]["userMessageId"].as_str().map(str::to_owned),
                }
                .filter(|_| agent.wrote.get());
                let limit_resets = match &result {
                    Ok(r) | Err(r) => r["_meta"]["loom"]["limitResetsAt"].as_i64(),
                };
                match result {
                    Ok(result) => {
                        agent.last_cancelled.set(result["stopReason"].as_str() == Some("cancelled"));
                        agent.last_error.borrow_mut().take();
                        if result["stopReason"].as_str() == Some("cancelled") {
                            agent.view.notice("Stopped.", "dim");
                        } else if let Some(reason) = result["stopReason"].as_str().filter(|r| *r != "end_turn") {
                            agent.view.notice(&format!("Turn ended: {}", reason.replace('_', " ")), "dim");
                        }
                    }
                    Err(err) => {
                        agent.last_cancelled.set(false);
                        *agent.last_error.borrow_mut() = Some(message(&err));
                        agent.view.notice(&format!("Error: {}", message(&err)), "error");
                    }
                }
                // Stopped by the usage limit: it goes on once that resets (not a turn of
                // loom's own, nor one the user stopped).
                if let Some(resets) = limit_resets.filter(|_| !quiet && !agent.last_cancelled.get()) {
                    agent.continue_after(resets);
                }
                // Compacted (or not: it rests all the same, with the whole conversation),
                // unless it was opened or kept awake meanwhile.
                // Something came in meanwhile (a scheduled prompt, a message from another
                // agent): it is sent, and the agent stays awake.
                let came_in = !agent.queue.borrow().is_empty() || !agent.waiting.borrow().is_empty();
                if agent.resting.replace(false) && !agent.focused.get() && !agent.awake.get() && !came_in {
                    agent.recorded.transcript.borrow_mut().settle();
                    agent.refresh_status();
                    agent.suspend();
                    return;
                }
                agent.view.turn_done(started.elapsed().as_secs(), &agent.turn_files_shown());
                if let Some(message) = undo {
                    let weak = Rc::downgrade(&agent);
                    agent.view.turn_undo(Rc::new(move || {
                        if let Some(agent) = weak.upgrade() {
                            agent.undo_files(message.clone());
                        }
                    }));
                }
                agent.last_turn.set(Instant::now());
                agent.last_took.set(started.elapsed().as_secs());
                agent.mark_used();
                agent.note_shell_files();
                agent.log_on_board();
                agent.run_turn_ended();
                agent.emit(Event::TurnEnded);
                // a queued message goes first: "done" is for the end of all of it
                agent.done_owed.set(true);
                // Waiting for the limit to reset: what is queued (a recipe's next step, a
                // message) waits too, rather than failing on the limit one after another.
                if agent.continue_at.get().is_none() {
                    agent.send_next();
                }
                agent.settle_done(true);
            },
        );
    }

    pub fn cancel(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "cancel (turn: {}, queued: {}, waiting: {})", self.turn.get(), self.queue.borrow().len(), self.waiting.borrow().len());
        // A `!command` running stops too (Esc stops what is going on, whichever it is), and a
        // recipe's steps still to go.
        self.stop_shell();
        self.recipe.borrow_mut().clear();
        if let Some(run) = self.run.take() {
            if let Some(checking) = run.checking {
                checking.remove();
            }
            self.view.notice("The unattended run was stopped: not checked.", "dim");
        }
        if !self.turn.get() && self.autonomous.get().is_none() {
            // Still starting with a message to send: it is not sent (back in the input).
            let unsent: Vec<_> = self.queue.borrow_mut().drain(..).filter(|(t, i)| !t.is_empty() || !i.is_empty()).collect();
            self.restore_unsent(unsent);
            return;
        }
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        // The protocol wants every open question answered as cancelled.
        let pending: Vec<Pending> = self.pending.borrow_mut().drain(..).collect();
        let conn = self.conn.borrow().clone();
        for question in pending {
            if let Some(conn) = &conn {
                let answer = if question.form.is_some() || question.url.is_some() { json!({ "action": "cancel" }) } else { json!({ "outcome": { "outcome": "cancelled" } }) };
                conn.respond(question.rpc, answer);
            }
            question.card.resolve("Cancelled");
        }
        if let (Some(conn), Some(session)) = (conn, self.session_id.borrow().clone()) {
            conn.notify("session/cancel", json!({ "sessionId": session }));
            // A provider that tells tasks' ends says which the interrupt ended.
            if !self.tasks.get() {
                self.workflows_ended_by_cancel();
            }
        }
        self.refresh_status();
    }

    /// Its permission mode now, and the ones it can take.
    pub fn modes(&self) -> (String, Vec<String>) {
        let modes = self.modes.borrow();
        // Resting, it hasn't said its modes yet: Claude Code's usual ones.
        let modes = if modes.is_empty() { RESTING_MODES.iter().map(|m| (*m).to_owned()).collect() } else { modes.clone() };
        (self.mode.borrow().clone(), modes)
    }

    /// The mode a session of it starts in: its own, else Settings' default ("": Claude Code's).
    fn start_mode(&self) -> String {
        self.chosen.borrow()["mode"].as_str().map(str::to_owned).unwrap_or_else(|| crate::settings::get().default_mode)
    }

    /// `mode` kept as the agent's own, with its other choices (Settings' default no longer
    /// applies to it).
    fn keep_mode(self: &Rc<Self>, mode: &str) {
        {
            let mut chosen = self.chosen.borrow_mut();
            if !chosen.is_object() {
                *chosen = json!({});
            }
            chosen["mode"] = json!(mode);
        }
        // Saved soon (as any event but Changed is): a crash then would lose the pick.
        self.emit(Event::Chosen);
    }

    /// The user's pick of a mode: the agent's own from now on (asked of every session it
    /// starts), and the running session's now.
    pub fn choose_mode(self: &Rc<Self>, mode: &str) -> Result<(), String> {
        if !self.ready.get() || self.conn.borrow().is_none() || self.session_id.borrow().is_none() {
            if !self.modes().1.iter().any(|m| m == mode) {
                return Err(format!("no mode {mode}"));
            }
            self.keep_mode(mode);
            *self.mode.borrow_mut() = mode.to_owned();
            self.refresh_header();
            self.emit(Event::Changed);
            return Ok(());
        }
        if !self.modes.borrow().iter().any(|m| m == mode) {
            return Err(format!("no mode {mode} (it takes: {})", self.modes.borrow().join(", ")));
        }
        self.keep_mode(mode);
        self.set_mode(mode);
        Ok(())
    }

    // ---- permission questions -------------------------------------------------------------

    /// Answers question `index` with option `option` (in a form: picks it). False if there
    /// is no such question or option.
    pub fn answer(self: &Rc<Self>, index: usize, option: usize) -> bool {
        let id = {
            let pending = self.pending.borrow();
            let Some(question) = pending.get(index) else { return false };
            if let Some(form) = &question.form {
                return form.pick(option);
            }
            let Some((id, _, _)) = question.options.get(option) else { return false };
            id.clone()
        };
        self.choose(index, &id);
        true
    }

    /// Alt+Y / Alt+N: the oldest permission question's first option of that kind ("allow",
    /// "reject").
    pub fn answer_kind(self: &Rc<Self>, kind: &str) -> bool {
        // The oldest question only: the one the keys are shown on.
        let option = self.pending.borrow().first().and_then(|q| q.options.iter().position(|(_, _, k)| k.starts_with(kind)));
        option.is_some_and(|option| self.answer(0, option))
    }

    /// Alt+Enter: sends the oldest question form as filled in (or shows what it lacks).
    pub fn send_form(self: &Rc<Self>) -> bool {
        let found = self.pending.borrow().iter().find_map(|q| q.form.as_ref().map(|f| (q.serial, f.checked())));
        let Some((serial, content)) = found else { return false };
        if let Some(content) = content {
            self.reply_form(serial, Some(content));
        }
        true
    }

    /// Question `serial` as told elsewhere (the Telegram bot), if still open.
    pub fn asking(&self, serial: u64) -> Option<Asking> {
        let pending = self.pending.borrow();
        let question = pending.iter().find(|q| q.serial == serial)?;
        Some(Asking {
            title: question.title.clone(),
            detail: question.detail.clone(),
            options: question.options.iter().map(|(_, name, kind)| (name.clone(), kind.clone())).collect(),
            fields: question.form.as_ref().map(|f| f.choices()).unwrap_or_default(),
            is_form: question.form.is_some(),
            writable: question.form.as_ref().is_some_and(|f| f.writable()),
            summary: question.form.as_ref().map(|f| f.summary()).unwrap_or_default(),
            blank: question.form.as_ref().is_some_and(|f| f.content().is_ok_and(|c| c.as_object().is_none_or(|o| o.is_empty()))),
        })
    }

    /// The open questions' serials, oldest first.
    /// Its questions waiting, as a client answers them: `{entry, title, options: [{id, name,
    /// kind}], form}` (a form is answered in its conversation).
    pub fn questions_json(&self) -> Vec<Value> {
        self.pending
            .borrow()
            .iter()
            .map(|q| {
                let options: Vec<Value> = q.options.iter().map(|(id, name, kind)| json!({ "id": id, "name": name, "kind": kind })).collect();
                json!({ "entry": q.card.entry(), "title": q.title, "options": options, "form": q.form.is_some() })
            })
            .collect()
    }

    pub fn open_questions(&self) -> Vec<u64> {
        self.pending.borrow().iter().map(|q| q.serial).collect()
    }

    /// In form `serial`: option `option` of choice `field` picked (or toggled).
    pub fn pick_in_form(&self, serial: u64, field: usize, option: usize) -> bool {
        let pending = self.pending.borrow();
        pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.as_ref()).is_some_and(|f| f.pick_in(field, option))
    }

    /// In form `serial`: `text` written in its first text field (an "Other" answer).
    pub fn write_in_form(&self, serial: u64, text: &str) -> bool {
        let pending = self.pending.borrow();
        pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.as_ref()).is_some_and(|f| f.write(text))
    }

    /// Question entry `entry` (its id in the core API's conversation), if it still waits:
    /// its serial, its options (id, name, kind) and whether it is a form.
    pub fn question_entry(&self, entry: &str) -> Option<(u64, Vec<(String, String, String)>, bool)> {
        let pending = self.pending.borrow();
        let question = pending.iter().find(|q| q.card.entry().as_deref() == Some(entry))?;
        Some((question.serial, question.options.clone(), question.form.is_some()))
    }

    /// Permission question `serial` answered with option `option_id` (if still open).
    pub fn choose_serial(self: &Rc<Self>, serial: u64, option_id: &str) {
        let index = self.pending.borrow().iter().position(|p| p.serial == serial);
        if let Some(index) = index {
            self.choose(index, option_id);
        }
    }

    /// Form `serial` answered with `content` (None: skipped).
    pub fn answer_form(self: &Rc<Self>, serial: u64, content: Option<Value>) {
        self.reply_form(serial, content);
    }

    /// Skips form `serial` (Claude goes on without an answer).
    pub fn skip_form(self: &Rc<Self>, serial: u64) -> Result<(), String> {
        if !self.is_form(serial) {
            return Err("Already answered.".to_owned());
        }
        self.reply_form(serial, None);
        Ok(())
    }

    /// Sends form `serial` as filled in; else what it still lacks.
    pub fn send_form_serial(self: &Rc<Self>, serial: u64) -> Result<(), String> {
        let content = {
            let pending = self.pending.borrow();
            let form = pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.clone()).ok_or("Already answered.")?;
            form.content()?
        };
        self.reply_form(serial, Some(content));
        Ok(())
    }

    /// Whether question `serial` is a form (answered in the chat, not from the inbox).
    pub fn is_form(&self, serial: u64) -> bool {
        self.pending.borrow().iter().any(|q| q.serial == serial && q.form.is_some())
    }

    /// A form answered (None: skipped).
    fn reply_form(self: &Rc<Self>, serial: u64, content: Option<Value>) {
        let question = {
            let mut pending = self.pending.borrow_mut();
            let Some(index) = pending.iter().position(|p| p.serial == serial) else { return };
            pending.remove(index)
        };
        let summary = match (&content, &question.form) {
            (Some(_), Some(form)) => form.summary(),
            _ => "→ Skipped".to_owned(),
        };
        if let Some(conn) = self.conn.borrow().clone() {
            let answer = match content {
                Some(content) => json!({ "action": "accept", "content": content }),
                None => json!({ "action": "decline" }),
            };
            conn.respond(question.rpc, answer);
        }
        question.card.resolve(&summary);
        self.last_active.set(Instant::now());
        self.refresh_status();
        self.emit(Event::Changed);
        self.view.focus_input();
    }

    /// Claude (or an MCP server) asks something: a form in the chat.
    fn elicit(self: &Rc<Self>, rpc: Value, params: &Value) {
        // A step in the browser (an MCP server's sign-in): opened only when the user says so.
        if params["mode"].as_str() == Some("url") {
            let url = params["url"].as_str().unwrap_or("").to_owned();
            let message = params["message"].as_str().unwrap_or("A step in the browser").to_owned();
            let options = vec![
                ("open".to_owned(), "Open in the browser".to_owned(), "allow_once".to_owned()),
                ("decline".to_owned(), "Decline".to_owned(), "reject_once".to_owned()),
            ];
            let serial = self.asked.get() + 1;
            self.asked.set(serial);
            let weak = Rc::downgrade(self);
            let choose: Rc<dyn Fn(String)> = Rc::new(move |id: String| {
                let Some(agent) = weak.upgrade() else { return };
                let index = agent.pending.borrow().iter().position(|p| p.serial == serial);
                if let Some(index) = index {
                    agent.choose(index, &id);
                }
            });
            let card = self.view.permission(&message, Some(&url), false, &options, choose);
            self.pending.borrow_mut().push(Pending { serial, rpc, options, card, title: message.clone(), detail: Some(url.clone()), form: None, url: Some(url) });
            self.refresh_status();
            self.emit(Event::Asked(message));
            return;
        }
        // No mode means a form (older MCP servers leave it out).
        if !matches!(params["mode"].as_str(), None | Some("form")) {
            if let Some(conn) = self.conn.borrow().clone() {
                conn.respond(rpc, json!({ "action": "decline" }));
            }
            return;
        }
        let message = params["message"].as_str().unwrap_or("Claude asks").to_owned();
        let serial = self.asked.get() + 1;
        self.asked.set(serial);
        let weak = Rc::downgrade(self);
        let answer: Rc<dyn Fn(Option<Value>)> = Rc::new(move |content| {
            if let Some(agent) = weak.upgrade() {
                agent.reply_form(serial, content);
            }
        });
        let form = self.view.form(&message, &params["requestedSchema"], answer);
        let card = form.card();
        // Away: Claude's own questions (AskUserQuestion's form: question_N fields) are
        // answered "decide yourself", the card saying so. Never a permission, never an MCP
        // server's form.
        let fields = params["requestedSchema"]["properties"].as_object();
        if let (Some(text), Some(fields)) = (crate::settings::away_answer(), fields.filter(|f| f.contains_key("question_0_custom"))) {
            let content: serde_json::Map<String, Value> = fields.keys().filter(|k| k.ends_with("_custom")).map(|k| (k.clone(), json!(text))).collect();
            if let Some(conn) = self.conn.borrow().clone() {
                conn.respond(rpc, json!({ "action": "accept", "content": content }));
            }
            card.resolve("→ You're away: Claude was told to decide itself and note it on the board");
            crate::settings::AWAY_ANSWERED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.last_active.set(Instant::now());
            return;
        }
        self.pending.borrow_mut().push(Pending { serial, rpc, options: Vec::new(), card, title: message.clone(), detail: None, form: Some(form), url: None });
        self.refresh_status();
        self.emit(Event::Asked(message));
    }

    fn choose(self: &Rc<Self>, index: usize, option_id: &str) {
        let question = {
            let mut pending = self.pending.borrow_mut();
            if index >= pending.len() {
                return;
            }
            pending.remove(index)
        };
        let name = question.options.iter().find(|(id, _, _)| id == option_id).map(|(_, name, _)| name.clone()).unwrap_or_default();
        if let Some(conn) = self.conn.borrow().clone() {
            let answer = match &question.url {
                Some(url) if option_id == "open" => {
                    self.view.open_uri(url);
                    json!({ "action": "accept" })
                }
                Some(_) => json!({ "action": "decline" }),
                None => json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
            };
            conn.respond(question.rpc, answer);
        }
        question.card.resolve(&format!("→ {name}"));
        self.last_active.set(Instant::now());
        self.refresh_status();
        // Still blocked on another question: the status did not change, the inbox did.
        self.emit(Event::Changed);
        self.view.focus_input();
    }

    fn ask(self: &Rc<Self>, rpc: Value, params: &Value) {
        let tool = &params["toolCall"];
        let title = tool["title"].as_str().unwrap_or("this tool").replace('`', "");
        let input = &tool["rawInput"];
        let is_plan = input["plan"].is_string() && input["command"].is_null() && input["file_path"].is_null();
        let detail = input["command"]
            .as_str()
            .or_else(|| input["file_path"].as_str())
            .or_else(|| input["url"].as_str())
            .or_else(|| input["plan"].as_str())
            .map(str::to_owned);
        let options: Vec<(String, String, String)> = params["options"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .filter_map(|o| {
                        Some((o["optionId"].as_str()?.to_owned(), o["name"].as_str()?.to_owned(), o["kind"].as_str().unwrap_or("").to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let serial = self.asked.get() + 1;
        self.asked.set(serial);
        let weak = Rc::downgrade(self);
        let choose: Rc<dyn Fn(String)> = Rc::new(move |id: String| {
            let Some(agent) = weak.upgrade() else { return };
            let index = agent.pending.borrow().iter().position(|p| p.serial == serial);
            if let Some(index) = index {
                agent.choose(index, &id);
            }
        });
        let asker = params["sessionId"].as_str().and_then(|id| self.subs.borrow().iter().find(|s| s.id == id).map(|s| s.title.borrow().clone()));
        let question = match &asker {
            Some(sub) => format!("Allow {title}? (asked by the subagent {sub})"),
            None => format!("Allow {title}?"),
        };
        let card = self.view.permission(&question, detail.as_deref(), is_plan, &options, choose);
        self.pending.borrow_mut().push(Pending { serial, rpc, options, card, title: title.clone(), detail, form: None, url: None });
        self.refresh_status();
        self.emit(Event::Asked(title));
    }

    fn drop_questions(&self, why: &str) {
        for question in self.pending.borrow_mut().drain(..) {
            question.card.resolve(why);
        }
    }

    // ---- what the agent sends -------------------------------------------------------------

    fn incoming(self: &Rc<Self>, incoming: Incoming) {
        match incoming {
            Incoming::Exited => {
                if self.conn.borrow().is_some() {
                    self.fail("The agent process ended.");
                }
            }
            Incoming::Call { id, method, params } => match (method.as_str(), id) {
                ("session/update", _) => self.route(&params),
                ("session/request_permission", Some(id)) => self.ask(id, &params),
                ("elicitation/create", Some(id)) => self.elicit(id, &params),
                (_, Some(id)) => {
                    if let Some(conn) = self.conn.borrow().clone() {
                        conn.respond_error(id, -32601, "Method not found");
                    }
                }
                _ => {}
            },
        }
    }

    /// A session update: the main conversation's, or one of its subagents'.
    fn route(self: &Rc<Self>, params: &Value) {
        let own = self.session_id();
        match params["sessionId"].as_str() {
            Some(id) if own.as_deref().is_some_and(|own| own != id) => self.sub_update(id, &params["update"]),
            _ => self.update(&params["update"]),
        }
    }

    /// The subagent with session `id` (made the first time it is heard of).
    fn sub(self: &Rc<Self>, id: &str) -> Rc<Sub> {
        if let Some(sub) = self.subs.borrow().iter().find(|s| s.id == id) {
            return sub.clone();
        }
        let view = self.view.sub_view(id);
        view.set_show_thinking(crate::settings::get().show_thinking);
        let sub = Rc::new(Sub {
            id: id.to_owned(),
            title: RefCell::new("Subagent".to_owned()),
            state: RefCell::default(),
            started: Instant::now(),
            ended: Cell::new(None),
            at: Cell::new(Instant::now()),
            step: RefCell::default(),
            view,
            cards: RefCell::default(),
        });
        self.subs.borrow_mut().push(sub.clone());
        sub
    }

    /// A Workflow tool call's result: the workflow, followed in a card of its own.
    fn workflow_launched(self: &Rc<Self>, update: &Value) {
        let Some(tool_id) = update["toolCallId"].as_str() else { return };
        if self.workflows.borrow().iter().any(|w| w.tool_id() == tool_id) {
            return;
        }
        let Some(launch) = crate::workflow::launch_of(update) else { return };
        let weak = Rc::downgrade(self);
        let launched = self.conn.borrow().as_ref().map(Rc::downgrade);
        let alive = Box::new(move || {
            let (Some(agent), Some(launched)) = (weak.upgrade(), launched.as_ref().and_then(|c| c.upgrade())) else { return false };
            agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &launched))
        });
        let weak = Rc::downgrade(self);
        let on_changed = Rc::new(move || {
            if let Some(agent) = weak.upgrade() {
                agent.workflow_note();
            }
        });
        // Its Stop reaches the card made just below.
        let weak = Rc::downgrade(self);
        let stop_slot: Rc<RefCell<Option<std::rc::Weak<dyn Workflow>>>> = Rc::default();
        let stopping = stop_slot.clone();
        let on_stop = Rc::new(move || {
            if let (Some(agent), Some(run)) = (weak.upgrade(), stopping.borrow().as_ref().and_then(|w| w.upgrade())) {
                agent.stop_workflow(&run);
            }
        });
        let run = self.view.workflow(tool_id, launch, !self.replaying.get(), alive, on_changed, on_stop);
        *stop_slot.borrow_mut() = Some(Rc::downgrade(&run));
        self.workflows.borrow_mut().push(run);
        self.workflow_note();
    }

    /// Stops one of its workflows (its card's Stop): Claude is asked to stop just that task
    /// (its TaskStop tool; its result marks the card). Claude Code's interrupt is no way: it
    /// ends every workflow when it stops a turn, and none when there is no turn.
    fn stop_workflow(self: &Rc<Self>, run: &Rc<dyn Workflow>) {
        crate::log::debug!(format!("agent {}", self.id), "stop workflow {}", run.task());
        // The provider stops it itself (no turn of Claude's): its end comes as a task_update.
        if self.tasks.get()
            && let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id())
        {
            let (weak, card) = (Rc::downgrade(self), Rc::downgrade(run));
            conn.request("_session/stop_task", json!({ "sessionId": session, "taskId": run.task() }), move |result| {
                let (Some(agent), Some(run)) = (weak.upgrade(), card.upgrade()) else { return };
                if let Err(err) = result {
                    agent.view.notice(&format!("Could not stop the workflow {}: {}", run.name(), message(&err)), "error");
                    run.stop_unanswered();
                }
            });
            return;
        }
        self.submit_with(format!("Stop the background workflow {} (task {}) with TaskStop. Nothing else.", run.name(), run.task()), Vec::new());
        // Once nothing of that request is left (its turn over, or taken back) and the workflow
        // still runs, Stop is offered again.
        let (weak, card) = (Rc::downgrade(self), Rc::downgrade(run));
        let _ = crate::rt::every(Duration::from_secs(2), move || {
            let (Some(agent), Some(run)) = (weak.upgrade(), card.upgrade()) else { return false };
            if run.done() {
                return false;
            }
            if agent.turn.get() || !agent.queue.borrow().is_empty() || !agent.waiting.borrow().is_empty() {
                return true;
            }
            run.stop_unanswered();
            false
        });
    }

    /// Claude Code's interrupt (Esc during a turn) ends every workflow running in the
    /// background (loom does not ask it to spare them, which only clients that can stop each
    /// one may).
    fn workflows_ended_by_cancel(&self) {
        let running: Vec<_> = self.workflows.borrow().iter().filter(|w| !w.done()).cloned().collect();
        running.iter().for_each(|w| w.stopped());
    }

    /// A message sent into the running turn, taken back (back into the input) if Claude has not
    /// taken it yet.
    fn take_back(self: &Rc<Self>, message_id: String, (text, images, context): (String, Vec<Png>, Vec<String>)) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/take_back", json!({ "sessionId": session, "messageId": message_id }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                // Back in the input (restore_unsent says so), and what went with it.
                Ok(answer) if answer["cancelled"].as_bool() == Some(true) => {
                    let mut kept = context.clone();
                    kept.append(&mut agent.context.borrow_mut());
                    *agent.context.borrow_mut() = kept;
                    agent.restore_unsent(vec![(text.clone(), images.clone())]);
                }
                Ok(_) => agent.view.notice("Too late to take back: Claude has it already.", "dim"),
                Err(err) => agent.view.notice(&format!("Could not take it back: {}", message(&err)), "error"),
            }
        });
    }

    /// Skills and plugins read again by the session that runs (changed in loom's Claude folder).
    pub fn reload_extensions(&self) {
        if let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) {
            conn.request("_session/reload", json!({ "sessionId": session }), |_| {});
        }
    }

    /// MCP servers: their status (`action` "status"), or one switched on/off or connected
    /// again; the usage popover shows the list after.
    pub fn mcp(self: &Rc<Self>, action: &str, server: &str, enabled: bool) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else {
            self.view.show_mcp(None);
            return;
        };
        // What the user or the agent switches on or off stays so when it starts again.
        if action == "toggle" {
            if enabled {
                self.mcp_on.borrow_mut().insert(server.to_owned());
            } else {
                self.mcp_on.borrow_mut().retain(|s| s != server);
            }
        }
        let weak = Rc::downgrade(self);
        let refresh = action != "status";
        conn.request("_session/mcp", json!({ "sessionId": session, "action": action, "server": server, "enabled": enabled }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            if refresh {
                if let Err(err) = &result {
                    agent.view.notice(&format!("MCP: {}", message(err)), "error");
                }
                agent.mcp("status", "", false);
                return;
            }
            let servers = result.ok().map(|r| {
                r["mcpServers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| Some((s["name"].as_str()?.to_owned(), s["status"].as_str().unwrap_or("").to_owned(), s["error"].as_str().map(str::to_owned))))
                    .collect()
            });
            agent.view.show_mcp(servers);
        });
    }

    /// "Rewind to here, files too": the files Claude changed from that message on go back as
    /// they were (once the user has seen which), then the conversation is copied from there.
    fn rewind_with_files(self: &Rc<Self>, at: String, text: String) {
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("Rewind once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "afterMessageId": at, "dryRun": true }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            let files: Vec<String> = match &result {
                Ok(preview) if preview["canRewind"].as_bool() == Some(true) => preview["filesChanged"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect(),
                Ok(preview) => return agent.view.notice(&format!("Can't put the files back: {}", preview["error"].as_str().unwrap_or("Claude Code has no record of them")), "error"),
                Err(err) => return agent.view.notice(&format!("Can't put the files back: {}", message(err)), "error"),
            };
            if files.is_empty() {
                agent.view.notice("No file Claude changed from there on differs: only the conversation is rewound.", "dim");
                agent.fork(Some(at.clone()), text.clone(), None, Vec::new());
                return;
            }
            let preview = result.unwrap_or_default();
            let what = match files.as_slice() {
                [one] => Path::new(one).file_name().map_or_else(|| one.clone(), |n| n.to_string_lossy().into_owned()),
                more => format!("{} files", more.len()),
            };
            let (plus, minus) = (preview["insertions"].as_u64().unwrap_or(0), preview["deletions"].as_u64().unwrap_or(0));
            let ask = format!("Rewinding here also puts {what} back as it was (+{plus} −{minus} of Claude's changes go). Rewind with the files?");
            let (weak, at, text) = (Rc::downgrade(&agent), at.clone(), text.clone());
            let message_id = preview["userMessageId"].as_str().map(str::to_owned);
            agent.view.notice_choice(&ask, "Rewind", Rc::new(move || {
                let Some(agent) = weak.upgrade() else { return };
                // Claude went back to work since it asked: not under its edits.
                if agent.turn.get() || agent.autonomous.get().is_some() {
                    agent.view.notice("Not rewound: Claude is working. Rewind once this turn is over.", "dim");
                    return;
                }
                let (Some(conn), Some(session)) = (agent.conn.borrow().clone(), agent.session_id()) else { return };
                let request = match &message_id {
                    Some(id) => json!({ "sessionId": session, "userMessageId": id }),
                    None => json!({ "sessionId": session, "afterMessageId": at }),
                };
                let (weak, at, text) = (Rc::downgrade(&agent), at.clone(), text.clone());
                conn.request("_session/rewind_files", request, move |result| {
                    let Some(agent) = weak.upgrade() else { return };
                    match result {
                        Ok(done) if done["canRewind"].as_bool() == Some(true) => {
                            agent.repo_changed();
                            agent.fork(Some(at.clone()), text.clone(), None, Vec::new());
                        }
                        Ok(done) => agent.view.notice(&format!("Could not put the files back: {}", done["error"].as_str().unwrap_or("unknown error")), "error"),
                        Err(err) => agent.view.notice(&format!("Could not put the files back: {}", message(&err)), "error"),
                    }
                });
            }));
        });
    }

    /// Undoes Claude's file changes made from `message` on (that turn's and later ones'), once
    /// the user has seen what would change. The conversation stays as it is.
    pub fn undo_files(self: &Rc<Self>, message_id: String) {
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("File changes can be undone once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "userMessageId": message_id, "dryRun": true }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            let preview = match result {
                Ok(preview) if preview["canRewind"].as_bool() == Some(true) => preview,
                Ok(preview) => return agent.view.notice(&format!("Can't undo these changes: {}", preview["error"].as_str().unwrap_or("Claude Code has no record of them")), "error"),
                Err(err) => return agent.view.notice(&format!("Can't undo these changes: {}", message(&err)), "error"),
            };
            let files: Vec<String> = preview["filesChanged"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
            if files.is_empty() {
                agent.view.notice("Nothing to undo: the files Claude changed from here on are as they were.", "dim");
                return;
            }
            let what = match files.as_slice() {
                [one] => Path::new(one).file_name().map_or_else(|| one.clone(), |n| n.to_string_lossy().into_owned()),
                more => format!("{} files", more.len()),
            };
            let (plus, minus) = (preview["insertions"].as_u64().unwrap_or(0), preview["deletions"].as_u64().unwrap_or(0));
            let text = format!("Undo the changes to {what} (+{plus} −{minus}) Claude made from this message on? The conversation stays as it is.");
            let (weak, message_id) = (Rc::downgrade(&agent), message_id.clone());
            agent.view.notice_choice(&text, "Undo", Rc::new(move || {
                if let Some(agent) = weak.upgrade() {
                    agent.rewind_files(message_id.clone());
                }
            }));
        });
    }

    fn rewind_files(self: &Rc<Self>, message_id: String) {
        // Claude went back to work since it asked: not under its edits.
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("Not undone: Claude is working. Undo once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "userMessageId": message_id }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(done) if done["canRewind"].as_bool() == Some(true) => {
                    agent.view.notice("Undone: the files are back as they were at that message.", "dim");
                    agent.repo_changed();
                }
                Ok(done) => agent.view.notice(&format!("Could not undo: {}", done["error"].as_str().unwrap_or("unknown error")), "error"),
                Err(err) => agent.view.notice(&format!("Could not undo: {}", message(&err)), "error"),
            }
        });
    }

    /// Claude Code's next-message suggestions switched on or off (Settings), for the session
    /// that runs (a new one is opened with the setting as it is).
    pub fn set_suggestions(&self, on: bool) {
        if let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) {
            conn.request("_session/suggestions", json!({ "sessionId": session, "enabled": on }), |_| {});
        }
        if !on {
            self.view.set_suggestion(None);
        }
    }

    /// Ctrl+B D: what runs in the foreground (a command, a subagent) goes on in the background,
    /// and the turn goes on.
    pub fn background_now(self: &Rc<Self>) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        if !self.turn.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        conn.request("_session/background", json!({ "sessionId": session }), move |result| {
            if let (Err(_), Some(agent)) = (result, weak.upgrade()) {
                agent.view.notice("Sending to the background is not available with this agent program.", "dim");
            }
        });
    }

    /// One of its workflows still runs (its agent must not be suspended meanwhile).
    pub fn workflow_running(&self) -> bool {
        self.workflows.borrow().iter().any(|w| !w.done())
    }

    /// Work of its own runs in the background (a workflow, a command): suspending or closing
    /// it would stop that.
    pub fn background_running(&self) -> bool {
        self.workflow_running() || !self.commands.borrow().is_empty()
    }

    /// The strip under the conversation: what its running workflows are at.
    fn workflow_note(&self) {
        let workflows = self.workflows.borrow();
        let running: Vec<_> = workflows.iter().filter(|w| !w.done()).collect();
        let (done, all) = running.iter().map(|w| w.counts()).fold((0, 0), |(d, a), (dw, aw)| (d + dw, a + aw));
        self.view.set_workflow_note(match running.as_slice() {
            [] => None,
            [one] => Some(format!("Workflow {}: {done} of {all} agents done", one.name())),
            more => Some(format!("{} workflows: {done} of {all} agents done", more.len())),
        });
    }

    /// Thinking shown or hidden, in its subagents' conversations too.
    pub fn set_show_thinking(&self, show: bool) {
        self.view.set_show_thinking(show);
        for sub in self.subs.borrow().iter() {
            sub.view.set_show_thinking(show);
        }
    }

    /// Shows subagent `id`'s conversation in place of the main one; false if no such one.
    fn open_sub(self: &Rc<Self>, id: &str) -> bool {
        let Some(sub) = self.subs.borrow().iter().find(|s| s.id == id).cloned() else { return false };
        let state = match sub.state.borrow().as_deref() {
            Some("requires_action") => " · waiting for your answer",
            Some("idle") => " · finished",
            Some(_) => " · working",
            None => "",
        };
        self.view.show_aside(&sub.view, &format!("Subagent · {}{state}", sub.title.borrow()));
        true
    }

    /// The strip's row for `sub`: live, while the turn runs or the subagent does (a replay
    /// shows none). One that ends outside a turn (a background one, while Claude goes on by
    /// itself) goes from the strip: it would spin on as running.
    fn show_sub(&self, sub: &Sub) {
        if self.replaying.get() {
            return;
        }
        if !self.turn.get() && sub.ended.get().is_some() {
            self.view.crew_remove(&sub.id);
            return;
        }
        self.view.crew_set(Crew {
            key: sub.id.clone(),
            name: sub.title.borrow().clone(),
            step: sub.step.borrow().clone(),
            at: sub.at.get(),
            started: sub.started,
            state: sub.state.borrow().clone(),
            ended: sub.ended.get(),
            guessed: false,
        });
    }

    /// Its launch cards in the main conversation: an answer goes to the oldest one waiting for
    /// it; once the subagent has ended, none is left spinning.
    fn sub_card(&self, sub: &Sub, answer: Option<&str>) {
        let ended = sub.ended.get().is_some();
        let mut cards = sub.cards.borrow_mut();
        if let Some(answer) = answer
            && let Some(card) = cards.iter_mut().find(|c| !c.2)
        {
            card.2 = true;
            let text = format!("**Asked:** {}\n\n**Answer:** {answer}", card.1);
            self.view.tool(&json!({
                "toolCallId": card.0, "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": text } }]
            }));
        }
        if ended {
            for card in cards.iter() {
                self.view.tool(&json!({ "toolCallId": card.0, "status": "completed" }));
            }
        }
    }

    /// No subagents (the conversation is read back, or cleared): their views go too.
    fn forget_subs(&self) {
        self.subs.borrow_mut().clear();
        self.commands.borrow_mut().clear();
        self.view.crew_clear();
        self.view.show_main();
    }

    /// `subagent_update` on the main session: a subagent announced, or its state changed.
    fn subagent_update(self: &Rc<Self>, update: &Value) {
        let Some(id) = update["sessionId"].as_str() else { return };
        let sub = self.sub(id);
        if let Some(step) = update["step"].as_str().filter(|_| sub.ended.get().is_none()) {
            *sub.step.borrow_mut() = step.to_owned();
            sub.at.set(Instant::now());
        }
        if let Some(title) = update["description"].as_str().or(update["title"].as_str()).filter(|t| !t.is_empty()) {
            *sub.title.borrow_mut() = title.to_owned();
        }
        if let Some(state) = update["state"]["state"].as_str() {
            *sub.state.borrow_mut() = Some(state.to_owned());
            if state == "idle" {
                sub.ended.set(Some(Instant::now()));
                let ended = match (update["state"]["error"].as_str(), update["state"]["stopReason"].as_str()) {
                    (Some(error), _) => format!("failed: {error}"),
                    (None, Some("cancelled")) => "stopped".to_owned(),
                    _ => "done".to_owned(),
                };
                *sub.step.borrow_mut() = ended;
            } else {
                sub.ended.set(None);
            }
            sub.at.set(Instant::now());
            self.sub_card(&sub, None);
        }
        self.show_sub(&sub);
        self.emit(Event::Changed);
        self.settle_done(false);
    }

    /// `session_message` on the main session: a prompt sent to a subagent (its launch), or a
    /// subagent's answer coming back.
    fn session_message(self: &Rc<Self>, update: &Value) {
        let own = self.session_id();
        let text: String = update["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        let (from, to) = (update["senderSessionId"].as_str(), update["recipientSessionId"].as_str());
        if let Some(to) = to.filter(|to| own.as_deref() != Some(*to)) {
            let sub = self.sub(to);
            // Its own id, never the subagent's (that keys its row in the strip).
            let n = sub.cards.borrow().len();
            let id = update["messageId"].as_str().map_or_else(|| format!("{to}:launch-{n}"), str::to_owned);
            let known = sub.cards.borrow().iter().any(|c| c.0 == id);
            if !known {
                sub.cards.borrow_mut().push((id.clone(), text.clone(), false));
            }
            self.view.tool(&json!({
                "toolCallId": id, "title": format!("Subagent · {}", sub.title.borrow()), "kind": "think", "status": "in_progress", "subagent": sub.id,
                "content": [{ "type": "content", "content": { "type": "text", "text": format!("**Asked:** {text}") } }]
            }));
            if !known {
                let weak = Rc::downgrade(self);
                let key = sub.id.clone();
                self.view.tool_button(&id, "open", "Read this subagent's conversation", Rc::new(move || {
                    if let Some(agent) = weak.upgrade() {
                        agent.open_sub(&key);
                    }
                }));
            }
        } else if let Some(from) = from {
            let sub = self.sub(from);
            self.sub_card(&sub, Some(&text));
        }
    }

    /// An update of subagent `id`'s own session: into its conversation.
    fn sub_update(self: &Rc<Self>, id: &str, update: &Value) {
        let sub = self.sub(id);
        let text = update["content"]["text"].as_str().unwrap_or("");
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => sub.view.agent_text_with(text, update["messageId"].as_str()),
            "agent_thought_chunk" => sub.view.thought(text),
            "tool_call" | "tool_call_update" => {
                let hook = self.on_tool.borrow().clone().filter(|_| !self.replaying.get());
                if let Some(hook) = hook {
                    hook(update);
                }
                sub.view.tool(update);
                // Its edits are the turn's too (they are undone with it): an edit call that
                // completes.
                if let Some(call) = update["toolCallId"].as_str().filter(|_| !self.replaying.get()) {
                    if update["kind"] == "edit" {
                        self.sub_edits.borrow_mut().insert(call.to_owned());
                    }
                    if update["status"] == "completed" && self.sub_edits.borrow_mut().remove(call) {
                        self.wrote.set(true);
                    }
                }
                if let Some(title) = update["title"].as_str() {
                    *sub.step.borrow_mut() = tool_title(title);
                }
                sub.at.set(Instant::now());
                self.show_sub(&sub);
            }
            "plan" => sub.view.set_plan(&update["entries"]),
            "session_message" => {
                let text: String = update["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
                // What it was asked comes in; what it hands back goes out, as its own words.
                if update["recipientSessionId"].as_str() == Some(id) {
                    sub.view.user(&text);
                } else {
                    sub.view.agent_text_with(&text, update["messageId"].as_str());
                }
            }
            _ => {}
        }
    }

    fn update(self: &Rc<Self>, update: &Value) {
        self.last_heard.set(Instant::now());
        let text = || update["content"]["text"].as_str().unwrap_or("");
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                self.note_activity();
                if self.turn.get() && !self.replaying.get() {
                    self.reply.borrow_mut().push_str(text());
                }
                self.view.agent_text_with(text(), update["messageId"].as_str());
            }
            "notice" => {
                let line = match update["description"].as_str() {
                    Some(more) => format!("{}: {more}", update["title"].as_str().unwrap_or("Notice")),
                    None => update["title"].as_str().unwrap_or("Notice").to_owned(),
                };
                let class = if update["severity"].as_str() == Some("error") { "error" } else { "dim" };
                self.view.notice(&line, class);
            }
            "compaction_update" => match update["status"].as_str() {
                Some("in_progress") => {
                    self.view.notice("Compacting the conversation…", "dim");
                    self.emit(Event::Compacting);
                }
                Some("completed") => {
                    self.view.notice("Compacted: Claude carries on with a summary of what came before.", "dim");
                    self.compactions.set(self.compactions.get() + 1);
                    // Each summary drops detail; by the second one the agent forgets what it was told.
                    if self.compactions.get() >= 2 && !self.replaying.get() {
                        let n = self.compactions.get();
                        self.view.notice(&format!("Compacted {n} times: each summary drops detail. For new work, a new agent with a handoff file remembers better."), "warning");
                    }
                }
                Some("failed") => self.view.notice("Compacting failed.", "error"),
                _ => {}
            },
            // The end of a turn Claude started by itself (the CLI's `result` without a prompt).
            "self_turn_ended" => self.end_autonomous(true),
            "agent_thought_chunk" => self.view.thought(text()),
            // Only a replay echoes what was typed; live, the chat already shows it.
            "user_message_chunk" if self.replaying.get() => match update["content"]["type"].as_str() {
                Some("image") => self.view.user_image_data(update["content"]["data"].as_str().unwrap_or("")),
                _ => self.view.user_chunk(text()),
            },
            "tool_call" | "tool_call_update" => {
                self.note_activity();
                self.tool(update);
                self.workflow_launched(update);
                if let Some(task) = crate::workflow::stopped_task(update) {
                    let stopped: Vec<_> = self.workflows.borrow().iter().filter(|w| w.task() == task && !w.done()).cloned().collect();
                    stopped.iter().for_each(|w| w.stopped());
                }
            }
            "plan" => self.view.set_plan(&update["entries"]),
            "subagent_update" => self.subagent_update(update),
            "session_message" => self.session_message(update),
            "available_commands_update" => {
                let commands = update["availableCommands"]
                    .as_array()
                    .map(|all| {
                        all.iter()
                            .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["description"].as_str().unwrap_or("").to_owned())))
                            // Remote control has no place on this machine.
                            .filter(|(name, _)| !name.contains("remote"))
                            .collect()
                    })
                    .unwrap_or_default();
                self.view.set_commands(commands);
                self.emit(Event::Changed);
            }
            "current_mode_update" => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    // The session moved by itself (out of plan mode once a plan is approved):
                    // for this session only. A restart goes back to the agent's own mode, so a
                    // move to more (bypass after a plan) never outlives it.
                    *self.mode.borrow_mut() = mode.to_owned();
                    self.refresh_header();
                }
            }
            "config_option_update" => self.set_config(&update["configOptions"]),
            // What runs in the background: its commands get a row in the strip (each with its
            // Stop) while they run.
            "background_tasks" => {
                let live: Vec<(String, String)> = update["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| t["taskType"] == "local_bash")
                    .filter_map(|t| Some((format!("task:{}:{}", t["taskId"].as_str()?, t["toolCallId"].as_str().unwrap_or("")), t["description"].as_str().unwrap_or("command").to_owned())))
                    .collect();
                // A workflow no longer running there, its end not told yet: stopped (an
                // interrupt), unless a completion is told after all (Progress::ended).
                let running: Vec<&str> = update["tasks"].as_array().into_iter().flatten().filter_map(|t| t["taskId"].as_str()).collect();
                let ended: Vec<_> = self.workflows.borrow().iter().filter(|w| !w.done() && !running.contains(&w.task().as_str())).cloned().collect();
                for run in ended {
                    run.stopped();
                }
                let gone: Vec<String> = self.commands.borrow().keys().filter(|k| !live.iter().any(|(l, _)| l == *k)).cloned().collect();
                for key in gone {
                    self.commands.borrow_mut().remove(&key);
                    self.view.crew_remove(&key);
                }
                for (key, name) in live {
                    let started = *self.commands.borrow_mut().entry(key.clone()).or_insert_with(Instant::now);
                    self.view.crew_set(Crew { key, name, step: "command".to_owned(), at: Instant::now(), started, state: Some("running".to_owned()), ended: None, guessed: false });
                }
                self.emit(Event::Changed);
                self.settle_done(false);
            }
            // A background task ended (done, failed, stopped): a workflow's card says so.
            "task_update" => {
                let task = update["taskId"].as_str().unwrap_or("");
                let ended: Vec<_> = self.workflows.borrow().iter().filter(|w| w.task() == task && !w.done()).cloned().collect();
                let output = update["outputFile"].as_str().filter(|f| !f.is_empty()).map(PathBuf::from);
                for run in ended {
                    run.ended(update["status"].as_str().unwrap_or("completed"), output.clone());
                }
                self.settle_done(false);
            }
            // The provider goes on in a new conversation (a plan carried out in a fresh
            // context): reopened later, that one is read back.
            "session_replaced" => {
                if let Some(id) = update["sessionId"].as_str() {
                    *self.session_id.borrow_mut() = Some(id.to_owned());
                    self.emit(Event::Session);
                }
            }
            "session_info_update" => {
                // The prompt Claude Code predicts next (an empty list: none this turn), shown
                // while suggestions are on.
                if let Some(suggestions) = update["_meta"]["promptSuggestions"]["suggestions"].as_array()
                    && !self.replaying.get()
                    && crate::settings::get().suggest_prompts
                {
                    let text = suggestions.iter().filter_map(|s| s["text"].as_str()).find(|t| !t.trim().is_empty());
                    crate::log::debug!(format!("agent {}", self.id), "prompt suggestion: {text:?}");
                    self.view.set_suggestion(text.map(str::to_owned));
                    self.emit(Event::Changed);
                }
                // A name given by hand stays.
                if let Some(title) = update["title"].as_str().filter(|t| !t.is_empty() && !self.named.get()) {
                    *self.title.borrow_mut() = title.to_owned();
                    self.refresh_header();
                    self.emit(Event::Session);
                    self.emit(Event::Changed);
                }
            }
            "usage_update" => {
                self.recorded.usage_update(update);
                self.view.set_usage(update["used"].as_u64().unwrap_or(0), update["size"].as_u64().unwrap_or(0));
                self.view.set_spend(cost(&update["cost"]), limit(&update["_meta"]["_claude/rateLimit"]));
                if !update["_meta"]["loom/limits"].is_null() {
                    self.view.set_limits(update["_meta"]["loom/limits"].clone());
                }
                let context = &update["_meta"]["loom/context"];
                let parts = context["parts"].as_array().into_iter().flatten().filter_map(|p| Some((p["name"].as_str()?.to_owned(), p["tokens"].as_u64()?))).collect();
                self.view.set_context_parts(parts, context["autoCompactAt"].as_u64());
                // A turn's end says what it used: kept for the usage history.
                if let Some(turn) = update["_meta"]["loom/turn"].as_array()
                    && !self.replaying.get()
                {
                    crate::usage_history::record(&self.project, &self.title(), turn);
                }
            }
            _ => {}
        }
    }

    fn tool(self: &Rc<Self>, update: &Value) {
        let hook = self.on_tool.borrow().clone().filter(|_| !self.replaying.get());
        if let Some(hook) = hook {
            hook(update);
        }
        self.view.tool(update);
        let id = update["toolCallId"].as_str().unwrap_or("").to_owned();

        // Where it works: the repos of the files it reads and writes.
        let absolute = |p: &str| {
            let p = Path::new(p);
            if p.is_absolute() { p.to_owned() } else { self.cwd.join(p) }
        };
        for location in update["locations"].as_array().into_iter().flatten() {
            if let Some(path) = location["path"].as_str() {
                self.touched(&absolute(path));
            }
        }
        for item in update["content"].as_array().into_iter().flatten() {
            if let Some(path) = item["path"].as_str() {
                self.touched(&absolute(path));
            }
        }
        // A finished edit or command changes the repo's status.
        if update["status"].as_str() == Some("completed") {
            self.repo_changed();
        }

        // Files: noted from the diffs, kept once the call completes.
        if let Some(content) = update["content"].as_array() {
            let writes: Vec<(PathBuf, Mark)> = content
                .iter()
                .filter(|c| c["type"].as_str() == Some("diff"))
                .filter_map(|c| {
                    let path = Path::new(c["path"].as_str()?);
                    let path = if path.is_absolute() { path.to_owned() } else { self.cwd.join(path) };
                    Some((path, if c["oldText"].is_null() { Mark::Created } else { Mark::Changed }))
                })
                .collect();
            if !writes.is_empty() {
                self.planned.borrow_mut().insert(id.clone(), writes);
            }
        }
        match update["status"].as_str() {
            Some("completed") => {
                if let Some(writes) = self.planned.borrow_mut().remove(&id) {
                    let mut files = self.files.borrow_mut();
                    if !self.replaying.get() {
                        let mut turn = self.turn_files.borrow_mut();
                        for (path, _) in &writes {
                            if !turn.contains(path) {
                                turn.push(path.clone());
                            }
                            crate::aware::edited(self, path);
                        }
                    }
                    for (path, mark) in writes {
                        match files.iter().position(|(p, _)| *p == path) {
                            // Created stays created; the newest change goes on top.
                            Some(i) => {
                                let (p, old) = files.remove(i);
                                files.insert(0, (p, if old == Mark::Created { old } else { mark }));
                            }
                            None => files.insert(0, (path, mark)),
                        }
                    }
                    drop(files);
                    if !self.replaying.get() {
                        self.wrote.set(true);
                        self.emit(Event::Files);
                    }
                }
            }
            Some("failed") => {
                self.planned.borrow_mut().remove(&id);
            }
            _ => {}
        }

        // A command's output stays with its tool call (the tray is for loom_run's jobs, the
        // ones meant to be watched). A replay has none to show.
        if self.replaying.get() {
            return;
        }
        let meta = &update["_meta"];
        if let Some(data) = meta["terminal_output_delta"]["data"].as_str().or_else(|| meta["terminal_output"]["data"].as_str()) {
            self.view.tool_output(&id, data);
        }
        if meta.get("terminal_exit").is_some_and(|e| !e.is_null()) {
            self.view.tool_exit(&id, meta["terminal_exit"]["exit_code"].as_i64());
        }
    }
}

/// A fork made through `agent`'s process is opened by a process of its own: this one lets
/// go of it (best effort; Claude Code closes it when it stops anyway).
fn conn_close(agent: &Agent, session: &str) -> Option<()> {
    let conn = agent.conn.borrow().clone()?;
    conn.request("session/close", json!({ "sessionId": session }), |_| {});
    Some(())
}

/// "$0.42" from a usage update's cost.
fn cost(cost: &Value) -> Option<String> {
    let amount = cost["amount"].as_f64()?;
    Some(match cost["currency"].as_str() {
        Some("USD") | None => format!("${amount:.2}"),
        Some(other) => format!("{amount:.2} {other}"),
    })
}

/// ("5h 38%", "5-hour limit: 38% used, resets 14:00") from the account's rate limit.
fn limit(info: &Value) -> Option<(String, String)> {
    Some(limit_words(info["rateLimitType"].as_str().unwrap_or(""), info["utilization"].as_f64()?, info["resetsAt"].as_i64()))
}

/// The words for a usage item (the core API's `usage`): its cost ("$0.42") and its limit
/// ("5h 38%", and the longer "5-hour limit: 38% used, resets 14:00").
pub fn spend_words(item: &Value) -> (Option<String>, Option<(String, String)>) {
    let limit = &item["limit"];
    let words = limit["utilization"].as_f64().map(|used| limit_words(limit["kind"].as_str().unwrap_or(""), used, crate::api::seconds(&limit["resets_at"])));
    (cost(&item["cost"]), words)
}

/// A limit window in words: `used` is a share (0.33 = 33%), `resets` Unix seconds.
fn limit_words(kind: &str, used: f64, resets: Option<i64>) -> (String, String) {
    // Claude Code gives a share (0.33 = 33%), over 1 when a window is overrun.
    let percent = used * 100.0;
    let (short, long) = match kind {
        "five_hour" => ("5h", "5-hour limit"),
        "seven_day" => ("week", "Weekly limit"),
        "seven_day_opus" => ("week Opus", "Weekly Opus limit"),
        "seven_day_sonnet" => ("week Sonnet", "Weekly Sonnet limit"),
        "overage" | "seven_day_overage_included" => ("extra", "Extra usage"),
        _ => ("limit", "Limit"),
    };
    let resets = resets.map(|t| crate::schedule::local(t, "%a %H:%M")).filter(|t| !t.is_empty()).map(|t| format!(", resets {t}")).unwrap_or_default();
    (format!("{short} {percent:.0}%"), format!("{long}: {percent:.0}% used{resets}"))
}

/// What an error from the agent's process says: its message, else the whole of it.
fn message(error: &Value) -> String {
    error["message"].as_str().map(str::to_owned).unwrap_or_else(|| error.to_string())
}

/// The values a config option offers (`options`, flat or in groups).
/// Settings `config` as a session starting now gets them (`apply_chosen`): each its own
/// choice in `chosen`, else the settings' `defaults`, where the option offers that value.
fn as_it_starts(mut config: Value, chosen: &Value, defaults: &std::collections::BTreeMap<String, String>) -> Value {
    for option in config.as_array_mut().into_iter().flatten() {
        let Some(id) = option["id"].as_str() else { continue };
        let wanted = chosen[id].as_str().map(str::to_owned).or_else(|| defaults.get(id).cloned());
        if let Some(wanted) = wanted.filter(|w| option_values(option).contains(w)) {
            option["currentValue"] = json!(wanted);
        }
    }
    config
}

fn option_values(option: &Value) -> Vec<String> {
    let mut values = Vec::new();
    for entry in option["options"].as_array().into_iter().flatten() {
        match entry["options"].as_array() {
            Some(group) => values.extend(group.iter().filter_map(|v| v["value"].as_str().map(str::to_owned))),
            None => values.extend(entry["value"].as_str().map(str::to_owned)),
        }
    }
    values
}

/// The mode an agent has of its own: its choice; else one saved before choices were kept,
/// weighed against Settings' default: as much as they give or more follows them (it most
/// likely came from them), less is kept; Claude Code's "default" says nothing and follows
/// them, but is never raised to bypassPermissions. With no Settings default, a saved mode is
/// kept (the session would start in Claude Code's own config's), but never bypass unpicked.
fn own_mode(chosen: &Value, saved: &str, default: &str) -> Option<String> {
    if let Some(mode) = chosen["mode"].as_str() {
        return Some(mode.to_owned());
    }
    // How much a mode lets the agent do unasked.
    // (an unknown mode reaches as far as bypass: never taken for more caution)
    let reach = |mode: &str| ["plan", "default", "acceptEdits", "auto", "bypassPermissions"].iter().position(|m| *m == if mode.is_empty() { "default" } else { mode }).unwrap_or(4);
    // No Settings default: the session would start in whatever Claude Code's own config says
    // (which may be more): a mode saved before is kept.
    if default.is_empty() {
        // Only the careful ones: more may be a drift a session made (a plan approved with
        // edits accepted) that 0.8.0 saved.
        return matches!(saved, "plan" | "default").then(|| saved.to_owned());
    }
    match saved {
        "" => None,
        "default" => (default == "bypassPermissions").then(|| "default".to_owned()),
        // As much as Settings give now, or more: it most likely came from them (and following
        // them asks no more than it had). Less: kept, a choice of more caution.
        other => (reach(other) < reach(default)).then(|| other.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_first_message_names_the_agent_until_claude_does() {
        assert_eq!(super::first_words("  fix the\nlogin  bug "), "fix the login bug");
        assert_eq!(super::first_words("one two three four five six seven"), "one two three four five six…");
        assert_eq!(super::first_words("supercalifragilistic expialidocious and more"), "supercalifragilistic expialidocious and…");
        assert_eq!(super::first_words("a"), "a");
        assert_eq!(super::first_words(" \n "), "");
    }

    #[test]
    fn a_resting_agent_shows_the_settings_it_will_start_with() {
        let config = json!([
            { "id": "model", "currentValue": "default", "options": [{ "value": "default" }, { "value": "opus" }, { "value": "sonnet" }] },
            { "id": "effort", "currentValue": "medium", "options": [{ "value": "low" }, { "value": "medium" }, { "value": "high" }] },
            { "id": "fast", "currentValue": "off", "options": [{ "value": "off" }, { "value": "on" }] },
        ]);
        let defaults = [("effort".to_owned(), "high".to_owned()), ("fast".to_owned(), "turbo".to_owned())].into();
        let shown = as_it_starts(config, &json!({ "model": "sonnet" }), &defaults);
        assert_eq!(shown[0]["currentValue"], "sonnet", "its own choice");
        assert_eq!(shown[1]["currentValue"], "high", "the settings' default");
        assert_eq!(shown[2]["currentValue"], "off", "a value the option doesn't offer is not shown");
    }

    use super::*;

    #[test]
    fn shell_writes_are_what_git_shows_new_this_turn() {
        let c = |code: &str, path: &str, at: u64| (code.to_owned(), path.to_owned(), at);
        let before = [c(" M", "kept.rs", 1), c("??", "old.txt", 1), c(" M", "again.rs", 1)];
        let now = [c(" M", "kept.rs", 1), c("??", "old.txt", 1), c(" M", "again.rs", 2), c("??", "x", 2), c(" M", "src/a.rs", 2), c(" D", "gone.rs", 0), c("??", "dir/", 2), c("R ", "a -> b", 2)];
        let repo = Path::new("/r");
        assert_eq!(
            shell_writes(repo, &before, &now),
            vec![(repo.join("again.rs"), Mark::Changed), (repo.join("x"), Mark::Created), (repo.join("src/a.rs"), Mark::Changed), (repo.join("b"), Mark::Changed)],
            "a file changed before the turn and again in it counts"
        );
    }

    #[test]
    fn an_agents_own_mode_wins_and_none_follows_settings_but_never_up_to_bypass() {
        assert_eq!(own_mode(&json!({ "mode": "default" }), "", "bypassPermissions").as_deref(), Some("default"), "chosen: kept");
        assert_eq!(own_mode(&json!({}), "", "auto"), None, "new: Settings'");
        assert_eq!(own_mode(&json!({}), "default", "auto"), None, "Claude Code's default: Settings'");
        assert_eq!(own_mode(&json!({}), "default", "bypassPermissions").as_deref(), Some("default"), "never raised to bypass unasked");
        assert_eq!(own_mode(&json!({}), "plan", "auto").as_deref(), Some("plan"), "saved before choices were kept: as chosen");
        assert_eq!(own_mode(&json!({}), "auto", "auto"), None, "Settings' own default saved: still theirs");
        assert_eq!(own_mode(&json!({}), "bypassPermissions", "default"), None, "an old bypass follows Settings' lower default");
        assert_eq!(own_mode(&json!({}), "plan", "").as_deref(), Some("plan"), "no Settings default: kept");
        assert_eq!(own_mode(&json!({}), "acceptEdits", ""), None, "no Settings default: more is not kept (a session's drift)");
        assert_eq!(own_mode(&json!({}), "bypassPermissions", ""), None, "but never bypass unpicked");
    }

    #[test]
    fn a_resting_agent_takes_a_mode_for_when_it_starts() {
        let dir = std::env::temp_dir();
        let saved = Saved { cwd: dir.clone(), session_id: None, title: String::new(), named: false, draft: String::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new() };
        let agent = Agent::new(9_001, saved, dir.clone(), crate::jobs::Jobs::new(dir).0);
        assert!(agent.modes().1.contains(&"plan".to_owned()));
        assert_eq!(agent.choose_mode("plan"), Ok(()));
        assert_eq!(agent.modes().0, "plan");
        assert_eq!(agent.chosen.borrow()["mode"], "plan");
        assert_eq!(agent.saved().mode, "plan", "kept as its own");
        assert!(agent.choose_mode("nonsense").is_err());
    }

    #[test]
    fn a_turn_the_usage_limit_stopped_waits_for_the_reset_and_can_be_called_off() {
        let dir = std::env::temp_dir();
        let saved = Saved { cwd: dir.clone(), session_id: None, title: String::new(), named: false, draft: String::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new() };
        let agent = Agent::new(9_002, saved, dir.clone(), crate::jobs::Jobs::new(dir).0);
        let now = crate::state::now() as i64;
        agent.continue_after(now - 5);
        assert_eq!(agent.continue_at.get(), None, "a reset already past is not waited for");
        agent.continue_after(now + 3600);
        assert_eq!(agent.continue_at.get(), Some(now + 3660), "a minute after the reset");
        // Not yet due: nothing is sent.
        agent.continue_due(now);
        assert_eq!(agent.continue_at.get(), Some(now + 3660));
        let shown = agent.recorded.transcript.borrow().since("", 0);
        let entries = shown["entries"].as_array().cloned().unwrap_or_default();
        assert_eq!(entries.last().map(|e| e["button"].clone()), Some(json!("Don't continue")));
        // Entries are numbered from e1, and none was cleared.
        assert!(agent.recorded.press(&format!("e{}", entries.len())));
        assert_eq!(agent.continue_at.get(), None, "called off");
    }
}
