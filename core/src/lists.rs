//! What an agent keeps beside its todo for the user: what only the user can do (`your_move`,
//! from `loom_your_move`; ticked off on Home or beside the chat: kept `done` until the agent is
//! told, with its next message), the files it made for them (`made`, from `loom_open` and `loom_made`)
//! and its own cards on Home (`widgets`, from `loom_widget`). Each
//! agent's lists are kept per conversation beside its todo (`<session>.moves.json`,
//! `<session>.made.json` in the todos folder), so a resumed conversation has them back, and
//! published in one resource each for every agent (Home gathers them), each item with its
//! agent's id.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Error, Principal};

/// One kind of list: its resource, its file's name beside the todo, and how many are kept
/// (the oldest go first).
pub struct Kind {
    resource: &'static str,
    file: &'static str,
    max: usize,
}

pub const YOUR_MOVE: Kind = Kind { resource: "your_move", file: "moves", max: 20 };
pub const MADE: Kind = Kind { resource: "made", file: "made", max: 30 };
pub const WIDGETS: Kind = Kind { resource: "widgets", file: "widgets", max: 4 };

thread_local! {
    /// Each agent's conversation, as last shown (`show`): where its lists are saved.
    static SESSIONS: RefCell<HashMap<u32, String>> = RefCell::default();
    /// Lists changed before their conversation had an id: saved under it once it has one.
    static UNSAVED: RefCell<HashSet<(u32, &'static str)>> = RefCell::default();
}

/// The longest `copy` kept (a command or path; longer is refused, never cut).
const MAX_COPY: usize = 2000;

/// The `your_move` items not ticked off yet, oldest first: what a bridge's `your_move` answers.
pub fn open_moves(items: &[Value]) -> Value {
    items.iter().filter(|i| i["done"] != true).cloned().collect()
}

/// Both resources there from the start (Home follows them before anything is in them), and
/// `your_move_done {id}`: the user did it (for people).
pub fn serve() {
    let hub = crate::api::hub();
    hub.store(YOUR_MOVE.resource);
    hub.store(MADE.resource);
    hub.store(WIDGETS.resource);
    hub.handle("your_move_done", |who, params| {
        if !matches!(who, Principal::Window | Principal::Cli) {
            return Err(Error::Forbidden("ticking off what an agent asked, but for people".into()));
        }
        let id = params["id"].as_str().ok_or_else(|| Error::Invalid("which item? its id".into()))?;
        let item = crate::api::hub().store(YOUR_MOVE.resource).get(id).ok_or_else(|| Error::NotFound(format!("item {id}")))?;
        let agent = item["agent"].as_str().and_then(|a| a.parse::<u32>().ok()).ok_or_else(|| Error::NotFound(format!("item {id}")))?;
        // Kept, done, with the conversation until the agent is told (`told`): a restart doesn't lose it.
        let items: Vec<Value> = of(&YOUR_MOVE, agent).into_iter().map(|mut i| {
            if i["id"] == id {
                i["done"] = json!(true);
            }
            i
        }).collect();
        put(&YOUR_MOVE, agent, items).map_err(Error::Failed)?;
        Ok(json!({}))
    });
}

/// Agent `id`'s items in `kind`, oldest first, without their `agent`.
pub fn of(kind: &Kind, id: u32) -> Vec<Value> {
    let agent = id.to_string();
    let items = crate::api::hub().store(kind.resource).items();
    items
        .into_iter()
        .filter(|i| i["agent"].as_str() == Some(agent.as_str()))
        .map(|mut i| {
            i.as_object_mut().map(|o| o.remove("agent"));
            i
        })
        .collect()
}

fn publish(kind: &Kind, id: u32, items: &[Value]) {
    let store = crate::api::hub().store(kind.resource);
    for old in of(kind, id) {
        store.remove(old["id"].as_str().unwrap_or_default());
    }
    for item in items {
        let mut item = item.clone();
        item["agent"] = json!(id.to_string());
        store.upsert(item);
    }
}

fn file(kind: &Kind, session: &str) -> Option<PathBuf> {
    crate::todo::file_beside(session, kind.file)
}

/// Agent `id`'s list `kind` is now `items` (the newest `kind.max`): saved with its conversation
/// and published.
fn put(kind: &Kind, id: u32, items: Vec<Value>) -> Result<(), String> {
    let items: Vec<Value> = items.into_iter().rev().take(kind.max).collect::<Vec<_>>().into_iter().rev().collect();
    let path = SESSIONS.with_borrow(|s| s.get(&id).and_then(|s| file(kind, s)));
    match path {
        Some(path) => {
            crate::state::write_private(&path, serde_json::to_string_pretty(&items).expect("json").as_bytes())?;
            UNSAVED.with_borrow_mut(|u| u.remove(&(id, kind.file)));
        }
        // shortcut: no conversation yet (before the first turn) keeps it in memory until it has one.
        None => {
            UNSAVED.with_borrow_mut(|u| u.insert((id, kind.file)));
        }
    }
    publish(kind, id, &items);
    Ok(())
}

/// Agent `id`'s conversation is now `session`: its lists (that conversation's) published. Lists
/// made before the conversation had an id are kept, saved under the id it now has.
pub fn show(id: u32, session: Option<&str>) {
    SESSIONS.with_borrow_mut(|s| match session {
        Some(session) => s.insert(id, session.to_owned()),
        None => s.remove(&id),
    });
    for kind in [&YOUR_MOVE, &MADE, &WIDGETS] {
        let loaded = session.and_then(|s| file(kind, s)).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok());
        if loaded.is_none() && session.is_some() && UNSAVED.with_borrow_mut(|u| u.remove(&(id, kind.file))) {
            let kept = of(kind, id);
            if !kept.is_empty() {
                // (not saved: still shown, from memory, rather than lost from view)
                if let Err(err) = put(kind, id, kept) {
                    crate::log::write("lists", &err);
                }
                continue;
            }
        }
        let loaded: Vec<Value> = loaded.unwrap_or_default().into_iter().filter(|i| i["id"].is_string()).collect();
        publish(kind, id, &loaded);
    }
}

/// Agent `id` is closed: its items out of the lists (its conversation keeps them).
pub fn closed(id: u32) {
    for kind in [&YOUR_MOVE, &MADE, &WIDGETS] {
        publish(kind, id, &[]);
    }
    SESSIONS.with_borrow_mut(|s| s.remove(&id));
    UNSAVED.with_borrow_mut(|u| u.retain(|(agent, _)| *agent != id));
}

fn now() -> Value {
    crate::api::time(jiff::Timestamp::now().as_second())
}

/// `loom_your_move`: things only the user can do, added to agent `id`'s (the same text again
/// is not added twice). Each item a text, or `{text, eta?, copy?}`.
pub fn add_moves(id: u32, params: &Value) -> Result<Value, String> {
    let given = params["items"].as_array().filter(|l| !l.is_empty()).ok_or("items: a list of {text, eta?, copy?}")?;
    let mut items = of(&YOUR_MOVE, id);
    for g in given {
        let field = |name: &str| if g.is_string() && name == "text" { g.as_str().map(crate::todo::clip) } else { g[name].as_str().map(crate::todo::clip) };
        let text = field("text").filter(|t| !t.is_empty()).ok_or("each item needs its text: what the user is to do")?;
        // (a command to copy as given: whitespace and length are its own)
        let copy = g["copy"].as_str().unwrap_or_default();
        if copy.chars().count() > MAX_COPY {
            return Err(format!("copy: at most {MAX_COPY} characters"));
        }
        if items.iter().any(|i| i["text"] == text && i["done"] != true) {
            continue;
        }
        items.push(json!({ "id": crate::rt::uuid(), "text": text, "eta": field("eta").unwrap_or_default(), "copy": copy, "at": now(), "done": false }));
    }
    put(&YOUR_MOVE, id, items)?;
    Ok(json!({ "open": open(id).len() }))
}

/// Agent `id`'s items not ticked off.
fn open(id: u32) -> Vec<Value> {
    of(&YOUR_MOVE, id).into_iter().filter(|i| i["done"] != true).collect()
}

/// `loom_your_move_done`: one of agent `id`'s open items done (the user said so in the chat),
/// by its text, else its number from 1.
pub fn move_done(id: u32, params: &Value) -> Result<Value, String> {
    let open = open(id);
    let which = &params["item"];
    let by_text = which.as_str().and_then(|t| open.iter().position(|i| i["text"].as_str() == Some(crate::todo::clip(t).as_str())));
    let by_number = || which.as_u64().or_else(|| which.as_str().and_then(|t| t.trim().parse().ok())).and_then(|n| (n as usize).checked_sub(1));
    let at = by_text.or_else(by_number).filter(|&at| at < open.len()).ok_or("which item? its text, or its number from 1")?;
    let gone = open[at]["id"].clone();
    put(&YOUR_MOVE, id, of(&YOUR_MOVE, id).into_iter().filter(|i| i["id"] != gone).collect())?;
    Ok(json!({ "open": self::open(id).len() }))
}

/// What the user ticked off since agent `id` last heard, as a line for its next message (those
/// items gone then).
pub fn told(id: u32) -> Option<String> {
    let (done, left): (Vec<Value>, Vec<Value>) = of(&YOUR_MOVE, id).into_iter().partition(|i| i["done"] == true);
    if done.is_empty() {
        return None;
    }
    if let Err(err) = put(&YOUR_MOVE, id, left) {
        // (still kept done: told again next time rather than never)
        crate::log::write("lists", &err);
    }
    Some(format!("[loom] The user did: {}", done.iter().filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join("; ")))
}

/// What goes with agent `id`'s next message (loom's `UserPromptSubmit` hook): what the other
/// agents of its project did (aware.rs), and what the user ticked off of its asks.
pub fn context(id: u32) -> Option<String> {
    let said: Vec<String> = [crate::aware::news(id), told(id)].into_iter().flatten().collect();
    (!said.is_empty()).then(|| said.join("\n\n"))
}

/// Files agent `id` made for the user (opened for them, or named with `loom_made`), the
/// newest last; one already listed moves to the end.
pub fn made(id: u32, paths: &[PathBuf]) -> Result<Value, String> {
    let mut items = of(&MADE, id);
    for path in paths {
        let path = path.to_string_lossy();
        items.retain(|i| i["path"].as_str() != Some(path.as_ref()));
        items.push(json!({ "id": crate::rt::uuid(), "path": path, "at": now() }));
    }
    put(&MADE, id, items)?;
    Ok(json!({ "made": of(&MADE, id).len() }))
}

/// The most lines a widget shows.
const WIDGET_LINES: usize = 6;

/// `loom_widget`: agent `id`'s card on Home, by its title, set to a big `value`, a few `lines`
/// and a `progress` from 0 to 1 (each optional); with none of them, the card is taken down.
pub fn widget(id: u32, params: &Value) -> Result<Value, String> {
    let title = params["title"].as_str().map(crate::todo::clip).filter(|t| !t.is_empty()).ok_or("title: the card's name")?;
    let value = params["value"].as_str().map(crate::todo::clip).filter(|v| !v.is_empty());
    let lines: Vec<String> = params["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).map(crate::todo::clip).filter(|l| !l.is_empty()).take(WIDGET_LINES).collect();
    let progress = match params["progress"].as_f64() {
        Some(p) if (0.0..=1.0).contains(&p) => Some(p),
        Some(_) => return Err("progress: from 0 to 1".into()),
        None => None,
    };
    let mut items = of(&WIDGETS, id);
    items.retain(|w| w["title"] != title.as_str());
    if value.is_some() || !lines.is_empty() || progress.is_some() {
        items.push(json!({ "id": crate::rt::uuid(), "title": title, "value": value, "lines": lines, "progress": progress, "at": now() }));
    }
    put(&WIDGETS, id, items)?;
    Ok(json!({ "widgets": of(&WIDGETS, id).len() }))
}

/// `loom_made`'s paths, as agent at `cwd` means them (`~`, or relative to its folder): each
/// must be a file or folder there.
pub fn existing(cwd: &Path, params: &Value) -> Result<Vec<PathBuf>, String> {
    let paths = params["paths"].as_array().filter(|l| !l.is_empty()).ok_or("paths: the files you made for the user")?;
    paths
        .iter()
        .map(|p| {
            let path = cwd.join(crate::state::expand(Path::new(p.as_str().ok_or("paths: a list of paths")?)));
            if path.exists() { Ok(path) } else { Err(format!("{} does not exist", path.display())) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link's `your_move` answer (its mirror's items): the ticked-off ones left out.
    #[test]
    fn only_moves_not_done_are_open() {
        let items = [json!({ "id": "a", "done": false }), json!({ "id": "b", "done": true }), json!({ "id": "c" })];
        assert_eq!(open_moves(&items), json!([{ "id": "a", "done": false }, { "id": "c" }]));
    }

    #[test]
    fn the_users_moves_are_added_once_ticked_off_and_told() {
        crate::rt::set_host(|_| {}, |_, _| {});
        crate::todo::init("dev.shirvani.LoomTodoTest");
        serve();
        let (a, b) = (999_101, 999_102);
        let session = format!("l{}", crate::rt::uuid());
        // Before the first reply: kept, then saved once the conversation has an id.
        add_moves(a, &json!({ "items": ["Restart loomd", { "text": "Say publish", "eta": "~1 min", "copy": "loom publish" }] })).unwrap();
        show(a, Some(&session));
        assert!(file(&YOUR_MOVE, &session).unwrap().is_file());
        add_moves(a, &json!({ "items": ["Restart loomd"] })).unwrap();
        add_moves(b, &json!({ "items": ["Log in"] })).unwrap();
        assert_eq!(of(&YOUR_MOVE, a).len(), 2, "the same text once");
        assert_eq!(of(&YOUR_MOVE, a)[1]["copy"], "loom publish");
        // The user ticks one: gone, and the agent hears it at its next message, once.
        let first = of(&YOUR_MOVE, a)[0]["id"].as_str().unwrap().to_owned();
        let window = crate::api::hub().connect(Principal::Window);
        window.command("d1", "your_move_done", json!({ "id": first })).unwrap();
        assert_eq!(open(a).len(), 1);
        // Closed before its next message, and opened again: still to be told.
        closed(a);
        show(a, Some(&session));
        assert_eq!(context(a).as_deref(), Some("[loom] The user did: Restart loomd"), "with its next message");
        assert_eq!(context(a), None, "once");
        assert_eq!(of(&YOUR_MOVE, a).len(), 1);
        assert!(crate::api::hub().connect(Principal::Bridge("telegram".into())).command("d2", "your_move_done", json!({ "id": "x" })).is_err());
        // The agent says one is done itself.
        add_moves(b, &json!({ "items": ["2", "Restart"] })).unwrap();
        move_done(b, &json!({ "item": "2" })).unwrap();
        assert_eq!(open(b).iter().map(|i| i["text"].clone()).collect::<Vec<_>>(), [json!("Log in"), json!("Restart")], "its text first, not its number");
        move_done(b, &json!({ "item": 1 })).unwrap();
        assert_eq!(open(b)[0]["text"], "Restart");
        assert!(move_done(b, &json!({ "item": "nothing" })).is_err());
        // A command to copy as given; too long: refused.
        add_moves(b, &json!({ "items": [{ "text": "Run it", "copy": "a  b\n  c" }] })).unwrap();
        assert_eq!(open(b).last().unwrap()["copy"], "a  b\n  c");
        assert!(add_moves(b, &json!({ "items": [{ "text": "Long", "copy": "x".repeat(MAX_COPY + 1) }] })).is_err());
        // Closed and reopened on its conversation: back.
        closed(a);
        assert!(of(&YOUR_MOVE, a).is_empty());
        show(a, Some(&session));
        assert_eq!(of(&YOUR_MOVE, a)[0]["text"], "Say publish");
        let _ = std::fs::remove_file(file(&YOUR_MOVE, &session).unwrap());
    }

    #[test]
    fn files_made_are_listed_once_newest_last() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let id = 999_103;
        made(id, &[PathBuf::from("/r/a.md"), PathBuf::from("/r/b.sh")]).unwrap();
        made(id, &[PathBuf::from("/r/a.md")]).unwrap();
        let paths: Vec<Value> = of(&MADE, id).iter().map(|i| i["path"].clone()).collect();
        assert_eq!(paths, [json!("/r/b.sh"), json!("/r/a.md")]);
        assert!(existing(Path::new("/"), &json!({ "paths": ["etc"] })).is_ok());
        assert!(existing(Path::new("/"), &json!({ "paths": ["no-such-file-here"] })).is_err());
        closed(id);
    }

    #[test]
    fn a_widget_is_set_by_its_title_and_taken_down_empty() {
        crate::rt::set_host(|_| {}, |_, _| {});
        let id = 999_104;
        widget(id, &json!({ "title": "CI", "value": "12/40", "progress": 0.3 })).unwrap();
        widget(id, &json!({ "title": "CI", "value": "13/40", "lines": ["lint ok", ""] })).unwrap();
        widget(id, &json!({ "title": "Deploy", "lines": ["staging up"] })).unwrap();
        let cards = of(&WIDGETS, id);
        assert_eq!(cards.len(), 2, "one card per title");
        assert_eq!((cards[0]["value"].clone(), cards[0]["lines"].clone(), cards[0]["progress"].clone()), (json!("13/40"), json!(["lint ok"]), Value::Null));
        assert!(widget(id, &json!({ "title": "CI", "progress": 2 })).is_err());
        assert!(widget(id, &json!({ "value": "1" })).is_err(), "a card needs its title");
        widget(id, &json!({ "title": "CI" })).unwrap();
        assert_eq!(of(&WIDGETS, id)[0]["title"], "Deploy");
        closed(id);
        assert!(of(&WIDGETS, id).is_empty());
    }
}
