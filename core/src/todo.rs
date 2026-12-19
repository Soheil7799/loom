//! An agent's todo: where it is in its work, for the user (and other agents) to see without
//! reading its conversation. The agent keeps it with its loom tools (`loom_todo_set`,
//! `loom_todo_step`); it is published as `todo/<agent>` and kept per conversation in
//! `todos/<session>.json` under loom's state folder, so a resumed conversation has it back.
//!
//! The document: `{goal, now, blocked, steps: [{title, status, note, eta, who, job, started,
//! steps: [...]}]}`, a step's own steps one level deep; a status is one of `STATUSES`. `eta`
//! is how long the step takes ("~10 min"), `who` whose time it takes (agent or user), `job`
//! the tray job it waits on (its progress shown), `started` when a doing step began (unix
//! seconds, kept by loom), `evidence` what shows it done: `{numbers: {label: value},
//! images: [file name]}`, the pictures copied into the todos' folder (an agent's /tmp files
//! vanish).

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const STATUSES: [&str; 5] = ["todo", "doing", "done", "blocked", "skipped"];
const MAX_STEPS: usize = 40;
const MAX_TEXT: usize = 300;
/// Evidence kept per step: labelled numbers, and pictures (each at most `MAX_IMAGE_BYTES`).
const MAX_NUMBERS: usize = 8;
const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: u64 = 4 << 20;
const IMAGE_KINDS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];
/// A todo untouched this long goes at start (its conversation is most likely over); a picture
/// goes once no todo kept refers to it.
const KEPT: Duration = Duration::from_secs(30 * 86_400);

static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

thread_local! {
    /// Agents whose todo was set before their conversation had an id (so kept in memory only):
    /// saved under the conversation's id as soon as it has one, instead of being lost.
    static UNSAVED: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
}

/// The folder for `app_id` (a test instance keeps its own), set once at start.
pub fn init(app_id: &str) {
    let dir = folder(app_id);
    // The user's alone (made so by write_private; an older loom made it readable by all).
    use std::os::unix::fs::PermissionsExt;
    if dir.is_dir() {
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    prune(&dir, KEPT);
    let _ = DIR.set(dir);
}

/// Where `app_id`'s todos and their pictures are kept (a window finds the pictures there).
pub fn folder(app_id: &str) -> PathBuf {
    crate::state::dir().join(crate::state::suffix(app_id).map_or("todos".to_owned(), |s| format!("todos-{s}")))
}

/// The todos in `dir` not written for `age` deleted, then the pictures none of those left
/// refers to.
fn prune(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    for path in paths.iter().filter(|p| p.extension().is_some_and(|e| e == "json")) {
        let old = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > age));
        if old {
            let _ = std::fs::remove_file(path);
        }
    }
    let pictures: Vec<&PathBuf> = paths.iter().filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(image_name)).collect();
    drop_unreferenced(dir, pictures.iter().filter_map(|p| p.file_name()?.to_str()), "");
}

/// The pictures `names` that no todo kept in `dir` (nor `also`, a todo not saved) refers to,
/// deleted.
fn drop_unreferenced<'a>(dir: &Path, names: impl Iterator<Item = &'a str>, also: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    // (a picture's name is a 16-digit hash: found in a todo's text, it is that todo's)
    let todos: Vec<String> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).filter_map(|p| std::fs::read_to_string(p).ok()).collect();
    for name in names.filter(|n| image_name(n)) {
        if !also.contains(name) && !todos.iter().any(|t| t.contains(name)) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
}

fn file(session: &str) -> Option<PathBuf> {
    // A session id names a file: nothing that could leave the folder.
    let safe = !session.is_empty() && session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| DIR.get().map(|dir| dir.join(format!("{session}.json")))).flatten()
}

/// The file a conversation's `kind` list is kept in beside its todo (`<session>.<kind>.json`:
/// lists.rs).
pub(crate) fn file_beside(session: &str, kind: &str) -> Option<PathBuf> {
    file(session).map(|f| f.with_extension(format!("{kind}.json")))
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
    crate::lists::show(id, session);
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
    note_done(id, session, &get(id), &doc);
    publish(id, &doc);
    Ok(doc)
}

/// One step of agent `id`'s todo changed: `at` is its place, from 1 (`2.1`: step 2's first);
/// `changes` may give its `status`, `note`, `eta`, `who` and `job`, and the todo's `now`.
/// `changes.evidence` adds to the step's: its numbers by label (the newest `MAX_NUMBERS`
/// kept), its pictures (absolute paths, or relative to `cwd`; in it or the temporary folder)
/// copied into loom's folder, the newest `MAX_IMAGES` kept and the ones that go deleted.
pub fn step(id: u32, session: Option<&str>, at: &str, changes: &Value, cwd: &Path) -> Result<Value, String> {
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
    let evidence = &changes["evidence"];
    if let Some(numbers) = evidence["numbers"].as_object() {
        let mut kept = target["evidence"]["numbers"].as_object().cloned().unwrap_or_default();
        for (label, value) in numbers {
            // (given again: the newest, so the last to go)
            kept.remove(label);
            kept.insert(label.clone(), value.clone());
        }
        target["evidence"]["numbers"] = Value::Object(kept);
    }
    // Every picture read and checked before any is kept.
    let given = evidence["images"].as_array().map(Vec::as_slice).unwrap_or_default();
    if given.len() > MAX_IMAGES {
        return Err(format!("at most {MAX_IMAGES} pictures a step"));
    }
    let pictures: Vec<(String, Vec<u8>)> = given
        .iter()
        .map(|p| {
            let path = cwd.join(crate::state::expand(Path::new(p.as_str().ok_or("images: paths")?)));
            let (bytes, kind) = read_image(&path, cwd)?;
            Ok((picture_name(&bytes, kind), bytes))
        })
        .collect::<Result<_, String>>()?;
    let before: Vec<String> = target["evidence"]["images"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let mut images = before.clone();
    for (name, _) in &pictures {
        // (the same picture again: kept once)
        images.retain(|n| n != name);
        images.push(name.clone());
    }
    let images: Vec<String> = images.split_off(images.len().saturating_sub(MAX_IMAGES));
    let gone: Vec<String> = before.into_iter().filter(|n| !images.contains(n)).collect();
    target["evidence"]["images"] = json!(images);
    if let Some(n) = changes["now"].as_str() {
        doc["now"] = json!(clip(n));
    }
    let mut doc = normalize(&doc)?;
    stamp(&get(id), &mut doc);
    let written = keep_pictures(&pictures)?;
    if let Err(err) = save(session, &doc) {
        for name in written {
            let _ = std::fs::remove_file(picture_path(&name));
        }
        return Err(err);
    }
    mark_saved(id, session);
    note_done(id, session, &get(id), &doc);
    publish(id, &doc);
    if let Some(dir) = DIR.get() {
        drop_unreferenced(dir, gone.iter().map(String::as_str), &doc.to_string());
    }
    Ok(doc)
}

/// A picture an agent gave as evidence, read: its bytes and kind. Only a plain file (not a
/// link) in `cwd` or the temporary folder, at most `MAX_IMAGE_BYTES`, a picture by its first
/// bytes: loomd reads it, and nothing else of the user's goes into a todo through it.
fn read_image(path: &Path, cwd: &Path) -> Result<(Vec<u8>, &'static str), String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let shown = path.display();
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("{shown}: not a plain file (a link or a folder)"));
    }
    let real = path.canonicalize().map_err(|e| format!("{shown}: {e}"))?;
    let roots = [cwd.to_path_buf(), std::env::temp_dir(), PathBuf::from("/tmp")];
    if !roots.iter().filter_map(|r| r.canonicalize().ok()).any(|r| real.starts_with(r)) {
        return Err(format!("{shown}: a picture is taken from your folder or the temporary folder"));
    }
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path).map_err(|e| format!("{shown}: {e}"))?;
    let mut bytes = Vec::new();
    // (read up to one byte over: a size the file system gives, /proc's 0, isn't trusted)
    file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("{shown}: {e}"))?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!("{shown} is over {} MB", MAX_IMAGE_BYTES >> 20));
    }
    let kind = picture_kind(&bytes).ok_or_else(|| format!("{shown}: not a png, jpg, webp or gif picture"))?;
    Ok((bytes, kind))
}

/// A picture's kind by its first bytes.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

/// A picture's name as kept: its content's hash (the same picture is kept once).
fn picture_name(bytes: &[u8], kind: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}.{kind}", hasher.finish())
}

fn picture_path(name: &str) -> PathBuf {
    DIR.get().map_or_else(|| PathBuf::from(name), |d| d.join(name))
}

/// The pictures not kept yet written (the user's alone): their names, to take back if the
/// todo can't be saved.
fn keep_pictures(pictures: &[(String, Vec<u8>)]) -> Result<Vec<String>, String> {
    if pictures.is_empty() {
        return Ok(Vec::new());
    }
    DIR.get().ok_or("loom keeps no pictures here")?;
    let mut written: Vec<String> = Vec::new();
    for (name, bytes) in pictures {
        if picture_path(name).is_file() {
            continue;
        }
        if let Err(err) = crate::state::write_private(&picture_path(name), bytes) {
            for name in &written {
                let _ = std::fs::remove_file(picture_path(name));
            }
            return Err(err);
        }
        written.push(name.clone());
    }
    Ok(written)
}

/// A picture's name as kept (`picture_name`): nothing that could leave the folder.
fn image_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, kind)| !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && IMAGE_KINDS.contains(&kind))
}

/// Each doing step's start: kept from `before` when the step (by its title) was doing there
/// already, else now; the other steps have none. A step given no evidence keeps the one it had.
fn stamp(before: &Value, after: &mut Value) {
    fn walk(before: &Value, after: &mut Value, now: u64) {
        for s in after.as_array_mut().into_iter().flatten() {
            let was = before.as_array().and_then(|l| l.iter().find(|b| b["title"] == s["title"]));
            s["started"] = match was.filter(|b| b["status"] == "doing").and_then(|b| b["started"].as_u64()) {
                _ if s["status"] != "doing" => Value::Null,
                Some(at) => json!(at),
                None => json!(now),
            };
            let bare = s["evidence"]["numbers"].as_object().is_none_or(|n| n.is_empty()) && s["evidence"]["images"].as_array().is_none_or(|i| i.is_empty());
            if let Some(kept) = was.map(|b| b["evidence"].clone()).filter(|_| bare) {
                s["evidence"] = kept;
            }
            walk(was.map_or(&Value::Null, |b| &b["steps"]), &mut s["steps"], now);
        }
    }
    walk(&before["steps"], &mut after["steps"], crate::state::now());
}

/// The steps `after` has done that `before` hadn't, noted for the digest.
fn note_done(id: u32, session: Option<&str>, before: &Value, after: &Value) {
    for title in crate::digest::steps_done(before, after) {
        crate::digest::note(id, session, crate::digest::Noted::StepDone(title));
    }
}

fn save(session: Option<&str>, doc: &Value) -> Result<(), String> {
    // shortcut: no session yet (before the first turn) keeps it in memory only.
    let Some(path) = session.and_then(file) else { return Ok(()) };
    crate::state::write_private(&path, serde_json::to_string_pretty(doc).expect("json").as_bytes())
}

pub(crate) fn clip(text: &str) -> String {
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
                let evidence = &s["evidence"];
                let given = evidence["numbers"].as_object().map_or(0, serde_json::Map::len);
                let numbers: serde_json::Map<String, Value> = evidence["numbers"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    // (the newest: the last given)
                    .skip(given.saturating_sub(MAX_NUMBERS))
                    .map(|(label, v)| {
                        let value = match v {
                            Value::String(s) => s.clone(),
                            Value::Array(pair) => pair.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect::<Vec<_>>().join(" → "),
                            v => v.to_string(),
                        };
                        (clip(label), json!(clip(&value)))
                    })
                    .collect();
                let images: Vec<&str> = evidence["images"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|n| image_name(n)).take(MAX_IMAGES).collect();
                let inner = if depth == 0 { steps(&s["steps"], 1, text)? } else if s["steps"].as_array().is_some_and(|l| !l.is_empty()) { return Err("steps go one level deep".into()) } else { Vec::new() };
                Ok(json!({ "title": title, "status": status, "note": text(&s, "note")?, "eta": text(&s, "eta")?, "who": who, "job": text(&s, "job")?, "started": s["started"].as_u64(), "evidence": { "numbers": numbers, "images": images }, "steps": inner }))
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

    /// The tests sharing the test todos' folder, one at a time: `init` drops the pictures no
    /// saved todo names, which may be one another test copied but hasn't saved yet.
    static TODO_DIR: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_todo_is_checked_and_given_its_one_shape() {
        let doc = normalize(&json!({ "goal": "Ship\nit", "steps": ["Read", { "title": "Draw", "status": "doing", "steps": [{ "title": "Rows", "status": "done" }] }] })).unwrap();
        assert_eq!(doc["goal"], "Ship it");
        assert_eq!(doc["now"], "");
        assert_eq!(doc["steps"][0], json!({ "title": "Read", "status": "todo", "note": "", "eta": "", "who": "", "job": "", "started": null, "evidence": { "numbers": {}, "images": [] }, "steps": [] }));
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
        step(id, None, "2.1", &json!({ "status": "done", "note": "c1a2b3", "now": "On two" }), Path::new("/")).unwrap();
        step(id, None, "1", &json!({ "status": "skipped" }), Path::new("/")).unwrap();
        let doc = get(id);
        assert_eq!(doc["steps"][1]["steps"][0]["note"], "c1a2b3");
        assert_eq!(doc["now"], "On two");
        assert_eq!(progress(&doc), (1, 2));
        assert!(step(id, None, "3", &json!({ "status": "done" }), Path::new("/")).is_err());
        assert!(step(id, None, "1.1", &json!({ "status": "done" }), Path::new("/")).is_err());
        assert!(step(id, None, "0", &json!({}), Path::new("/")).is_err());
        assert!(step(id, None, "1", &json!({ "status": "later" }), Path::new("/")).is_err());
    }

    #[test]
    fn evidence_is_kept_with_its_step_and_its_pictures_copied() {
        let _turn = TODO_DIR.lock().unwrap_or_else(|e| e.into_inner());
        init("dev.shirvani.LoomTodoTest");
        let id = 999_004;
        let shot = std::env::temp_dir().join(format!("loom-shot-{}.png", crate::rt::uuid()));
        std::fs::write(&shot, PNG).unwrap();
        set(id, None, &json!({ "steps": ["Test"] })).unwrap();
        let evidence = json!({ "numbers": { "tests": "app 98 / core 269", "frame ms": [25, 16] }, "images": [shot.to_string_lossy()] });
        step(id, None, "1", &json!({ "status": "done", "evidence": evidence }), Path::new("/")).unwrap();
        let kept = get(id)["steps"][0]["evidence"].clone();
        assert_eq!(kept["numbers"], json!({ "tests": "app 98 / core 269", "frame ms": "25 → 16" }));
        let name = kept["images"][0].as_str().unwrap().to_owned();
        let copy = DIR.get().unwrap().join(&name);
        std::fs::remove_file(&shot).unwrap();
        assert!(copy.is_file(), "a copy outlives the agent's file");
        // The plan set again without it: kept.
        set(id, None, &json!({ "steps": [{ "title": "Test", "status": "done" }, "Ship"] })).unwrap();
        assert_eq!(get(id)["steps"][0]["evidence"]["images"][0], name.as_str());
        assert!(step(id, None, "2", &json!({ "evidence": { "images": ["/etc/passwd"] } }), Path::new("/")).is_err(), "a picture only");
        // The same picture again (another file, the same bytes): kept once.
        let again = std::env::temp_dir().join(format!("loom-shot-{}.png", crate::rt::uuid()));
        std::fs::write(&again, PNG).unwrap();
        step(id, None, "1", &json!({ "evidence": { "images": [again.to_string_lossy()] } }), Path::new("/")).unwrap();
        assert_eq!(get(id)["steps"][0]["evidence"]["images"], json!([name]));
        let _ = std::fs::remove_file(&again);
        assert!(normalize(&json!({ "steps": [{ "title": "x", "evidence": { "images": ["../x.png", "a/b.png", "ok-1.png"] } }] })).unwrap()["steps"][0]["evidence"]["images"] == json!(["ok-1.png"]));
        let _ = std::fs::remove_file(copy);
    }

    /// The smallest file that starts as a PNG does.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n....";

    #[test]
    fn only_a_small_plain_picture_from_the_agents_or_the_temporary_folder_is_read() {
        let tmp = std::env::temp_dir().join(format!("loom-pics-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&tmp).unwrap();
        let (shot, link, big, text) = (tmp.join("a.png"), tmp.join("link.png"), tmp.join("big.png"), tmp.join("t.png"));
        std::fs::write(&shot, PNG).unwrap();
        std::os::unix::fs::symlink(&shot, &link).unwrap();
        std::fs::write(&big, [PNG, &vec![0u8; MAX_IMAGE_BYTES as usize]].concat()).unwrap();
        std::fs::write(&text, "not a picture").unwrap();
        let elsewhere = Path::new("/nowhere");
        assert_eq!(read_image(&shot, elsewhere).unwrap().1, "png", "the temporary folder");
        assert!(read_image(&link, elsewhere).is_err(), "a link");
        assert!(read_image(&big, elsewhere).is_err(), "over the cap");
        assert!(read_image(&text, elsewhere).is_err(), "not a picture");
        assert!(read_image(Path::new("/proc/self/status"), Path::new("/proc/self")).is_err(), "/proc: not a picture, whatever size it says");
        assert!(read_image(Path::new("/etc/hostname"), elsewhere).is_err(), "outside its folder and the temporary one");
        assert_eq!(picture_kind(b"GIF89a.."), Some("gif"));
        assert_eq!(picture_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        // More than a step keeps: refused before any is copied.
        let _turn = TODO_DIR.lock().unwrap_or_else(|e| e.into_inner());
        init("dev.shirvani.LoomTodoTest");
        let id = 999_005;
        set(id, None, &json!({ "steps": ["Shots"] })).unwrap();
        let five: Vec<String> = (0..5).map(|_| shot.to_string_lossy().into_owned()).collect();
        assert!(step(id, None, "1", &json!({ "evidence": { "images": five } }), Path::new("/")).is_err());
        // Pictures pushed out by newer ones go; numbers keep the newest.
        let mut first = String::new();
        for n in 0..5u8 {
            let p = tmp.join(format!("s{n}.png"));
            std::fs::write(&p, [PNG, &[n]].concat()).unwrap();
            step(id, None, "1", &json!({ "evidence": { "images": [p.to_string_lossy()], "numbers": { format!("n{n}"): n, "a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": 6 } } }), Path::new("/")).unwrap();
            if n == 0 {
                first = get(id)["steps"][0]["evidence"]["images"][0].as_str().unwrap().to_owned();
            }
        }
        let kept = get(id)["steps"][0]["evidence"].clone();
        assert_eq!(kept["images"].as_array().unwrap().len(), MAX_IMAGES);
        assert!(!picture_path(&first).exists(), "the oldest picture deleted");
        assert!(kept["numbers"].get("n4").is_some() && kept["numbers"].as_object().unwrap().len() == MAX_NUMBERS, "the newest number kept: {kept}");
        for name in kept["images"].as_array().unwrap() {
            let _ = std::fs::remove_file(picture_path(name.as_str().unwrap()));
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_doing_step_keeps_when_it_started() {
        let id = 999_003;
        set(id, None, &json!({ "steps": [{ "title": "Build", "eta": "~10 min", "who": "agent", "job": "build" }, "Ship"] })).unwrap();
        assert!(get(id)["steps"][0]["started"].is_null());
        step(id, None, "1", &json!({ "status": "doing" }), Path::new("/")).unwrap();
        let started = get(id)["steps"][0]["started"].as_u64().expect("stamped");
        assert_eq!(get(id)["steps"][0]["eta"], "~10 min");
        // Set again (the plan changed): still the same start; done, none.
        set(id, None, &json!({ "steps": [{ "title": "Build", "status": "doing" }, "Ship"] })).unwrap();
        assert_eq!(get(id)["steps"][0]["started"].as_u64(), Some(started));
        step(id, None, "1", &json!({ "status": "done", "who": "user" }), Path::new("/")).unwrap();
        assert!(get(id)["steps"][0]["started"].is_null());
        assert_eq!(get(id)["steps"][0]["who"], "user");
        assert!(step(id, None, "2", &json!({ "who": "robot" }), Path::new("/")).is_err());
    }

    #[test]
    fn a_todo_set_before_the_first_reply_is_kept_once_the_conversation_has_an_id() {
        let _turn = TODO_DIR.lock().unwrap_or_else(|e| e.into_inner());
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
        let _turn = TODO_DIR.lock().unwrap_or_else(|e| e.into_inner());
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
        // A picture of a todo kept stays, however old; one no todo refers to goes.
        let (kept, loose) = (dir.join("00000000000000aa.png"), dir.join("00000000000000bb.png"));
        std::fs::write(&new, r#"{"images": ["00000000000000aa.png"]}"#).unwrap();
        for picture in [&kept, &loose] {
            std::fs::write(picture, PNG).unwrap();
            std::fs::File::options().write(true).open(picture).unwrap().set_modified(month_ago).unwrap();
        }
        prune(&dir, KEPT);
        assert!(!old.exists() && new.exists());
        assert!(kept.exists() && !loose.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
