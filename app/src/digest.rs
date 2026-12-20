//! The digest: when the user comes back after a while away (the window not in front for
//! `AWAY`, or loom started again that long after it was last left), what happened meanwhile,
//! at the top of the home. loomd sums it (`digest {since}`); the overview draws it; Dismiss
//! folds it away until the next absence. When the window was last left is kept in a file
//! beside loom's state, so a start the next morning knows.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, EventEmitter};
use loom_core::window::conn;
use serde_json::{Value, json};

/// Away this long, the user is told what happened meanwhile.
const AWAY: Duration = Duration::from_secs(2 * 3600);
/// How many times the digest is asked before it is given up (a second apart).
const ASKS: usize = 15;

/// A digest with something in it came: the home is worth showing. `at_start`: the one asked
/// for as the window opened (a launch that focused an agent keeps it in view).
pub struct Arrived {
    pub at_start: bool,
}

impl EventEmitter<Arrived> for Digest {}

pub struct Digest {
    /// The window's app id (where `left` is kept).
    app_id: String,
    /// When the window was last left (Unix seconds); None while it is in front.
    left: Option<u64>,
    /// What loomd said, until dismissed: how long the user was away, and its projects.
    pub shown: Option<(u64, Vec<Value>)>,
    /// Where you left off: the agents Open came back with after a start, each with the start
    /// of its last reply, and the one that was in view; until dismissed (not kept: the next
    /// start brings it again).
    pub left_off: Option<LeftOff>,
}

pub struct LeftOff {
    pub agents: Vec<(u32, String)>,
    pub in_view: Option<u32>,
}

/// Where the window keeps when it was last left (a test instance's apart).
fn path(app_id: &str) -> PathBuf {
    loom_core::state::dir().join(match loom_core::state::suffix(app_id) {
        None => "gpui-left".to_owned(),
        Some(suffix) => format!("gpui-left-{suffix}"),
    })
}


/// The window is left now: kept for the next start (blocking; a few bytes).
pub fn save_left(app_id: &str) {
    if let Err(err) = std::fs::write(path(app_id), loom_core::state::now().to_string()) {
        loom_core::log::debug!("digest", "{}: {err}", path(app_id).display());
    }
}

/// How long the user was away, in a word or two ("6 h", "3 days").
pub fn away_for(seconds: u64) -> String {
    match seconds / 3600 {
        hours if hours < 48 => format!("{hours} h"),
        hours => format!("{} days", hours / 24),
    }
}

impl Digest {
    /// Made as the window opens: when it was last left, as kept (the user is back now).
    pub fn new(app_id: &str, cx: &mut Context<Self>) -> Digest {
        let left = std::fs::read_to_string(path(app_id)).ok().and_then(|t| t.trim().parse().ok());
        let mut digest = Digest { app_id: app_id.to_owned(), left, shown: None, left_off: None };
        digest.came_back(true, cx);
        digest
    }

    /// The window went to the back: when, kept. Written here, not on a thread: a few bytes,
    /// and a write left to a thread could land after came_back's remove.
    pub fn left(&mut self, app_id: String, _cx: &mut Context<Self>) {
        self.left = Some(loom_core::state::now());
        save_left(&app_id);
    }

    /// The window is in front again: after `AWAY` or more, loomd is asked what happened since.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.came_back(false, cx);
    }

    fn came_back(&mut self, at_start: bool, cx: &mut Context<Self>) {
        let Some(left) = self.left.take() else { return };
        // The kept time goes: a crash later must not count the time since as away. (Here, not
        // on a thread: it must not land after a later save.)
        let kept = path(&self.app_id);
        if let Err(err) = std::fs::remove_file(&kept)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            loom_core::log::debug!("digest", "{}: {err}", kept.display());
        }
        let away = loom_core::state::now().saturating_sub(left);
        if away < AWAY.as_secs() {
            return;
        }
        let since = json!({ "since": loom_core::api::time(left as i64) });
        cx.spawn(async move |this, cx| {
            // (at start, loomd may not answer yet: asked again each second, a while; an older
            // loomd has no digest: nothing shown)
            let mut said = Value::Null;
            for _ in 0..ASKS {
                let (done, answer) = async_channel::bounded(1);
                conn::command_result("loom window", "digest", since.clone(), move |result| {
                    let _ = done.try_send(result.ok());
                });
                if let Ok(Some(answered)) = answer.recv().await {
                    said = answered;
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
            let projects = said["projects"].as_array().cloned().unwrap_or_default();
            if projects.is_empty() {
                return;
            }
            this.update(cx, |d, cx| {
                d.shown = Some((away, projects));
                cx.emit(Arrived { at_start });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Open came back with `agents` (each with its last reply) after a start.
    pub fn left_off(&mut self, agents: Vec<(u32, String)>, in_view: Option<u32>, cx: &mut Context<Self>) {
        self.left_off = (!agents.is_empty()).then_some(LeftOff { agents, in_view });
        cx.notify();
    }

    /// The agent that was in view is back: the card no longer points at it.
    pub fn forget_in_view(&mut self, cx: &mut Context<Self>) {
        if let Some(left) = &mut self.left_off {
            left.in_view = None;
            cx.notify();
        }
    }

    pub fn dismiss_left_off(&mut self, cx: &mut Context<Self>) {
        self.left_off = None;
        cx.notify();
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.shown = None;
        cx.notify();
    }
}

/// How a line of the digest reads: its state, as a colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Plain,
    Waiting,
    Failed,
}

/// What an agent did, as a few lines: its turns and files, its todo steps done, its runs, its
/// failures, its questions waiting.
pub fn agent_lines(a: &Value) -> Vec<(String, Tone)> {
    let count = |key: &str| a[key].as_u64().unwrap_or(0);
    let texts = |key: &str| a[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut lines = Vec::new();
    let (turns, files) = (count("turns"), count("files"));
    if turns > 0 {
        let mut line = plural(turns, "turn", "turns");
        if files > 0 {
            let named = texts("named");
            let more = files.saturating_sub(named.len() as u64);
            line.push_str(&format!(" · {} changed: {}{}", plural(files, "file", "files"), named.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }));
        }
        lines.push((line, Tone::Plain));
    }
    let done = texts("done");
    if !done.is_empty() {
        lines.push((format!("Done: {}", done.join(" · ")), Tone::Plain));
    }
    for run in a["runs"].as_array().into_iter().flatten() {
        let failed = run["failed"] == true;
        lines.push((run["outcome"].as_str().unwrap_or_default().to_owned(), if failed { Tone::Failed } else { Tone::Plain }));
    }
    let failures = count("failures");
    if failures > 0 {
        let why = a["failed"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        let times = if failures == 1 { String::new() } else { format!(" {failures} times, last") };
        lines.push((format!("Failed{times}: {why}"), Tone::Failed));
    }
    let waiting = texts("waiting");
    if !waiting.is_empty() {
        lines.push((format!("Waits for you: {}", waiting.join(" · ")), Tone::Waiting));
    }
    lines
}

/// A project's commits as one line ("3 commits: subject · subject · subject"); None with none.
pub fn commits_line(project: &Value) -> Option<String> {
    let commits = project["commits"].as_array().filter(|c| !c.is_empty())?;
    let subjects: Vec<&str> = commits.iter().take(3).filter_map(|c| c["subject"].as_str()).collect();
    let more = if commits.len() > 3 { format!(" and {} more", commits.len() - 3) } else { String::new() };
    Some(format!("{} {}: {}{more}", commits.len(), if commits.len() == 1 { "commit" } else { "commits" }, subjects.join(" · ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_reads_as_a_few_lines_coloured_by_state() {
        let a = json!({ "turns": 3, "files": 5, "named": ["a.rs", "b.rs", "c.rs"], "failures": 2, "failed": "rate\nlimited", "done": ["Parse", "Test"], "runs": [{ "outcome": "Unattended run done: 3 turns", "failed": false }], "waiting": ["Run cargo test?"] });
        assert_eq!(
            agent_lines(&a),
            vec![
                ("3 turns · 5 files changed: a.rs, b.rs, c.rs and 2 more".to_owned(), Tone::Plain),
                ("Done: Parse · Test".to_owned(), Tone::Plain),
                ("Unattended run done: 3 turns".to_owned(), Tone::Plain),
                ("Failed 2 times, last: rate limited".to_owned(), Tone::Failed),
                ("Waits for you: Run cargo test?".to_owned(), Tone::Waiting),
            ]
        );
        let quiet = json!({ "turns": 1, "files": 0, "named": [], "failures": 1, "failed": "gone", "done": [], "runs": [], "waiting": [] });
        assert_eq!(agent_lines(&quiet), vec![("1 turn".to_owned(), Tone::Plain), ("Failed: gone".to_owned(), Tone::Failed)]);
    }

    #[test]
    fn commits_read_as_one_line() {
        let commits = |n: usize| json!({ "commits": (0..n).map(|i| json!({ "hash": format!("{i}"), "subject": format!("s{i}") })).collect::<Vec<_>>() });
        assert_eq!(commits_line(&commits(0)), None);
        assert_eq!(commits_line(&commits(1)).as_deref(), Some("1 commit: s0"));
        assert_eq!(commits_line(&commits(5)).as_deref(), Some("5 commits: s0 · s1 · s2 and 2 more"));
    }

    #[test]
    fn away_reads_in_hours_then_days() {
        assert_eq!(away_for(6 * 3600 + 59), "6 h");
        assert_eq!(away_for(50 * 3600), "2 days");
    }
}
