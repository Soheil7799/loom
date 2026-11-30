//! What the agents working on one project are doing, for each other: the files each edited
//! (its edit tools' diffs, and the shell writes git found), kept a while in loomd's memory.
//! Each agent hears what is new since it last heard, once per message it is sent (a
//! UserPromptSubmit hook's additionalContext), and is told before it edits a file another
//! agent of its project edited lately (PreToolUse). Only agents open in loomd count; nothing
//! is written to disk, and an agent alone on its project hears nothing.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agent::Agent;

/// The edits kept, all projects together (the oldest go first).
const KEPT: usize = 500;
/// How long another agent's edit of a file makes editing it worth a word.
const LATELY: Duration = Duration::from_secs(30 * 60);
/// Other agents named in one message's word (the rest counted).
const MAX_AGENTS: usize = 5;
/// Files named per agent (the rest counted).
const MAX_FILES: usize = 4;

struct Edit {
    seq: u64,
    agent: u32,
    project: PathBuf,
    /// In its repository's folder (the same path in a worktree and in the checkout).
    file: PathBuf,
    at: Instant,
}

thread_local! {
    static AGENTS: RefCell<HashMap<u32, Weak<Agent>>> = RefCell::default();
    static EDITS: RefCell<VecDeque<Edit>> = RefCell::default();
    /// Each agent's last edit heard of (its seq).
    static HEARD: RefCell<HashMap<u32, u64>> = RefCell::default();
    static SEQ: Cell<u64> = const { Cell::new(0) };
}

/// `agent` counts from now: it hears of edits made after this, not before.
pub fn join(agent: &Rc<Agent>) {
    let live: Vec<u32> = AGENTS.with_borrow_mut(|all| {
        all.retain(|_, a| a.strong_count() > 0);
        all.insert(agent.id, Rc::downgrade(agent));
        all.keys().copied().collect()
    });
    HEARD.with_borrow_mut(|heard| {
        heard.retain(|id, _| live.contains(id));
        heard.insert(agent.id, SEQ.get());
    });
}

/// `file` as the agents of a project share it: in its repository (or worktree) folder, so
/// the same file has the same name whichever folder of it an agent works in.
fn shared(agent: &Agent, file: &Path) -> PathBuf {
    let file = if file.is_absolute() { file.to_owned() } else { agent.cwd.join(file) };
    file.strip_prefix(crate::trust::root(&agent.cwd)).map_or(file.clone(), Path::to_path_buf)
}

/// `agent` wrote `file` (an absolute path, or one in its folder).
pub fn edited(agent: &Agent, file: &Path) {
    let file = shared(agent, file);
    let seq = SEQ.get() + 1;
    SEQ.set(seq);
    EDITS.with_borrow_mut(|edits| {
        edits.push_back(Edit { seq, agent: agent.id, project: agent.project.clone(), file, at: Instant::now() });
        while edits.len() > KEPT {
            edits.pop_front();
        }
    });
}

fn alive(id: u32) -> Option<Rc<Agent>> {
    AGENTS.with_borrow(|all| all.get(&id).and_then(Weak::upgrade))
}

/// `text` on one line (what other agents wrote goes into an agent's context as loom's words).
fn line(text: &str) -> String {
    // (its quotes made single: the text is quoted where it goes, and stays inside them)
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'");
    // (a title or step, not a message: at most 80 characters)
    if one.chars().count() > 80 { format!("{}…", one.chars().take(79).collect::<String>()) } else { one }
}

/// What `agent` is at, in a few words: its status, and its todo's step (or goal) if it keeps
/// one ("working, step 2/4: retry on 401").
fn doing(agent: &Agent) -> String {
    let status = agent.status().css();
    let todo = crate::todo::get(agent.id);
    let (done, all) = crate::todo::progress(&todo);
    let now = todo["now"].as_str().filter(|s| !s.is_empty()).or_else(|| todo["goal"].as_str().filter(|s| !s.is_empty()));
    match now {
        // (its own words, quoted: an agent's, not loom's)
        Some(now) if all > 0 => format!("{status}, step {}/{all}: \"{}\"", (done + 1).min(all), line(now)),
        Some(now) => format!("{status}: \"{}\"", line(now)),
        None => status.to_owned(),
    }
}

/// Where `other` works, said when it isn't `agent`'s folder ("in its worktree, branch fix").
fn where_else(agent: &Agent, other: &Agent) -> String {
    if other.cwd == agent.cwd {
        return String::new();
    }
    match crate::worktrees::made_from(&other.cwd).and(other.cwd.file_name()) {
        Some(branch) => format!(" (in its worktree {})", branch.to_string_lossy()),
        None => format!(" (in {})", other.cwd.display()),
    }
}

/// What the other agents of `agent`'s project edited since it last heard, as a few lines for
/// its context; none when nothing is new. It has heard it after this.
pub fn news(id: u32) -> Option<String> {
    let agent = alive(id)?;
    let since = HEARD.with_borrow(|h| h.get(&id).copied().unwrap_or(0));
    HEARD.with_borrow_mut(|h| h.insert(id, SEQ.get()));
    // Each other agent's files, in the order it first edited them since.
    let mut by: Vec<(u32, Vec<PathBuf>)> = Vec::new();
    EDITS.with_borrow(|edits| {
        for e in edits.iter().filter(|e| e.seq > since && e.agent != id && e.project == agent.project) {
            match by.iter_mut().find(|(a, _)| *a == e.agent) {
                Some((_, files)) if !files.contains(&e.file) => files.push(e.file.clone()),
                Some(_) => {}
                None => by.push((e.agent, vec![e.file.clone()])),
            }
        }
    });
    let lines: Vec<String> = by
        .iter()
        .filter_map(|(other, files)| {
            let other = alive(*other)?;
            let mut named: Vec<String> = files.iter().take(MAX_FILES).map(|f| line(&f.display().to_string())).collect();
            if files.len() > MAX_FILES {
                named.push(format!("{} more", files.len() - MAX_FILES));
            }
            Some(format!("- \"{}\" ({}){} edited {}", line(&other.title()), doing(&other), where_else(&agent, &other), named.join(", ")))
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    let more = lines.len().saturating_sub(MAX_AGENTS);
    let mut text = String::from("[loom] Other agents on this project changed files since your last message:\n");
    text.push_str(&lines[..lines.len().min(MAX_AGENTS)].join("\n"));
    if more > 0 {
        text.push_str(&format!("\n- and {more} more agents"));
    }
    // (a paragraph of its own: a markdown list would take it in)
    text.push_str("\n\nBefore editing one of those files, read it again; loom_todo with an agent's title shows where it is.");
    Some(text)
}

/// A word for `id` about to edit `file`: another agent of its project edited it lately.
pub fn overlap(id: u32, file: &Path) -> Option<String> {
    let agent = alive(id)?;
    let file = shared(&agent, file);
    let (other, at) = EDITS.with_borrow(|edits| edits.iter().rev().filter(|e| e.agent != id && e.project == agent.project && e.file == file && e.at.elapsed() < LATELY).find_map(|e| Some((alive(e.agent)?, e.at))))?;
    let minutes = at.elapsed().as_secs() / 60;
    let when = if minutes == 0 { "just now".to_owned() } else { format!("{minutes} min ago") };
    Some(format!(
        "[loom] Agent \"{}\" ({}){} edited {} {when}. If it is still working on it, check with loom_todo (agent: \"{}\") before changing the same lines; read the file again first.",
        line(&other.title()),
        doing(&other),
        where_else(&agent, &other),
        line(&file.display().to_string()),
        line(&other.title())
    ))
}

/// Who is on what, for people: each project with two agents or more open, the files its
/// agents edited lately (newest first, a file once per agent, a few per agent), as
/// `{projects: [{project_id, edits: [{agent, title, file, minutes}]}]}`.
pub fn recent() -> Value {
    let live: Vec<Rc<Agent>> = AGENTS.with_borrow(|all| all.values().filter_map(Weak::upgrade).collect());
    let mut projects: Vec<(PathBuf, Vec<Value>)> = Vec::new();
    EDITS.with_borrow(|edits| {
        for e in edits.iter().rev().filter(|e| e.at.elapsed() < LATELY) {
            let Some(agent) = live.iter().find(|a| a.id == e.agent) else { continue };
            if live.iter().filter(|a| a.project == e.project).count() < 2 {
                continue;
            }
            let at = match projects.iter().position(|(p, _)| *p == e.project) {
                Some(at) => at,
                None => {
                    projects.push((e.project.clone(), Vec::new()));
                    projects.len() - 1
                }
            };
            let list = &mut projects[at].1;
            let (id, file) = (json!(e.agent.to_string()), json!(e.file.display().to_string()));
            let mine = list.iter().filter(|v| v["agent"] == id).count();
            if mine >= MAX_FILES || list.iter().any(|v| v["agent"] == id && v["file"] == file) {
                continue;
            }
            list.push(json!({ "agent": id, "title": agent.title(), "file": file, "minutes": e.at.elapsed().as_secs() / 60 }));
        }
    });
    json!({ "projects": projects.into_iter().map(|(p, edits)| json!({ "project_id": p.to_string_lossy(), "edits": edits })).collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: u32, project: &Path, title: &str) -> Rc<Agent> {
        let mut saved = crate::state::Saved::new(project.to_owned());
        saved.title = title.to_owned();
        Agent::new(id, saved, project.to_owned(), crate::jobs::Jobs::new(project.to_owned()).0)
    }

    #[test]
    fn agents_of_a_project_hear_what_the_others_edited_once() {
        let (p, q) = (Path::new("/nonexistent/loom-aware/p"), Path::new("/nonexistent/loom-aware/q"));
        let (a, b, c) = (agent(9_101, p, "auth"), agent(9_102, p, "docs"), agent(9_103, q, "elsewhere"));
        assert_eq!(news(a.id), None, "nothing yet");
        edited(&b, &p.join("src/api.rs"));
        edited(&b, &p.join("src/api.rs"));
        edited(&c, &q.join("src/api.rs"));
        let said = news(a.id).unwrap();
        assert!(said.contains("\"docs\" (") && said.contains(") edited src/api.rs\n"), "named once: {said}");
        assert!(!said.contains("elsewhere"), "another project's agent: {said}");
        assert_eq!(news(a.id), None, "heard once");
        assert_eq!(news(b.id), None, "its own edits");
        assert!(overlap(a.id, &p.join("src/api.rs")).unwrap().contains("\"docs\""));
        assert_eq!(overlap(a.id, &p.join("src/other.rs")), None);
        assert_eq!(overlap(b.id, &p.join("src/api.rs")), None, "its own edit");
        drop(b);
        assert_eq!(overlap(a.id, &p.join("src/api.rs")), None, "a closed agent's edits don't count");
    }

    #[test]
    fn people_see_who_edits_what_on_projects_with_two_agents() {
        let (p, q) = (Path::new("/nonexistent/loom-recent/p"), Path::new("/nonexistent/loom-recent/q"));
        let (a, b, alone) = (agent(9_201, p, "auth"), agent(9_202, p, "docs"), agent(9_203, q, "alone"));
        edited(&a, &p.join("src/api.rs"));
        edited(&b, &p.join("README.md"));
        edited(&a, &p.join("src/api.rs"));
        edited(&alone, &q.join("src/lib.rs"));
        let said = recent();
        let projects = said["projects"].as_array().unwrap();
        let mine: Vec<&Value> = projects.iter().filter(|p| p["project_id"].as_str().is_some_and(|id| id.contains("loom-recent"))).collect();
        assert_eq!(mine.len(), 1, "the project with one agent stays out: {said}");
        let edits = mine[0]["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 2, "a file once per agent: {said}");
        assert_eq!((edits[0]["title"].as_str(), edits[0]["file"].as_str(), edits[0]["minutes"].as_u64()), (Some("auth"), Some("src/api.rs"), Some(0)));
        assert_eq!(edits[1]["agent"], "9202");
        drop(b);
        assert!(recent()["projects"].as_array().unwrap().iter().all(|p| !p["project_id"].as_str().unwrap().contains("loom-recent")), "one agent left on it");
    }
}
