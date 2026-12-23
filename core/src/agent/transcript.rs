//! The conversation as data: what an agent's view is told, kept for whoever reads it from
//! outside loom's window (the bridges' `history`). The view draws it; this remembers it.
//!
//! Entries, in order: `user` (`text`, `pictures`), `agent` (`text`, `message`: the agent's id
//! for the latest message in it) and `thought` (`text`), `tool`
//! (`id`, `title`, `tool`: its kind, `status`, `parent`: the task it runs under, `output`: the
//! end of what it printed, `exit`), `notice` (`text`, `class`, `button`: one to `press`, `opens`: one of the window's own), `question` (`text`, `detail`,
//! `options`: [{id, name, kind}] for a permission, `form`: the schema for a form; once
//! settled, `answer`) and `turn` (`seconds`: how long the turn took). Entries change as they stream in; each change is a new revision, so a reader
//! asks only for what changed after the last revision it saw. Revisions count within an
//! `epoch` (one per transcript, so per agent and per run of loom): from another, all of it.
//!
//! It is also the core API's `conversation/<agent>` resource: each entry published with an
//! `id` of its own (`e1`, `e2`…; a tool's call id is its `call`), the `turn_id` of the turn it
//! belongs to (a turn starts with the user's message) and a `status`: `streaming` while text
//! still comes, a tool's `pending`, `streaming`, `done` or `failed`, a question's
//! `awaiting_user` until answered (`done`) or dropped (`cancelled`); else `done`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Instant;

use serde_json::{Value, json};

use super::form::FormModel;
use super::view::{Card, Crew, Form, Png, View, Workflow};
use crate::api::Store;
use crate::jobs::Id;
use crate::workflow::Launch;

mod recorded;
pub use recorded::{Recorded, account_limits, merge_limits};

/// How much of a command's output an entry keeps (its end).
const OUTPUT: usize = 16_000;
/// What the bridges' `history` gets of it (as before the core API kept more).
const BRIDGE_OUTPUT: usize = 4000;
/// A tool's input or content past this is not kept (a huge file written): only that it was.
const TOOL_PART: usize = 1 << 20;

#[derive(Default)]
pub struct Transcript {
    epoch: String,
    entries: Vec<(u64, Value)>,
    /// Bumped by every change.
    rev: u64,
    /// The revision it was last emptied at.
    cleared: u64,
    /// The entry a streamed piece of the same kind goes on, with the agent's message id.
    open: Option<(usize, &'static str, Option<String>)>,
    tools: HashMap<String, usize>,
    /// The message just sent from loom (its pictures follow it), until anything else comes.
    said: Option<usize>,
    /// Each entry's id, turn and status in the API, beside `entries`.
    meta: Vec<Meta>,
    /// Entries made so far: an id is never given twice, even after `clear`.
    made: u64,
    /// Turns begun so far; `replied`: something other than the user's message came in this
    /// one (the user's next message begins another).
    turns: u64,
    replied: bool,
    /// Where the conversation is published, once it is.
    store: Option<Store>,
}

struct Meta {
    id: String,
    turn: String,
    status: &'static str,
}

impl Transcript {
    /// Whether it holds anything.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// What changed after revision `after` of `epoch`: `{epoch, rev, reset, entries}`, each
    /// entry with its place (`i`). `reset`: drop what was kept, `entries` are all of it (it was
    /// emptied since, for a new conversation or one read back again, or `epoch` is not this
    /// one's).
    pub fn since(&self, epoch: &str, after: u64) -> Value {
        let reset = epoch != self.epoch || after < self.cleared || after > self.rev;
        let entries: Vec<Value> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, (rev, _))| reset || *rev > after)
            .map(|(i, (_, entry))| {
                let mut entry = entry.clone();
                entry["i"] = json!(i);
                // The bridges' history as it was: no diffs, inputs or picture ids, a short tail.
                if let Some(fields) = entry.as_object_mut() {
                    for field in ["content", "input", "locations", "images"] {
                        fields.remove(field);
                    }
                    if let Some(Value::String(output)) = fields.get_mut("output") {
                        tail(output, BRIDGE_OUTPUT);
                    }
                }
                entry
            })
            .collect();
        json!({ "epoch": self.epoch, "rev": self.rev, "reset": reset, "entries": entries })
    }

    fn bump(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }

    fn push(&mut self, entry: Value) -> usize {
        self.close_open();
        let kind = entry["kind"].as_str().unwrap_or("");
        if kind != "user" {
            self.replied = true;
        } else if self.replied || self.turns == 0 {
            self.turns += 1;
            self.replied = false;
        }
        let status = if matches!(kind, "agent" | "thought") { "streaming" } else { "done" };
        self.made += 1;
        self.meta.push(Meta { id: format!("e{}", self.made), turn: format!("t{}", self.turns), status });
        let rev = self.bump();
        self.entries.push((rev, entry));
        self.said = None;
        let i = self.entries.len() - 1;
        self.publish(i);
        i
    }

    /// The last turn's end given the files it changed, once all are known (what a shell
    /// command wrote is known only after the turn's end).
    fn turn_files(&mut self, files: &[String]) {
        let Some(i) = self.entries.iter().rposition(|(_, e)| e["kind"] == "turn") else { return };
        let rev = self.bump();
        self.entries[i].0 = rev;
        self.entries[i].1["files"] = json!(files);
        self.publish(i);
    }

    /// A question for the user: its entry's id.
    fn question(&mut self, entry: Value) -> String {
        let i = self.push(entry);
        self.meta[i].status = "awaiting_user";
        self.publish(i);
        self.meta[i].id.clone()
    }

    /// The conversation as Markdown: what was said, by whom (tools and thoughts left out).
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for (_, e) in &self.entries {
            let mut text = e["text"].as_str().unwrap_or("").trim();
            let who = match (e["kind"].as_str(), crate::aware::told(text)) {
                (Some("user"), Some((from, said))) => {
                    text = said.trim();
                    crate::aware::told_label(from)
                }
                (Some("user"), None) => "You".to_owned(),
                (Some("agent"), _) => "Claude".to_owned(),
                _ => continue,
            };
            if !text.is_empty() {
                out.push_str(&format!("## {who}\n\n{text}\n\n"));
            }
        }
        out
    }

    /// The agent's last words: its latest `agent` entry's text.
    pub fn last_reply(&self) -> Option<&str> {
        self.entries.iter().rev().find(|(_, e)| e["kind"] == "agent").and_then(|(_, e)| e["text"].as_str())
    }

    /// The latest of the agent's own tool calls still running, begun at `from` (Unix ms) or
    /// later (not a subagent's call, nor its launch card): its id, title, kind and start (Unix ms).
    /// The same call made again and again right before it (a wait on one job) counts from the
    /// first.
    pub fn running_tool(&self, from: u64) -> Option<(String, String, String, u64)> {
        let own = |e: &Value| e["kind"] == "tool" && e["parent"].is_null() && e["subagent"].is_null();
        let mut calls = self.entries.iter().rev().map(|(_, e)| e).filter(|e| own(e)).take_while(|e| e["started"].as_u64().unwrap_or(0) >= from);
        let call = calls.find(|e| matches!(e["status"].as_str(), Some("pending" | "in_progress")))?;
        let started = calls.take_while(|e| e["title"] == call["title"]).filter_map(|e| e["started"].as_u64()).last();
        let text = |key: &str| call[key].as_str().unwrap_or_default().to_owned();
        Some((text("id"), text("title"), text("tool"), started.or(call["started"].as_u64()).unwrap_or(from)))
    }

    /// Question `id` settled: answered (`answer` "→ …") or dropped (any other words).
    fn settled(&mut self, id: &str, answer: &str) {
        let Some(i) = self.meta.iter().position(|m| m.id == id) else { return };
        self.meta[i].status = if answer.starts_with('→') { "done" } else { "cancelled" };
        let answer = answer.trim_start_matches('→').trim().to_owned();
        self.change(i, |entry| entry["answer"] = json!(answer));
    }

    /// The turn ended with nothing after it (the agent went to rest): what streamed is whole.
    pub fn settle(&mut self) {
        self.close_open();
        // A tool call read back with no result (stopped before it gave one) ran no more: it
        // is over, not pending for ever.
        let open: Vec<usize> = (0..self.entries.len()).filter(|&i| matches!(self.entries[i].1["status"].as_str(), Some("pending" | "in_progress")) && self.entries[i].1["kind"] == "tool").collect();
        for i in open {
            self.change(i, |e| e["status"] = json!("completed"));
        }
    }

    /// The entry text was streaming into is whole.
    fn close_open(&mut self) {
        if let Some((i, ..)) = self.open.take()
            && let Some(meta) = self.meta.get_mut(i)
            && meta.status == "streaming"
        {
            meta.status = "done";
            self.publish(i);
        }
    }

    fn change(&mut self, i: usize, change: impl FnOnce(&mut Value)) {
        self.touch(i, change);
        self.publish(i);
    }

    /// Changes entry `i` without publishing it (the caller tells the API what changed).
    fn touch(&mut self, i: usize, change: impl FnOnce(&mut Value)) {
        let rev = self.bump();
        if let Some((at, entry)) = self.entries.get_mut(i) {
            *at = rev;
            change(entry);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.meta.clear();
        self.tools.clear();
        self.open = None;
        self.replied = true;
        self.cleared = self.bump();
        if let Some(store) = &self.store {
            store.reset(Vec::new());
        }
    }

    /// Entry `i` as the API gives it.
    fn item(&self, i: usize) -> Option<Value> {
        let (_, entry) = self.entries.get(i)?;
        let meta = self.meta.get(i)?;
        let mut item = entry.clone();
        let map = item.as_object_mut()?;
        let call = map.remove("id");
        let status = match map.remove("status") {
            // A tool's, as the agent reports it (pending, in_progress, completed, failed).
            Some(Value::String(status)) => match status.as_str() {
                "in_progress" => "streaming",
                "completed" => "done",
                "failed" => "failed",
                _ => "pending",
            },
            _ => meta.status,
        };
        map.insert("id".into(), json!(meta.id));
        map.insert("turn_id".into(), json!(meta.turn));
        map.insert("status".into(), json!(status));
        if let Some(call) = call {
            map.insert("call".into(), call);
        }
        Some(item)
    }

    fn publish(&self, i: usize) {
        if let (Some(store), Some(item)) = (&self.store, self.item(i)) {
            store.upsert(item);
        }
    }

    /// Publishes the conversation in `store` from now on (all of it, then each change).
    pub fn publish_to(&mut self, store: Store) {
        store.reset((0..self.entries.len()).filter_map(|i| self.item(i)).collect());
        self.store = Some(store);
    }

    /// A piece of a message streaming in, onto the last one if it is of the same kind.
    fn chunk(&mut self, kind: &'static str, text: &str, id: Option<&str>) {
        let another = |said: &Option<String>| id.is_some() && said.is_some() && said.as_deref() != id;
        match self.open.clone() {
            // (the user's next message, read back, is one of its own: not a paragraph of this)
            Some((i, open, said)) if open == kind && !(kind == "user" && another(&said)) => {
                // Another message of the agent's: a paragraph of its own (as the view shows it).
                let another = another(&said);
                let mut added = String::new();
                self.touch(i, |entry| {
                    if let Value::String(all) = &mut entry["text"] {
                        if another && !all.ends_with("\n\n") {
                            added.push_str("\n\n");
                        }
                        added.push_str(text);
                        all.push_str(&added);
                    }
                });
                if let (Some(store), Some(meta)) = (&self.store, self.meta.get(i)) {
                    store.append(&meta.id, "text", &added);
                }
                if let Some(id) = id
                    && self.entries[i].1["message"].as_str() != Some(id)
                {
                    self.change(i, |entry| entry["message"] = json!(id));
                }
                if id.is_some() {
                    self.open = Some((i, kind, id.map(str::to_owned)));
                }
            }
            _ => {
                let mut entry = json!({ "kind": kind, "text": text });
                if let Some(id) = id {
                    entry["message"] = json!(id);
                }
                let i = self.push(entry);
                self.open = Some((i, kind, id.map(str::to_owned)));
            }
        }
    }

    /// Pictures sent (their ids in the core API's blobs: `images`, and how many: `pictures`).
    fn pictures(&mut self, images: Vec<String>) {
        let count = images.len();
        if count == 0 {
            return;
        }
        // On the message they were sent with, or the one being read back; else their own.
        let reading = match self.open {
            Some((i, "user", _)) => Some(i),
            _ => None,
        };
        match self.said.take().or(reading) {
            Some(i) => self.change(i, |entry| {
                entry["pictures"] = json!(entry["pictures"].as_u64().unwrap_or(0) + count as u64);
                let mut all = entry["images"].as_array().cloned().unwrap_or_default();
                all.extend(images.into_iter().map(Value::String));
                entry["images"] = Value::Array(all);
            }),
            None => {
                self.push(json!({ "kind": "user", "text": "", "pictures": count, "images": images }));
            }
        }
    }

    fn tool(&mut self, update: &Value) {
        let Some(id) = update["toolCallId"].as_str() else { return };
        let i = match self.tools.get(id) {
            Some(&i) => i,
            None => {
                let parent = update["_meta"]["claudeCode"]["parentToolUseId"].as_str();
                // When it began (ms), for the run time a window shows once it ends.
                let i = self.push(json!({ "kind": "tool", "id": id, "title": "", "tool": "", "status": "", "parent": parent, "started": now_ms() }));
                self.tools.insert(id.to_owned(), i);
                i
            }
        };
        self.change(i, |entry| {
            if matches!(update["status"].as_str(), Some("completed" | "failed" | "cancelled")) && entry["ended"].is_null() {
                entry["ended"] = json!(now_ms());
            }
            for (field, from) in [("title", "title"), ("tool", "kind"), ("status", "status")] {
                if let Some(value) = update[from].as_str() {
                    // a title for people: "mcp__loom__loom_note_search" as "loom · note search"
                    entry[field] = json!(if field == "title" { super::tool_title(value) } else { value.to_owned() });
                }
            }
            // What the agent gave it (`input`), what it shows (`content`: diffs, text, a
            // terminal) and where (`locations`), as the driver reports them.
            // A subagent's launch card: its subagent (whose conversation a client opens).
            if let Some(sub) = update["subagent"].as_str() {
                entry["subagent"] = json!(sub);
            }
            for (field, from) in [("input", "rawInput"), ("content", "content"), ("locations", "locations")] {
                let value = &update[from];
                if !value.is_null() {
                    entry[field] = if value.to_string().len() > TOOL_PART { json!({ "too_large": true }) } else { value.clone() };
                }
            }
        });
    }

    fn tool_output(&mut self, id: &str, data: &str) {
        let Some(&i) = self.tools.get(id) else { return };
        self.change(i, |entry| {
            let mut output = entry["output"].as_str().unwrap_or("").to_owned();
            output.push_str(data);
            if output.len() > OUTPUT {
                tail(&mut output, OUTPUT);
            }
            entry["output"] = json!(output);
        });
    }

    fn tool_exit(&mut self, id: &str, code: Option<i64>) {
        if let Some(&i) = self.tools.get(id) {
            self.change(i, |entry| entry["exit"] = json!(code));
        }
    }

    /// Tool `id` to be shown open (a `!command`'s output): `opened` grows each time.
    fn open_tool(&mut self, id: &str) {
        if let Some(&i) = self.tools.get(id) {
            self.change(i, |entry| entry["opened"] = json!(entry["opened"].as_u64().unwrap_or(0) + 1));
        }
    }
}

/// `text` cut to its last `keep` bytes (at a character's start).
fn tail(text: &mut String, keep: usize) {
    if text.len() > keep {
        let mut cut = text.len() - keep;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.drain(..cut);
    }
}


/// Now, in milliseconds since 1970.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::super::view::View;
    use super::recorded::{USAGE, account_item};

    #[test]
    fn a_conversation_exports_as_what_was_said() {
        let mut t = Transcript::default();
        t.push(json!({ "kind": "user", "text": "Hi " }));
        t.push(json!({ "kind": "tool", "title": "Read" }));
        t.push(json!({ "kind": "agent", "text": "Hello." }));
        t.push(json!({ "kind": "agent", "text": "" }));
        assert_eq!(t.markdown(), "## You\n\nHi\n\n## Claude\n\nHello.\n\n");
    }

    #[test]
    fn a_notices_button_is_pressed_once_through_the_api() {
        let recorded = Recorded::new();
        let pressed = Rc::new(std::cell::Cell::new(0));
        let count = pressed.clone();
        recorded.notice_choice("Rewind with the files?", "Rewind", Rc::new(move || count.set(count.get() + 1)));
        let id = recorded.transcript.borrow().meta[0].id.clone();
        assert_eq!(recorded.transcript.borrow().item(0).unwrap()["button"], "Rewind");
        assert!(recorded.press(&id));
        assert_eq!(pressed.get(), 1);
        assert!(recorded.transcript.borrow().item(0).unwrap()["button"].is_null(), "a choice's button goes");
        assert!(!recorded.press(&id), "and is not pressed twice");
        assert!(!recorded.press("e99"));
    }


    #[test]
    fn limits_keep_each_window_until_it_resets() {
        let five = json!({ "plan": "max", "windows": [{ "kind": "five_hour", "utilization": 0.3, "resetsAt": 200 }] });
        let week = json!({ "plan": null, "windows": [{ "kind": "seven_day", "utilization": 0.6, "resetsAt": 900 }] });
        let both = merge_limits(&merge_limits(&Value::Null, &five, 100), &week, 150);
        assert_eq!(both["plan"], "max");
        let kinds: Vec<_> = both["windows"].as_array().unwrap().iter().map(|w| (w["kind"].as_str().unwrap().to_owned(), w["seenAt"].as_i64().unwrap())).collect();
        assert_eq!(kinds, [("five_hour".to_owned(), 100), ("seven_day".to_owned(), 150)]);
        // A newer report of a kind replaces it.
        let again = merge_limits(&both, &json!({ "windows": [{ "kind": "five_hour", "utilization": 0.5, "resetsAt": 200 }] }), 160);
        assert_eq!(again["windows"][0]["utilization"], 0.5);
        // Past its reset, a window goes.
        let later = merge_limits(&again, &week, 300);
        assert_eq!(later["windows"].as_array().unwrap().len(), 1);
        assert_eq!(later["windows"][0]["kind"], "seven_day");
    }

    #[test]
    fn an_old_report_resent_never_beats_a_newer_one() {
        let newer = merge_limits(&Value::Null, &json!({ "windows": [{ "kind": "five_hour", "utilization": 0.7, "resetsAt": 900 }], "at": 200 }), 210);
        // Another agent resends what it heard at 100, at 220.
        let resent = merge_limits(&newer, &json!({ "windows": [{ "kind": "five_hour", "utilization": 0.3, "resetsAt": 900 }], "at": 100 }), 220);
        assert_eq!(resent["windows"][0]["utilization"], 0.7);
        assert_eq!(resent["windows"][0]["seenAt"], 200);
        // Read with nothing new, an expired window is left out.
        assert_eq!(merge_limits(&resent, &Value::Null, 901), Value::Null);
    }

    #[test]
    fn pictures_go_with_the_message_they_came_with() {
        let mut t = Transcript::default();
        // Sent from loom: "look", then a picture alone as a message of its own.
        let i = t.push(json!({ "kind": "user", "text": "look" }));
        t.said = Some(i);
        t.said = None; // the next message starts
        t.pictures(ids(1));
        let all = t.since("", 0);
        assert_eq!(all["entries"].as_array().unwrap().len(), 2);
        assert!(all["entries"][0].get("pictures").is_none());
        assert_eq!(all["entries"][1]["pictures"], 1);
        // Text and pictures sent together: one message.
        let j = t.push(json!({ "kind": "user", "text": "both" }));
        t.said = Some(j);
        t.pictures(ids(2));
        assert_eq!(t.since("", 0)["entries"][2]["pictures"], 2);
        // Read back: text, a picture, more text stay one message.
        t.chunk("agent", "ok", None);
        t.chunk("user", "before ", None);
        t.pictures(ids(1));
        t.chunk("user", "after", None);
        let entries = t.since("", 0)["entries"].as_array().unwrap().clone();
        assert_eq!(entries.len(), 5);
        assert_eq!((entries[4]["text"].as_str(), entries[4]["pictures"].as_u64()), (Some("before after"), Some(1)));
    }

    #[test]
    fn messages_read_back_one_after_another_stay_apart() {
        let mut t = Transcript::default();
        t.chunk("user", "hi", Some("u1"));
        t.chunk("user", &crate::aware::told_text("auth", "Keep off src/api."), Some("u2"));
        t.chunk("user", " too", Some("u2"));
        let entries = t.since("", 0)["entries"].as_array().unwrap().clone();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0]["text"], "hi");
        assert!(entries[1]["text"].as_str().unwrap().ends_with("Keep off src/api. too"));
        assert_eq!(t.markdown(), "## You\n\nhi\n\n## From agent \u{201c}auth\u{201d}\n\nKeep off src/api. too\n\n");
    }

    use super::*;

    /// `n` picture ids.
    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("b{i}")).collect()
    }

    fn texts(t: &Transcript, after: u64) -> Vec<(u64, String, String)> {
        t.since("", after)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["i"].as_u64().unwrap(), e["kind"].as_str().unwrap().to_owned(), e["text"].as_str().or(e["title"].as_str()).unwrap_or("").to_owned()))
            .collect()
    }

    #[test]
    fn streams_into_entries_and_reads_back_what_changed() {
        let mut t = Transcript::default();
        let hi = t.push(json!({ "kind": "user", "text": "hi" }));
        t.said = Some(hi);
        t.pictures(ids(2));
        t.chunk("thought", "hm", None);
        t.chunk("agent", "Hel", Some("m1"));
        t.chunk("agent", "lo", Some("m1"));
        t.chunk("agent", "Again", Some("m2"));
        let seen = t.since("", 0)["rev"].as_u64().unwrap();
        assert_eq!(texts(&t, 0), [(0, "user".into(), "hi".into()), (1, "thought".into(), "hm".into()), (2, "agent".into(), "Hello\n\nAgain".into())]);
        assert_eq!(t.since("", 0)["entries"][0]["pictures"], 2);

        // A tool call between: the next words are a message of their own.
        t.tool(&json!({ "toolCallId": "t1", "title": "Read a.rs", "kind": "read", "status": "pending" }));
        t.chunk("agent", "Done.", None);
        assert_eq!(texts(&t, seen), [(3, "tool".into(), "Read a.rs".into()), (4, "agent".into(), "Done.".into())]);

        // An update changes the entry in place, and only it is new.
        let seen = t.since("", 0)["rev"].as_u64().unwrap();
        t.tool(&json!({ "toolCallId": "t1", "status": "completed", "rawInput": { "file_path": "a.rs" }, "content": [{ "type": "content", "content": { "type": "text", "text": "fn main" } }] }));
        // The core API's entry has what the card draws; the bridges' history does not.
        assert_eq!((t.item(3).unwrap()["input"]["file_path"].as_str(), t.item(3).unwrap()["content"][0]["type"].as_str()), (Some("a.rs"), Some("content")));
        assert!(t.since("", 0)["entries"][3].get("content").is_none());
        t.tool_output("t1", &"x".repeat(OUTPUT + 10));
        t.tool_exit("t1", Some(0));
        let changed = t.since("", seen);
        assert_eq!(changed["reset"], false);
        assert_eq!(changed["entries"].as_array().unwrap().len(), 1);
        let tool = &changed["entries"][0];
        assert_eq!((tool["title"].as_str(), tool["status"].as_str(), tool["exit"].as_i64()), (Some("Read a.rs"), Some("completed"), Some(0)));
        // The bridges get the short tail they always had; the core API the longer one.
        assert_eq!(tool["output"].as_str().unwrap().len(), BRIDGE_OUTPUT);
        assert_eq!(t.item(3).unwrap()["output"].as_str().unwrap().len(), OUTPUT);
        assert!(t.since("", t.since("", 0)["rev"].as_u64().unwrap())["entries"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_tool_left_without_a_result_is_over_once_settled() {
        let mut t = Transcript::default();
        t.push(json!({ "kind": "user", "text": "hi" }));
        t.tool(&json!({ "toolCallId": "t1", "title": "note search", "kind": "other", "status": "pending" }));
        assert_eq!(t.item(1).unwrap()["status"], "pending");
        t.settle();
        assert_eq!(t.item(1).unwrap()["status"], "done");
    }

    /// A conversation as the API's subscriber sees it, after each flush.
    fn followed(t: &mut Transcript) -> (crate::api::Store, crate::api::Subscription, crate::api::Mirror) {
        let hub = crate::api::Hub::manual(crate::api::Limits::default());
        t.publish_to(hub.store("conversation/1"));
        let sub = hub.connect(crate::api::Principal::Window).subscribe("conversation/1", || {}).unwrap();
        let mut mirror = crate::api::Mirror::default();
        for m in sub.drain() {
            mirror.apply(&m);
        }
        (hub.store("conversation/1"), sub, mirror)
    }

    fn sync(store: &crate::api::Store, sub: &crate::api::Subscription, mirror: &mut crate::api::Mirror) -> Vec<crate::api::Message> {
        store.flush();
        let got = sub.drain();
        for m in &got {
            assert_ne!(mirror.apply(m), crate::api::Applied::Gap);
        }
        got
    }

    fn brief(mirror: &crate::api::Mirror) -> Vec<String> {
        mirror.items.iter().map(|e| format!("{} {} {} {}", e["id"].as_str().unwrap(), e["turn_id"].as_str().unwrap(), e["kind"].as_str().unwrap(), e["status"].as_str().unwrap())).collect()
    }

    #[test]
    fn the_api_follows_the_conversation_entry_by_entry() {
        let mut t = Transcript::default();
        t.push(json!({ "kind": "notice", "text": "Started.", "class": "dim" }));
        let (store, sub, mut mirror) = followed(&mut t);
        assert_eq!(brief(&mirror), ["e1 t0 notice done"]);

        t.push(json!({ "kind": "user", "text": "hi" }));
        t.chunk("agent", "Hel", Some("m1"));
        let got = sync(&store, &sub, &mut mirror);
        t.chunk("agent", "lo", Some("m1"));
        t.chunk("agent", "Again", Some("m2"));
        let streamed = sync(&store, &sub, &mut mirror);
        assert_eq!(got.len() + streamed.len(), 2, "one message a flush");
        // Another message of the agent's in it: the whole entry, with its message id.
        assert_eq!(
            serde_json::to_value(&streamed[0]).unwrap()["ops"],
            json!([{ "op": "upsert", "item": { "id": "e3", "kind": "agent", "text": "Hello\n\nAgain", "message": "m2", "turn_id": "t1", "status": "streaming" } }])
        );
        t.chunk("agent", "!", Some("m2"));
        let more = sync(&store, &sub, &mut mirror);
        assert_eq!(serde_json::to_value(&more[0]).unwrap()["ops"], json!([{ "op": "append", "id": "e3", "field": "text", "text": "!" }]));
        assert_eq!(brief(&mirror), ["e1 t0 notice done", "e2 t1 user done", "e3 t1 agent streaming"]);

        t.tool(&json!({ "toolCallId": "call_1", "title": "Run ls", "kind": "execute", "status": "in_progress" }));
        t.tool_output("call_1", "a.rs\n");
        sync(&store, &sub, &mut mirror);
        assert_eq!(brief(&mirror)[2..], ["e3 t1 agent done", "e4 t1 tool streaming"]);
        assert_eq!((mirror.items[3]["call"].as_str(), mirror.items[3]["output"].as_str()), (Some("call_1"), Some("a.rs\n")));
        t.tool(&json!({ "toolCallId": "call_1", "status": "failed" }));
        t.push(json!({ "kind": "turn", "seconds": 3 }));
        // The next message: another turn.
        t.push(json!({ "kind": "user", "text": "again" }));
        sync(&store, &sub, &mut mirror);
        assert_eq!(brief(&mirror)[3..], ["e4 t1 tool failed", "e5 t1 turn done", "e6 t2 user done"]);

        let mut all = Vec::new();
        for i in 0..t.entries.len() {
            all.push(t.item(i).unwrap());
        }
        assert_eq!(mirror.items, all, "the subscriber has what the core has");

        // Emptied (a new conversation): a resync, and ids never given again.
        t.clear();
        t.chunk("user", "fresh", None);
        let got = sync(&store, &sub, &mut mirror);
        assert_eq!(serde_json::to_value(&got[0]).unwrap()["reason"], "reset");
        assert_eq!(brief(&mirror), ["e7 t3 user done"]);
    }

    #[test]
    fn questions_wait_as_entries_until_answered_or_dropped() {
        let mut t = Transcript::default();
        let (store, sub, mut mirror) = followed(&mut t);
        t.push(json!({ "kind": "user", "text": "clean up" }));
        let asked = t.question(json!({ "kind": "question", "text": "Allow Bash?", "detail": "rm -r build", "options": [{ "id": "a", "name": "Allow", "kind": "allow_once" }] }));
        let form = t.question(json!({ "kind": "question", "text": "Which colour?", "form": { "type": "object" } }));
        sync(&store, &sub, &mut mirror);
        assert_eq!(brief(&mirror), ["e1 t1 user done", "e2 t1 question awaiting_user", "e3 t1 question awaiting_user"]);
        assert_eq!(mirror.items[1]["options"][0]["kind"], "allow_once");
        t.settled(&asked, "→ Allow");
        t.settled(&form, "Cancelled");
        sync(&store, &sub, &mut mirror);
        assert_eq!(brief(&mirror)[1..], ["e2 t1 question done", "e3 t1 question cancelled"]);
        assert_eq!((mirror.items[1]["answer"].as_str(), mirror.items[2]["answer"].as_str()), (Some("Allow"), Some("Cancelled")));
    }

    #[test]
    fn usage_items_say_the_limits_in_api_times_and_words() {
        let account = account_item(&json!({ "plan": "max", "windows": [{ "kind": "seven_day", "utilization": 0.06, "resetsAt": 1_800_000_000, "seenAt": 1_799_990_000 }] }));
        assert_eq!(account["id"], "account");
        assert_eq!(account["windows"][0]["resets_at"], "2027-01-15T08:00:00Z");
        assert_eq!(crate::api::seconds(&account["windows"][0]["resets_at"]), Some(1_800_000_000));
        let item = json!({ "id": "3", "kind": "agent", "used": 29_000, "size": 1_000_000, "cost": { "amount": 0.123, "currency": "USD" }, "limit": { "kind": "five_hour", "utilization": 0.38, "resets_at": null } });
        let (cost, limit) = crate::agent::spend_words(&item);
        assert_eq!(cost.as_deref(), Some("$0.12"));
        assert_eq!(limit, Some(("5h 38%".to_owned(), "5-hour limit: 38% used".to_owned())));
        assert_eq!(crate::agent::spend_words(&json!({ "cost": null, "limit": null })), (None, None));
    }

    #[test]
    fn the_last_reply_is_what_came_after_the_last_tool_in_this_turn() {
        let view = Recorded::new();
        view.user("hi");
        assert_eq!(view.last_reply(), None);
        view.agent_text_with("Looking.", None);
        view.tool(&json!({ "toolCallId": "t1", "title": "Read" }));
        assert_eq!(view.last_reply(), None);
        view.agent_text_with("Done.", None);
        view.turn_done(3, &[]);
        assert_eq!(view.last_reply().as_deref(), Some("Done."));
        view.user("next");
        assert_eq!(view.last_reply(), None);
    }

    #[test]
    fn messages_taken_back_go_before_the_draft_a_blank_line_apart() {
        let view = Recorded::new();
        view.set_draft("and then this", Vec::new());
        let returned = view.draft_returned();
        view.restore_unsent(vec![("fix tests".into(), Vec::new()), ("then commit".into(), Vec::new())]);
        assert_eq!(view.draft(), "fix tests\n\nthen commit\n\nand then this");
        assert_ne!(view.draft_returned(), returned, "a client that has not read them can tell");
    }

    #[test]
    fn what_fills_the_context_is_in_usage_and_stays() {
        let recorded = Recorded::new();
        *recorded.agent.borrow_mut() = Some("9".to_owned());
        recorded.set_context_parts(vec![("System prompt".to_owned(), 3000), ("Messages".to_owned(), 12_000)], Some(160_000));
        let usage = crate::api::hub().store(USAGE);
        let item = usage.get("9").unwrap();
        assert_eq!((item["parts"][1]["name"].as_str(), item["parts"][1]["tokens"].as_u64(), item["compacts_at"].as_u64()), (Some("Messages"), Some(12_000), Some(160_000)));
        // A usage report after: the parts kept.
        recorded.usage_update(&json!({ "used": 15_000, "size": 200_000 }));
        let item = usage.get("9").unwrap();
        assert_eq!((item["used"].as_u64(), item["parts"].as_array().map(Vec::len)), (Some(15_000), Some(2)));
    }

    #[test]
    fn emptied_it_says_so() {
        let mut t = Transcript::default();
        t.push(json!({ "kind": "user", "text": "old" }));
        let seen = t.since("", 0)["rev"].as_u64().unwrap();
        t.clear();
        t.chunk("user", "new", None);
        let after = t.since("", seen);
        assert_eq!(after["reset"], true);
        assert_eq!(texts(&t, seen), [(0, "user".into(), "new".into())]);
        // A reader from before loom started again: all of it.
        assert_eq!(t.since("another", 2)["reset"], true);
        assert_eq!(t.since("", 999)["reset"], true);
    }

    #[test]
    fn the_running_call_counts_from_the_first_of_its_repeats() {
        let mut t = Transcript::default();
        let call = |t: &mut Transcript, id: &str, title: &str, status: &str, started: u64| {
            t.tool(&json!({ "toolCallId": id, "title": title, "kind": "other", "status": status }));
            let i = t.tools[id];
            t.entries[i].1["started"] = json!(started);
        };
        call(&mut t, "old", "Waiting for job test", "in_progress", 500);
        call(&mut t, "a", "Read a.rs", "completed", 1000);
        call(&mut t, "w1", "Waiting for job test", "completed", 2000);
        call(&mut t, "w2", "Waiting for job test", "completed", 3000);
        call(&mut t, "w3", "Waiting for job test", "in_progress", 4000);
        assert_eq!(t.running_tool(900), Some(("w3".into(), "Waiting for job test".into(), "other".into(), 2000)), "back to the first of the run, not across another call nor before the turn");
        call(&mut t, "w3", "Waiting for job test", "completed", 4000);
        assert_eq!(t.running_tool(900), None);
        // A subagent's launch card runs as long as it does: not the agent's own call.
        t.tool(&json!({ "toolCallId": "s", "title": "Subagent · look", "status": "in_progress", "subagent": "s" }));
        assert_eq!(t.running_tool(900), None);
    }
}
