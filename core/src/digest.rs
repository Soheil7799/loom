//! The digest: what each agent did while the user was away, for loom's home when they come
//! back. loomd notes turns (and the files they changed), failures, todo steps done and
//! unattended runs' outcomes as they happen; `digest {since}` sums them per project and agent,
//! with the questions waiting now and the commits `git log` finds in the agents' folders since
//! then. Kept in loomd's memory (the newest `KEPT`); today's are also written to a small file
//! in loom's state folder (`digest.json`, the user's alone), by conversation, so Home's Done
//! today still counts them after loomd restarts (its agents then have other ids).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::Agent;
use crate::api::{Error, Principal};

/// The notes kept, all agents together (the oldest go first).
const KEPT: usize = 2000;
/// Files named per agent (the rest counted).
const NAMED: usize = 3;
/// Commits asked of git per folder.
const COMMITS: usize = 50;
/// How long new notes wait to be written: one write (and fsync) for a burst of them, and a
/// crash loses at most these seconds' (loomd stopping writes them at once).
const SAVE_AFTER: Duration = Duration::from_secs(3);

/// Something an agent did, as it happened.
#[derive(Clone, Debug, PartialEq)]
pub enum Noted {
    /// A turn ended, with the files it changed (in the agent's folder).
    Turn(Vec<String>),
    /// It stopped on an error (what it said).
    Failed(String),
    /// A step of its todo was done (its title).
    StepDone(String),
    /// An unattended run (a schedule's, a recipe's) ended: its outcome as said in the chat.
    Run { text: String, failed: bool },
}

struct Note {
    /// (0: noted before loomd restarted, known by its conversation alone)
    agent: u32,
    session: Option<String>,
    at: i64,
    what: Noted,
}

thread_local! {
    static NOTES: RefCell<VecDeque<Note>> = RefCell::default();
    /// Where today's notes are kept (none: in memory only, as in tests).
    static FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// A write is waiting (`SAVE_AFTER`).
    static SAVING: Cell<bool> = const { Cell::new(false) };
}

/// Each copy of the notes taken to be written gets the next number; the newest written stays:
/// a write off the core's thread that ends late never lands over a newer one.
static TAKEN: AtomicU64 = AtomicU64::new(0);
static WRITTEN: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// Today's notes read back from loom's state folder (`app_id`'s: a test instance keeps its own).
pub fn init(app_id: &str) {
    let file = crate::state::dir().join(match crate::state::suffix(app_id) {
        None => "digest.json".to_owned(),
        Some(suffix) => format!("digest-{suffix}.json"),
    });
    load(&file);
    FILE.with_borrow_mut(|f| *f = Some(file));
}

/// Local midnight today, in Unix seconds.
fn midnight() -> i64 {
    jiff::Zoned::now().start_of_day().map_or(0, |d| d.timestamp().as_second())
}

fn load(file: &Path) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    let today = midnight();
    let notes: Vec<Note> = serde_json::from_str::<Vec<Value>>(&text).unwrap_or_default().iter().filter_map(from_json).filter(|n| n.at >= today).collect();
    NOTES.with_borrow_mut(|kept| {
        for note in notes.into_iter().rev() {
            kept.push_front(note);
        }
        while kept.len() > KEPT {
            kept.pop_front();
        }
    });
}

/// Today's notes with a conversation, written down now (loomd stopping; none outside loomd).
pub fn save() {
    if let Some((file, bytes, taken)) = taken() {
        write(&file, &bytes, taken);
    }
}

/// Today's notes written in a while (`SAVE_AFTER`), off the core's thread.
fn save_soon() {
    if FILE.with_borrow(Option::is_none) || SAVING.replace(true) {
        return;
    }
    let _ = crate::rt::timeout_once(SAVE_AFTER, || {
        SAVING.set(false);
        if let Some((file, bytes, taken)) = taken() {
            std::thread::spawn(move || write(&file, &bytes, taken));
        }
    });
}

/// Today's notes with a conversation as they are now, to be written: where, what, its number.
fn taken() -> Option<(PathBuf, Vec<u8>, u64)> {
    let file = FILE.with_borrow(|f| f.clone())?;
    let today = midnight();
    let notes: Vec<Value> = NOTES.with_borrow(|notes| notes.iter().filter(|n| n.at >= today && n.session.is_some()).map(to_json).collect());
    Some((file, Value::Array(notes).to_string().into_bytes(), TAKEN.fetch_add(1, Ordering::SeqCst) + 1))
}

fn write(file: &Path, bytes: &[u8], taken: u64) {
    let mut written = WRITTEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let newest = written.entry(file.to_owned()).or_default();
    if *newest > taken {
        return;
    }
    match crate::state::write_private(file, bytes) {
        Ok(()) => *newest = taken,
        Err(err) => crate::log::write("digest", &err),
    }
}

fn to_json(note: &Note) -> Value {
    let mut said = match &note.what {
        Noted::Turn(files) => json!({ "turn": files }),
        Noted::Failed(why) => json!({ "failed": why }),
        Noted::StepDone(title) => json!({ "step": title }),
        Noted::Run { text, failed } => json!({ "run": text, "run_failed": failed }),
    };
    said["at"] = json!(note.at);
    said["session"] = json!(note.session);
    said
}

fn from_json(said: &Value) -> Option<Note> {
    let text = |key: &str| said[key].as_str().map(str::to_owned);
    let what = if let Some(files) = said["turn"].as_array() {
        Noted::Turn(files.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    } else if let Some(why) = text("failed") {
        Noted::Failed(why)
    } else if let Some(title) = text("step") {
        Noted::StepDone(title)
    } else {
        Noted::Run { text: text("run")?, failed: said["run_failed"].as_bool().unwrap_or(false) }
    };
    Some(Note { agent: 0, session: Some(text("session")?), at: said["at"].as_i64()?, what })
}

/// Agent `agent` (in conversation `session`) did `what`, now.
pub fn note(agent: u32, session: Option<&str>, what: Noted) {
    note_at(agent, session, jiff::Timestamp::now().as_second(), what);
    save_soon();
}

fn note_at(agent: u32, session: Option<&str>, at: i64, what: Noted) {
    NOTES.with_borrow_mut(|notes| {
        notes.push_back(Note { agent, session: session.map(str::to_owned), at, what });
        while notes.len() > KEPT {
            notes.pop_front();
        }
    });
}

/// What agent `agent` did since `since`, summed: `{turns, files, named, failures, failed,
/// done, runs}`; None when it did nothing. What was noted before loomd restarted is its by
/// its conversation, `session`.
fn summary(agent: u32, session: Option<&str>, since: i64) -> Option<Value> {
    let (mut turns, mut files, mut failed, mut done, mut runs) = (0, Vec::<String>::new(), Vec::<String>::new(), Vec::<String>::new(), Vec::<Value>::new());
    let its = |n: &Note| n.agent == agent || n.agent == 0 && session.is_some() && n.session.as_deref() == session;
    NOTES.with_borrow(|notes| {
        for note in notes.iter().filter(|n| its(n) && n.at >= since) {
            match &note.what {
                Noted::Turn(changed) => {
                    turns += 1;
                    for file in changed {
                        if !files.contains(file) {
                            files.push(file.clone());
                        }
                    }
                }
                Noted::Failed(why) => failed.push(why.clone()),
                Noted::StepDone(title) => done.push(title.clone()),
                Noted::Run { text, failed } => runs.push(json!({ "outcome": text, "failed": failed })),
            }
        }
    });
    if turns == 0 && failed.is_empty() && done.is_empty() && runs.is_empty() {
        return None;
    }
    Some(json!({
        "turns": turns,
        "files": files.len(),
        "named": files.iter().take(NAMED).collect::<Vec<_>>(),
        "failures": failed.len(),
        "failed": failed.last(),
        "done": done,
        "runs": runs,
    }))
}

/// The titles of the todo steps `after` has done that `before` hadn't (by title, a step's own
/// steps too).
pub fn steps_done(before: &Value, after: &Value) -> Vec<String> {
    fn done(doc: &Value, out: &mut Vec<String>) {
        for step in doc["steps"].as_array().into_iter().flatten() {
            if step["status"] == "done"
                && let Some(title) = step["title"].as_str()
            {
                out.push(title.to_owned());
            }
            done(step, out);
        }
    }
    let (mut was, mut now) = (Vec::new(), Vec::new());
    done(before, &mut was);
    done(after, &mut now);
    now.retain(|t| !was.contains(t));
    now
}

/// One project's part of the digest before git is asked: its agents' summaries (with the
/// questions waiting now) and the folders they work in.
struct Part {
    project: PathBuf,
    agents: Vec<Value>,
    folders: Vec<PathBuf>,
}

/// `agents`' parts, by project in their order.
fn parts(agents: &[Rc<Agent>], since: i64) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for agent in agents {
        let waiting: Vec<String> = agent.questions().into_iter().map(|(_, title, _)| title).collect();
        let at = match parts.iter().position(|p| p.project == agent.project) {
            Some(at) => at,
            None => {
                parts.push(Part { project: agent.project.clone(), agents: Vec::new(), folders: Vec::new() });
                parts.len() - 1
            }
        };
        let part = &mut parts[at];
        if !part.folders.contains(&agent.cwd) {
            part.folders.push(agent.cwd.clone());
        }
        let summary = summary(agent.id, agent.session_id().as_deref(), since).or_else(|| (!waiting.is_empty()).then(|| json!({ "turns": 0, "files": 0, "named": [], "failures": 0, "done": [], "runs": [] })));
        if let Some(mut summary) = summary {
            summary["agent"] = json!(agent.id.to_string());
            summary["title"] = json!(agent.title());
            summary["waiting"] = json!(waiting);
            part.agents.push(summary);
        }
    }
    parts
}

/// The commits in `folder` since `since`, newest first: `{hash, subject}` (none outside a
/// repository). Blocking: off the core's thread.
fn commits(folder: &Path, since: i64) -> Vec<Value> {
    let since = format!("--since=@{since} +0000");
    let Ok(text) = crate::files::git(folder, &["log", &since, &format!("-n{COMMITS}"), "--format=%h%x1f%s"]) else { return Vec::new() };
    text.lines().filter_map(|l| l.split_once('\u{1f}')).map(|(hash, subject)| json!({ "hash": hash, "subject": subject })).collect()
}

/// A part, finished with its folders' commits (each once); None when nothing happened in it.
/// Blocking: off the core's thread.
fn finish(part: Part, since: i64) -> Option<Value> {
    let mut found: Vec<Value> = Vec::new();
    for folder in &part.folders {
        for commit in commits(folder, since) {
            if !found.iter().any(|c| c["hash"] == commit["hash"]) {
                found.push(commit);
            }
        }
    }
    if part.agents.is_empty() && found.is_empty() {
        return None;
    }
    Some(json!({ "project": part.project.to_string_lossy(), "commits": found, "agents": part.agents }))
}

/// `digest {since}` for people: `agents` are the open ones, in the sidebar's order.
pub fn serve(agents: impl Fn() -> Vec<Rc<Agent>> + 'static) {
    crate::api::hub().handle_later("digest", move |who, params, reply| {
        if !matches!(who, Principal::Window | Principal::Cli) {
            return reply(Err(Error::Forbidden("the digest, but for people".into())));
        }
        let Some(since) = crate::api::seconds(&params["since"]) else {
            return reply(Err(Error::Invalid("digest needs since: a time, as the API gives them".into())));
        };
        let parts = parts(&agents(), since);
        crate::rt::spawn_local(async move {
            let done = crate::rt::spawn_blocking(move || parts.into_iter().filter_map(|p| finish(p, since)).collect::<Vec<_>>()).await;
            reply(done.map(|projects| json!({ "since": crate::api::time(since), "projects": projects })).map_err(|_| Error::Failed("the digest stopped unexpectedly".into())));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn agent(id: u32, project: &Path, title: &str) -> Rc<Agent> {
        let mut saved = crate::state::Saved::new(project.to_owned());
        saved.title = title.to_owned();
        Agent::new(id, saved, project.to_owned(), crate::jobs::Jobs::new(project.to_owned()).0)
    }

    #[test]
    fn an_agent_sums_what_it_did_since_then() {
        let (id, since) = (9_301, 1_000);
        note_at(id, None, since - 1, Noted::Turn(vec!["old.rs".into()]));
        note_at(id, None, since, Noted::Turn(vec!["a.rs".into(), "b.rs".into()]));
        note_at(id, None, since + 5, Noted::Turn(vec!["b.rs".into(), "c.rs".into(), "d.rs".into()]));
        note_at(id, None, since + 6, Noted::StepDone("Write the parser".into()));
        note_at(id, None, since + 7, Noted::Failed("rate limited".into()));
        note_at(id, None, since + 8, Noted::Run { text: "Unattended run failed: `make` failed (exit 2)".into(), failed: true });
        note_at(9_302, None, since + 9, Noted::Turn(vec!["theirs.rs".into()]));
        let said = summary(id, None, since).unwrap();
        assert_eq!(said["turns"], 2, "the one before `since` left out");
        assert_eq!(said["files"], 4, "each file once");
        assert_eq!(said["named"], json!(["a.rs", "b.rs", "c.rs"]));
        assert_eq!((said["failures"].as_u64(), said["failed"].as_str()), (Some(1), Some("rate limited")));
        assert_eq!(said["done"], json!(["Write the parser"]));
        assert_eq!(said["runs"][0]["failed"], true);
        assert_eq!(summary(id, None, since + 100), None, "nothing since");
    }

    #[test]
    fn todays_notes_survive_a_restart_by_their_conversation() {
        let file = std::env::temp_dir().join(format!("loom-digest-{}.json", crate::rt::uuid()));
        FILE.with_borrow_mut(|f| *f = Some(file.clone()));
        let now = jiff::Timestamp::now().as_second();
        note_at(9_401, Some("s-1"), midnight() - 60, Noted::Turn(vec!["yesterday.rs".into()]));
        note_at(9_401, Some("s-1"), now, Noted::Turn(vec!["a.rs".into()]));
        note_at(9_401, Some("s-1"), now, Noted::StepDone("Parse".into()));
        note_at(9_401, Some("s-1"), now, Noted::Run { text: "checked".into(), failed: false });
        note_at(9_402, None, now, Noted::Failed("no conversation: not kept".into()));
        note_at(9_401, Some("s-1"), now, Noted::Failed("rate limited".into()));
        save();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        // loomd restarts: its memory gone, the agent back under another id.
        NOTES.with_borrow_mut(VecDeque::clear);
        FILE.with_borrow_mut(|f| *f = None);
        load(&file);
        let said = summary(1, Some("s-1"), 0).unwrap();
        assert_eq!((said["turns"].as_u64(), said["done"].clone(), said["failures"].as_u64(), said["runs"].as_array().map(Vec::len)), (Some(1), json!(["Parse"]), Some(1), Some(1)), "yesterday's left out: {said}");
        assert_eq!(summary(2, Some("s-2"), 0), None, "another conversation's never");
        assert_eq!(summary(9_402, None, 0), None);
        let _ = std::fs::remove_file(&file);
    }

    /// Notes in a burst are written once, a while after the first, off the core's thread.
    #[test]
    fn notes_are_written_together_a_while_later() {
        let timers: Rc<RefCell<Vec<Box<dyn FnOnce()>>>> = Rc::default();
        let later = timers.clone();
        crate::rt::set_host(|_| {}, move |after, f| {
            assert_eq!(after, SAVE_AFTER);
            later.borrow_mut().push(f);
        });
        let file = std::env::temp_dir().join(format!("loom-digest-soon-{}.json", crate::rt::uuid()));
        FILE.with_borrow_mut(|f| *f = Some(file.clone()));
        note(9_501, Some("s-soon"), Noted::StepDone("one".into()));
        note(9_501, Some("s-soon"), Noted::StepDone("two".into()));
        assert_eq!(timers.borrow().len(), 1, "one write waits for both");
        assert!(!file.exists(), "nothing written yet");
        let due = timers.borrow_mut().pop().unwrap();
        due();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !file.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let kept: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(kept.iter().filter(|n| n["session"] == "s-soon").count(), 2);
        note(9_501, Some("s-soon"), Noted::StepDone("three".into()));
        assert_eq!(timers.borrow().len(), 1, "a new note after the write waits for the next one");
        FILE.with_borrow_mut(|f| *f = None);
        let _ = std::fs::remove_file(&file);
    }

    /// A late write of older notes never lands over the newer ones written meanwhile.
    #[test]
    fn an_older_copy_never_lands_over_a_newer_one() {
        let file = std::env::temp_dir().join(format!("loom-digest-order-{}.json", crate::rt::uuid()));
        let (older, newer) = (TAKEN.fetch_add(1, Ordering::SeqCst) + 1, TAKEN.fetch_add(1, Ordering::SeqCst) + 1);
        write(&file, b"[\"newer\"]", newer);
        write(&file, b"[\"older\"]", older);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"newer\"]");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn steps_done_are_the_newly_done_ones_nested_too() {
        let before = json!({ "steps": [{ "title": "a", "status": "done" }, { "title": "b", "status": "doing", "steps": [{ "title": "b1", "status": "todo" }] }] });
        let after = json!({ "steps": [{ "title": "a", "status": "done" }, { "title": "b", "status": "done", "steps": [{ "title": "b1", "status": "done" }] }] });
        assert_eq!(steps_done(&before, &after), vec!["b".to_owned(), "b1".to_owned()]);
        assert!(steps_done(&after, &after).is_empty());
        assert_eq!(steps_done(&Value::Null, &after).len(), 3);
    }

    #[test]
    fn a_project_shows_its_busy_agents_and_its_folders_commits_once() {
        let dir = std::env::temp_dir().join(format!("loom-digest-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |date: &str, message: &str| {
            let out = Command::new("git").arg("-C").arg(&dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]).env("GIT_COMMITTER_DATE", date).env("GIT_AUTHOR_DATE", date).output().unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        assert!(Command::new("git").arg("-C").arg(&dir).args(["init", "-q"]).status().unwrap().success());
        git("@1000000000 +0000", "long ago");
        git("@1800000000 +0000", "while away");
        let since = 1_700_000_000;
        let (busy, idle, also) = (agent(9_311, &dir, "busy"), agent(9_312, &dir, "idle"), agent(9_313, &dir, "same folder"));
        note_at(busy.id, None, since + 1, Noted::Turn(vec!["src/lib.rs".into()]));
        let found = parts(&[busy.clone(), idle, also], since);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].folders, vec![dir.clone()], "one folder, asked once");
        assert_eq!(found[0].agents.len(), 1, "the idle agents stay out");
        assert_eq!((found[0].agents[0]["title"].as_str(), found[0].agents[0]["turns"].as_u64()), (Some("busy"), Some(1)));
        let project = finish(found.into_iter().next().unwrap(), since).unwrap();
        assert_eq!(project["commits"].as_array().unwrap().len(), 1, "{project}");
        assert_eq!(project["commits"][0]["subject"], "while away");
        // Nothing done, nothing committed since: no part at all.
        let quiet = Part { project: dir.clone(), agents: Vec::new(), folders: vec![dir.clone()] };
        assert!(finish(quiet, 1_900_000_000).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_people_read_the_digest() {
        crate::rt::set_host(|_| {}, |_, _| {});
        serve(Vec::new);
        let hub = crate::api::hub();
        assert!(matches!(hub.connect(Principal::Agent("1".into())).command("d1", "digest", json!({ "since": "2026-12-01T00:00:00Z" })), Err(Error::Forbidden(_))));
        assert!(matches!(hub.connect(Principal::Cli).command("d2", "digest", json!({ "since": "yesterday" })), Err(Error::Invalid(_))));
    }
}
