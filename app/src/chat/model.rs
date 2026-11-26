//! A conversation's items (loomd's `conversation/<agent>`) as messages ready to draw. Tool
//! calls in a row are one message, a group: folded into one line once three or more have all
//! finished well with no edit to see, each call opening to its detail (its diffs, its output).

use std::collections::HashSet;
use std::ops::Range;

use loom_proto::blocks::{self, Block};
use loom_proto::markdown::{self, Segment};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    User,
    Agent,
    /// One quiet line: a tool call, a notice, anything else.
    Tool,
    /// A question the agent asks: a permission, or a form to fill in.
    Question,
}

/// A question as the chat draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// Its entry id (what `answer` names).
    pub entry: String,
    pub title: String,
    pub detail: String,
    /// A permission question's options: id, name, kind (allow_once, reject_once…).
    pub options: Vec<(String, String, String)>,
    /// A form question's JSON Schema.
    pub form: Option<Value>,
    /// Still waiting for an answer.
    pub waiting: bool,
    /// How it was answered.
    pub answer: String,
}

/// A message: who it is from and its blocks; a group of tool calls has its `tools` instead.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
    pub tools: Vec<Tool>,
    /// A group drawn as one line.
    pub folded: bool,
    /// What a click on the group's line (or a call's) flips: its id.
    pub id: String,
    pub question: Option<Question>,
    /// Still being written (a streaming reply): its diagrams wait until it is whole.
    pub streaming: bool,
}

impl Message {
    pub fn new(role: Role, blocks: Vec<Block>) -> Message {
        Message { role, blocks, tools: Vec::new(), folded: false, id: String::new(), question: None, streaming: false }
    }
}

/// One tool call of a group.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub id: String,
    pub title: String,
    /// pending, streaming, awaiting_user, done, failed, cancelled.
    pub status: String,
    pub detail: Vec<Detail>,
    /// Its detail shown.
    pub open: bool,
}

/// What a tool call shows when opened.
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    /// A file's changed lines: '-' removed, '+' added.
    Diff { path: String, lines: Vec<(char, String)> },
    /// Text: what it printed (its last lines), or what it said.
    Text(String),
}

/// Diffs this small open by themselves (as the GTK window's).
const SMALL_DIFF: usize = 40;
/// A call's printed output: its last lines shown.
const OUTPUT_LINES: usize = 60;

/// What a message is drawn from: an item changes its message only when one of these does.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: String,
    pub kind: String,
    pub text: String,
    /// Still being written.
    pub streaming: bool,
}

/// Whether the chat draws `item` (not thinking or turn marks).
pub fn drawn(item: &Value) -> bool {
    !matches!(item["kind"].as_str(), Some("thought" | "turn")) && item["id"].is_string()
}

/// A drawn item's id, kind and text, borrowed.
fn parts(item: &Value) -> (&str, &str, &str) {
    let kind = item["kind"].as_str().unwrap_or_default();
    let text = match kind {
        "tool" => item["title"].as_str().or(item["text"].as_str()),
        _ => item["text"].as_str().or(item["title"].as_str()),
    };
    (item["id"].as_str().unwrap_or_default(), kind, text.unwrap_or_default())
}

impl Source {
    /// A drawn item's source (see `drawn`).
    pub fn of(item: &Value) -> Source {
        let (id, kind, text) = parts(item);
        Source { id: id.to_owned(), kind: kind.to_owned(), text: text.to_owned(), streaming: item["status"] == "streaming" }
    }

    /// Its message: the user's text keeps its lines, the agent's is markdown, a group its tool
    /// calls, the rest one line. `fg` colours code the highlighter leaves plain; `toggled` holds
    /// the groups and calls the user opened or closed against how they start.
    pub fn message(&self, fg: [u8; 3], toggled: &HashSet<String>) -> Message {
        if self.kind == "tools" {
            return group(&self.id, &self.text, toggled);
        }
        if self.kind == "question" {
            return question(&self.id, &self.text);
        }
        Message { streaming: self.streaming, ..message(&self.kind, &self.text, fg) }
    }
}

/// The conversation's items from `start` on as sources, each with the items it covers: a tool
/// call and those right after it make one group (items not drawn, thinking, pass through).
pub fn sources_from(items: &[Value], start: usize) -> Vec<(Range<usize>, Source)> {
    let mut out: Vec<(Range<usize>, Source)> = Vec::new();
    let mut group: Vec<Value> = Vec::new();
    let mut group_start = 0;
    let close = |group: &mut Vec<Value>, from: usize, to: usize, out: &mut Vec<(Range<usize>, Source)>| {
        if group.is_empty() {
            return;
        }
        // Its own id (its first call's, marked): opening the group must not open that call.
        let id = format!("group-{}", group[0]["id"].as_str().unwrap_or_default());
        let text = serde_json::to_string(&*group).unwrap_or_default();
        out.push((from..to, Source { id, kind: "tools".into(), text, streaming: false }));
        group.clear();
    };
    for (ix, item) in items.iter().enumerate().skip(start) {
        if !drawn(item) {
            continue;
        }
        if item["kind"] == "tool" {
            if group.is_empty() {
                group_start = ix;
            }
            group.push(json!({
                "id": item["id"], "title": item["title"], "status": item["status"],
                "content": item["content"], "output": tail_lines(item["output"].as_str().unwrap_or_default(), OUTPUT_LINES),
            }));
            continue;
        }
        close(&mut group, group_start, ix, &mut out);
        out.push((ix..ix + 1, if item["kind"] == "question" { question_source(item) } else { Source::of(item) }));
    }
    close(&mut group, group_start, items.len(), &mut out);
    out
}

/// A question's source: what it asks and how it stands, as JSON (any of it changing redraws it).
fn question_source(item: &Value) -> Source {
    let keep = json!({
        "title": item["title"], "text": item["text"], "detail": item["detail"], "options": item["options"],
        "form": item["form"], "status": item["status"], "answer": item["answer"],
    });
    Source { id: item["id"].as_str().unwrap_or_default().to_owned(), kind: "question".into(), text: keep.to_string(), streaming: false }
}

/// A question's message from its source text.
fn question(entry: &str, text: &str) -> Message {
    let q: Value = serde_json::from_str(text).unwrap_or_default();
    let options = q["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            let id = o["id"].as_str().or(o["optionId"].as_str()).unwrap_or_default().to_owned();
            (id.clone(), o["name"].as_str().unwrap_or(&id).to_owned(), o["kind"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    let title = q["title"].as_str().or(q["text"].as_str()).unwrap_or("A question").to_owned();
    let question = Question {
        entry: entry.to_owned(),
        title,
        detail: q["detail"].as_str().unwrap_or_default().to_owned(),
        options,
        form: q["form"].is_object().then(|| q["form"].clone()),
        waiting: q["status"] == "awaiting_user",
        answer: q["answer"].as_str().unwrap_or_default().to_owned(),
    };
    Message { role: Role::Question, blocks: Vec::new(), tools: Vec::new(), folded: false, id: entry.to_owned(), question: Some(question), streaming: false }
}

/// A question's one line: what it asks, and its answer once given.
pub fn question_line(q: &Question) -> String {
    if q.answer.is_empty() { format!("? {}", q.title) } else { format!("? {} → {}", q.title, q.answer) }
}

/// The first message to make again when the item at `changed` changed (or was added: past
/// the end): the one covering it. A trailing group of tool calls is made again too when a call
/// is added after it, since the new call joins it.
pub fn first_changed(item_ix: &[Range<usize>], sources: &[Source], changed: usize) -> usize {
    let from = item_ix.partition_point(|r| r.end <= changed);
    if from == sources.len() && sources.last().is_some_and(|s| s.kind == "tools") { from - 1 } else { from }
}

/// The messages from `from` on, from the items as they are now: how many messages stay as
/// they were (counted from the start), and the new tail from `from` (the items each covers,
/// its source).
pub fn tail_from(item_ix: &[Range<usize>], sources: &[Source], items: &[Value], from: usize) -> (usize, Vec<(Range<usize>, Source)>) {
    let from = from.min(sources.len());
    let start = match item_ix.get(from) {
        Some(range) => range.start,
        None => item_ix.last().map_or(0, |r| r.end),
    };
    let tail = sources_from(items, start);
    let same = from + sources[from..].iter().zip(&tail).take_while(|(a, (_, b))| *a == b).count();
    (same, tail)
}

/// The last `n` lines of `text`.
fn tail_lines(text: &str, n: usize) -> &str {
    match text.trim_end().rmatch_indices('\n').nth(n.saturating_sub(1)) {
        Some((at, _)) => &text[at + 1..],
        None => text,
    }
}

/// A group's message from its source text (the calls as `sources_from` wrote them).
fn group(id: &str, text: &str, toggled: &HashSet<String>) -> Message {
    let calls: Vec<Value> = serde_json::from_str(text).unwrap_or_default();
    let tools: Vec<Tool> = calls
        .iter()
        .map(|c| {
            let id = c["id"].as_str().unwrap_or_default().to_owned();
            let mut detail = Vec::new();
            for content in c["content"].as_array().into_iter().flatten() {
                match content["type"].as_str() {
                    Some("diff") => detail.push(Detail::Diff {
                        path: content["path"].as_str().unwrap_or_default().to_owned(),
                        lines: changed_lines(content["oldText"].as_str().unwrap_or_default(), content["newText"].as_str().unwrap_or_default())
                            .into_iter()
                            .take(300)
                            .map(|(sign, line)| (sign, line.to_owned()))
                            .collect(),
                    }),
                    Some("content") => detail.extend(content["content"]["text"].as_str().map(|t| Detail::Text(t.to_owned()))),
                    _ => {}
                }
            }
            if let Some(output) = c["output"].as_str().filter(|o| !o.trim().is_empty()) {
                detail.push(Detail::Text(output.to_owned()));
            }
            let diff_lines: usize = detail.iter().map(|d| if let Detail::Diff { lines, .. } = d { lines.len() } else { 0 }).sum();
            let small_diff = diff_lines > 0 && diff_lines <= SMALL_DIFF;
            Tool { open: small_diff != toggled.contains(&id), id, title: c["title"].as_str().unwrap_or_default().to_owned(), status: c["status"].as_str().unwrap_or_default().to_owned(), detail }
        })
        .collect();
    let edits = tools.iter().any(|t| t.detail.iter().any(|d| matches!(d, Detail::Diff { .. })));
    let quiet = tools.len() >= 3 && !edits && tools.iter().all(|t| t.status == "done");
    Message { role: Role::Tool, blocks: Vec::new(), folded: quiet != toggled.contains(id), id: id.to_owned(), tools, question: None, streaming: false }
}

/// A tool message's line for row `row`: the group folded, one of its calls, or a plain line.
pub fn tool_line(m: &Message, row: usize) -> String {
    if m.tools.is_empty() {
        return m
            .blocks
            .iter()
            .filter_map(|b| if let Block::Text(lines) = b { Some(lines) } else { None })
            .flatten()
            .flat_map(|l| &l.spans)
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
    }
    if m.folded {
        return format!("✓ {} tool calls", m.tools.len());
    }
    let tool = &m.tools[row.min(m.tools.len() - 1)];
    let mark = match tool.status.as_str() {
        "done" => "✓",
        "failed" | "cancelled" => "✗",
        "awaiting_user" => "?",
        _ => "…",
    };
    format!("{mark} {}", tool.title)
}

/// The lines between what the old and new text share at either end, as removed and added
/// (the GTK window's diff).
pub fn changed_lines<'a>(old: &'a str, new: &'a str) -> Vec<(char, &'a str)> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let removed = old[prefix..old.len() - suffix].iter().map(|l| ('-', *l));
    let added = new[prefix..new.len() - suffix].iter().map(|l| ('+', *l));
    removed.chain(added).collect()
}

/// A message of `kind` ("user", "agent", anything else: one line) saying `text`.
pub fn message(kind: &str, text: &str, fg: [u8; 3]) -> Message {
    let (role, segments) = match kind {
        "user" => (Role::User, markdown::typed_segments(text.trim())),
        "agent" | "assistant" => (Role::Agent, markdown::segments(text)),
        _ => (Role::Tool, vec![Segment::Text(escape(text.lines().next().unwrap_or_default()))]),
    };
    Message::new(role, blocks::from_segments(&segments, fg))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn items_become_messages_by_kind() {
        let item = json!({"id": "e1", "kind": "user", "text": "hi\nthere"});
        let user = Source::of(&item);
        assert_eq!(user.message([255; 3], &HashSet::new()).role, Role::User);
        let tool = Source::of(&json!({"id": "e2", "kind": "tool", "title": "Read <a.rs>", "text": "…"}));
        assert_eq!(tool.text, "Read <a.rs>");
        let m = tool.message([255; 3], &HashSet::new());
        assert_eq!(m.role, Role::Tool);
        let Block::Text(lines) = &m.blocks[0] else { panic!("{m:?}") };
        assert_eq!(lines[0].spans[0].text, "Read <a.rs>", "markup escaped, then read back as text");
        assert!(!drawn(&json!({"id": "e3", "kind": "thought", "text": "hmm"})));
    }

    fn call(id: &str, status: &str) -> Value {
        json!({"id": id, "kind": "tool", "title": format!("Read {id}"), "status": status})
    }

    #[test]
    fn tool_calls_in_a_row_are_one_group_folded_once_three_finish_well() {
        let items = vec![
            json!({"id": "e1", "kind": "user", "text": "go"}),
            call("e2", "done"),
            json!({"id": "e3", "kind": "thought", "text": "…"}),
            call("e4", "done"),
            call("e5", "done"),
            json!({"id": "e6", "kind": "agent", "text": "ok"}),
        ];
        let sources = sources_from(&items, 0);
        let ranges: Vec<_> = sources.iter().map(|(r, s)| (r.clone(), s.kind.as_str())).collect();
        assert_eq!(ranges, [(0..1, "user"), (1..5, "tools"), (5..6, "agent")]);
        let none = HashSet::new();
        let m = sources[1].1.message([255; 3], &none);
        assert_eq!((m.tools.len(), m.folded), (3, true));
        let opened = HashSet::from(["group-e2".to_owned()]);
        let m = sources[1].1.message([255; 3], &opened);
        assert!(!m.folded, "a click opens it");
        assert!(!m.tools[0].open, "and only it, not its first call");
        let running = sources_from(&[call("e2", "done"), call("e4", "done"), call("e5", "streaming")], 0);
        assert!(!running[0].1.message([255; 3], &none).folded, "not while one still runs");
    }

    #[test]
    fn a_permission_question_has_its_options_and_waits() {
        let item = json!({"id": "e9", "kind": "question", "status": "awaiting_user", "title": "Run cargo test?",
            "options": [{"id": "allow", "name": "Allow", "kind": "allow_once"}, {"id": "deny", "name": "Deny", "kind": "reject_once"}]});
        let sources = sources_from(&[item], 0);
        let m = sources[0].1.message([255; 3], &HashSet::new());
        let q = m.question.unwrap();
        assert!(q.waiting);
        assert_eq!(q.options[1], ("deny".into(), "Deny".into(), "reject_once".into()));
        assert_eq!(question_line(&q), "? Run cargo test?");
    }

    /// The incremental update (what changed, then the messages from there) gives what a whole
    /// parse of the same items gives, step by step: tool calls coming one by one into a group,
    /// a reply streaming, thinking in between, a question.
    #[test]
    fn updating_bit_by_bit_equals_parsing_it_whole() {
        let mut items: Vec<Value> = Vec::new();
        let (mut sources, mut ranges): (Vec<Source>, Vec<Range<usize>>) = (Vec::new(), Vec::new());
        let steps: Vec<Box<dyn Fn(&mut Vec<Value>) -> usize>> = vec![
            Box::new(|i| { i.push(json!({"id": "e1", "kind": "user", "text": "go"})); i.len() - 1 }),
            Box::new(|i| { i.push(call("e2", "streaming")); i.len() - 1 }),
            Box::new(|i| { i.push(call("e3", "streaming")); i.len() - 1 }),
            Box::new(|i| { i[1]["status"] = json!("done"); 1 }),
            Box::new(|i| { i.push(json!({"id": "e4", "kind": "thought", "text": "hm"})); i.len() - 1 }),
            Box::new(|i| { i.push(call("e5", "done")); i.len() - 1 }),
            Box::new(|i| { i[2]["status"] = json!("done"); 2 }),
            Box::new(|i| { i.push(json!({"id": "e6", "kind": "agent", "text": "Do", "status": "streaming"})); i.len() - 1 }),
            Box::new(|i| { i[5]["text"] = json!("Done, all"); 5 }),
            Box::new(|i| { i[5]["status"] = json!("done"); 5 }),
            Box::new(|i| { i.push(json!({"id": "e7", "kind": "question", "status": "awaiting_user", "title": "Go on?"})); i.len() - 1 }),
            Box::new(|i| { i[6]["status"] = json!("done"); 6 }),
            Box::new(|i| { i.push(call("e8", "done")); i.len() - 1 }),
        ];
        for (n, step) in steps.iter().enumerate() {
            let changed = step(&mut items);
            let from = first_changed(&ranges, &sources, changed);
            let (same, tail) = tail_from(&ranges, &sources, &items, from);
            sources.truncate(same);
            sources.extend(tail[same - from.min(same)..].iter().map(|(_, s)| s.clone()));
            ranges.truncate(from.min(ranges.len()));
            ranges.extend(tail.iter().map(|(r, _)| r.clone()));
            let whole = sources_from(&items, 0);
            assert_eq!(sources, whole.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>(), "step {n}");
            assert_eq!(ranges, whole.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(), "step {n}");
        }
        let groups = sources.iter().filter(|s| s.kind == "tools").count();
        assert_eq!(groups, 2, "e2, e3, e5 in one group (thinking between), e8 in another");
    }

    #[test]
    fn a_small_edit_opens_by_itself_and_keeps_its_group_open() {
        let edit = json!({"id": "e2", "kind": "tool", "title": "Edit a.rs", "status": "done",
            "content": [{"type": "diff", "path": "a.rs", "oldText": "a\nb\nc", "newText": "a\nB\nc"}]});
        let items = vec![call("e1", "done"), edit, call("e3", "done")];
        let m = sources_from(&items, 0)[0].1.message([255; 3], &HashSet::new());
        assert!(!m.folded);
        assert!(m.tools[1].open);
        assert_eq!(m.tools[1].detail, [Detail::Diff { path: "a.rs".into(), lines: vec![('-', "b".into()), ('+', "B".into())] }]);
        assert_eq!(tail_lines("1\n2\n3\n", 2), "2\n3\n");
    }
}
