//! An agent's todo: where it is in its work, for the user (and other agents) to see without
//! reading its conversation. The agent keeps it with its loom tools (`loom_todo_set`,
//! `loom_todo_step`); it is published as `todo/<agent>` and kept per conversation in
//! `todos/<session>.json` under loom's state folder, so a resumed conversation has it back.
//!
//! The document: `{goal, now, blocked, steps: [{title, status, note, eta, who, job, started,
//! steps: [...]}]}`, a step's own steps one level deep; a status is one of `STATUSES`. `eta`
//! is how long the step takes ("~10 min"), `who` whose time it takes (agent or user), `job`
//! the tray job it waits on (its progress shown), `started` when a doing step began (unix
//! seconds, kept by loom).

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const STATUSES: [&str; 5] = ["todo", "doing", "done", "blocked", "skipped"];
const MAX_STEPS: usize = 40;
const MAX_TEXT: usize = 300;
/// A todo untouched this long goes at start (its conversation is most likely over).
const KEPT: Duration = Duration::from_secs(30 * 86_400);

static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

thread_local! {
    /// Agents whose todo was set before their conversation had an id (so kept in memory only):
    /// saved under the conversation's id as soon as it has one, instead of being lost.
    static UNSAVED: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
}

/// The folder for `app_id` (a test instance keeps its own), set once at start.
pub fn init(app_id: &str) {
    let name = crate::state::suffix(app_id).map_or("todos".to_owned(), |s| format!("todos-{s}"));
    let dir = crate::state::dir().join(name);
    prune(&dir, KEPT);
    let _ = DIR.set(dir);
}

/// The todos in `dir` not written for `age`, deleted.
fn prune(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > age));
        if old && entry.path().extension().is_some_and(|e| e == "json") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn file(session: &str) -> Option<PathBuf> {
    // A session id names a file: nothing that could leave the folder.
    let safe = !session.is_empty() && session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| DIR.get().map(|dir| dir.join(format!("{session}.json")))).flatten()
}

/// The resource agent `id`'s todo is published as.
pub fn resource(id: u32) -> String {
    format!("todo/{id}")
}

/// Agent `id`'s todo as published (Null: it has none).
pub fn get(id: u32) -> Value {
    crate::api::hub().store(&resource(id)).get("todo").map_or(Value::Null, |mut v| {
        v.as_object_mut().map(|o| o.remove("id"));
        v
    })
}

fn publish(id: u32, doc: &Value) {
    let store = crate::api::hub().store(&resource(id));
    match doc {
        Value::Null => store.set(Vec::new()),
        doc => {
            let mut item = doc.clone();
            item["id"] = json!("todo");
            store.set(vec![item]);
        }
    }
}

/// Agent `id`'s conversation is now `session`: its todo (that conversation's, if it kept one)
/// published.
/// A todo set before the conversation had an id is kept: saved under the id it now has (a
/// conversation started afresh, as /clear does, starts with no todo).
pub fn show(id: u32, session: Option<&str>) {
    let doc = session.and_then(file).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|d| normalize(&d).ok());
    if doc.is_none() && session.is_some() && UNSAVED.with_borrow_mut(|u| u.remove(&id)) {
        let kept = get(id);
        if !kept.is_null() && save(session, &kept).is_ok() {
            return publish(id, &kept);
        }
    }
    publish(id, &doc.unwrap_or(Value::Null));
}

/// What `save` did for agent `id`: a todo without a conversation yet is remembered to save later.
fn mark_saved(id: u32, session: Option<&str>) {
    UNSAVED.with_borrow_mut(|u| if session.and_then(file).is_some() { u.remove(&id) } else { u.insert(id) });
}

/// A new todo for agent `id` (its whole document, checked), kept for `session`.
pub fn set(id: u32, session: Option<&str>, doc: &Value) -> Result<Value, String> {
    let mut doc = normalize(doc)?;
    stamp(&get(id), &mut doc);
    save(session, &doc)?;
    mark_saved(id, session);
    note_done(id, &get(id), &doc);
    publish(id, &doc);
    Ok(doc)
}

/// One step of agent `id`'s todo changed: `at` is its place, from 1 (`2.1`: step 2's first);
/// `changes` may give its `status`, `note`, `eta`, `who` and `job`, and the todo's `now`.
pub fn step(id: u32, session: Option<&str>, at: &str, changes: &Value) -> Result<Value, String> {
    let status = changes["status"].as_str();
    let mut doc = get(id);
    if doc.is_null() {
        return Err("you have no todo yet: start one with loom_todo_set".into());
    }
    if let Some(s) = status.filter(|s| !STATUSES.contains(s)) {
        return Err(format!("status {s}: one of {}", STATUSES.join(", ")));
    }
    let places: Vec<usize> = at.split('.').map(|n| n.trim().parse::<usize>().ok().filter(|&n| n > 0)).collect::<Option<_>>().filter(|p: &Vec<usize>| (1..=2).contains(&p.len())).ok_or_else(|| format!("step {at}: its place, such as 2 or 2.1"))?;
    let mut target = &mut doc["steps"];
    for (depth, &n) in places.iter().enumerate() {
        let list = target.as_array_mut().filter(|l| n <= l.len()).ok_or_else(|| format!("no step {at}"))?;
        target = &mut list[n - 1];
        if depth + 1 < places.len() {
            target = &mut target["steps"];
        }
    }
    if let Some(s) = status {
        target["status"] = json!(s);
    }
    for field in ["note", "eta", "who", "job"] {
        if let Some(text) = changes[field].as_str() {
            target[field] = json!(clip(text));
        }
    }
    if let Some(n) = changes["now"].as_str() {
        doc["now"] = json!(clip(n));
    }
    let mut doc = normalize(&doc)?;
    stamp(&get(id), &mut doc);
    save(session, &doc)?;
    mark_saved(id, session);
    note_done(id, &get(id), &doc);
    publish(id, &doc);
    Ok(doc)
}

/// Each doing step's start: kept from `before` when the step (by its title) was doing there
/// already, else now; the other steps have none.
fn stamp(before: &Value, after: &mut Value) {
    fn walk(before: &Value, after: &mut Value, now: u64) {
        for s in after.as_array_mut().into_iter().flatten() {
            let was = before.as_array().and_then(|l| l.iter().find(|b| b["title"] == s["title"]));
            s["started"] = match was.filter(|b| b["status"] == "doing").and_then(|b| b["started"].as_u64()) {
                _ if s["status"] != "doing" => Value::Null,
                Some(at) => json!(at),
                None => json!(now),
            };
            walk(was.map_or(&Value::Null, |b| &b["steps"]), &mut s["steps"], now);
        }
    }
    walk(&before["steps"], &mut after["steps"], crate::state::now());
}

/// The steps `after` has done that `before` hadn't, noted for the digest.
fn note_done(id: u32, before: &Value, after: &Value) {
    for title in crate::digest::steps_done(before, after) {
        crate::digest::note(id, crate::digest::Noted::StepDone(title));
    }
}

fn save(session: Option<&str>, doc: &Value) -> Result<(), String> {
    // shortcut: no session yet (before the first turn) keeps it in memory only.
    let Some(path) = session.and_then(file) else { return Ok(()) };
    std::fs::create_dir_all(path.parent().expect("in the todos folder")).map_err(|e| e.to_string())?;
    std::fs::write(&path, serde_json::to_string_pretty(doc).expect("json")).map_err(|e| format!("{}: {e}", path.display()))
}

fn clip(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TEXT) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// The document checked and in its one shape: every field there, texts on one line and
/// clipped, steps one level deep.
pub fn normalize(doc: &Value) -> Result<Value, String> {
    let text = |v: &Value, field: &str| -> Result<String, String> {
        match &v[field] {
            Value::Null => Ok(String::new()),
            Value::String(s) => Ok(clip(s)),
            _ => Err(format!("{field}: a string")),
        }
    };
    fn steps(list: &Value, depth: usize, text: &dyn Fn(&Value, &str) -> Result<String, String>) -> Result<Vec<Value>, String> {
        let list = match list {
            Value::Null => return Ok(Vec::new()),
            Value::Array(l) if l.len() <= MAX_STEPS => l,
            Value::Array(_) => return Err(format!("at most {MAX_STEPS} steps")),
            _ => return Err("steps: a list".into()),
        };
        list.iter()
            .map(|s| {
                let s = if s.is_string() { json!({ "title": s }) } else { s.clone() };
                let title = text(&s, "title")?;
                if title.is_empty() {
                    return Err("each step needs a title".into());
                }
                let status = s["status"].as_str().unwrap_or("todo");
                if !STATUSES.contains(&status) {
                    return Err(format!("status {status}: one of {}", STATUSES.join(", ")));
                }
                let who = s["who"].as_str().unwrap_or_default();
                if !["", "agent", "user"].contains(&who) {
                    return Err(format!("who {who}: agent or user"));
                }
                let inner = if depth == 0 { steps(&s["steps"], 1, text)? } else if s["steps"].as_array().is_some_and(|l| !l.is_empty()) { return Err("steps go one level deep".into()) } else { Vec::new() };
                Ok(json!({ "title": title, "status": status, "note": text(&s, "note")?, "eta": text(&s, "eta")?, "who": who, "job": text(&s, "job")?, "started": s["started"].as_u64(), "steps": inner }))
            })
            .collect()
    }
    if !doc.is_object() {
        return Err("the todo: an object {goal, now, blocked, steps}".into());
    }
    Ok(json!({ "goal": text(doc, "goal")?, "now": text(doc, "now")?, "blocked": text(doc, "blocked")?, "steps": steps(&doc["steps"], 0, &text)? }))
}

/// How far a todo is: (steps done or skipped, all steps), its own steps counted, not theirs.
pub fn progress(doc: &Value) -> (usize, usize) {
    let steps = doc["steps"].as_array().map(Vec::as_slice).unwrap_or_default();
    (steps.iter().filter(|s| matches!(s["status"].as_str(), Some("done" | "skipped"))).count(), steps.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_todo_is_checked_and_given_its_one_shape() {
        let doc = normalize(&json!({ "goal": "Ship\nit", "steps": ["Read", { "title": "Draw", "status": "doing", "steps": [{ "title": "Rows", "status": "done" }] }] })).unwrap();
        assert_eq!(doc["goal"], "Ship it");
        assert_eq!(doc["now"], "");
        assert_eq!(doc["steps"][0], json!({ "title": "Read", "status": "todo", "note": "", "eta": "", "who": "", "job": "", "started": null, "steps": [] }));
        assert!(normalize(&json!({ "steps": [{ "title": "x", "who": "nobody" }] })).is_err());
        assert_eq!(doc["steps"][1]["steps"][0]["status"], "done");
        assert_eq!(progress(&doc), (0, 2));
        assert!(normalize(&json!({ "steps": [{ "title": "x", "status": "maybe" }] })).is_err());
        assert!(normalize(&json!({ "steps": [{ "title": "" }] })).is_err());
        assert!(normalize(&json!({ "steps": [{ "title": "a", "steps": [{ "title": "b", "steps": ["c"] }] }] })).is_err());
        assert!(normalize(&json!("just text")).is_err());
    }

    #[test]
    fn a_step_is_marked_by_its_place() {
        let id = 999_001;
        set(id, None, &json!({ "steps": ["One", { "title": "Two", "steps": ["Two a"] }] })).unwrap();
        step(id, None, "2.1", &json!({ "status": "done", "note": "c1a2b3", "now": "On two" })).unwrap();
        step(id, None, "1", &json!({ "status": "skipped" })).unwrap();
        let doc = get(id);
        assert_eq!(doc["steps"][1]["steps"][0]["note"], "c1a2b3");
        assert_eq!(doc["now"], "On two");
        assert_eq!(progress(&doc), (1, 2));
        assert!(step(id, None, "3", &json!({ "status": "done" })).is_err());
        assert!(step(id, None, "1.1", &json!({ "status": "done" })).is_err());
        assert!(step(id, None, "0", &json!({})).is_err());
        assert!(step(id, None, "1", &json!({ "status": "later" })).is_err());
    }

    #[test]
    fn a_doing_step_keeps_when_it_started() {
        let id = 999_003;
        set(id, None, &json!({ "steps": [{ "title": "Build", "eta": "~10 min", "who": "agent", "job": "build" }, "Ship"] })).unwrap();
        assert!(get(id)["steps"][0]["started"].is_null());
        step(id, None, "1", &json!({ "status": "doing" })).unwrap();
        let started = get(id)["steps"][0]["started"].as_u64().expect("stamped");
        assert_eq!(get(id)["steps"][0]["eta"], "~10 min");
        // Set again (the plan changed): still the same start; done, none.
        set(id, None, &json!({ "steps": [{ "title": "Build", "status": "doing" }, "Ship"] })).unwrap();
        assert_eq!(get(id)["steps"][0]["started"].as_u64(), Some(started));
        step(id, None, "1", &json!({ "status": "done", "who": "user" })).unwrap();
        assert!(get(id)["steps"][0]["started"].is_null());
        assert_eq!(get(id)["steps"][0]["who"], "user");
        assert!(step(id, None, "2", &json!({ "who": "robot" })).is_err());
    }

    #[test]
    fn a_todo_set_before_the_first_reply_is_kept_once_the_conversation_has_an_id() {
        init("dev.shirvani.LoomTodoTest");
        let id = 999_002;
        let (first, fresh) = (format!("t{}", crate::rt::uuid()), format!("t{}", crate::rt::uuid()));
        set(id, None, &json!({ "goal": "Ship", "steps": ["One"] })).unwrap();
        show(id, Some(&first));
        assert_eq!(get(id)["goal"], "Ship", "not wiped when the conversation gets its id");
        assert!(file(&first).unwrap().is_file(), "and saved under that id");
        show(id, Some(&fresh));
        assert!(get(id).is_null(), "a fresh conversation (/clear) starts with no todo");
        show(id, Some(&first));
        assert_eq!(get(id)["goal"], "Ship", "back with its conversation");
        let _ = std::fs::remove_file(file(&first).unwrap());
    }

    #[test]
    fn only_a_plain_session_id_names_a_file() {
        init("dev.shirvani.LoomTodoTest");
        assert!(file("4f1c-9a").is_some());
        assert!(file("../x").is_none() && file("").is_none() && file("a/b").is_none());
    }

    #[test]
    fn old_todos_go() {
        let dir = std::env::temp_dir().join(format!("loom-todos-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("old.json"), dir.join("new.json"));
        std::fs::write(&old, "{}").unwrap();
        std::fs::write(&new, "{}").unwrap();
        let month_ago = std::time::SystemTime::now() - Duration::from_secs(31 * 86_400);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(month_ago).unwrap();
        prune(&dir, KEPT);
        assert!(!old.exists() && new.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
