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
    /// A review's findings card (loom_findings) instead of a question: its findings.
    pub findings: Option<Vec<Finding>>,
}

impl Question {
    /// The option Alt+Y (`allow`) or Alt+N answers: allowing once, or denying. Never a
    /// lasting allow, and never by place, so a key means the same in every prompt.
    pub fn keyed(&self, allow: bool) -> Option<usize> {
        self.options.iter().position(|(_, _, kind)| if allow { kind == "allow_once" } else { kind.starts_with("reject") })
    }
}

/// One finding of a review's card.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// important, nit or pre-existing.
    pub severity: String,
    pub file: String,
    pub line: Option<u64>,
    pub summary: String,
    pub detail: String,
    /// Fix (true) or Skip: important ones start as Fix, a click flips it.
    pub fix: bool,
}

/// The toggle key of finding `n` of card `entry` (kept in the chat's `toggled`).
pub fn fix_key(entry: &str, n: usize) -> String {
    format!("fix:{n}:{entry}")
}

/// The key marking card `entry`'s findings sent (kept in the chat's `toggled`).
pub fn sent_key(entry: &str) -> String {
    format!("sent:{entry}")
}

/// The card a fix or sent key belongs to.
pub fn card_of(key: &str) -> Option<&str> {
    key.strip_prefix("sent:").or_else(|| key.strip_prefix("fix:")?.split_once(':').map(|(_, entry)| entry))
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
    /// A notice's button ("Undo its changes to files"): pressed by its entry, `id` (none: it
    /// opens whether to trust the project).
    pub button: Option<String>,
    /// The pictures a message of the user's was sent with (their blob ids in loomd).
    pub images: Vec<String>,
}

impl Message {
    pub fn new(role: Role, blocks: Vec<Block>) -> Message {
        Message { role, blocks, tools: Vec::new(), folded: false, id: String::new(), question: None, streaming: false, button: None, images: Vec::new() }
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
    /// A command's text (Bash), its exit code once it ended, and how long it ran (ms).
    pub command: Option<String>,
    pub exit: Option<i64>,
    pub ran_ms: Option<u64>,
    /// When it started (Unix ms, loomd's clock), for how long one under way has run.
    pub started: Option<u64>,
    /// The file it worked on (to open it).
    pub path: Option<String>,
}

/// What a tool call shows when opened.
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    /// A file's changes: hunks of numbered, coloured lines.
    Diff { path: String, hunks: Vec<loom_proto::diff::Hunk> },
    /// Text: what it printed (its last lines), or what it said.
    Text(String),
}

/// Diffs this small open by themselves.
const SMALL_DIFF: usize = 40;
/// A diff's lines drawn in the chat at most (whole hunks).
const DIFF_LINES: usize = 400;
/// A call's printed output: its last lines shown.
const OUTPUT_LINES: usize = 60;
/// A line of a call's output or text drawn at most this long (chars): GPUI lays a line out
/// whole, so one minified file or base64 blob would stall every frame that shows it.
const LINE_CHARS: usize = 2_000;

/// The button of a notice about a project not trusted yet: it opens the question.
const TRUST: &str = "Trust…";

/// What a message is drawn from: an item changes its message only when one of these does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub id: String,
    pub kind: String,
    pub text: String,
    /// Still being written.
    pub streaming: bool,
    /// A notice's button, until it is pressed.
    pub button: Option<String>,
    /// That button is the window's own (`TRUST`), not loomd's to press.
    pub trust: bool,
    /// The pictures sent with it (blob ids).
    pub images: Vec<String>,
    /// A group's finished turn, folded to one line (see `Fold`).
    pub fold: Option<Fold>,
}

/// A finished turn's tool calls folded away, on each of its groups: the key a click on its
/// line flips, and on its first group that line ("7 tools · 2 files edited · 2 min 06 s").
/// Its failed calls stay shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fold {
    pub key: String,
    pub summary: Option<String>,
}

/// Kept in `toggled`: every finished turn's calls shown (Alt+O).
pub const ALL_TOOLS: &str = "all-tools";

/// Where the turn holding item `at` begins: its user message (the start, before the first).
pub fn turn_start(items: &[Value], at: usize) -> usize {
    items[..(at + 1).min(items.len())].iter().rposition(|i| i["kind"] == "user").unwrap_or(0)
}

/// Where it ends: the next user message, or the end.
fn turn_end(items: &[Value], at: usize) -> usize {
    items.iter().skip(at + 1).position(|i| i["kind"] == "user").map_or(items.len(), |n| at + 1 + n)
}

/// The items before this one are of finished turns: all of them while the agent is not
/// `running`; else up to the turn under way, from the first message after the last turn's end
/// (a message sent while it works stays in it).
pub fn settled(items: &[Value], running: bool) -> usize {
    if !running {
        return items.len();
    }
    let mark = items.iter().rposition(|i| i["kind"] == "turn").map_or(0, |m| m + 1);
    items[mark..].iter().position(|i| i["kind"] == "user").map_or(mark, |u| mark + u)
}

/// A review's findings (loom_findings) the agent itself reported, done: a card of its own (a
/// subagent's can't be answered, so it stays a call).
fn findings_card(item: &Value) -> bool {
    item["kind"] == "tool" && item["tool"] == "findings" && item["status"] == "completed" && item["parent"].is_null() && item["input"]["findings"].as_array().is_some_and(|f| !f.is_empty())
}

/// A call drawn in a group.
fn grouped(item: &Value) -> bool {
    item["kind"] == "tool" && drawn(item) && !findings_card(item)
}

/// The fold of the group whose first call is item `at`: none while its turn is not finished
/// (before `settled`).
fn fold_of(items: &[Value], at: usize, settled: usize) -> Option<Fold> {
    let end = turn_end(items, at);
    if end > settled {
        return None;
    }
    let start = turn_start(items, at);
    let key = format!("turn-{}", items[start]["id"].as_str().unwrap_or_default());
    let turn = &items[start..end];
    let summary = (!items[start..at].iter().any(grouped)).then(|| {
        let calls = turn.iter().filter(|i| grouped(i)).count();
        let marks: Vec<&Value> = turn.iter().filter(|i| i["kind"] == "turn").collect();
        // The files the turn's end counted (a shell command's writes too), else those its calls edited.
        let mut files: HashSet<&str> = marks.iter().flat_map(|m| m["files"].as_array().into_iter().flatten()).filter_map(Value::as_str).collect();
        if files.is_empty() {
            files = turn.iter().filter(|i| grouped(i)).flat_map(|i| i["content"].as_array().into_iter().flatten()).filter(|c| c["type"] == "diff").filter_map(|c| c["path"].as_str()).collect();
        }
        let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        let mut line = plural(calls, "tool");
        if !files.is_empty() {
            line.push_str(&format!(" · {} edited", plural(files.len(), "file")));
        }
        if let Some(seconds) = marks.iter().filter_map(|m| m["seconds"].as_u64()).reduce(|a, b| a + b) {
            line.push_str(&format!(" · {}", running_label(seconds * 1000)));
        }
        line
    });
    Some(Fold { key, summary })
}

/// Whether the chat draws `item`: not turn marks, and thinking only with "Show thinking" on.
pub fn drawn(item: &Value) -> bool {
    let shown = match item["kind"].as_str() {
        Some("turn") => false,
        Some("thought") => loom_core::settings::get().show_thinking,
        _ => true,
    };
    shown && item["id"].is_string()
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
        let trust = item["opens"] == "trust";
        let button = if trust { Some(TRUST.to_owned()) } else { item["button"].as_str().map(str::to_owned) };
        Source { id: id.to_owned(), kind: kind.to_owned(), text: text.to_owned(), streaming: item["status"] == "streaming", button, trust, images: item["images"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(str::to_owned)).collect(), fold: None }
    }

    /// Its message: the user's text keeps its lines, the agent's is markdown, a group its tool
    /// calls, the rest one line. `fg` colours code the highlighter leaves plain; `toggled` holds
    /// the groups and calls the user opened or closed against how they start.
    pub fn message(&self, fg: [u8; 3], toggled: &HashSet<String>) -> Message {
        self.message_with(fg, toggled, |lang, code| blocks::highlight(lang, code, fg))
    }

    /// As `message`, code coloured by `colour(lang, code)`.
    fn message_with(&self, fg: [u8; 3], toggled: &HashSet<String>, colour: impl FnMut(&str, &str) -> Vec<Vec<blocks::Run>>) -> Message {
        if self.kind == "tools" {
            return group(&self.id, &self.text, self.fold.as_ref(), toggled, fg);
        }
        if self.kind == "question" {
            return question(&self.id, &self.text);
        }
        if self.kind == "findings" {
            return findings(&self.id, &self.text, toggled);
        }
        if self.kind == "thought" {
            return thought(&self.id, &self.text, self.streaming, toggled);
        }
        let button = self.button.clone();
        // (the window's own: no entry to press)
        let id = if button.is_some() && !self.trust { self.id.clone() } else { String::new() };
        Message { streaming: self.streaming, button, id, images: self.images.clone(), ..message_with(&self.kind, &self.text, colour) }
    }
}

/// A streaming reply's blocks up to its last finished block (`finished_up_to`), kept between
/// pacer frames: each frame parses only the open tail, not the whole reply again.
#[derive(Default)]
pub struct StreamCache {
    id: String,
    fg: [u8; 3],
    cut: usize,
    blocks: Vec<Block>,
    /// The open tail's code blocks, in order, each highlighted to its last whole line.
    resumes: Vec<Option<blocks::Resume>>,
}

/// Where a reply's finished blocks end: just past its last blank line outside a code fence
/// (0: none yet). What comes after can't change what is before it.
pub fn finished_up_to(text: &str) -> usize {
    let (mut fence, mut cut, mut at) = (false, 0, 0);
    for line in text.split_inclusive('\n') {
        at += line.len();
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fence = !fence;
        } else if !fence && line.ends_with('\n') && line.trim().is_empty() {
            cut = at;
        }
    }
    cut
}

impl Source {
    /// As `message`, but a streaming reply reuses `cache`'s finished blocks and parses only
    /// the rest; once it is done, it is parsed whole once more, its code colours kept.
    pub fn message_cached(&self, fg: [u8; 3], toggled: &HashSet<String>, cache: &mut StreamCache) -> Message {
        let agent = matches!(self.kind.as_str(), "agent" | "assistant");
        if !agent || !self.streaming && (cache.id != self.id || cache.fg != fg) {
            return self.message(fg, toggled);
        }
        if !self.streaming {
            // Done: parsed whole once more, each code block's colours taken from the stream's
            // (a 30k-character reply's four blocks took 23 ms to highlight again).
            let StreamCache { blocks: done, resumes, .. } = cache;
            return self.message_with(fg, toggled, |lang, code| {
                let kept = done.iter().find_map(|b| match b {
                    Block::Code { lang: l, code: c, lines } if l == lang && c == code => Some(lines.clone()),
                    _ => None,
                });
                kept.unwrap_or_else(|| match resumes.iter_mut().find(|r| r.as_ref().is_some_and(|r| r.fits(lang, code, fg))) {
                    Some(resume) => blocks::highlight_resume(resume, lang, code, fg),
                    None => blocks::highlight(lang, code, fg),
                })
            });
        }
        let cut = finished_up_to(&self.text);
        if cache.id != self.id || cache.fg != fg || cut < cache.cut {
            *cache = StreamCache { id: self.id.clone(), fg, ..Default::default() };
        }
        if cut > cache.cut {
            // The finished part begins where the open tail did: its code blocks are the tail's.
            let more = blocks::from_segments_with(&markdown::segments(&self.text[cache.cut..cut]), resumed(&mut cache.resumes, fg));
            join(&mut cache.blocks, more);
            cache.cut = cut;
            cache.resumes.clear();
        }
        let mut all = cache.blocks.clone();
        let open = blocks::from_segments_with(&markdown::segments(&self.text[cut..]), resumed(&mut cache.resumes, fg));
        join(&mut all, open);
        Message { streaming: true, ..Message::new(Role::Agent, all) }
    }
}

/// Colours for one parse's code blocks in order, the n-th kept in `resumes[n]`.
fn resumed(resumes: &mut Vec<Option<blocks::Resume>>, fg: [u8; 3]) -> impl FnMut(&str, &str) -> Vec<Vec<blocks::Run>> + '_ {
    let mut n = 0;
    move |lang, code| {
        if resumes.len() <= n {
            resumes.push(None);
        }
        n += 1;
        blocks::highlight_resume(&mut resumes[n - 1], lang, code, fg)
    }
}

/// `more` after `blocks`, as one parse of both would have them: text meeting text across the
/// cut (a blank line) is one block, a blank line between.
fn join(blocks: &mut Vec<Block>, more: Vec<Block>) {
    let mut more = more.into_iter();
    if let (Some(Block::Text(last)), Some(first)) = (blocks.last_mut(), more.as_slice().first())
        && let Block::Text(lines) = first
    {
        last.push(blocks::Line { kind: blocks::LineKind::Blank, spans: Vec::new(), rtl: false });
        last.extend(lines.iter().cloned());
        more.next();
    }
    blocks.extend(more);
}

/// The conversation's items from `start` on as sources, each with the items it covers: a tool
/// call and those right after it make one group (items not drawn, thinking, pass through).
/// Groups of turns finished before `settled` fold (`settled`).
pub fn sources_from(items: &[Value], start: usize, settled: usize) -> Vec<(Range<usize>, Source)> {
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
        let fold = fold_of(items, from, settled);
        out.push((from..to, Source { id, kind: "tools".into(), text, fold, ..Default::default() }));
        group.clear();
    };
    for (ix, item) in items.iter().enumerate().skip(start) {
        if !drawn(item) {
            continue;
        }
        // Thinking between calls stays in their group, as a row of its own.
        if item["kind"] == "thought" && !group.is_empty() {
            group.push(json!({ "id": item["id"], "thought": item["text"], "status": item["status"] }));
            continue;
        }
        // A review's findings card: sent once the user has said anything after it.
        if findings_card(item) {
            close(&mut group, group_start, ix, &mut out);
            let sent = items[ix + 1..].iter().any(|i| i["kind"] == "user");
            let text = json!({ "title": item["title"], "findings": item["input"]["findings"], "sent": sent }).to_string();
            out.push((ix..ix + 1, Source { id: item["id"].as_str().unwrap_or_default().to_owned(), kind: "findings".into(), text, ..Default::default() }));
            continue;
        }
        if item["kind"] == "tool" {
            if group.is_empty() {
                group_start = ix;
            }
            group.push(json!({
                "id": item["id"], "title": item["title"], "status": item["status"],
                "content": item["content"], "output": tail_lines(item["output"].as_str().unwrap_or_default(), OUTPUT_LINES),
                "input": item["input"], "locations": item["locations"], "exit": item["exit"], "started": item["started"], "ended": item["ended"],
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
    Source { id: item["id"].as_str().unwrap_or_default().to_owned(), kind: "question".into(), text: keep.to_string(), ..Default::default() }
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
        findings: None,
    };
    Message { role: Role::Question, blocks: Vec::new(), tools: Vec::new(), folded: false, id: entry.to_owned(), question: Some(question), streaming: false, button: None, images: Vec::new() }
}

/// A findings card's message from its source text: Fix or Skip as the user left each.
fn findings(entry: &str, text: &str, toggled: &HashSet<String>) -> Message {
    let input: Value = serde_json::from_str(text).unwrap_or_default();
    let findings: Vec<Finding> = input["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(n, f)| {
            let severity = f["severity"].as_str().unwrap_or("nit").to_owned();
            Finding {
                fix: (severity == "important") != toggled.contains(&fix_key(entry, n)),
                severity,
                file: f["file"].as_str().unwrap_or_default().to_owned(),
                line: f["line"].as_u64(),
                summary: f["summary"].as_str().unwrap_or_default().to_owned(),
                detail: f["detail"].as_str().unwrap_or_default().to_owned(),
            }
        })
        .collect();
    let question = Question {
        entry: entry.to_owned(),
        title: input["title"].as_str().unwrap_or("Review").to_owned(),
        detail: String::new(),
        options: Vec::new(),
        form: None,
        waiting: false,
        answer: if input["sent"] == true || toggled.contains(&sent_key(entry)) { "sent".into() } else { String::new() },
        findings: Some(findings),
    };
    Message { role: Role::Question, blocks: Vec::new(), tools: Vec::new(), folded: false, id: entry.to_owned(), question: Some(question), streaming: false, button: None, images: Vec::new() }
}

/// The message asking the agent to fix card `findings`'s checked ones (None: none checked).
/// The agent's own words are quoted as its, its details fenced.
pub fn fix_message(findings: &[Finding]) -> Option<String> {
    let chosen: Vec<String> = findings
        .iter()
        .filter(|f| f.fix)
        .enumerate()
        .map(|(i, f)| {
            let mut one = format!("{}. [{}] {}: {}", i + 1, f.severity, at(f), f.summary);
            if !f.detail.is_empty() {
                let longest = f.detail.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(longest.max(2) + 1);
                one.push_str(&format!("\n{fence}\n{}\n{fence}", f.detail.trim_end()));
            }
            one
        })
        .collect();
    let skipped = match findings.len() - chosen.len() {
        0 => String::new(),
        n => format!("; skip the other {n}"),
    };
    (!chosen.is_empty()).then(|| format!("Fix these findings from your review (as you wrote them{skipped}):\n\n{}", chosen.join("\n\n")))
}

/// A finding's place: `file:line`, or the file.
pub fn at(f: &Finding) -> String {
    f.line.map(|l| format!("{}:{l}", f.file)).unwrap_or_else(|| f.file.clone())
}

/// A question's texts for find, copy and screen readers: its line, then a findings card's
/// findings (place and summary).
pub fn question_texts(q: &Question) -> Vec<String> {
    let mut texts = vec![question_line(q)];
    texts.extend(q.findings.iter().flatten().map(|f| format!("{} {}: {}", f.severity, at(f), f.summary)));
    texts
}

/// A question's one line: what it asks, and its answer once given.
pub fn question_line(q: &Question) -> String {
    if q.answer.is_empty() { format!("? {}", q.title) } else { format!("? {} → {}", q.title, q.answer) }
}

/// The first message to make again when the item at `changed` changed (or was added: past
/// the end): the one covering it. A trailing group of tool calls is made again too when a call
/// is added after it, since the new call joins it.
/// A findings card not sent yet is made again too (a message of the user's after it sends it).
pub fn first_changed(item_ix: &[Range<usize>], sources: &[Source], changed: usize) -> usize {
    let from = item_ix.partition_point(|r| r.end <= changed);
    let from = if from == sources.len() && sources.last().is_some_and(|s| s.kind == "tools") { from - 1 } else { from };
    let unsent = sources[..from].iter().position(|s| s.kind == "findings" && serde_json::from_str::<Value>(&s.text).is_ok_and(|t| t["sent"] == false));
    unsent.map_or(from, |card| card.min(from))
}

/// How many more bytes of a streaming reply a frame reveals, `behind` bytes behind what came:
/// a quarter of it (a burst shows within ~0.35 s), at least 8 (~500 a second: a trickle
/// keeps up with the model).
pub fn pace_step(behind: usize) -> usize {
    (behind / 4).max(8).min(behind)
}

/// The messages from `from` on, from the items as they are now: how many messages stay as
/// they were (counted from the start), and the new tail from `from` (the items each covers,
/// its source).
pub fn tail_from(item_ix: &[Range<usize>], sources: &[Source], items: &[Value], from: usize, settled: usize) -> (usize, Vec<(Range<usize>, Source)>) {
    let from = from.min(sources.len());
    let start = match item_ix.get(from) {
        Some(range) => range.start,
        None => item_ix.last().map_or(0, |r| r.end),
    };
    let tail = sources_from(items, start, settled);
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

/// `text` with each line cut to LINE_CHARS characters plus "…".
fn cap_lines(text: &str) -> String {
    let cut = |line: &str| match line.char_indices().nth(LINE_CHARS) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    };
    text.split('\n').map(cut).collect::<Vec<_>>().join("\n")
}

/// A group's message from its source text (the calls as `sources_from` wrote them), folded
/// with its finished turn (`fold`) unless that turn, or every turn, was opened.
fn group(id: &str, text: &str, fold: Option<&Fold>, toggled: &HashSet<String>, fg: [u8; 3]) -> Message {
    let calls: Vec<Value> = serde_json::from_str(text).unwrap_or_default();
    let tools: Vec<Tool> = calls
        .iter()
        .map(|c| {
            let id = c["id"].as_str().unwrap_or_default().to_owned();
            if let Some(text) = c["thought"].as_str() {
                return thought_row(&id, text, c["status"] == "streaming", toggled);
            }
            let mut detail = Vec::new();
            for content in c["content"].as_array().into_iter().flatten() {
                match content["type"].as_str() {
                    Some("diff") => {
                        let path = content["path"].as_str().unwrap_or_default().to_owned();
                        let mut hunks = loom_proto::diff::hunks(content["oldText"].as_str().unwrap_or_default(), content["newText"].as_str().unwrap_or_default(), loom_proto::diff::CONTEXT);
                        // A huge rewrite: its first hunks only (the files panel shows it whole).
                        let mut shown = 0;
                        hunks.retain(|h| {
                            shown += h.lines.len();
                            shown <= DIFF_LINES || shown == h.lines.len()
                        });
                        let lang = std::path::Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
                        loom_proto::diff::colour(&mut hunks, &lang, fg);
                        detail.push(Detail::Diff { path, hunks });
                    }
                    Some("content") => detail.extend(content["content"]["text"].as_str().map(|t| Detail::Text(cap_lines(t)))),
                    _ => {}
                }
            }
            if let Some(output) = c["output"].as_str().filter(|o| !o.trim().is_empty()) {
                detail.push(Detail::Text(cap_lines(output)));
            }
            let diff_lines: usize = detail.iter().map(|d| if let Detail::Diff { hunks, .. } = d { let (added, removed) = loom_proto::diff::counts(hunks); added + removed } else { 0 }).sum();
            let small_diff = diff_lines > 0 && diff_lines <= SMALL_DIFF;
            let ran_ms = c["ended"].as_u64().zip(c["started"].as_u64()).map(|(end, start)| end.saturating_sub(start));
            let path = c["locations"][0]["path"].as_str().or(c["input"]["file_path"].as_str()).or(c["input"]["notebook_path"].as_str()).map(str::to_owned);
            Tool {
                open: small_diff != toggled.contains(&id),
                id,
                // A call whose title hasn't come yet reads as its kind ("Bash", "Read"…).
                title: c["title"].as_str().filter(|t| !t.is_empty()).or(c["kind"].as_str()).or(c["name"].as_str()).unwrap_or("Tool").to_owned(),
                status: c["status"].as_str().unwrap_or_default().to_owned(),
                detail,
                command: c["input"]["command"].as_str().map(str::to_owned),
                exit: c["exit"].as_i64(),
                ran_ms,
                started: c["started"].as_u64(),
                path,
            }
        })
        .collect();
    // (counted before repeated waits fold: a group folds as it would without them)
    let calls = tools.iter().filter(|t| t.status != "thought").count();
    let tools = fold_waits(tools);
    let edits = tools.iter().any(|t| t.detail.iter().any(|d| matches!(d, Detail::Diff { .. })));
    // Three or more calls, none editing or failed: one line (running or done), not a stack of
    // them; one rule while they run and after, so a toggle keeps its meaning.
    let quiet = calls >= 3 && !edits && !tools.iter().any(|t| matches!(t.status.as_str(), "failed" | "cancelled" | "awaiting_user"));
    let mut folded = quiet != toggled.contains(id);
    let mut tools = tools;
    if let Some(fold) = fold.filter(|_| !toggled.contains(ALL_TOOLS)) {
        let shut = !toggled.contains(&fold.key);
        // The turn's line, first: a click opens or closes the whole turn.
        let line = fold.summary.as_ref().map(|line| Tool { id: fold.key.clone(), title: line.clone(), status: "done".into(), detail: Vec::new(), open: !shut, command: None, exit: None, ran_ms: None, started: None, path: None });
        if shut {
            // Only its failed calls stay (none: the group has no rows).
            tools = line.into_iter().chain(tools.into_iter().filter(|t| matches!(t.status.as_str(), "failed" | "cancelled"))).collect();
            folded = false;
        } else if let Some(line) = line {
            // Opened: every call of it, under its line (never folded into a group's line).
            tools.insert(0, line);
            folded = false;
        }
    }
    Message { role: Role::Tool, blocks: Vec::new(), folded, id: id.to_owned(), tools, question: None, streaming: false, button: None, images: Vec::new() }
}

/// The same wait on a job made again and again, one call after another: one row, its time
/// counted from the first ("Waiting for job test · 8 waits · 16 min 00 s"), showing what the
/// last one answered, open or not as the first was.
fn fold_waits(tools: Vec<Tool>) -> Vec<Tool> {
    let mut rows: Vec<(Tool, usize)> = Vec::new();
    for tool in tools {
        match rows.last_mut() {
            Some((first, n)) if tool.title.starts_with(loom_core::jobs::WAIT_TITLE) && first.title == tool.title => {
                let since = first.started.zip(tool.started).map_or(0, |(a, b)| b.saturating_sub(a));
                *n += 1;
                *first = Tool { id: first.id.clone(), open: first.open, started: first.started, ran_ms: tool.ran_ms.map(|ms| ms + since), ..tool };
            }
            _ => rows.push((tool, 1)),
        }
    }
    rows.into_iter()
        .map(|(mut tool, n)| {
            if n > 1 {
                tool.title = format!("{} · {n} waits", tool.title);
            }
            // Why a job says nothing, as its last wait was told (mcp.rs `describe_job`).
            let said = |w: &str| tool.detail.iter().any(|d| matches!(d, Detail::Text(t) if t.lines().take(2).any(|l| l.starts_with("Job ") && l.contains(w))));
            if tool.title.starts_with(loom_core::jobs::WAIT_TITLE) && let Some(why) = [loom_core::jobs::QUEUED, loom_core::jobs::NO_OUTPUT].into_iter().find(|w| said(w)) {
                tool.title = format!("{} · {why}", tool.title);
            }
            tool
        })
        .collect()
}

/// Thinking as a call-like row: "Thinking…" open while it streams, "Thought" folded after
/// (a click opens or closes it, as a call's).
fn thought(id: &str, text: &str, streaming: bool, toggled: &HashSet<String>) -> Message {
    let tool = thought_row(id, text, streaming, toggled);
    Message { role: Role::Tool, blocks: Vec::new(), folded: false, id: format!("thought-{id}"), tools: vec![tool], question: None, streaming, button: None, images: Vec::new() }
}

/// Thinking's row, on its own or among calls.
fn thought_row(id: &str, text: &str, streaming: bool, toggled: &HashSet<String>) -> Tool {
    let words = text.split_whitespace().count();
    Tool {
        id: id.to_owned(),
        title: if streaming { "Thinking…".to_owned() } else { format!("Thought · {words} words") },
        status: "thought".into(),
        detail: vec![Detail::Text(text.trim().to_owned())],
        open: streaming != toggled.contains(id),
        command: None,
        exit: None,
        ran_ms: None,
        started: None,
        path: None,
    }
}

/// Whether a call's status says it is still under way.
pub fn running(status: &str) -> bool {
    matches!(status, "pending" | "streaming" | "in_progress")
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
    let calls = m.tools.iter().filter(|t| t.status != "thought").count();
    // (one row left once repeated waits folded: that row's own line)
    if m.folded && calls > 1 {
        let running = m.tools.iter().any(|t| running(&t.status));
        return if running { format!("… Running {calls} tools") } else { format!("✓ {calls} tool calls") };
    }
    let tool = &m.tools[row.min(m.tools.len() - 1)];
    let mark = match tool.status.as_str() {
        "done" => "✓",
        "failed" | "cancelled" => "✗",
        "awaiting_user" => "?",
        "thought" => "·",
        _ => "…",
    };
    let mut line = format!("{mark} {}", tool.title);
    // A failed command says how; one that took a while, how long (read-back ones took none).
    if let Some(code) = tool.exit.filter(|c| *c != 0) {
        line.push_str(&format!(" · exit {code}"));
    }
    if let Some(ms) = tool.ran_ms.filter(|ms| *ms >= 1000) {
        line.push_str(&format!(" · {}", ran(ms)));
    }
    line
}

/// How long the calls of `m` still under way (the row's call, or the folded group's) have
/// run, from the first one's start, at `now` (Unix ms); none for a call done or just begun.
pub fn running_for(m: &Message, row: usize, now: u64) -> Option<u64> {
    let calls: &[Tool] = if m.folded { &m.tools } else { std::slice::from_ref(m.tools.get(row)?) };
    let started = calls.iter().filter(|t| running(&t.status)).filter_map(|t| t.started).min()?;
    Some(now.saturating_sub(started)).filter(|ms| *ms >= 3000)
}

/// "12 s", "3 min 05 s": how long a call under way has run so far (whole seconds).
pub fn running_label(ms: u64) -> String {
    match ms / 1000 {
        s if s < 60 => format!("{s} s"),
        s => format!("{} min {:02} s", s / 60, s % 60),
    }
}

/// "4.2 s", "3 min 05 s": how long a call ran.
pub fn ran(ms: u64) -> String {
    match ms / 1000 {
        s if s < 60 => format!("{:.1} s", ms as f64 / 1000.0),
        s => format!("{} min {:02} s", s / 60, s % 60),
    }
}

/// A message of `kind` ("user", "agent", anything else: one line) saying `text`.
#[cfg(test)]
pub fn message(kind: &str, text: &str, fg: [u8; 3]) -> Message {
    message_with(kind, text, |lang, code| blocks::highlight(lang, code, fg))
}

/// As `message`, code coloured by `colour(lang, code)`.
fn message_with(kind: &str, text: &str, colour: impl FnMut(&str, &str) -> Vec<Vec<blocks::Run>>) -> Message {
    let (role, segments) = match kind {
        // Another agent's message (loom_tell): its words under who sent them, not the user's.
        "user" if let Some((from, said)) = loom_core::aware::told(text) => {
            // (the title as text, never markup)
            let mut segments = vec![Segment::Text(format!("<b>{}</b>", escape(&loom_core::aware::told_label(from))))];
            segments.extend(markdown::typed_segments(said.trim()));
            (Role::Agent, segments)
        }
        "user" => (Role::User, markdown::typed_segments(text.trim())),
        "agent" | "assistant" => (Role::Agent, markdown::segments(text)),
        _ => (Role::Tool, vec![Segment::Text(escape(text.lines().next().unwrap_or_default()))]),
    };
    Message::new(role, blocks::from_segments_with(&segments, colour))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The conversation as markdown: who said what, the calls as a list (thinking left out).
pub fn markdown(sources: &[Source]) -> String {
    let mut out = String::new();
    for s in sources {
        match s.kind.as_str() {
            "user" => match loom_core::aware::told(&s.text) {
                Some((from, said)) => out.push_str(&format!("## {}\n\n{}\n\n", loom_core::aware::told_label(from), said.trim())),
                None => out.push_str(&format!("## You\n\n{}\n\n", s.text.trim())),
            },
            "agent" | "assistant" => out.push_str(&format!("## Agent\n\n{}\n\n", s.text.trim())),
            "tools" => {
                let calls: Vec<Value> = serde_json::from_str(&s.text).unwrap_or_default();
                for c in calls.iter().filter(|c| c["thought"].is_null()) {
                    let mark = if matches!(c["status"].as_str(), Some("failed" | "cancelled")) { "✗" } else { "✓" };
                    out.push_str(&format!("- {mark} {}\n", c["title"].as_str().unwrap_or_default()));
                }
                out.push('\n');
            }
            "question" => {
                let q: Value = serde_json::from_str(&s.text).unwrap_or_default();
                out.push_str(&format!("> ? {}{}\n\n", q["title"].as_str().or(q["text"].as_str()).unwrap_or_default(), q["answer"].as_str().map(|a| format!(" → {a}")).unwrap_or_default()));
            }
            _ => {}
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn long_output_lines_are_cut_short_lines_kept() {
        let long = "é".repeat(LINE_CHARS + 5);
        let capped = cap_lines(&format!("ok\n{long}\n"));
        let lines: Vec<&str> = capped.split('\n').collect();
        assert_eq!(lines[0], "ok");
        assert_eq!(lines[1].chars().count(), LINE_CHARS + 1);
        assert!(lines[1].ends_with('…'));
        assert_eq!(lines[2], "");
    }

    #[test]
    fn a_findings_call_is_its_own_card_with_important_ones_set_to_fix() {
        let findings = json!([
            { "severity": "nit", "file": "a.rs", "summary": "name" },
            { "severity": "important", "file": "b.rs", "line": 9, "summary": "leak", "detail": "close it\nin ```drop```" },
        ]);
        let card = |status: &str, parent: Value| json!({ "id": "f1", "kind": "tool", "tool": "findings", "title": "Review: 2 findings", "status": status, "parent": parent, "input": { "findings": findings } });
        let mut items = vec![json!({ "id": "t1", "kind": "tool", "title": "Read a.rs", "status": "completed" }), card("completed", Value::Null)];
        let sources = sources_from(&items, 0, 0);
        assert_eq!(sources.iter().map(|(r, s)| (r.clone(), s.kind.as_str())).collect::<Vec<_>>(), [(0..1, "tools"), (1..2, "findings")]);
        let mut toggled = HashSet::new();
        let message = sources[1].1.message([255; 3], &toggled);
        let q = message.question.as_ref().unwrap();
        assert_eq!((q.title.as_str(), q.answer.as_str()), ("Review: 2 findings", ""));
        assert_eq!(q.findings.as_ref().unwrap().iter().map(|f| f.fix).collect::<Vec<_>>(), [false, true]);
        assert_eq!(fix_message(q.findings.as_ref().unwrap()).unwrap(), "Fix these findings from your review (as you wrote them; skip the other 1):\n\n1. [important] b.rs:9: leak\n````\nclose it\nin ```drop```\n````");
        assert!(question_texts(q).contains(&"important b.rs:9: leak".to_owned()));
        toggled.insert(fix_key("f1", 1));
        assert_eq!(card_of(&fix_key("f1", 1)), Some("f1"));
        assert_eq!(fix_message(sources[1].1.message([255; 3], &toggled).question.unwrap().findings.as_ref().unwrap()), None);
        toggled.remove(&fix_key("f1", 1));
        toggled.insert(fix_key("f1", 0));
        let all = sources[1].1.message([255; 3], &toggled).question.unwrap().findings.unwrap();
        assert!(fix_message(&all).unwrap().starts_with("Fix these findings from your review (as you wrote them):"), "nothing skipped: not said");
        // Any message of the user's after it sends it (after a restart too); the card is made
        // again when one comes.
        let (ranges, kept): (Vec<_>, Vec<_>) = sources.into_iter().unzip();
        items.push(json!({ "id": "u2", "kind": "user", "text": "fix the leak" }));
        assert_eq!(first_changed(&ranges, &kept, 2), 1);
        let again = sources_from(&items, 1, 0);
        assert_eq!(again[0].1.message([255; 3], &HashSet::new()).question.unwrap().answer, "sent");
        // Under way, refused, empty or a subagent's: an ordinary call.
        for item in [card("pending", Value::Null), card("failed", Value::Null), card("completed", json!("sub1")), json!({ "id": "f2", "kind": "tool", "tool": "findings", "status": "completed", "input": { "findings": [] } })] {
            assert_eq!(sources_from(&[item], 0, 0)[0].1.kind, "tools");
        }
    }

    #[test]
    fn many_running_calls_fold_into_one_line() {
        let calls: Vec<Value> = (0..3).map(|i| json!({ "id": format!("c{i}"), "status": "pending", "kind": "Bash" })).collect();
        let m = group("g", &serde_json::to_string(&calls).unwrap(), None, &HashSet::new(), [255, 255, 255]);
        assert!(m.folded);
        assert_eq!(tool_line(&m, 0), "… Running 3 tools");
        assert_eq!(m.tools[0].title, "Bash");
    }

    #[test]
    fn a_call_under_way_says_how_long_it_has_run() {
        let calls = json!([{ "id": "a", "status": "in_progress", "kind": "Bash", "started": 1_000 }, { "id": "b", "status": "done", "kind": "Read", "started": 500, "ended": 900 }]);
        let m = group("g", &calls.to_string(), None, &HashSet::new(), [255, 255, 255]);
        assert_eq!(running_for(&m, 0, 2_000), None, "just begun");
        assert_eq!(running_for(&m, 0, 76_500).map(running_label).as_deref(), Some("1 min 15 s"));
        assert_eq!(running_for(&m, 1, 76_500), None, "done");
        assert_eq!(running_label(12_900), "12 s");
    }

    #[test]
    fn waits_on_one_job_fold_into_one_row_that_counts_up() {
        let wait = |id: &str, status: &str, started: u64, ended: Option<u64>| json!({ "id": id, "title": "Waiting for job test · until 'ok'", "status": status, "started": started, "ended": ended });
        let calls = json!([wait("w1", "done", 0, Some(120_000)), wait("w2", "done", 121_000, Some(241_000)), wait("w3", "streaming", 242_000, None), { "id": "r", "title": "Read a.rs", "status": "done" }]);
        let m = group("g", &calls.to_string(), None, &HashSet::new(), [255, 255, 255]);
        assert_eq!(m.tools.iter().map(|t| (t.id.as_str(), t.title.as_str())).collect::<Vec<_>>(), [("w1", "Waiting for job test · until 'ok' · 3 waits"), ("r", "Read a.rs")]);
        assert_eq!(running_for(&m, 0, 300_000).map(running_label).as_deref(), Some("5 min 00 s"), "from the first wait");
        let done = json!([wait("w1", "done", 0, Some(120_000)), wait("w2", "done", 121_000, Some(241_000))]);
        let eight: Vec<Value> = (0..8).map(|n| wait(&format!("w{n}"), "done", n * 1000, Some(n * 1000 + 900))).collect();
        let m = group("g", &serde_json::to_string(&eight).unwrap(), None, &HashSet::new(), [255, 255, 255]);
        assert!(m.folded, "eight calls fold as before");
        assert_eq!(tool_line(&m, 0), "✓ Waiting for job test · until 'ok' · 8 waits · 7.9 s", "its one row's line");
        let m = group("g", &done.to_string(), None, &HashSet::new(), [255, 255, 255]);
        assert_eq!(tool_line(&m, 0), "✓ Waiting for job test · until 'ok' · 2 waits · 4 min 01 s");
        let queued = json!([{ "id": "w", "title": "Waiting for job test", "status": "done", "output": "Stopped waiting: timed out after 120s; still running.\nJob test: running, queued: waiting for a lock (17m 00s); its command starts once it holds it" }]);
        assert_eq!(group("g", &queued.to_string(), None, &HashSet::new(), [255, 255, 255]).tools[0].title, "Waiting for job test · queued: waiting for a lock");
    }

    #[test]
    fn pacing_catches_up_and_never_overshoots() {
        assert_eq!(pace_step(800), 200);
        assert_eq!(pace_step(10), 8);
        assert_eq!(pace_step(2), 2);
        // A 4000-byte burst shows within ~0.4 s of frames (16 ms each).
        let (mut behind, mut frames) = (4000usize, 0);
        while behind > 0 {
            behind -= pace_step(behind);
            frames += 1;
        }
        assert!(frames <= 24, "{frames} frames");
    }

    #[test]
    fn items_become_messages_by_kind() {
        let item = json!({"id": "e1", "kind": "user", "text": "hi\nthere"});
        let user = Source::of(&item);
        assert_eq!(user.message([255; 3], &HashSet::new()).role, Role::User);
        // Another agent's message: not drawn as the user's, and said to be whose.
        let told = Source::of(&json!({"id": "e9", "kind": "user", "text": loom_core::aware::told_text("a<b>", "Keep off src/api.")}));
        let m = told.message([255; 3], &HashSet::new());
        assert_eq!(m.role, Role::Agent);
        let Block::Text(lines) = &m.blocks[0] else { panic!("{m:?}") };
        assert_eq!(lines[0].spans[0].text, "From agent \u{201c}a<b>\u{201d}", "the title as text, not markup");
        let told = Source::of(&json!({"id": "e9", "kind": "user", "text": loom_core::aware::told_text("auth", "Keep off src/api.")}));
        assert_eq!(markdown(&[told]), "## From agent \u{201c}auth\u{201d}\n\nKeep off src/api.\n\n");
        let tool = Source::of(&json!({"id": "e2", "kind": "tool", "title": "Read <a.rs>", "text": "…"}));
        assert_eq!(tool.text, "Read <a.rs>");
        let m = tool.message([255; 3], &HashSet::new());
        assert_eq!(m.role, Role::Tool);
        let Block::Text(lines) = &m.blocks[0] else { panic!("{m:?}") };
        assert_eq!(lines[0].spans[0].text, "Read <a.rs>", "markup escaped, then read back as text");
        // Thinking is drawn with "Show thinking" on (the default), turn marks never.
        assert!(drawn(&json!({"id": "e3", "kind": "thought", "text": "hmm"})));
        assert!(!drawn(&json!({"id": "e4", "kind": "turn"})));
    }

    #[test]
    fn a_notice_keeps_its_button_until_pressed() {
        let offered = Source::of(&json!({"id": "e7", "kind": "notice", "text": "This turn changed files.", "button": "Undo its changes to files"}));
        let m = offered.message([0, 0, 0], &HashSet::new());
        assert_eq!((m.button.as_deref(), m.id.as_str()), (Some("Undo its changes to files"), "e7"));
        let pressed = Source::of(&json!({"id": "e7", "kind": "notice", "text": "This turn changed files.", "button": null}));
        assert_ne!(offered, pressed, "drawn again without it");
        assert_eq!(pressed.message([0, 0, 0], &HashSet::new()).button, None);
        let own = Source::of(&json!({"id": "e8", "kind": "notice", "text": "Not started until you trust this project.", "opens": "trust"})).message([0, 0, 0], &HashSet::new());
        assert_eq!((own.button.as_deref(), own.id.as_str()), (Some(TRUST), ""), "the window's own, no entry to press");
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
        let sources = sources_from(&items, 0, 0);
        let ranges: Vec<_> = sources.iter().map(|(r, s)| (r.clone(), s.kind.as_str())).collect();
        assert_eq!(ranges, [(0..1, "user"), (1..5, "tools"), (5..6, "agent")]);
        let none = HashSet::new();
        let m = sources[1].1.message([255; 3], &none);
        // The thought between the calls is a row of the group; the group still folds as three calls.
        assert_eq!((m.tools.len(), m.folded, tool_line(&m, 0).as_str()), (4, true, "✓ 3 tool calls"));
        let opened = HashSet::from(["group-e2".to_owned()]);
        let m = sources[1].1.message([255; 3], &opened);
        assert!(!m.folded, "a click opens it");
        assert!(!m.tools[0].open, "and only it, not its first call");
        // Still running: the same one line, saying so (a click opens it the same way after).
        let running = sources_from(&[call("e2", "done"), call("e4", "done"), call("e5", "streaming")], 0, 0);
        let m = running[0].1.message([255; 3], &none);
        assert_eq!((m.folded, tool_line(&m, 0).as_str()), (true, "… Running 3 tools"));
    }

    #[test]
    fn a_finished_turn_folds_to_one_line_keeping_its_failures() {
        let edit = json!({"id": "a", "kind": "tool", "title": "Edit a.rs", "status": "done", "content": [{"type": "diff", "path": "a.rs", "oldText": "a", "newText": "b"}]});
        let items = vec![
            json!({"id": "u1", "kind": "user", "text": "go"}),
            edit,
            json!({"id": "x", "kind": "agent", "text": "next"}),
            call("b", "failed"),
            call("c", "done"),
            json!({"id": "y", "kind": "agent", "text": "then"}),
            call("d", "done"),
            json!({"id": "m", "kind": "turn", "seconds": 126, "files": ["a.rs", "b.rs"]}),
            json!({"id": "u2", "kind": "user", "text": "more"}),
            call("e", "streaming"),
        ];
        // Working on the second turn: only the first is finished.
        let settled = settled(&items, true);
        assert_eq!((settled, super::settled(&items, false)), (8, items.len()));
        let groups: Vec<Source> = sources_from(&items, 0, settled).into_iter().map(|(_, s)| s).filter(|s| s.kind == "tools").collect();
        let lines = |toggled: &HashSet<String>| groups.iter().map(|g| { let m = g.message([255; 3], toggled); (0..m.tools.len()).map(|r| tool_line(&m, r)).collect::<Vec<_>>() }).collect::<Vec<_>>();
        let none = HashSet::new();
        assert_eq!(lines(&none), [vec!["✓ 4 tools · 2 files edited · 2 min 06 s"], vec!["✗ Read b"], vec![], vec!["… Read e"]], "the running turn stays open");
        assert!(super::super::rows::parts(&groups[2].message([255; 3], &none)).is_empty(), "nothing left: no rows");
        let opened = HashSet::from(["turn-u1".to_owned()]);
        assert_eq!(lines(&opened)[..3], [vec!["✓ 4 tools · 2 files edited · 2 min 06 s", "✓ Edit a.rs"], vec!["✗ Read b", "✓ Read c"], vec!["✓ Read d"]]);
        assert!(groups[0].message([255; 3], &opened).tools[0].open, "its line says it is open");
        let every = HashSet::from([ALL_TOOLS.to_owned()]);
        assert_eq!(lines(&every)[0], ["✓ Edit a.rs"], "every call, no turn lines");
        // Read back from Claude's files (no turn ends): finished once the agent rests.
        let replayed: Vec<Value> = items.iter().filter(|i| i["kind"] != "turn").cloned().collect();
        let first = sources_from(&replayed, 0, super::settled(&replayed, false)).into_iter().find(|(_, s)| s.kind == "tools").unwrap().1;
        assert_eq!(tool_line(&first.message([255; 3], &none), 0), "✓ 4 tools · 1 file edited");
    }

    #[test]
    fn a_permission_question_has_its_options_and_waits() {
        let item = json!({"id": "e9", "kind": "question", "status": "awaiting_user", "title": "Run cargo test?",
            "options": [{"id": "allow", "name": "Allow", "kind": "allow_once"}, {"id": "deny", "name": "Deny", "kind": "reject_once"}]});
        let sources = sources_from(&[item], 0, 0);
        let m = sources[0].1.message([255; 3], &HashSet::new());
        let q = m.question.unwrap();
        assert!(q.waiting);
        assert_eq!(q.options[1], ("deny".into(), "Deny".into(), "reject_once".into()));
        assert_eq!(question_line(&q), "? Run cargo test?");
        assert_eq!((q.keyed(true), q.keyed(false)), (Some(0), Some(1)));
        // Leaving plan mode: lasting allows first, Alt+Y still allows once.
        let kinds = ["allow_always", "allow_always", "allow_once", "reject_once"];
        let plan = Question { options: kinds.iter().map(|k| (String::new(), String::new(), (*k).to_owned())).collect(), ..q };
        assert_eq!((plan.keyed(true), plan.keyed(false)), (Some(2), Some(3)));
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
            let (same, tail) = tail_from(&ranges, &sources, &items, from, 0);
            sources.truncate(same);
            sources.extend(tail[same - from.min(same)..].iter().map(|(_, s)| s.clone()));
            ranges.truncate(from.min(ranges.len()));
            ranges.extend(tail.iter().map(|(r, _)| r.clone()));
            let whole = sources_from(&items, 0, 0);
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
        let m = sources_from(&items, 0, 0)[0].1.message([255; 3], &HashSet::new());
        assert!(!m.folded);
        assert!(m.tools[1].open);
        let Detail::Diff { path, hunks } = &m.tools[1].detail[0] else { panic!("a diff") };
        let signs: Vec<(char, &str)> = hunks[0].lines.iter().map(|l| (l.sign, l.text.as_str())).collect();
        assert_eq!((path.as_str(), signs), ("a.rs", vec![(' ', "a"), ('-', "b"), ('+', "B"), (' ', "c")]));
        assert_eq!(tail_lines("1\n2\n3\n", 2), "2\n3\n");
    }

    #[test]
    fn a_conversation_exports_as_markdown() {
        let items = vec![
            json!({"id": "e1", "kind": "user", "text": "go"}),
            call("e2", "done"),
            json!({"id": "e3", "kind": "thought", "text": "hm"}),
            call("e4", "failed"),
            json!({"id": "e5", "kind": "agent", "text": "Done."}),
        ];
        let sources: Vec<Source> = sources_from(&items, 0, 0).into_iter().map(|(_, s)| s).collect();
        assert_eq!(markdown(&sources), "## You\n\ngo\n\n- ✓ Read e2\n- ✗ Read e4\n\n## Agent\n\nDone.\n\n");
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    #[test]
    fn a_streaming_reply_parsed_in_pieces_is_the_reply_parsed_whole() {
        let text = "# Plan\n\nFirst a paragraph with **bold**.\n\n```rust\nfn main() {\n\n    println!(\"hi\");\n}\n```\n\n- one\n- two\n\nThe end, `src/a.rs:4`.\n";
        assert_eq!(finished_up_to("a\n\n```\nx\n\ny\n"), 3, "a blank line inside a fence ends nothing");
        let fg = [200, 200, 200];
        let mut cache = StreamCache::default();
        // Every prefix that ends a line, as the pacer reveals it: the same blocks as whole.
        for (at, _) in text.match_indices('\n') {
            let s = Source { id: "r".into(), kind: "agent".into(), text: text[..=at].to_owned(), streaming: true, ..Default::default() };
            let cached = s.message_cached(fg, &HashSet::new(), &mut cache);
            let whole = Message { streaming: true, ..message("agent", &s.text, fg) };
            assert_eq!(cached, whole, "at byte {at}");
        }
        // Done: the same as parsed whole, its code colours taken from the stream's.
        let s = Source { id: "r".into(), kind: "agent".into(), text: text.to_owned(), ..Default::default() };
        assert_eq!(s.message_cached(fg, &HashSet::new(), &mut cache), s.message(fg, &HashSet::new()));
    }
}
