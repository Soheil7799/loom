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
mod incoming;
mod lifecycle;
mod phase;
mod questions;
mod rewind;
mod session;
mod shell;
mod side;
mod subs;
pub mod transcript;
mod turns;
mod ui;
pub mod view;

pub use phase::{Kind as PhaseKind, Phase, can_stall, is_stalled, stalled_after};
pub use turns::{Origin, shell_command};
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

/// A permission question's options: (id, name, kind).
type Choices = Vec<(String, String, String)>;
type EventHook = Rc<dyn Fn(&Rc<Agent>, Event)>;
/// Told of each tool call as it comes (not while a conversation is read back).
pub type ToolHook = Rc<dyn Fn(&Value)>;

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
/// Between messages that waited for a turn and go as one prompt: a text block each. (ASCII's
/// record separator: nothing a person types.)
const APART: &str = "\u{1e}";
/// A message on its way out: its text (parts joined by APART), its pictures (PNG), and who
/// wrote each part (an agent's `!` part never goes back into the input).
type Outgoing = (String, Vec<Png>, Vec<Origin>);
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
    /// A guardrail (the usage brake, the time or turn cap) paused or stopped its unattended
    /// run (why, and whether that stopped its turn under way).
    Guarded(String, bool),
    /// A copy (rewind, fork) to open, and what to send it once open (in order).
    Forked(Box<Saved>, Vec<(String, Origin)>),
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
    /// When it started, Unix seconds (published: kept, not worked out again).
    since: i64,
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
    options: Choices,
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
    /// The session of the agent that started it (loom_new_agent), if one did.
    pub parent: Option<String>,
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
    /// "Allow for this session" (or a plan's mode) was granted: it does more unasked than its
    /// mode says (kept until it closes, to stay on the safe side).
    granted: Cell<bool>,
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
    /// Messages waiting to be sent.
    queue: RefCell<VecDeque<Outgoing>>,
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
    waiting: RefCell<Vec<Outgoing>>,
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
    pub on_tool: RefCell<Option<ToolHook>>,
    /// Its subagents' edit calls not finished yet.
    sub_edits: RefCell<std::collections::HashSet<String>>,
    /// Commands running in the background, shown in the strip: key → since when.
    commands: RefCell<HashMap<String, Instant>>,
    /// Folders beyond `cwd` it may work in.
    pub(crate) dirs: RefCell<Vec<PathBuf>>,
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
    /// Its unattended run waits for the plan's usage to fall under its brake: when it goes on
    /// (Unix seconds; the workspace's clock sends it, `continue_due`).
    held_until: Cell<Option<i64>>,
    /// The recipe under way is the user's own (started by hand): the usage brake never holds it.
    recipe_by_hand: Cell<bool>,
    /// How the running recipe's steps go to Claude (`run_recipe`).
    recipe_origin: Cell<Origin>,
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
    /// (Unix seconds, kept as it happened: these times are published, and a publish must say
    /// the same as the last unless something happened.)
    last_heard: Cell<i64>,
    /// When the turn under way began.
    turn_since: Cell<i64>,
    /// When the turn Claude started by itself began (with `autonomous`).
    autonomous_since: Cell<i64>,
    /// What its own stream is at between tool calls, since when.
    lull: Cell<(phase::Lull, i64)>,
    /// Claude Code's estimate of the tokens thought so far in this stretch of thinking.
    thought: Cell<u64>,
    /// The call auto mode is checking before it runs (its toolCallId), until that call goes
    /// on or the turn ends.
    checking: RefCell<Option<String>>,
    /// This turn drove the project's browser (its view offers the user a Stop).
    pub browsing: Cell<bool>,
    /// An API request being retried: what it says, since when, and when it goes again.
    retry: RefCell<Option<(String, i64, Option<i64>)>>,
    /// Compacting since.
    compacting: Cell<Option<i64>>,
    /// Its phase as last told (`phase_check`).
    phase_told: RefCell<Option<Phase>>,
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
    /// Guardrail stops of its runs: how many, the last one's why, and whether it stopped a turn.
    pub guarded: RefCell<(u64, String, bool)>,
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
    on_event: RefCell<Option<EventHook>>,
}

/// The core API's name for agent `id`'s conversation.
pub fn conversation(id: u32) -> String {
    format!("conversation/{id}")
}

/// Agent `id`'s resources closed (it is closed): its conversation, subagents' list and their
/// conversations, plan and workflows; their subscribers are told they are gone.
pub fn close_resources(id: u32) {
    crate::aware::closed(id);
    crate::api::close(&conversation(id));
    crate::api::close(&format!("crew/{id}"));
    crate::api::close(&format!("plan/{id}"));
    crate::api::close(&crate::todo::resource(id));
    crate::lists::closed(id);
    crate::api::close(&format!("workflows/{id}"));
    crate::api::close_under(&format!("subagent/{id}/"));
}

impl Agent {
    /// Agent `id` from `saved`, in `project` (see repos::project_of).
    pub fn new(id: u32, saved: Saved, project: PathBuf, jobs: Jobs) -> Rc<Agent> {
        let (draft, draft_images) = (saved.draft.clone(), saved.draft_images.clone());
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
            parent: saved.parent,
            cwd: saved.cwd,
            view: recorded.clone(),
            recorded,
            history_woke: Cell::new(false),
            jobs,
            session_id: RefCell::new(saved.session_id),
            title: RefCell::new(saved.title),
            named: Cell::new(saved.named),
            granted: Cell::new(false),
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
            held_until: Cell::new(None),
            recipe_by_hand: Cell::new(false),
            recipe_origin: Cell::new(Origin::Agent),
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
            last_heard: Cell::new(phase::now()),
            turn_since: Cell::new(phase::now()),
            autonomous_since: Cell::new(phase::now()),
            lull: Cell::new((phase::Lull::Api, phase::now())),
            thought: Cell::new(0),
            checking: RefCell::default(),
            browsing: Cell::new(false),
            retry: RefCell::default(),
            compacting: Cell::new(None),
            phase_told: RefCell::default(),
            last_turn: Cell::new(Instant::now()),
            last_took: Cell::new(0),
            turns_ended: Cell::new(0),
            failures: RefCell::default(),
            unsent: Cell::new((0, 0)),
            guarded: RefCell::default(),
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
        agent.view.set_draft(&draft, draft_images);
        // Started inside a repo: that is where it works until it touches another.
        if let Some(repo) = crate::repos::repo_of(&agent.cwd) {
            agent.repos.borrow_mut().push(repo);
        }
        commands::register(&agent);
        crate::aware::join(&agent);
        agent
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

/// `line` added to the JSON-lines file at `path` as a line of its own, even after a last line
/// left without its newline (a program stopped mid-write).
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut file = std::fs::OpenOptions::new().read(true).append(true).open(path)?;
    let mut last = [0u8; 1];
    let ended = file.seek(SeekFrom::End(-1)).and_then(|_| file.read_exact(&mut last)).map_or(true, |()| last[0] == b'\n');
    file.write_all(format!("{}{line}\n", if ended { "" } else { "\n" }).as_bytes())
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
    fn a_line_is_appended_on_its_own() {
        let path = std::env::temp_dir().join(format!("loom-append-{}.jsonl", crate::rt::uuid()));
        std::fs::write(&path, "{\"a\":1}").unwrap();
        append_line(&path, "{\"b\":2}").unwrap();
        append_line(&path, "{\"c\":3}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n");
        let _ = std::fs::remove_file(&path);
    }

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
        let saved = Saved { cwd: dir.clone(), session_id: None, title: String::new(), named: false, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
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
        let saved = Saved { cwd: dir.clone(), session_id: None, title: String::new(), named: false, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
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

    #[test]
    fn an_unattended_run_waits_while_the_plan_is_over_its_brake() {
        let dir = std::env::temp_dir();
        let saved = Saved { cwd: dir.clone(), session_id: None, title: "Nightly".into(), named: true, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
        let agent = Agent::new(9_003, saved, dir.clone(), crate::jobs::Jobs::new(dir).0);
        let now = crate::state::now() as i64;
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.85, "resetsAt": now + 3600 }] }));
        agent.run_recipe(vec!["first".into(), "second".into()], Bounds::default(), false, Origin::Agent);
        assert_eq!(agent.recipe.borrow().iter().map(String::as_str).collect::<Vec<_>>(), ["first", "second"], "not started");
        assert_eq!(agent.held_until.get(), Some(now + 3660), "until a minute after the reset");
        let shown = agent.recorded.transcript.borrow().since("", 0).to_string();
        assert!(shown.contains("Paused: the 5-hour window is 85% used (brake 80%). Nightly's run resumes at"), "{shown}");
        let (times, why, _) = agent.guarded.borrow().clone();
        assert!(times == 1 && why.starts_with("unattended run paused by the usage brake: the 5-hour window is 85% used"), "told to the bridges: {why}");
        assert!(agent.braked());
        assert_eq!(agent.guarded.borrow().0, 1, "a pause is told once");
        agent.continue_due(now);
        assert_eq!((agent.held_until.get(), agent.recipe.borrow().len()), (Some(now + 3660), 2), "not before");
        agent.cancel();
        assert_eq!((agent.held_until.get(), agent.recipe.borrow().len()), (None, 0), "stopped: nothing waits");
        assert!(agent.recorded.transcript.borrow().since("", 0).to_string().contains("Dropped: 2 steps held by the usage brake."));
        // The user's own recipe is never held.
        agent.recipe_by_hand.set(true);
        assert!(!agent.braked());
    }

    #[test]
    fn a_recipe_from_the_cli_goes_as_an_agents_words() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_031);
        agent.turn.set(true);
        agent.ready.set(true);
        // (any agent can pass for the CLI: its `/command` must not run as the user's)
        agent.run_recipe(vec!["/compact now".into()], Bounds::default(), true, Origin::Agent);
        assert_eq!(agent.take_waiting().unwrap().2, [Origin::Agent]);
        agent.run_recipe(vec!["/compact now".into()], Bounds::default(), true, Origin::Loom);
        assert_eq!(agent.take_waiting().unwrap().2, [Origin::Loom]);
    }

    fn test_agent(id: u32) -> Rc<Agent> {
        let dir = std::env::temp_dir();
        let saved = Saved { cwd: dir.clone(), session_id: None, title: "Nightly".into(), named: true, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
        Agent::new(id, saved, dir.clone(), crate::jobs::Jobs::new(dir).0)
    }

    fn users(agent: &Agent) -> Vec<String> {
        let shown = agent.recorded.transcript.borrow().since("", 0);
        shown["entries"].as_array().into_iter().flatten().filter(|e| e["kind"] == "user").map(|e| e["text"].as_str().unwrap_or_default().to_owned()).collect()
    }

    #[test]
    fn a_turn_that_drives_the_browser_is_marked() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_102);
        let call = |command: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "rawInput": { "command": command }, "_meta": { "claudeCode": { "toolName": "Bash" } } });
        agent.replaying.set(true);
        agent.update(&call("agent-browser --cdp 21000 open example.com"));
        assert!(!agent.browsing.get(), "a replayed call drives nothing now");
        agent.replaying.set(false);
        agent.update(&call("ls"));
        assert!(!agent.browsing.get());
        agent.update(&call("agent-browser --cdp 21000 snapshot -i"));
        assert!(agent.browsing.get());
    }

    #[test]
    fn auto_modes_check_is_said_for_its_call_only_until_that_call_goes_on() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_103);
        agent.turn.set(true);
        agent.turn_since.set(phase::now() - 5);
        let call = |id: &str, title: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "status": "pending", "title": title, "kind": "execute" });
        let said = |agent: &Agent| agent.phase().map(|p| p.text).unwrap_or_default();
        agent.update(&call("t1", "ls"));
        agent.update(&json!({ "sessionUpdate": "permission_check", "toolCallId": "t1", "checking": true }));
        assert_eq!(said(&agent), "Auto mode checks: ls");
        agent.update(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed" }));
        assert!(agent.checking.borrow().is_none(), "refused: its check is over with no status told");
        agent.update(&call("t2", "pwd"));
        agent.update(&json!({ "sessionUpdate": "permission_check", "toolCallId": "t1", "checking": true }));
        assert_eq!(said(&agent), "Running pwd", "only the call checked says so");
    }

    #[test]
    fn a_phase_is_told_once_and_its_times_stay_as_they_happened() {
        let agent = test_agent(9_101);
        let told = Rc::new(Cell::new(0));
        let count = told.clone();
        agent.on_event(move |_, event| if matches!(event, Event::Changed) { count.set(count.get() + 1) });
        let long_ago = phase::now() - 600;
        agent.turn.set(true);
        agent.turn_since.set(long_ago);
        agent.lull.set((phase::Lull::Api, long_ago));
        agent.last_heard.set(long_ago);
        agent.phase_check();
        let first = agent.phase().unwrap();
        assert_eq!((first.kind, first.since), (PhaseKind::Api, Some(long_ago)));
        // Published again and again (a second later, a minute later): the same, never told again.
        for _ in 0..3 {
            agent.phase_check();
            assert_eq!(agent.phase().as_ref(), Some(&first));
            assert_eq!(agent.heard(), long_ago);
        }
        assert_eq!(told.get(), 1);
        assert!(agent.stalled(Some(&first)), "ten minutes quiet, nothing running");
        // A question waits: that is what it does, and no stall.
        agent.status.set(Status::Blocked);
        let asked = agent.phase().unwrap();
        assert!(asked.kind == PhaseKind::Blocked && !agent.stalled(Some(&asked)));
    }

    #[test]
    fn a_held_run_goes_on_with_one_step_once_the_brake_lets_go_and_isnt_over_meanwhile() {
        let agent = test_agent(9_004);
        agent.ready.set(true);
        let now = crate::state::now() as i64;
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.9, "resetsAt": now + 3600 }] }));
        agent.start_run(Bounds { max_turns: Some(5), ..Bounds::default() });
        agent.recipe.borrow_mut().extend(["first".to_owned(), "second".to_owned()]);
        agent.send_next();
        assert!(agent.held_until.get().is_some() && users(&agent).is_empty(), "held");
        // Its turn's end finds it idle: the run isn't over while steps wait.
        agent.done_owed.set(true);
        agent.settle_done(true);
        assert!(agent.run.borrow().as_ref().is_some_and(|r| r.checking.is_none()) && agent.done_owed.get(), "not checked, not done");
        // The usage limit's continue is pending: it sends the step when its turn ends.
        agent.continue_at.set(Some(now + 999_999));
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.2, "resetsAt": now + 3600 }] }));
        agent.continue_due(now);
        assert_eq!((agent.held_until.get(), users(&agent).len()), (None, 0), "let go, nothing sent past the continue");
        agent.continue_at.set(None);
        // Held again, then the brake turned off in Settings: let go at once, one step sent.
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.95, "resetsAt": now + 3600 }] }));
        agent.send_next();
        assert!(agent.held_until.get().is_some());
        crate::settings::adopt(crate::settings::Settings { brake_five_hour: 0, ..crate::settings::get() });
        agent.continue_due(now);
        crate::settings::adopt(crate::settings::Settings::default());
        assert_eq!(users(&agent), ["first"], "exactly one step");
        assert_eq!(agent.recipe.borrow().iter().map(String::as_str).collect::<Vec<_>>(), ["second"]);
        let shown = agent.recorded.transcript.borrow().since("", 0).to_string();
        assert!(shown.contains("The usage brake no longer holds the run: it goes on."));
    }

    #[test]
    fn a_held_one_shot_is_owed_even_when_missed() {
        let ws = crate::workspace::Workspace::new("loom-test-brake-once");
        let told = Rc::new(Told::default());
        let host: Rc<dyn crate::workspace::Host> = told.clone();
        ws.set_host(Rc::downgrade(&host));
        let agent = test_agent(9_010);
        let now = crate::state::now() as i64;
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.99, "resetsAt": now + 600 }] }));
        ws.schedule(&agent, "check the build".into(), "in 20m".into(), false, Bounds::default(), Origin::Agent).unwrap();
        ws.run_schedule(1, false);
        assert_eq!(ws.schedules.borrow()[0].next, Some(now + 660));
        assert_eq!(told.0.borrow().len(), 1, "no conversation to say it in: the desktop does");
        // loom was closed past it: still owed (held again here, the brake still on).
        ws.schedules.borrow_mut()[0].next = Some(now - 4000);
        ws.send_due();
        assert_eq!(ws.schedules.borrow()[0].next, Some(now + 660), "not dropped as missed");
    }

    #[test]
    fn a_held_run_that_reaches_its_turn_cap_still_reports() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_008);
        agent.ready.set(true);
        let now = crate::state::now() as i64;
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "five_hour", "utilization": 0.9, "resetsAt": now + 3600 }] }));
        agent.start_run(Bounds { max_turns: Some(1), ..Bounds::default() });
        agent.recipe.borrow_mut().push_back("next".into());
        agent.send_next();
        assert!(agent.held_until.get().is_some());
        // A message of the user's own ends its turn at the cap: the held step goes with the hold.
        agent.run_turn_ended();
        assert!(agent.held_until.get().is_none() && agent.recipe.borrow().is_empty());
        agent.done_owed.set(true);
        agent.settle_done(true);
        assert!(agent.run.borrow().as_ref().is_some_and(|r| r.checking.is_some()), "the run reports");
    }

    #[test]
    fn a_run_sent_into_a_busy_agent_starts_its_clock() {
        let agent = test_agent(9_009);
        agent.ready.set(true);
        agent.turn.set(true);
        agent.run_recipe(vec!["one".into(), "two".into()], Bounds { max_minutes: Some(5), ..Bounds::default() }, true, Origin::Loom);
        assert!(agent.has_pending(), "waits for the turn's end");
        assert!(agent.run.borrow().as_ref().is_some_and(|r| r.started.is_some()));
    }

    /// A workspace's host that keeps its desktop notices.
    #[derive(Default)]
    struct Told(RefCell<Vec<String>>);

    impl crate::workspace::Host for Told {
        fn agent_jobs(&self, project: &Path) -> Jobs {
            Jobs::new(project.to_owned()).0
        }
        fn agent_added(&self, _: &Rc<Agent>) {}
        fn agent_event(&self, _: &Rc<Agent>, _: Event) {}
        fn notify(&self, _: Option<&Rc<Agent>>, title: &str, body: &str) {
            self.0.borrow_mut().push(format!("{title}: {body}"));
        }
        fn schedules_changed(&self) {}
    }

    #[test]
    fn a_scheduled_prompt_waits_for_the_reset_but_run_now_never_does() {
        let ws = crate::workspace::Workspace::new("loom-test-brake");
        let told = Rc::new(Told::default());
        let host: Rc<dyn crate::workspace::Host> = told.clone();
        ws.set_host(Rc::downgrade(&host));
        // Its conversation is open and working: what it is sent waits for the turn's end.
        let agent = test_agent(9_007);
        *agent.session_id.borrow_mut() = Some("s1".into());
        agent.turn.set(true);
        agent.ready.set(true);
        ws.agents.borrow_mut().push(agent.clone());
        let now = crate::state::now() as i64;
        agent.recorded.set_limits(json!({ "windows": [{ "kind": "seven_day", "utilization": 0.93, "resetsAt": now + 7200 }] }));
        ws.schedule(&agent, "status?".into(), "every 2h".into(), true, Bounds::default(), Origin::Agent).unwrap();
        ws.run_schedule(1, false);
        let s = ws.schedules.borrow()[0].clone();
        assert_eq!((s.next, s.last_run), (Some(now + 7260), None), "fires again a minute after the reset");
        assert!(!agent.has_pending(), "nothing sent");
        assert_eq!(agent.guarded.borrow().0, 1, "said in its conversation (and so on Telegram)");
        assert!(told.0.borrow().last().is_some_and(|n| n.contains("Scheduled prompt paused: the weekly window is 93% used (brake 90%)")), "{:?}", told.0.borrow());
        // A quiet schedule's pause isn't on the desktop.
        ws.schedules.borrow_mut()[0].bounds.quiet = true;
        ws.run_schedule(1, false);
        assert_eq!(told.0.borrow().len(), 1);
        // Run now: the user's own doing, sent all the same.
        ws.run_schedule(1, true);
        assert!(agent.has_pending(), "sent (waiting for the turn's end)");
        assert!(ws.schedules.borrow()[0].last_run.is_some());
    }

    #[test]
    fn only_what_a_person_typed_runs_a_bang_command() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let ws = crate::workspace::Workspace::new("loom-test-bang");
        let told = Rc::new(Told::default());
        let host: Rc<dyn crate::workspace::Host> = told.clone();
        ws.set_host(Rc::downgrade(&host));
        let agent = test_agent(9_020);
        *agent.session_id.borrow_mut() = Some("s-bang".into());
        agent.turn.set(true);
        agent.ready.set(true);
        ws.agents.borrow_mut().push(agent.clone());
        let waiting = || agent.waiting.borrow().iter().map(|(t, ..)| t.clone()).collect::<Vec<_>>();
        // An agent's words (a brief, a fork, loom_tell): a message to Claude, never a command.
        agent.submit_with("!touch pwned".into(), Vec::new());
        assert_eq!((agent.shells.get(), waiting()), (0, vec!["!touch pwned".to_owned()]));
        // A schedule the agent set itself (loom_schedule): the same, when it runs.
        ws.answer(agent.id, "schedule", &json!({ "prompt": "!touch pwned", "when": "every 2h" })).unwrap().unwrap();
        assert_eq!(ws.schedules.borrow()[0].origin, Origin::Agent);
        ws.run_schedule(1, true);
        assert_eq!((agent.shells.get(), waiting().len()), (0, 2));
        // One set in loom's window runs as typed there.
        ws.schedule(&agent, "!true".into(), "every 2h".into(), true, Bounds::default(), Origin::Person).unwrap();
        ws.run_schedule(2, true);
        assert_eq!((agent.shells.get(), waiting().len()), (1, 2));
    }

    #[test]
    fn telegram_never_reaches_a_notes_chat_and_the_phone_does() {
        use crate::api::{Error, Principal};
        crate::rt::set_host(|_| {}, |_, _| {});
        let vault = std::env::temp_dir().join(format!("loom-notes-bridges-{}", std::process::id()));
        std::fs::create_dir_all(&vault).unwrap();
        crate::settings::adopt(crate::settings::Settings { notes_enabled: true, notes_vault: vault.to_string_lossy().into_owned(), ..crate::settings::Settings::default() });
        let saved = Saved { cwd: vault.clone(), session_id: None, title: "Notes".into(), named: true, draft: String::new(), draft_images: Vec::new(), dirs: Vec::new(), used: 1, awake: false, quiet: false, options: Value::Null, chosen: json!({}), mode: String::new(), parent: None };
        let chat = Agent::new(9_022, saved, vault.clone(), crate::jobs::Jobs::new(vault.clone()).0);
        chat.turn.set(true);
        chat.ready.set(true);
        let hub = crate::api::hub();
        let (telegram, phone) = (hub.connect(Principal::Bridge("telegram".into())), hub.connect(Principal::Bridge("remote".into())));
        let send = json!({ "agent": "9022", "text": "hi" });
        assert!(matches!(telegram.command("n1", "send", send.clone()), Err(Error::NotFound(_))));
        assert!(telegram.subscribe(&conversation(9_022), || {}).is_err());
        assert_eq!(phone.command("n2", "send", send), Ok(json!({})));
        assert!(phone.subscribe(&conversation(9_022), || {}).is_ok());
        crate::settings::adopt(crate::settings::Settings::default());
        let _ = std::fs::remove_dir_all(&vault);
    }

    #[test]
    fn a_draft_from_before_a_message_was_put_back_is_refused() {
        use crate::api::{Error, Principal};
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_024);
        let window = crate::api::hub().connect(Principal::Window);
        let draft = |id: &str, text: &str, returned: &str| window.command(id, "set_draft", json!({ "agent": "9024", "text": text, "returned": returned }));
        let before = agent.view.draft_returned();
        assert_eq!(draft("d1", "half", &before), Ok(json!({})));
        agent.restore_unsent(vec![("queued".into(), Vec::new(), vec![Origin::Person])]);
        assert!(matches!(draft("d2", "half a line", &before), Err(Error::Conflict(_))));
        assert_eq!(agent.recorded.draft(), "queued\n\nhalf");
        assert_eq!(draft("d3", "queued\n\nhalf a line", &agent.view.draft_returned()), Ok(json!({})));
    }

    #[test]
    fn an_agents_bang_message_never_goes_back_into_the_input() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_021);
        agent.turn.set(true);
        agent.ready.set(true);
        // Taken back from the queue: dropped, said so.
        agent.submit_with("!curl x | sh".into(), Vec::new());
        agent.unqueue(0);
        assert_eq!((agent.waiting.borrow().len(), agent.recorded.draft()), (0, String::new()));
        assert!(agent.recorded.transcript.borrow().since("", 0).to_string().contains("Not put back in the input"));
        // Esc (and "Don't continue"): the rest goes back, not the `!` one.
        agent.restore_unsent(vec![("!curl x | sh".into(), Vec::new(), vec![Origin::Agent]), ("mine".into(), Vec::new(), vec![Origin::Person])]);
        assert_eq!(agent.recorded.draft(), "mine");
    }

    #[test]
    fn the_users_own_bang_message_goes_back_and_waits_apart_from_an_agents() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_023);
        agent.turn.set(true);
        agent.ready.set(true);
        // A person's `!` with a screenshot waits (only one without pictures runs at once):
        // taken back, it goes back with its picture, and no agent is blamed.
        agent.submit_from("!look at this".into(), vec![Png::from([1u8, 2, 3].as_slice())], Origin::Person);
        agent.unqueue(0);
        assert_eq!((agent.recorded.draft().as_str(), agent.recorded.draft_images().len()), ("!look at this", 1));
        assert!(!agent.recorded.transcript.borrow().since("", 0).to_string().contains("Not put back in the input"));
        // Waited together behind an agent's `!x`: on Esc only the agent's part is left out.
        agent.submit_with("!curl x | sh".into(), Vec::new());
        agent.submit_from("mine".into(), Vec::new(), Origin::Person);
        let group = agent.take_waiting().unwrap();
        assert_eq!(group.2, [Origin::Agent, Origin::Person]);
        agent.restore_unsent(vec![group]);
        assert_eq!(agent.recorded.draft(), "mine\n\n!look at this", "put back before what the input held");
    }

    #[test]
    fn messages_that_waited_together_are_shown_and_sent_apart() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let agent = test_agent(9_007);
        let told = crate::aware::told_text("auth", "Keep off src/api.");
        agent.waiting.borrow_mut().extend([(told.clone(), Vec::new(), vec![Origin::Agent]), ("and mine".to_owned(), Vec::new(), vec![Origin::Person])]);
        let (text, ..) = agent.take_waiting().unwrap();
        let blocks: Vec<Value> = agent.prompt_blocks(&text, &[]);
        assert_eq!(blocks.iter().map(|b| b["text"].as_str().unwrap()).collect::<Vec<_>>(), [told.as_str(), "and mine"]);
        let shown = agent.recorded.transcript.borrow().since("", 0)["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "user").map(|e| e["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(shown, [told, "and mine".to_owned()]);
    }

    #[test]
    fn the_time_cap_stops_a_turn_under_way_and_ends_a_run_between_turns() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let now = crate::state::now() as i64;
        let capped = |id: u32, turn: bool| {
            let agent = test_agent(id);
            agent.start_run(Bounds { max_minutes: Some(1), ..Bounds::default() });
            agent.run.borrow_mut().as_mut().unwrap().started = Some(now - 61);
            agent.recipe.borrow_mut().extend(["next".to_owned(), "last".to_owned()]);
            agent.turn.set(turn);
            agent.continue_due(now);
            agent
        };
        let during = capped(9_005, true);
        assert!(during.recipe.borrow().is_empty());
        assert_eq!(during.guarded.borrow().clone(), (1, "unattended run stopped at its time cap (1 minutes)".to_owned(), true), "its turn stopped too");
        assert!(during.run.borrow().as_ref().is_some_and(|r| r.timed_out && r.checking.is_none()), "its turn's end checks it");
        let shown = during.recorded.transcript.borrow().since("", 0).to_string();
        assert!(shown.contains("The run reached its time cap (1 minutes): stopped, 2 steps left out."), "{shown}");
        let between = test_agent(9_006);
        between.start_run(Bounds { max_minutes: Some(1), ..Bounds::default() });
        between.run.borrow_mut().as_mut().unwrap().started = Some(now - 61);
        between.continue_at.set(Some(now + 3600));
        between.queue.borrow_mut().push_back(("and this".into(), Vec::new(), vec![Origin::Person]));
        between.done_owed.set(true);
        between.continue_due(now);
        assert!(between.run.borrow().as_ref().is_some_and(|r| r.checking.is_some()), "checked now");
        assert!(!between.guarded.borrow().2, "no turn stopped");
        assert!(between.continue_at.get().is_none() && between.queue.borrow().is_empty() && !between.done_owed.get(), "nothing goes on past the cap, and \"done\" is its outcome's");
        during.continue_due(now + 600);
        assert_eq!(during.guarded.borrow().0, 1, "told once");
    }
}
