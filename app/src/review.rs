//! Every change the agent made, in one scrolling view in place of the chat: each changed
//! file's hunks under its name (+/− counts), each hunk with Revert (at once, Undo in its
//! toast or Ctrl+Z); j and k go
//! to the next and previous hunk, T narrows it to the latest turn's files. A line clicked (or
//! C on a hunk) takes a comment; the comments go to the agent as one message, drafted in its
//! box to send. V marks a file viewed (folded until its diff changes); a file whose diff
//! changed since the last review closed is marked so, and S shows only those. A stages (or
//! unstages) the file, and Ctrl+Shift+Enter commits what is staged, with a message typed then
//! (loomd's `git_do`). Above them, the files other open agents of the repository edited lately
//! (`overlaps`): what a merge may clash with.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::Focusable as _;
use gpui::{App, Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyBinding, Role, SharedString, UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list};
use loom_core::window::conn;
use loom_proto::diff::Hunk;
use loom_ui::button::small;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(review, [NextHunk, PreviousHunk, CloseReview, RevertHunk, UndoRevert, CommentHere, CancelComment, LatestTurn, SendComments, ViewedFile, SinceReview, StageFile, CommitStaged, CancelCommit]);

pub fn bind_keys(cx: &mut App) {
    let c = Some("Review");
    cx.bind_keys([
        KeyBinding::new("j", NextHunk, c),
        KeyBinding::new("k", PreviousHunk, c),
        KeyBinding::new("escape", CloseReview, c),
        KeyBinding::new("r", RevertHunk, c),
        KeyBinding::new("ctrl-z", UndoRevert, c),
        KeyBinding::new("c", CommentHere, c),
        KeyBinding::new("t", LatestTurn, c),
        KeyBinding::new("v", ViewedFile, c),
        KeyBinding::new("s", SinceReview, c),
        KeyBinding::new("ctrl-enter", SendComments, c),
        KeyBinding::new("a", StageFile, c),
        KeyBinding::new("ctrl-shift-enter", CommitStaged, c),
        KeyBinding::new("escape", CancelCommit, Some("ReviewCommit > Input")),
        // (the comment box is outside "Review": its letters are typed, not keys)
        KeyBinding::new("escape", CancelComment, Some("ReviewComment > Input")),
        KeyBinding::new("ctrl-enter", SendComments, Some("ReviewComment > Input")),
    ]);
}

/// The review asks to be closed.
pub struct Close;

impl EventEmitter<Close> for ReviewPage {}

/// The comments, as one message for the agent (drafted in its box, to send).
pub struct Send(pub String);

impl EventEmitter<Send> for ReviewPage {}

/// A toast to show over the window (a revert's, with its Undo).
pub struct Toasted(pub Entity<loom_ui::toast::Toast>);

impl EventEmitter<Toasted> for ReviewPage {}

/// A comment on a line (or a hunk: its head), kept by the file's path and the line's number
/// and text, so it survives the changes being read again.
#[derive(Clone, PartialEq)]
struct Comment {
    path: String,
    name: String,
    /// On the whole hunk (its head), not on a line of it.
    head: bool,
    line: Option<u32>,
    quote: String,
    text: String,
}

impl Comment {
    fn on(&self, other: &Comment) -> bool {
        (self.path.as_str(), self.head, self.line, self.quote.as_str()) == (other.path.as_str(), other.head, other.line, other.quote.as_str())
    }
}

/// The comments as one message, each with where it is and the line it is on.
fn message(comments: &[Comment]) -> String {
    let mut text = String::from("My comments on your changes:\n");
    for (i, c) in comments.iter().enumerate() {
        let at = c.line.map_or_else(|| c.name.clone(), |n| format!("{}:{n}", c.name));
        let at = if c.head { format!("the change at {at}") } else { at };
        let quote = c.quote.trim();
        let on = if quote.is_empty() { String::new() } else { format!(", on `{}`", quote.replace('`', "'")) };
        text.push_str(&format!("\n{}. {at}{on}\n   {}\n", i + 1, c.text.trim().replace('\n', "\n   ")));
    }
    text.push_str("\nAddress each one, then tell me what you changed.");
    text
}

/// What was looked at in an agent's changes: the files marked viewed, and every file's diff
/// as the last review left it (none: never reviewed), each by its path and its diff's hash.
#[derive(Default)]
struct Seen {
    viewed: HashMap<String, u64>,
    reviewed: Option<HashMap<String, u64>>,
}

// Per agent, while the window runs (a review page is made anew each time it opens).
thread_local! {
    static SEEN: RefCell<HashMap<u32, Seen>> = RefCell::default();
}

/// A diff's hash: the file is as it was looked at while it stays the same.
fn hash_of(diff: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    diff.hash(&mut hasher);
    hasher.finish()
}

/// One changed file: its path, shown name, and hunks (coloured once); its diff's hash, and
/// whether it is marked viewed (folded) or changed since the last review.
#[derive(Clone)]
struct File {
    path: String,
    name: String,
    hunks: Vec<Hunk>,
    hash: u64,
    viewed: bool,
    changed: bool,
    /// Why its text is left out, if it is (loomd caps new files' text per answer).
    note: Option<String>,
    /// Its repository (none: outside one), and git's status of it there (`XY`, as `status
    /// --porcelain` says it; empty: as committed).
    repo: Option<String>,
    status: String,
}

/// How much of a file git has staged, from its status (`XY`: the index, then the work tree).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Staged {
    No,
    Yes,
    /// Staged, then changed again: the rest not staged.
    Partly,
}

fn staged(status: &str) -> Staged {
    let mut sides = status.chars();
    match (sides.next().unwrap_or(' '), sides.next().unwrap_or(' ')) {
        (' ' | '?' | '!', _) => Staged::No,
        (_, ' ') => Staged::Yes,
        _ => Staged::Partly,
    }
}

/// File `f` staged whole, or unstaged if it is all staged (`git_do`'s request, its path in its
/// repository); none outside a repository.
fn stage_request(f: &File) -> Option<Value> {
    let repo = f.repo.as_deref()?;
    let file = std::path::Path::new(&f.path).strip_prefix(repo).ok()?.to_string_lossy().into_owned();
    let act = if staged(&f.status) == Staged::Yes { "unstage" } else { "stage" };
    Some(json!({ "repo": repo, "act": act, "files": [file] }))
}

/// What committing with `message` asks of `git_do`: a commit in each repository a file of
/// `files` is staged in.
fn commit_requests(files: &[File], message: &str) -> Vec<Value> {
    let mut repos: Vec<&str> = Vec::new();
    for repo in files.iter().filter(|f| staged(&f.status) != Staged::No).filter_map(|f| f.repo.as_deref()) {
        if !repos.contains(&repo) {
            repos.push(repo);
        }
    }
    repos.iter().map(|repo| json!({ "repo": repo, "act": "commit", "message": message.trim() })).collect()
}

impl File {
    /// Its text was left out or cut short: its diff's hash says nothing of the whole, so it is
    /// never recorded as viewed or reviewed, and counts as changed since a review (unknown).
    fn cut(&self) -> bool {
        self.note.is_some()
    }

    fn is_new(&self) -> bool {
        crate::files::new_to_git(&self.status)
    }
}

/// `files` marked as `seen` left them: viewed if the same, changed since the last review.
fn mark_seen(files: &mut [File], seen: &Seen) {
    for f in files {
        if f.cut() {
            f.changed = seen.reviewed.is_some();
        } else {
            (f.viewed, f.changed) = (seen.viewed.get(&f.path) == Some(&f.hash), seen.reviewed.as_ref().is_some_and(|r| r.get(&f.path) != Some(&f.hash)));
        }
    }
}

/// The view's rows: each file's header, then (unless viewed) its hunks; `since`: only the
/// files changed since the last review.
fn rows_of(files: &[File], since: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (fi, f) in files.iter().enumerate().filter(|(_, f)| !since || f.changed) {
        rows.push(Row::File(fi));
        if f.viewed {
            continue;
        }
        for (hi, h) in f.hunks.iter().enumerate() {
            rows.push(Row::Head(fi, hi));
            rows.extend((0..h.lines.len()).map(|li| Row::Line(fi, hi, li)));
        }
    }
    rows
}

/// A row of the view: a file's header, a hunk's head, or a hunk's line.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    File(usize),
    Head(usize, usize),
    Line(usize, usize, usize),
}

pub struct ReviewPage {
    agent: u32,
    /// Its files, once loomd answered (None: not yet), or why they couldn't be read (the ones
    /// read before stay).
    read: Option<Result<(), String>>,
    /// A new file's trash question, while it is asked.
    confirming: Option<Entity<loom_ui::dialog::Dialog>>,
    files: Rc<Vec<File>>,
    rows: Rc<Vec<Row>>,
    scroll: UniformListScrollHandle,
    /// The hunk last gone to (its row).
    at: usize,
    focus_handle: FocusHandle,
    /// The latest hunk reverted, for Ctrl+Z: its file, shown name and loomd's number for it.
    reverted: Option<(String, String, u64)>,
    /// Only the files of the agent's latest turn (else every change).
    turn: bool,
    comments: Vec<Comment>,
    /// The comment being written: where, and its box.
    commenting: Option<(Comment, Entity<crate::field::Input>)>,
    /// Closing was asked once with comments not sent: told, and the next close goes.
    warned: bool,
    /// Only the files changed since the last review (S).
    since: bool,
    /// Other open agents' late edits of its files, as loomd last said (`overlaps`), and whether
    /// the agent works in a worktree (a merge may clash with them).
    overlaps: Rc<Vec<Value>>,
    worktree: bool,
    /// Reads the overlaps again now and then: their minutes and new edits don't freeze.
    _overlaps_reread: gpui::Task<()>,
    /// The commit message being written (Ctrl+Shift+Enter); git's answer when it refused;
    /// whether the commit was asked and not yet answered (Enter again does nothing then).
    committing: Option<Entity<crate::field::Input>>,
    commit_error: Option<String>,
    commit_sent: bool,
}

/// How often the overlaps are read again while Review is open.
const OVERLAPS_REREAD: std::time::Duration = std::time::Duration::from_secs(60);
/// Overlaps listed at most (the rest: "N more"), so the diffs keep their room.
const MAX_OVERLAPS: usize = 5;

/// Another open agent's late edit of a shown file (`overlaps`' item).
#[derive(Debug, PartialEq)]
struct Overlap {
    /// The file's index in `files`.
    file: usize,
    /// The other agent's id and title.
    agent: String,
    title: String,
    minutes: u64,
}

/// The overlaps among `files` (`overlaps`' items); a file not shown now is left out.
fn overlapping(overlaps: &[Value], files: &[File]) -> Vec<Overlap> {
    overlaps
        .iter()
        .filter_map(|o| {
            let file = files.iter().position(|f| o["path"].as_str() == Some(f.path.as_str()))?;
            let text = |key: &str| o[key].as_str().unwrap_or_default().to_owned();
            Some(Overlap { file, agent: text("agent"), title: text("title"), minutes: o["minutes"].as_u64().unwrap_or(0) })
        })
        .collect()
}

/// What merging agent's worktree is asked with when other agents edited its files lately
/// (`overlaps`' items): the first few files and who edited them; none: no overlap.
pub(crate) fn merge_warning(overlaps: &[Value]) -> Option<String> {
    const NAMED: usize = 4;
    let named: Vec<String> = overlaps.iter().take(NAMED).map(|o| format!("{} (\"{}\")", o["file"].as_str().unwrap_or_default(), o["title"].as_str().unwrap_or_default())).collect();
    if named.is_empty() {
        return None;
    }
    let more = overlaps.len().saturating_sub(NAMED);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    Some(format!("Other open agents edited files of this branch lately: {}{more}. Merging now may clash with their work.", named.join(", ")))
}

/// File `path` brought into view for an overlap clicked: S turned off if it hid the file, the
/// file unfolded for this view only (its viewed mark is kept); the rows then, and its header's.
fn reveal(files: &mut [File], since: &mut bool, path: &str) -> Option<(Vec<Row>, usize)> {
    let fi = files.iter().position(|f| f.path == path)?;
    *since &= files[fi].changed;
    files[fi].viewed = false;
    let rows = rows_of(files, *since);
    let at = rows.iter().position(|r| *r == Row::File(fi))?;
    Some((rows, at))
}

/// A hunk as git shows it, from its @@ line (what loomd's revert checks it against).
fn hunk_text(h: &Hunk) -> String {
    std::iter::once(h.head.clone()).chain(h.lines.iter().map(|l| format!("{}{}", l.sign, l.text))).collect::<Vec<_>>().join("\n")
}

impl ReviewPage {
    pub fn new(agent: u32, window: &mut Window, cx: &mut Context<Self>) -> ReviewPage {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let mut page = ReviewPage { agent, read: None, confirming: None, files: Rc::default(), rows: Rc::default(), scroll: UniformListScrollHandle::new(), at: 0, focus_handle, reverted: None, turn: false, comments: Vec::new(), commenting: None, warned: false, since: false, overlaps: Rc::default(), worktree: false, _overlaps_reread: gpui::Task::ready(()), committing: None, commit_error: None, commit_sent: false };
        page.read(cx);
        // The theme changed: the diffs read and coloured again for the new one.
        cx.observe_global::<Theme>(|p: &mut ReviewPage, cx| p.read(cx)).detach();
        page._overlaps_reread = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(OVERLAPS_REREAD).await;
                if this.update(cx, |p, cx| p.read_overlaps(cx)).is_err() {
                    return;
                }
            }
        });
        page
    }

    /// Which of its files other agents edited lately, asked for again (`overlaps`). A failed
    /// read keeps what was shown: it is not "no overlap".
    fn read_overlaps(&self, cx: &mut Context<Self>) {
        let (told, answer) = async_channel::bounded::<Value>(1);
        conn::command_result("loom window", "overlaps", json!({ "agent": self.agent.to_string() }), move |result| match result {
            Ok(said) => {
                let _ = told.try_send(said);
            }
            Err(err) => loom_core::log::debug!("review", "overlaps: {err}"),
        });
        cx.spawn(async move |this, cx| {
            let Ok(said) = answer.recv().await else { return };
            this.update(cx, |p, cx| {
                p.overlaps = Rc::new(said["overlaps"].as_array().cloned().unwrap_or_default());
                p.worktree = said["worktree"].as_bool().unwrap_or(false);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The agent's changes asked for again (loomd's `changes`), parsed and coloured.
    fn read(&self, cx: &mut Context<Self>) {
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let (done, answer) = async_channel::bounded::<Result<Vec<Value>, String>>(1);
        let (agent, scope) = (self.agent, if self.turn { "turn" } else { "all" });
        conn::command_result("loom window", "changes", json!({ "agent": self.agent.to_string(), "scope": scope }), move |result| {
            let _ = done.try_send(result.map(|r| r["files"].as_array().cloned().unwrap_or_default()).map_err(|e| e.to_string()));
        });
        self.read_overlaps(cx);
        cx.spawn(async move |this, cx| {
            let Ok(answer) = answer.recv().await else { return };
            let changes = match answer {
                Ok(changes) => changes,
                Err(why) => {
                    this.update(cx, |p, cx| {
                        p.read = Some(Err(why));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // (parsed and coloured off the UI's thread: a big diff would stall it)
            let parsed = cx.background_spawn(async move {
                changes
                    .iter()
                    .map(|f| {
                        let path = f["path"].as_str().unwrap_or_default().to_owned();
                        let repo = f["repo"].as_str().unwrap_or_default();
                        let name = std::path::Path::new(&path).strip_prefix(repo).ok().filter(|_| !repo.is_empty()).map_or(path.clone(), |p| p.display().to_string());
                        let diff = f["diff"].as_str().unwrap_or_default();
                        let mut hunks = loom_proto::diff::parse_unified(diff);
                        loom_proto::diff::colour(&mut hunks, &crate::diffview::lang_of(&path), fg);
                        let note = f["note"].as_str().map(str::to_owned);
                        let (repo, status) = ((!repo.is_empty()).then(|| repo.to_owned()), f["status"].as_str().unwrap_or_default().to_owned());
                        File { path, name, hunks, hash: hash_of(diff), viewed: false, changed: false, note, repo, status }
                    })
                    .collect::<Vec<File>>()
            });
            let mut files = parsed.await;
            SEEN.with_borrow(|seen| {
                if let Some(s) = seen.get(&agent) {
                    mark_seen(&mut files, s);
                }
            });
            this.update(cx, |p, cx| {
                p.rows = Rc::new(rows_of(&files, p.since));
                p.files = Rc::new(files);
                p.read = Some(Ok(()));
                p.at = p.at.min(p.rows.len().saturating_sub(1));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Esc or Close: with comments not sent, said first (the next close drops them).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep_open(cx);
        if !self.comments.is_empty() && !self.warned {
            self.warned = true;
            return cx.notify();
        }
        cx.emit(Close);
    }

    /// The row last gone to.
    pub fn at(&self) -> usize {
        self.at
    }

    /// Every change, or only the latest turn's files (T).
    pub fn toggle_turn(&mut self, cx: &mut Context<Self>) {
        self.turn = !self.turn;
        self.at = 0;
        self.read(cx);
        cx.notify();
    }

    /// The current file (the one row `at` is in) marked viewed and folded, or unfolded again:
    /// V, or its header clicked. It stays so for this agent while its diff is the same.
    pub fn toggle_viewed(&mut self, cx: &mut Context<Self>) {
        let Some(&(Row::File(fi) | Row::Head(fi, _) | Row::Line(fi, ..))) = self.rows.get(self.at) else { return };
        self.toggle_viewed_file(fi, cx);
    }

    fn toggle_viewed_file(&mut self, fi: usize, cx: &mut Context<Self>) {
        let Some(f) = Rc::make_mut(&mut self.files).get_mut(fi) else { return };
        f.viewed = !f.viewed;
        let (path, hash, viewed, cut) = (f.path.clone(), f.hash, f.viewed, f.cut());
        SEEN.with_borrow_mut(|seen| {
            if cut {
                return;
            }
            let marked = &mut seen.entry(self.agent).or_default().viewed;
            if viewed {
                marked.insert(path, hash);
            } else {
                marked.remove(&path);
            }
        });
        self.rows = Rc::new(rows_of(&self.files, self.since));
        // the file's header stays where the keyboard is
        self.at = self.rows.iter().position(|r| *r == Row::File(fi)).unwrap_or(0);
        self.scroll.scroll_to_item(self.at, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// File `path`'s diff brought to the top (`reveal`): an overlap clicked.
    fn go_to_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let mut since = self.since;
        let Some((rows, at)) = reveal(&mut Rc::make_mut(&mut self.files)[..], &mut since, path) else { return };
        (self.rows, self.since, self.at) = (Rc::new(rows), since, at);
        self.scroll.scroll_to_item(at, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// Every file, or only those changed since the last review (S).
    pub fn toggle_since(&mut self, cx: &mut Context<Self>) {
        self.since = !self.since;
        self.rows = Rc::new(rows_of(&self.files, self.since));
        self.at = 0;
        cx.notify();
    }

    /// Where row `row` is, as a comment's place (a line, or a hunk's head: the hunk).
    fn place(&self, row: usize) -> Option<Comment> {
        let (fi, hi, li) = match *self.rows.get(row)? {
            Row::File(_) => return None,
            Row::Head(fi, hi) => (fi, hi, None),
            Row::Line(fi, hi, li) => (fi, hi, Some(li)),
        };
        let (f, hunk) = (self.files.get(fi)?, self.files.get(fi)?.hunks.get(hi)?);
        let (line, quote) = match li.and_then(|li| hunk.lines.get(li)) {
            Some(l) => (l.new.or(l.old), format!("{}{}", l.sign, l.text)),
            // the hunk: its first changed line, as it reads
            None => hunk.lines.iter().find(|l| l.sign != ' ').or(hunk.lines.first()).map_or((None, String::new()), |l| (l.new.or(l.old), format!("{}{}", l.sign, l.text))),
        };
        Some(Comment { path: f.path.clone(), name: f.name.clone(), head: li.is_none(), line, quote, text: String::new() })
    }

    /// A comment begun on row `row` (one there already: it, to change; emptied, it goes).
    pub fn comment_on(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.place(row) else { return };
        // one being written elsewhere is kept, not dropped
        self.keep_open(cx);
        self.at = row;
        let before = self.comments.iter().find(|c| c.on(&place)).map(|c| c.text.clone()).unwrap_or_default();
        let input = crate::field::kept("Your comment", "Your comment on this line: Enter keeps it, Esc drops it", cx);
        input.update(cx, |i, cx| i.set_text(&before, cx));
        cx.subscribe_in(&input, window, |p, _, e: &crate::field::InputEvent, window, cx| {
            if let crate::field::InputEvent::Submit(text) = e {
                p.keep_comment(text.clone(), window, cx);
            }
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.commenting = Some((place, input));
        cx.notify();
    }

    /// The comment being written kept (an empty one: the one there taken away).
    fn keep_comment(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((place, _)) = self.commenting.take() else { return };
        self.comments.retain(|c| !c.on(&place));
        if !text.trim().is_empty() {
            self.comments.push(Comment { text, ..place });
        }
        // (changed since a close was warned of: the next close warns again)
        self.warned = false;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// The comment being written kept as it is (typed text is never thrown away unasked).
    fn keep_open(&mut self, cx: &mut Context<Self>) {
        let Some((place, input)) = self.commenting.take() else { return };
        let text = input.read(cx).text().to_owned();
        if !text.trim().is_empty() {
            self.comments.retain(|c| !c.on(&place));
            self.comments.push(Comment { text, ..place });
            self.warned = false;
        }
    }

    fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commenting = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// The comments sent (drafted in the agent's box): Ctrl+Enter, or its button.
    pub fn send_comments(&mut self, cx: &mut Context<Self>) {
        self.keep_open(cx);
        if !self.comments.is_empty() {
            cx.emit(Send(message(&self.comments)));
        }
    }

    /// The hunk last gone to reverted (at once: Undo follows): R, or the palette.
    pub fn revert_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::Head(file, hunk)) = self.rows.get(self.at).cloned() {
            self.revert(file, hunk, window, cx);
        }
    }

    /// The latest hunk reverted put back: Ctrl+Z, or the palette.
    pub fn undo_revert(&mut self, cx: &mut Context<Self>) {
        match self.reverted.take() {
            Some((path, name, undo)) => unrevert(self.agent, path, name, undo, cx.entity().downgrade(), cx),
            None => conn::tell("Nothing reverted to undo."),
        }
    }

    /// The next (or previous) hunk's head brought to the top.
    pub fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        // (a viewed file's header too: else a folded file is never reached, to unfold it)
        let heads: Vec<usize> = self.rows.iter().enumerate().filter(|(_, r)| matches!(r, Row::Head(..)) || matches!(r, Row::File(fi) if self.files.get(*fi).is_some_and(|f| f.viewed))).map(|(i, _)| i).collect();
        let next = if forward { heads.iter().find(|i| **i > self.at).or(heads.last()) } else { heads.iter().rev().find(|i| **i < self.at).or(heads.first()) };
        if let Some(&row) = next {
            self.at = row;
            self.scroll.scroll_to_item(row, gpui::ScrollStrategy::Top);
            cx.notify();
        }
    }

    /// The current file (the one row `at` is in) staged, or unstaged if it is all staged: A.
    pub fn toggle_staged(&mut self, cx: &mut Context<Self>) {
        let Some(&(Row::File(fi) | Row::Head(fi, _) | Row::Line(fi, ..))) = self.rows.get(self.at) else { return };
        self.stage_file(fi, cx);
    }

    fn stage_file(&mut self, fi: usize, cx: &mut Context<Self>) {
        let Some(request) = self.files.get(fi).and_then(stage_request) else {
            return conn::tell("Not in a git repository: there is nothing to stage.");
        };
        let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
        conn::command_result("loom window", "git_do", request, move |r| {
            let _ = done.try_send(r.map(|_| ()).map_err(|e| e.to_string()));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = answer.recv().await {
                if let Err(why) = result {
                    conn::tell_error(&format!("Not staged: {why}"));
                }
                this.update(cx, |p, cx| p.read(cx)).ok();
            }
        })
        .detach();
    }

    /// The commit message box opened (Ctrl+Shift+Enter, or Commit…), when something is staged.
    /// Nothing is committed until the user commits it there.
    pub fn begin_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.committing {
            return input.read(cx).focus_handle(cx).focus(window, cx);
        }
        if commit_requests(&self.files, "-").is_empty() {
            return conn::tell("Nothing staged: A stages the file you are on.");
        }
        // a comment being written is kept, not dropped
        self.keep_open(cx);
        let input = crate::field::kept("Commit message", "Commit message: Enter commits, Shift+Enter a new line, Esc cancels", cx);
        cx.subscribe_in(&input, window, |p, _, e: &crate::field::InputEvent, window, cx| {
            if let crate::field::InputEvent::Submit(text) = e {
                p.commit(text.clone(), window, cx);
            }
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        (self.committing, self.commit_error) = (Some(input), None);
        cx.notify();
    }

    fn cancel_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.committing, self.commit_error) = (None, None);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// What is staged committed with `message` (in each repository with a file staged); the
    /// box closes once git took it, and stays with git's answer if it refused.
    fn commit(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.commit_sent {
            return;
        }
        if message.trim().is_empty() {
            self.commit_error = Some("A commit needs a message.".into());
            return cx.notify();
        }
        let requests = commit_requests(&self.files, &message);
        let asked = requests.len();
        let (done, answer) = async_channel::bounded::<Result<(), String>>(asked.max(1));
        for request in requests {
            let done = done.clone();
            conn::command_result("loom window", "git_do", request, move |r| {
                let _ = done.try_send(r.map(|_| ()).map_err(|e| e.to_string()));
            });
        }
        (self.commit_sent, self.commit_error) = (true, None);
        let subject = message.trim().lines().next().unwrap_or_default().to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let mut refused = Vec::new();
            for _ in 0..asked {
                match answer.recv().await {
                    Ok(Ok(())) => {}
                    Ok(Err(why)) => refused.push(why),
                    Err(_) => break,
                }
            }
            this.update_in(cx, |p, window, cx| {
                p.commit_sent = false;
                if refused.is_empty() {
                    let more = if asked > 1 { format!(" in {asked} repositories") } else { String::new() };
                    conn::tell(&format!("Committed \"{subject}\"{more}."));
                    p.cancel_commit(window, cx);
                } else {
                    p.commit_error = Some(format!("Not committed: {}", refused.join("\n")));
                }
                p.read(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Hunk `hunk` of file `file` reverted, then everything read again; a toast says so,
    /// with Undo (GNOME HIG: undo over a confirmation). A new file has nothing to go back to:
    /// it is asked about, then goes to the trash.
    fn revert(&mut self, file: usize, hunk: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.get(file) else { return };
        if f.is_new() {
            let this = cx.entity().downgrade();
            let dialog = crate::files::trash_dialog(&f.name, f.path.clone().into(), move |cx| {
                this.update(cx, |p, cx| p.read(cx)).ok();
            }, cx);
            cx.subscribe_in(&dialog, window, |p, _, _: &gpui::DismissEvent, window, cx| {
                p.confirming = None;
                p.focus_handle.focus(window, cx);
                cx.notify();
            })
            .detach();
            dialog.update(cx, |d, cx| d.focus_first(window, cx));
            self.confirming = Some(dialog);
            return cx.notify();
        }
        let (path, name, text, agent) = (f.path.clone(), f.name.clone(), f.hunks.get(hunk).map(hunk_text).unwrap_or_default(), self.agent);
        let (done, answer) = async_channel::bounded::<Result<Option<u64>, String>>(1);
        conn::command_result("loom window", "revert", json!({ "agent": agent.to_string(), "path": path, "hunk": hunk, "hunk_text": text }), move |r| {
            let _ = done.try_send(r.map(|v| v["undo"].as_u64()).map_err(|e| e.to_string()));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update(cx, |p, cx| {
                match result {
                    Err(why) => conn::tell(&format!("Not reverted: {why}")),
                    Ok(None) => {}
                    Ok(Some(undo)) => {
                        p.reverted = Some((path.clone(), name.clone(), undo));
                        let page = cx.entity().downgrade();
                        let toast = cx.new(|cx| {
                            loom_ui::toast::Toast::new(format!("Reverted a change to {name}"), cx).action("Undo", move |_, cx| unrevert(agent, path.clone(), name.clone(), undo, page.clone(), cx))
                        });
                        cx.emit(Toasted(toast));
                    }
                }
                p.read(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// Revert `undo` of agent `agent`'s file `path` (shown as `name`) undone (loomd's `unrevert`):
/// a toast says it is back, or why not (the lines around it changed); the review, if still
/// open, read again. From the toast's Undo too, after the review closed.
fn unrevert(agent: u32, path: String, name: String, undo: u64, page: gpui::WeakEntity<ReviewPage>, cx: &mut App) {
    let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
    conn::command_result("loom window", "unrevert", json!({ "agent": agent.to_string(), "path": path, "undo": undo }), move |r| {
        let _ = done.try_send(r.map(drop).map_err(|e| e.to_string()));
    });
    cx.spawn(async move |cx| {
        let Ok(result) = answer.recv().await else { return };
        match result {
            Ok(()) => conn::tell(&format!("Put back the change to {name}")),
            Err(why) => conn::tell_error(&format!("Not undone: {why}")),
        }
        page.update(cx, |p, cx| {
            // (undone by the toast's button: Ctrl+Z has nothing left of it)
            if p.reverted.as_ref().is_some_and(|r| r.2 == undo) {
                p.reverted = None;
            }
            p.read(cx);
        })
        .ok();
    })
    .detach();
}

// However it closes (Esc, another agent picked, the window gone), what it showed is what the
// next review compares with.
impl Drop for ReviewPage {
    fn drop(&mut self) {
        // (only "Every change": the latest turn's files are a part, the rest not looked at)
        if self.turn {
            return;
        }
        SEEN.with_borrow_mut(|seen| {
            let reviewed = seen.entry(self.agent).or_default().reviewed.get_or_insert_default();
            reviewed.extend(self.files.iter().filter(|f| !f.cut()).map(|f| (f.path.clone(), f.hash)));
        });
    }
}

impl Render for ReviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let (files, rows) = (self.files.clone(), self.rows.clone());
        let (added, removed) = files.iter().map(|f| loom_proto::diff::counts(&f.hunks)).fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
        let this = cx.entity().downgrade();
        let (close, scope, send, since, commit) = (this.clone(), this.clone(), this.clone(), this.clone(), this.clone());
        let staged_files = files.iter().filter(|f| staged(&f.status) != Staged::No).count();
        let changed = files.iter().filter(|f| f.changed).count();
        let comments = self.comments.clone();
        let overlapping = overlapping(&self.overlaps, &files);
        let me = cx.entity().downgrade();
        // which rows have a comment (looked at only while there are some)
        let marked: Rc<Vec<bool>> = Rc::new(if comments.is_empty() { Vec::new() } else { (0..rows.len()).map(|i| self.place(i).is_some_and(|at| comments.iter().any(|c| c.on(&at)))).collect() });
        let what = if self.turn { "The latest turn's changes" } else { "Every change" };
        let count = format!("{} file{}", files.len(), if files.len() == 1 { "" } else { "s" });
        let page = div()
            .id("review")
            .role(Role::Region)
            .aria_label(format!("{what}: {}, {added} lines added, {removed} removed", count))
            .key_context("Review")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|p, _: &NextHunk, _, cx| p.step(true, cx)))
            .on_action(cx.listener(|p, _: &PreviousHunk, _, cx| p.step(false, cx)))
            .on_action(cx.listener(|p, _: &CloseReview, _, cx| p.close(cx)))
            .on_action(cx.listener(|p, _: &RevertHunk, window, cx| p.revert_here(window, cx)))
            .on_action(cx.listener(|p, _: &UndoRevert, _, cx| p.undo_revert(cx)))
            .on_action(cx.listener(|p, _: &CommentHere, window, cx| p.comment_on(p.at, window, cx)))
            .on_action(cx.listener(|p, _: &LatestTurn, _, cx| p.toggle_turn(cx)))
            .on_action(cx.listener(|p, _: &SendComments, _, cx| p.send_comments(cx)))
            .on_action(cx.listener(|p, _: &ViewedFile, _, cx| p.toggle_viewed(cx)))
            .on_action(cx.listener(|p, _: &SinceReview, _, cx| p.toggle_since(cx)))
            .on_action(cx.listener(|p, _: &StageFile, _, cx| p.toggle_staged(cx)))
            .on_action(cx.listener(|p, _: &CommitStaged, window, cx| p.begin_commit(window, cx)))
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(div().font_weight(FontWeight::BOLD).child(format!("{what} · {count}")))
                    .child(div().text_color(theme.ok).child(format!("+{added}")))
                    .child(div().text_color(theme.err).child(format!("−{removed}")))
                    // (the keys are on the hint bar)
                    .child(div().flex_1())
                    .child(small("review-scope", if self.turn { "Every change" } else { "Latest turn" }, &theme, move |_, cx| {
                        scope.update(cx, |p, cx| p.toggle_turn(cx)).ok();
                    }).aria_label(if self.turn { "Show every change (T)" } else { "Show only the latest turn's files (T)" }))
                    .when(changed > 0 || self.since, |d| {
                        d.child(small("review-since", if self.since { "Every file".to_owned() } else { format!("{changed} changed since last review") }, &theme, move |_, cx| {
                            since.update(cx, |p, cx| p.toggle_since(cx)).ok();
                        }).aria_label(if self.since { "Show every file (S)" } else { "Show only the files changed since your last review (S)" }))
                    })
                    .when(!comments.is_empty(), |d| {
                        let n = comments.len();
                        d.child(small("review-send", format!("Send {n} comment{}", if n == 1 { "" } else { "s" }), &theme, move |_, cx| {
                            send.update(cx, |p, cx| p.send_comments(cx)).ok();
                        }).aria_label("Send the comments to the agent (Ctrl+Enter)"))
                    })
                    .when(staged_files > 0, |d| {
                        d.child(small("review-commit", "Commit…", &theme, move |window, cx| {
                            commit.update(cx, |p, cx| p.begin_commit(window, cx)).ok();
                        }).aria_label(format!("Commit the {staged_files} staged file{} (Ctrl+Shift+Enter)", if staged_files == 1 { "" } else { "s" })))
                    })
                    .child(small("review-close", "Close", &theme, move |_, cx| {
                        close.update(cx, |p, cx| p.close(cx)).ok();
                    })),
            )
            .when(self.warned && !self.comments.is_empty(), |d| {
                let n = self.comments.len();
                d.child(div().px(px(12.)).py(px(6.)).text_size(px(13.)).text_color(theme.wait).child(format!("{n} comment{} not sent: Ctrl+Enter sends them, Esc again drops them.", if n == 1 { "" } else { "s" })))
            })
            .when(!overlapping.is_empty(), |d| {
                let n = overlapping.len();
                d.child(
                    div()
                        .id("review-overlaps")
                        .role(Role::Group)
                        .aria_label(format!("{n} file{} other agents edited lately", if n == 1 { "" } else { "s" }))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(12.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(theme.line)
                        .child(div().text_size(px(13.)).text_color(theme.wait).child(if self.worktree { "Other agents edited these files lately: a merge may clash with their work." } else { "Other agents edited these files lately." }))
                        .children(overlapping.iter().take(MAX_OVERLAPS).map(|o| {
                            let (this, f) = (me.clone(), &files[o.file]);
                            let (path, name) = (f.path.clone(), f.name.clone());
                            let when = if o.minutes == 0 { "just now".to_owned() } else { format!("{} min ago", o.minutes) };
                            let by = format!("edited by \"{}\" {when}", o.title);
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                // (one file edited by two agents: two rows, an id each)
                                .child(small(SharedString::from(format!("overlap-{}-{}", o.agent, o.file)), name.clone(), &theme, move |_, cx| {
                                    this.update(cx, |p, cx| p.go_to_file(&path, cx)).ok();
                                }).text_size(px(12.)).aria_label(format!("Show {name}'s changes, {by}")))
                                .child(div().text_size(px(12.)).text_color(theme.quiet).truncate().child(by))
                        }))
                        .when(n > MAX_OVERLAPS, |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("and {} more", n - MAX_OVERLAPS)))),
                )
            })
            .when(self.since && changed == 0 && !files.is_empty(), |d| d.child(div().p(px(16.)).text_color(theme.quiet).child("Nothing changed since your last review: S shows every file.")))
            .when(self.read.is_none(), |d| d.child(crate::files::loading("review-loading", &theme)))
            .when_some(self.read.as_ref().and_then(|r| r.clone().err()), |d, why| d.child(crate::files::failed(format!("The changes couldn't be read: {why}"), &theme)))
            .when(files.is_empty() && self.read == Some(Ok(())), |d| {
                let empty = if self.turn { "No files from the latest turn: it changed none, or loom's background service restarted since (it keeps them in memory)." } else { "No changes: the agent's files are as the last commit has them." };
                d.child(div().p(px(16.)).text_color(theme.quiet).child(empty))
            })
            .child(
                div().flex_1().min_h_0().px(px(12.)).child(
                    uniform_list("review-rows", rows.len(), move |range, _, cx| {
                        let theme = Theme::of(cx);
                        // (a uniform list: every row as high as the others)
                        range
                            .map(|i| {
                                // a commented row: an accent bar on its left
                                let commented = marked.get(i).copied().unwrap_or(false);
                                let row = div().id(("review-row", i)).w_full().h(px(22.)).flex().items_center().overflow_hidden().border_l_2().border_color(if commented { theme.accent } else { gpui::transparent_black() });
                                // (a hunk's head holds Revert: C comments on the hunk)
                                let row = match rows[i] {
                                    // (a file's header: its name folds it, as V; its Stage button stages it)
                                    Row::File(_) | Row::Head(..) => row,
                                    Row::Line(..) => {
                                        let this = this.clone();
                                        row.cursor_pointer().on_click(move |_, window, cx| {
                                            this.update(cx, |p, cx| p.comment_on(i, window, cx)).ok();
                                        })
                                    }
                                };
                                row.child(match rows[i] {
                                Row::File(fi) => {
                                    let f = &files[fi];
                                    let (a, r) = loom_proto::diff::counts(&f.hunks);
                                    let (fold, stage) = (this.clone(), this.clone());
                                    let state = staged(&f.status);
                                    div()
                                        .id(("review-file", fi))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .font_weight(FontWeight::BOLD)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            fold.update(cx, |p, cx| p.toggle_viewed_file(fi, cx)).ok();
                                        })
                                        .child(f.name.clone())
                                        .child(div().text_color(theme.ok).child(format!("+{a}")))
                                        .child(div().text_color(theme.err).child(format!("−{r}")))
                                        .when(f.changed, |d| d.child(div().font_weight(FontWeight::NORMAL).text_color(theme.wait).child("changed since your last review")))
                                        .when(f.viewed, |d| d.child(div().font_weight(FontWeight::NORMAL).text_color(theme.quiet).flex().items_center().gap(px(4.)).child(crate::icons::icon(crate::icons::MARK_CHECK, theme.quiet, 12.)).child("viewed (V unfolds)")))
                                        .when_some(f.note.clone(), |d, note| d.child(div().font_weight(FontWeight::NORMAL).text_color(theme.quiet).truncate().child(note)))
                                        .when(state != Staged::No, |d| d.child(div().font_weight(FontWeight::NORMAL).text_color(theme.ok).child(if state == Staged::Yes { "staged" } else { "partly staged" })))
                                        // (nothing to stage in a file as committed)
                                        .when(f.repo.is_some() && !f.status.is_empty(), |d| {
                                            let label = if state == Staged::Yes { "Unstage" } else { "Stage" };
                                            d.child(small(SharedString::from(format!("stage-{fi}")), label, &theme, move |_, cx| {
                                                stage.update(cx, |p, cx| p.stage_file(fi, cx)).ok();
                                            }).font_weight(FontWeight::NORMAL).text_size(px(11.)).aria_label(format!("{label} {} (A)", files[fi].name)))
                                        })
                                        .into_any_element()
                                }
                                Row::Head(fi, hi) => {
                                    let this = this.clone();
                                    let label = if files[fi].is_new() { "Move to trash" } else { "Revert" };
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(div().flex_1().min_w_0().child(crate::diffview::row(&files[fi].hunks[hi], None, &theme, 12.)))
                                        .child(small(SharedString::from(format!("revert-{fi}-{hi}")), label, &theme, move |window, cx| {
                                            this.update(cx, |p, cx| p.revert(fi, hi, window, cx)).ok();
                                        }).text_size(px(11.)).aria_label(if files[fi].is_new() { format!("Move {} to the trash", files[fi].name) } else { format!("Revert this change to {}", files[fi].name) }))
                                        .into_any_element()
                                }
                                Row::Line(fi, hi, li) => crate::diffview::row(&files[fi].hunks[hi], Some(li), &theme, 12.),
                            })
                            })
                            .collect()
                    })
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
            );
        let commenting = self.commenting.as_ref().map(|(at, input)| {
            let at = at.line.map_or_else(|| at.name.clone(), |n| format!("{}:{n}", at.name));
            let cancel = cx.entity().downgrade();
            div()
                .key_context("ReviewComment")
                .on_action(cx.listener(|p, _: &CancelComment, window, cx| p.cancel_comment(window, cx)))
                .on_action(cx.listener(|p, _: &SendComments, _, cx| p.send_comments(cx)))
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .border_t_1()
                .border_color(theme.line)
                .child(div().pt(px(4.)).text_size(px(12.)).text_color(theme.quiet).flex_shrink_0().child(format!("Comment on {at}")))
                .child(div().flex_1().min_w_0().child(input.clone()))
                .child(small("review-comment-cancel", "Cancel", &theme, move |window, cx| {
                    cancel.update(cx, |p, cx| p.cancel_comment(window, cx)).ok();
                }))
        });
        let committing = self.committing.as_ref().map(|input| {
            let (cancel, commit, typed) = (cx.entity().downgrade(), cx.entity().downgrade(), input.downgrade());
            let what = format!("Commit what is staged ({staged_files} of these file{})", if staged_files == 1 { "" } else { "s" });
            div()
                .key_context("ReviewCommit")
                .on_action(cx.listener(|p, _: &CancelCommit, window, cx| p.cancel_commit(window, cx)))
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(12.))
                .py(px(8.))
                .border_t_1()
                .border_color(theme.line)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(div().pt(px(4.)).text_size(px(12.)).text_color(theme.quiet).flex_shrink_0().child(what))
                        .child(div().flex_1().min_w_0().child(input.clone()))
                        .child(small("review-commit-go", if self.commit_sent { "Committing…" } else { "Commit" }, &theme, move |window, cx| {
                            let Some(text) = typed.upgrade().map(|i| i.read(cx).text().to_owned()) else { return };
                            commit.update(cx, |p, cx| p.commit(text, window, cx)).ok();
                        }))
                        .child(small("review-commit-cancel", "Cancel", &theme, move |window, cx| {
                            cancel.update(cx, |p, cx| p.cancel_commit(window, cx)).ok();
                        })),
                )
                .when_some(self.commit_error.clone(), |d, why| d.child(div().id("review-commit-error").role(Role::Alert).aria_label(why.clone()).text_size(px(12.)).text_color(theme.err).child(why)))
        });
        div().size_full().relative().flex().flex_col().child(page).children(commenting).children(committing).children(self.confirming.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_go_as_one_message_each_with_its_place() {
        let c = |line, quote: &str, text: &str| Comment { path: "/p/a.rs".into(), name: "a.rs".into(), head: false, line, quote: quote.into(), text: text.into() };
        let text = message(&[c(Some(42), "+let x = `y`;", "rename x"), c(None, "", "two\nlines")]);
        assert!(text.contains("1. a.rs:42, on `+let x = 'y';`\n   rename x"), "{text}");
        assert!(text.contains("2. a.rs\n   two\n   lines"), "{text}");
        assert!(c(Some(1), "+a", "x").on(&c(Some(1), "+a", "other words")));
        assert!(!c(Some(1), "+a", "x").on(&c(Some(2), "+a", "x")));
        assert!(!Comment { head: true, ..c(Some(1), "+a", "x") }.on(&c(Some(1), "+a", "x")), "the hunk's and its first line's are two");
        assert!(message(&[Comment { head: true, ..c(Some(3), "+b", "rethink") }]).contains("1. the change at a.rs:3, on `+b`"));
    }

    #[test]
    fn a_viewed_file_folds_and_since_shows_only_the_changed() {
        let file = |name: &str, diff: &str, viewed, changed| File { path: format!("/p/{name}"), name: name.into(), hunks: loom_proto::diff::parse_unified(diff), hash: hash_of(diff), viewed, changed, note: None, repo: None, status: String::new() };
        let diff = "@@ -1 +1,2 @@\n a\n+b\n";
        let files = [file("a.rs", diff, false, false), file("b.rs", diff, true, true), file("c.rs", diff, false, true)];
        {
            // (Row's File, not the struct, from here)
            use Row::*;
            assert_eq!(rows_of(&files, false), [File(0), Head(0, 0), Line(0, 0, 0), Line(0, 0, 1), File(1), File(2), Head(2, 0), Line(2, 0, 0), Line(2, 0, 1)]);
            assert_eq!(rows_of(&files, true), [File(1), File(2), Head(2, 0), Line(2, 0, 0), Line(2, 0, 1)]);
        }
        assert_eq!(hash_of(diff), hash_of(&["@@ -1 +1,2 @@\n", " a\n+b\n"].concat()), "the same diff, the same hash");
        // left out or cut short: changed since a review whatever its hash, never viewed
        let mut noted = [file("d.rs", "", false, false), file("e.rs", diff, false, false)];
        for f in &mut noted {
            f.note = Some("Not shown".into());
        }
        let seen = Seen { viewed: noted.iter().map(|f| (f.path.clone(), f.hash)).collect(), reviewed: Some(noted.iter().map(|f| (f.path.clone(), f.hash)).collect()) };
        mark_seen(&mut noted, &seen);
        assert!(noted.iter().all(|f| f.changed && !f.viewed));
        mark_seen(&mut noted, &Seen { reviewed: None, ..Seen::default() });
        assert!(noted.iter().all(|f| !f.changed), "no review yet: nothing is changed since one");
        assert_ne!(hash_of(diff), hash_of("@@ -1 +1,2 @@\n a\n+c\n"));
    }

    #[test]
    fn overlaps_name_the_shown_files_and_the_other_agent() {
        let file = |path: &str| File { path: path.into(), name: path.trim_start_matches("/w/").into(), hunks: Vec::new(), hash: 0, viewed: false, changed: false, note: None, repo: None, status: String::new() };
        let files = [file("/w/a.rs"), file("/w/src/b.rs")];
        let said = json!([
            { "agent": "2", "title": "auth", "file": "src/b.rs", "path": "/w/src/b.rs", "minutes": 4 },
            { "agent": "3", "title": "docs", "file": "c.rs", "path": "/w/c.rs", "minutes": 0 },
        ]);
        let shown = overlapping(said.as_array().unwrap(), &files);
        assert_eq!(shown, [Overlap { file: 1, agent: "2".into(), title: "auth".into(), minutes: 4 }], "c.rs isn't shown (another turn's): left out");
        assert!(overlapping(&[], &files).is_empty(), "no overlap: no section");
    }

    #[test]
    fn a_clicked_overlap_shows_its_file_and_keeps_it_viewed() {
        let diff = "@@ -1 +1,2 @@\n a\n+b\n";
        let file = |path: &str, viewed, changed| File { path: path.into(), name: path.into(), hunks: loom_proto::diff::parse_unified(diff), hash: hash_of(diff), viewed, changed, note: None, repo: None, status: String::new() };
        // b.rs folded as viewed, and hidden by S (not changed since the last review)
        let mut files = [file("a.rs", false, true), file("b.rs", true, false)];
        SEEN.with_borrow_mut(|seen| seen.entry(77).or_default().viewed.insert("b.rs".into(), hash_of(diff)));
        let mut since = true;
        let (rows, at) = reveal(&mut files, &mut since, "b.rs").unwrap();
        assert!(!since, "S turned off: it hid the file");
        assert!(!files[1].viewed, "unfolded here");
        assert_eq!((rows[at], rows.len()), (Row::File(1), 8), "both files, each unfolded");
        assert!(SEEN.with_borrow(|seen| seen[&77].viewed.contains_key("b.rs")), "its viewed mark stays");
        // shown by S already: S stays on
        let mut since = true;
        assert_eq!(reveal(&mut files, &mut since, "a.rs").map(|(rows, at)| rows[at]), Some(Row::File(0)));
        assert!(since);
        assert_eq!(reveal(&mut files, &mut since, "gone.rs"), None);
    }

    #[test]
    fn a_file_is_staged_in_its_repository_and_each_repository_commits_once() {
        let file = |path: &str, repo: Option<&str>, status: &str| File { path: path.into(), name: path.into(), hunks: Vec::new(), hash: 0, viewed: false, changed: false, note: None, repo: repo.map(str::to_owned), status: status.into() };
        assert_eq!([" M", "??", "", "M ", "A ", "MM", "D "].map(staged), [Staged::No, Staged::No, Staged::No, Staged::Yes, Staged::Yes, Staged::Partly, Staged::Yes]);
        assert_eq!(stage_request(&file("/w/src/a.rs", Some("/w"), " M")), Some(json!({ "repo": "/w", "act": "stage", "files": ["src/a.rs"] })), "its path in the repository");
        assert_eq!(stage_request(&file("/w/a.rs", Some("/w"), "M ")).map(|r| r["act"].clone()), Some(json!("unstage")));
        assert_eq!(stage_request(&file("/w/a.rs", Some("/w"), "MM")).map(|r| r["act"].clone()), Some(json!("stage")), "the rest staged too");
        assert_eq!(stage_request(&file("/tmp/x", None, "")), None, "outside a repository");
        let files = [file("/w/a", Some("/w"), "M "), file("/w/b", Some("/w"), "A "), file("/v/c", Some("/v"), "MM"), file("/u/d", Some("/u"), " M")];
        assert_eq!(commit_requests(&files, "  Fix it\n"), [json!({ "repo": "/w", "act": "commit", "message": "Fix it" }), json!({ "repo": "/v", "act": "commit", "message": "Fix it" })]);
        assert!(commit_requests(&files[3..], "x").is_empty(), "nothing staged: no commit");
    }

    #[test]
    fn a_merge_with_overlaps_is_asked_naming_a_few() {
        assert_eq!(merge_warning(&[]), None, "no overlap: merged without asking");
        let o = |file: &str, title: &str| json!({ "file": file, "title": title });
        assert_eq!(
            merge_warning(&[o("src/a.rs", "auth")]).unwrap(),
            "Other open agents edited files of this branch lately: src/a.rs (\"auth\"). Merging now may clash with their work."
        );
        let many: Vec<Value> = (0..6).map(|i| o(&format!("f{i}.rs"), "docs")).collect();
        let said = merge_warning(&many).unwrap();
        assert!(said.contains("f3.rs (\"docs\") and 2 more.") && !said.contains("f4.rs"), "{said}");
    }
}
