//! The files panel (Ctrl+E), beside the chat: the focused agent's changes (each file's diff,
//! and Revert), and a file shown read-only with its syntax coloured (one an agent opened for
//! the user with `loom_open`, or one picked from the changes).

use std::path::{Path, PathBuf};

use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, Hsla, KeyBinding, Role, SharedString, Task,
    Window, actions, div, prelude::*, px, uniform_list,
};
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;

actions!(file_tree, [TreeUp, TreeDown, TreeIn, TreeOut, TreeOpen, TreeRename, TreeTrash, TreeCancel, CloseFile, CopyRead]);

/// The tree's keys, once it has focus (a row clicked, or Tab to it). The panel's tools are
/// picked from the window's right strip (Alt+1 to 4).
pub fn bind_keys(cx: &mut App) {
    let c = Some("FileTree");
    cx.bind_keys([
        // The file read beside the chat closes on Esc from it or from the panel (not the tree's
        // naming box, which takes its own Esc).
        KeyBinding::new("escape", CloseFile, Some("FilePane")),
        KeyBinding::new("ctrl-c", CopyRead, Some("FilePane")),
        KeyBinding::new("escape", CloseFile, Some("Files")),
        KeyBinding::new("up", TreeUp, c),
        KeyBinding::new("down", TreeDown, c),
        KeyBinding::new("right", TreeIn, c),
        KeyBinding::new("left", TreeOut, c),
        KeyBinding::new("enter", TreeOpen, c),
        KeyBinding::new("f2", TreeRename, c),
        KeyBinding::new("delete", TreeTrash, c),
        KeyBinding::new("escape", TreeCancel, Some("TreeName")),
    ]);
}

/// What a name typed in the tree makes.
#[derive(Clone)]
enum Naming {
    File(PathBuf),
    Folder(PathBuf),
    Rename(PathBuf),
}
use loom_core::window::conn;
use loom_proto::blocks::{Run, highlight};
use loom_ui::fonts;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// Lines of a file shown, at most (a bigger one is cut, and says so).
const MAX_LINES: usize = 20_000;
/// Bytes of a file read, at most (a huge log is not read whole).
const MAX_BYTES: u64 = 4 << 20;
/// A picture is read whole, up to this (a bigger one is not shown).
const MAX_PICTURE_BYTES: u64 = 64 << 20;
/// A commit's lines drawn at most (each is an element of its own).
const COMMIT_LINES: usize = 3000;

/// A file shown read-only: its path and its lines, coloured (or, a picture, the picture).
struct Shown {
    path: PathBuf,
    lines: std::rc::Rc<[Vec<Run>]>,
    cut: bool,
    picture: Option<std::sync::Arc<gpui::Image>>,
    /// A Markdown file's text (and its stamp, taken before it was read), for the rendered view.
    markdown: Option<(String, Option<libnevis::file::Stamp>)>,
}

/// The picture format of a file, by its extension (none: shown as text).
pub fn picture_format(path: &Path) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat::*;
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(Png),
        "jpg" | "jpeg" => Some(Jpeg),
        "gif" => Some(Gif),
        "webp" => Some(Webp),
        "svg" => Some(Svg),
        "bmp" => Some(Bmp),
        _ => None,
    }
}

/// A file asked to be edited (the viewer's Edit): its path.
pub struct EditFile(pub PathBuf);

impl gpui::EventEmitter<EditFile> for Files {}

/// A file to mention in the chat (its menu's "Mention in the chat"): its path.
pub struct Mention(pub PathBuf);

impl gpui::EventEmitter<Mention> for Files {}

/// "Review all" pressed: every change of the agent's, on one page.
pub struct ReviewAll;

impl gpui::EventEmitter<ReviewAll> for Files {}

/// The panel's tools, picked from the window's right strip: the changes (the agent's, or
/// git's for the project), the project's files, its commit graph, and widgets.
#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Changes,
    Files,
    Graph,
    Widgets,
}

/// A row of the tree: its depth, name, path, and whether it is a folder.
type TreeRow = (usize, String, PathBuf, bool);
/// The tree as drawn: its rows, and its open folders.
type Tree = (std::rc::Rc<Vec<TreeRow>>, std::rc::Rc<std::collections::HashSet<PathBuf>>);

/// The commit graph as read: its commits, and the remotes' names.
type Graph = (Vec<loom_core::lanes::GraphCommit>, Vec<String>);
/// What a coloured diff was made from: the file's path and its diff's length.
type DiffKey = (String, usize);
/// A commit's row clicked: its hash opened.
type OpenCommit = std::rc::Rc<dyn Fn(String, &mut gpui::App)>;

/// The panel's width at first, and after a double click on its edge.
pub const PANEL_WIDTH: f32 = 468.;

/// At most this many of git's changed files are listed (and diffed); the rest are counted.
const MAX_REPO_CHANGES: usize = 500;

/// A repository's whole `git diff` cut into each file's own (absolute path → its diff).
fn split_diff(whole: &str, root: &Path) -> std::collections::HashMap<PathBuf, String> {
    let mut out = std::collections::HashMap::new();
    let mut current: Option<(PathBuf, String)> = None;
    for line in whole.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some((path, diff)) = current.take() {
                out.insert(path, diff);
            }
            // `a/x b/x`, or `"a/x" "b/x"` for a name git quotes (a tab, a quote): the new name.
            let rest = rest.trim_end();
            let name = match rest.rsplit_once(" \"b/") {
                Some((_, b)) => b.strip_suffix('"').unwrap_or(b),
                None => rest.rsplit_once(" b/").map_or(rest, |(_, b)| b),
            };
            current = Some((root.join(name), String::new()));
        }
        if let Some((_, diff)) = current.as_mut() {
            diff.push_str(line);
        }
    }
    if let Some((path, diff)) = current {
        out.insert(path, diff);
    }
    out
}

/// One changed file, as the Agent and Changes tabs list it.
#[derive(Clone)]
struct Change {
    /// As loomd names it (absolute): what `show_change` and Revert take.
    path: String,
    /// Its repository, if it is in one (the group it is listed under).
    repo: Option<PathBuf>,
    /// Its path in its repository, else in the project, else whole.
    name: String,
    /// 'A' new, 'M' changed, 'D' gone.
    mark: char,
    added: usize,
    removed: usize,
    /// Its unified diff (a new file's: all its lines added; empty: none to show).
    diff: String,
}

/// loomd's `changes` files as the Changes tab lists them, grouped by repository (those in
/// none last). Reads each new file git has no diff for: off the window's thread.
fn changes_of(files: &[Value], project: Option<&Path>) -> Vec<Change> {
    // New files' text read here until 4 MiB is read (each file 1 MiB at most: about 5 in all;
    // as loomd's `changes` bounds its own):
    // a folder of big generated files mustn't be read whole at each refresh.
    let mut budget: usize = 4 << 20;
    let mut changes: Vec<Change> = files
        .iter()
        .map(|file| {
            let path = file["path"].as_str().unwrap_or_default().to_owned();
            let repo = file["repo"].as_str().map(PathBuf::from);
            let created = file["mark"] == "created";
            let mark = if !Path::new(&path).exists() { 'D' } else if created { 'A' } else { 'M' };
            let diff = match file["diff"].as_str() {
                Some(diff) => diff.to_owned(),
                // An older loomd's new file (git knows nothing of it): its text, read here. Not
                // one left out on purpose (a note) or git ignores (no "??").
                None if created && file["status"] == "??" && file["note"].is_null() && budget > 0 => {
                    let text = loom_core::changes::added(Path::new(&path)).unwrap_or_default();
                    budget = budget.saturating_sub(text.len());
                    text
                }
                None => String::new(),
            };
            let (added, removed) = loom_proto::diff::counts(&loom_proto::diff::parse_unified(&diff));
            let name = repo.as_deref().or(project).and_then(|base| Path::new(&path).strip_prefix(base).ok()).map_or_else(|| path.clone(), |p| p.display().to_string());
            Change { path, repo, name, mark, added, removed, diff }
        })
        .collect();
    changes.sort_by_key(|c| (c.repo.is_none(), c.repo.clone()));
    changes
}

/// A file of the repository's git status as loomd's `changes` gives an agent's ({path, repo,
/// diff}): a staged new file ('A' with a diff) keeps git's diff; an untracked one ('A' with
/// none) is marked "??" so `changes_of` reads its text.
fn status_entry(file: &Path, letter: Option<char>, diffs: &std::collections::HashMap<PathBuf, String>, root: &Path) -> Value {
    let (path, repo) = (file.to_string_lossy(), root.to_string_lossy());
    match (letter, diffs.get(file)) {
        (Some('A'), Some(diff)) => json!({ "path": path, "repo": repo, "mark": "created", "diff": diff }),
        (Some('A'), None) => json!({ "path": path, "repo": repo, "mark": "created", "status": "??" }),
        (_, diff) => json!({ "path": path, "repo": repo, "diff": diff.cloned().unwrap_or_default() }),
    }
}

// The panel, for the test hook's `fakechanges` (debug builds only).
thread_local! {
    static PANEL: std::cell::RefCell<Option<gpui::WeakEntity<Files>>> = const { std::cell::RefCell::new(None) };
}

/// The panel lists `files` (as loomd's `changes` gives them) as the agent's changes (debug:
/// the test hook's way to show changes no agent made; the hooks themselves only run in debug
/// builds, so a release build never calls it).
pub fn fake_changes(files: Vec<Value>, cx: &mut App) {
    if let Some(panel) = PANEL.with(|p| p.borrow().clone()) {
        panel
            .update(cx, |f, cx| {
                f.changes = std::rc::Rc::new(changes_of(&files, f.project.as_deref()));
                cx.notify();
            })
            .ok();
    }
}

pub struct Files {
    /// Its width (dragged on its left edge; the window keeps it).
    pub width: f32,
    agent: Option<u32>,
    /// The project's folder, its tree's root.
    project: Option<PathBuf>,
    /// The folders of the tree opened, and their entries as loomd listed them (name, path, dir).
    open: std::collections::HashMap<PathBuf, Vec<(String, PathBuf, bool)>>,
    /// The open folders watched (each alone, not what is under it): one that changes is
    /// listed again, so the tree follows files made, removed or renamed outside loom.
    watch: Option<(notify::RecommendedWatcher, std::collections::HashSet<PathBuf>)>,
    /// The selection in the file read (its lines are the segments, keyed by number).
    read_sel: libnevis::select::SharedSelection<usize>,
    /// The tree's rows and its open folders, made from `open` when first drawn after it
    /// changed (None: to be made), not per render.
    tree_cache: std::cell::RefCell<Option<Tree>>,
    /// The tab shown, and each tab's focus (only the shown one is in the Tab order).
    pub tab: Tab,
    /// The panel's own focus (not a Tab stop): a click on its empty space keeps its keys.
    focus: FocusHandle,
    /// The tree's own focus (its keys), the row selected in it, each changed file's git
    /// status (and its folders', 'M'), and a name being typed (new file or folder, rename).
    tree_focus: FocusHandle,
    /// The file pane's own focus (its Esc), and the Changes scope switch's.
    pane_focus: FocusHandle,
    scope_focus: FocusHandle,
    tree_sel: Option<PathBuf>,
    /// The tree's scroll, so the selection is kept in view (as gpui-base's tree does).
    tree_scroll: gpui::UniformListScrollHandle,
    /// Folders asked of loomd and not answered yet: an answer for one closed meanwhile, or
    /// for another project, is dropped.
    listing: std::collections::HashMap<PathBuf, u64>,
    /// Each listing's number: of two of one folder at once, only the newer answer counts.
    listed: u64,
    /// A file to select and scroll to once its folders are listed (a file opened from the
    /// chat or by an agent shows where it is in the tree).
    revealing: Option<PathBuf>,
    status: std::rc::Rc<std::collections::HashMap<PathBuf, char>>,
    naming: Option<(Naming, Entity<Input>)>,
    /// A right-click menu open on the tree, and where.
    menu: loom_ui::menu::Open,
    /// The project's commit graph, opened by its heading: every branch's commits as git read
    /// them (with the remotes, for the badges), or why it couldn't.
    graph: Option<Result<Graph, String>>,
    /// The open diff as hunks, coloured once: for which file and diff text (its length and
    /// first bytes tell a new one), the hunks.
    diff_hunks: Option<(DiffKey, std::rc::Rc<Vec<loom_proto::diff::Hunk>>)>,
    /// A commit opened from the graph: its hash, and what `git show` says of it.
    commit: Option<(String, String)>,
    /// The agent's changed files (`changes`), as loomd last answered.
    changes: std::rc::Rc<Vec<Change>>,
    /// What git says changed in the project's repository (the Changes tab).
    repo_changes: std::rc::Rc<Vec<Change>>,
    /// Changed files past the cap, not listed (a churned lockfile, an unignored build).
    repo_more: usize,
    /// The git status read under way, and the agent's changes asked for (a newer one drops each).
    _status: Option<Task<()>>,
    _changes: Option<Task<()>>,
    /// The Changes tool shows git's changes for the project (else the agent's).
    pub repo_scope: bool,
    /// The changed file whose diff is open.
    diff_of: Option<String>,
    shown: Option<Shown>,
    /// The Markdown file read, rendered (read only: `rendered_view`), made when first drawn.
    rendered: Option<(PathBuf, Entity<libnevis::editor::Editor>)>,
    /// The file read's lines (wrapping, so of any height).
    file_list: gpui::ListState,
    /// The line the file being read is shown at (from 1), once read.
    go_to: Option<usize>,
    /// The file or commit being read: a newer one drops it (an older read can't land last).
    reading: Option<gpui::Task<()>>,
    /// Revert's question, while it is asked.
    confirming: Option<gpui::Entity<loom_ui::dialog::Dialog>>,
}

impl Files {
    pub fn new(cx: &mut Context<Self>) -> Files {
        PANEL.with(|p| *p.borrow_mut() = Some(cx.weak_entity()));
        Files { width: PANEL_WIDTH, menu: None, tree_focus: cx.focus_handle(), pane_focus: cx.focus_handle(), scope_focus: cx.focus_handle(), tree_sel: None, status: Default::default(), naming: None, agent: None, project: None, open: std::collections::HashMap::new(), tree_cache: Default::default(), tab: Tab::Changes, repo_scope: false, focus: cx.focus_handle(), graph: None, diff_hunks: None, commit: None, changes: std::rc::Rc::default(), repo_changes: std::rc::Rc::default(), repo_more: 0, _status: None, _changes: None, diff_of: None, shown: None, rendered: None, file_list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.)), go_to: None, reading: None, confirming: None, tree_scroll: gpui::UniformListScrollHandle::new(), listing: Default::default(), listed: 0, revealing: None, watch: None, read_sel: Default::default() }
    }

    /// The panel follows `agent` from now on (its changes asked for again).
    pub fn set_agent(&mut self, agent: Option<u32>, cx: &mut Context<Self>) {
        if self.agent != agent {
            self.agent = agent;
            self.changes = std::rc::Rc::default();
            self.diff_of = None;
            self.refresh(cx);
        }
    }

    /// The project shown (None: no agent's).
    pub fn project_dir(&self) -> Option<&PathBuf> {
        self.project.as_ref()
    }

    /// The tree shows `project` from now on (closed again).
    pub fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project.clone();
            // A file read beside the chat was the old project's.
            self.shown = None;
            self.open.clear();
            self.sync_watch(cx);
            self.listing.clear();
            self.revealing = None;
            self.tree_cache.take();
            self.tree_sel = None;
            self.status = Default::default();
            self.read_status(cx);
            // The graph and a commit opened were the old project's.
            self.graph = None;
            self.commit = None;
            if self.tab == Tab::Graph {
                self.read_graph(cx);
            }
            // Shown open: its first level listed now.
            if let Some(root) = project {
                self.toggle_dir(root, cx);
            }
            cx.notify();
        }
    }

    /// Files dropped into folder `dir` of the tree: moved if they come from the project,
    /// copied from anywhere else (off the window's thread); a name already there gets a
    /// number. The folder is listed again after.
    pub fn drop_into(&mut self, dir: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let root = self.project.clone().unwrap_or_default();
        let target = dir.clone();
        let work = cx.background_executor().spawn(async move {
            let mut failed = Vec::new();
            for path in paths {
                // Onto itself, or into a folder inside itself: nothing to do.
                if path.parent() == Some(target.as_path()) || target.starts_with(&path) {
                    continue;
                }
                let Some(name) = path.file_name() else { continue };
                let destination = loom_core::files::free_name(&target.join(name));
                let moved = !root.as_os_str().is_empty() && path.starts_with(&root);
                let result = if moved { std::fs::rename(&path, &destination) } else { loom_core::files::copy_all(&path, &destination) };
                if let Err(err) = result {
                    failed.push(format!("Could not {} {}: {err}", if moved { "move" } else { "copy" }, name.to_string_lossy()));
                }
            }
            failed
        });
        cx.spawn(async move |this, cx| {
            let failed = work.await;
            if let Some(first) = failed.first() {
                conn::tell_error(first);
            }
            this.update(cx, |f, cx| {
                // Listed again: every open folder (a move takes a file out of another), and
                // the one dropped into, opened.
                let mut folders: Vec<PathBuf> = f.open.keys().cloned().collect();
                if !folders.contains(&dir) {
                    folders.push(dir);
                }
                for folder in folders {
                    f.list_dir(folder, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Watches exactly the open folders (the watcher made the first time, its changes listed
    /// again a moment after they settle).
    fn sync_watch(&mut self, cx: &mut Context<Self>) {
        use notify::Watcher;
        if self.watch.is_none() {
            let (sent, changed) = async_channel::unbounded::<PathBuf>();
            let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                // Only what changes a listing: made, removed, renamed (not reads or writes).
                if matches!(event.kind, notify::EventKind::Create(_) | notify::EventKind::Remove(_) | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))) {
                    for path in event.paths {
                        // The folder it is in, and itself (a watched folder removed: watched
                        // again if it comes back).
                        if let Some(parent) = path.parent() {
                            let _ = sent.try_send(parent.to_path_buf());
                        }
                        let _ = sent.try_send(path);
                    }
                }
            });
            let Ok(watcher) = watcher else { return };
            self.watch = Some((watcher, Default::default()));
            cx.spawn(async move |this, cx| {
                while let Ok(first) = changed.recv().await {
                    // A burst (a build, a checkout) settles first: listed once it has been quiet
                    // 300 ms (at most 2 s after it began), each folder once.
                    let mut dirs = std::collections::HashSet::from([first]);
                    let began = std::time::Instant::now();
                    loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                        let mut came = false;
                        while let Ok(more) = changed.try_recv() {
                            dirs.insert(more);
                            came = true;
                        }
                        if !came || began.elapsed() >= std::time::Duration::from_secs(2) {
                            break;
                        }
                    }
                    let alive = this.update(cx, |f, cx| {
                        // Watched again below (a folder removed and made again lost its watch).
                        if let Some((_, watched)) = f.watch.as_mut() {
                            watched.retain(|w| !dirs.contains(w));
                        }
                        let open: Vec<PathBuf> = dirs.iter().filter(|d| f.open.contains_key(*d)).cloned().collect();
                        for dir in open {
                            f.list_dir(dir, cx);
                        }
                        f.sync_watch(cx);
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let Some((watcher, watched)) = self.watch.as_mut() else { return };
        let open: std::collections::HashSet<PathBuf> = self.open.keys().cloned().collect();
        for gone in watched.difference(&open).cloned().collect::<Vec<_>>() {
            let _ = watcher.unwatch(&gone);
            watched.remove(&gone);
        }
        for new in open.difference(watched).cloned().collect::<Vec<_>>() {
            if watcher.watch(&new, notify::RecursiveMode::NonRecursive).is_ok() {
                watched.insert(new);
            }
        }
    }

    /// Opens folder `dir` in the tree (its entries asked of loomd), or closes it.
    fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // Both: a folder open and being listed again (a refresh) is closed for good.
        let (was_open, was_listing) = (self.open.remove(&dir).is_some(), self.listing.remove(&dir).is_some());
        if was_open || was_listing {
            self.tree_cache.take();
            self.sync_watch(cx);
            return cx.notify();
        }
        self.list_dir(dir, cx);
    }

    /// Folder `dir`'s entries asked of loomd, put in the tree when they come (an open folder
    /// keeps its old ones until then).
    fn list_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.listed += 1;
        let number = self.listed;
        self.listing.insert(dir.clone(), number);
        let this = cx.entity().downgrade();
        // None when loomd couldn't list it: the folder keeps what it showed.
        let (done, answer) = async_channel::bounded::<Option<Vec<(String, PathBuf, bool)>>>(1);
        conn::command_then("loom window", "files_list", json!({ "folder": dir }), move |result| {
            let entries = result.and_then(|r| r["entries"].as_array().cloned()).map(|entries| {
                entries
                    .iter()
                    .filter_map(|e| Some((e["name"].as_str()?.to_owned(), PathBuf::from(e["path"].as_str()?), e["dir"].as_bool().unwrap_or(false))))
                    .collect()
            });
            let _ = done.try_send(entries);
        });
        cx.spawn(async move |_, cx| {
            if let Ok(entries) = answer.recv().await {
                this.update(cx, |f, cx| {
                    // Still wanted (not closed meanwhile, nor the project changed), and the
                    // newest listing of it.
                    if f.listing.get(&dir) != Some(&number) {
                        return;
                    }
                    f.listing.remove(&dir);
                    if let Some(entries) = entries {
                        f.open.insert(dir, entries);
                        f.tree_cache.take();
                        f.sync_watch(cx);
                    }
                    f.scroll_to_revealed();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The tree's rows below `dir`, depth first, `depth` deep (opened folders only).
    fn tree_rows(&self, dir: &Path, depth: usize, out: &mut Vec<(usize, String, PathBuf, bool)>) {
        for (name, path, is_dir) in self.open.get(dir).into_iter().flatten() {
            out.push((depth, name.clone(), path.clone(), *is_dir));
            // (drawn as a virtualized list: the cap only guards against a runaway tree)
            if *is_dir && out.len() < 100_000 {
                self.tree_rows(path, depth + 1, out);
            }
        }
    }

    /// Every row of the tree as shown.
    fn rows(&self) -> std::rc::Rc<Vec<TreeRow>> {
        self.tree().0
    }

    /// The tree's rows and open folders, made again only after `open` changed.
    fn tree(&self) -> Tree {
        self.tree_cache
            .borrow_mut()
            .get_or_insert_with(|| {
                let mut rows = Vec::new();
                if let Some(root) = &self.project {
                    self.tree_rows(root, 0, &mut rows);
                }
                (std::rc::Rc::new(rows), std::rc::Rc::new(self.open.keys().cloned().collect()))
            })
            .clone()
    }

    /// The project's git status read again (off the window's thread): each changed file's
    /// letter, and 'M' on every folder holding one.
    fn read_status(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.clone() else { return };
        let read = cx.background_executor().spawn({
            let root = root.clone();
            async move {
                let mut status = loom_core::files::git_status(&root);
                let mut files: Vec<PathBuf> = status.keys().cloned().collect();
                files.sort();
                let more = files.len().saturating_sub(MAX_REPO_CHANGES);
                files.truncate(MAX_REPO_CHANGES);
                // One `git diff HEAD` for the repository, cut per file (not a process per file);
                // git failing reads as no diffs, its files still listed.
                // Names as they are (Persian ones not quoted), joined to the repository's top
                // (git prints them from there, the project may be a folder inside it).
                let whole = loom_core::files::git(&root, &["-c", "core.quotePath=false", "diff", "HEAD", "--no-color"]).unwrap_or_default();
                let top = loom_core::files::git(&root, &["rev-parse", "--show-toplevel"]).map(|t| PathBuf::from(t.trim())).unwrap_or_else(|_| root.clone());
                let diffs = split_diff(&whole, &top);
                // As loomd's `changes` gives an agent's ({path, repo, diff}): the Changes tab
                // lists them as the Agent tab does; a new file's text is its diff.
                let listed: Vec<Value> = files.iter().map(|file| status_entry(file, status.get(file).copied(), &diffs, &root)).collect();
                let repo_changes = changes_of(&listed, Some(&root));
                let all: Vec<PathBuf> = status.keys().cloned().collect();
                for file in all {
                    for dir in file.ancestors().skip(1).take_while(|d| d.starts_with(&root) && *d != root.as_path()) {
                        status.entry(dir.to_owned()).or_insert('M');
                    }
                }
                (status, repo_changes, more)
            }
        });
        self._status = Some(cx.spawn(async move |this, cx| {
            let (status, repo_changes, more) = read.await;
            this.update(cx, |f, cx| {
                // Read for a project no longer shown: dropped.
                if f.project.as_ref() == Some(&root) {
                    f.status = std::rc::Rc::new(status);
                    f.repo_changes = std::rc::Rc::new(repo_changes);
                    f.repo_more = more;
                    cx.notify();
                }
            })
            .ok();
        }));
    }


    /// The row `by` rows from the selected one selected (the first, if none is).
    fn tree_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let at = self.tree_sel.as_ref().and_then(|s| rows.iter().position(|r| &r.2 == s));
        let next = at.map_or(0, |i| (i as isize + by).clamp(0, rows.len() as isize - 1) as usize);
        self.tree_sel = Some(rows[next].2.clone());
        self.tree_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Selects `path` in the tree, its folders opened (asked of loomd if they aren't), and
    /// scrolls to it once it is there. As gpui-base's tree reveal does.
    fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.project.clone() else { return };
        let Ok(inside) = path.strip_prefix(&root) else { return };
        let mut folder = root;
        // The root too: a tree with its top closed has nowhere to show it.
        let parts = std::iter::once(None).chain(inside.parent().into_iter().flat_map(Path::components).map(Some));
        for part in parts {
            if let Some(part) = part {
                folder.push(part);
            }
            if !self.open.contains_key(&folder) && !self.listing.contains_key(&folder) {
                self.list_dir(folder.clone(), cx);
            }
        }
        self.tree_sel = Some(path.to_owned());
        self.revealing = Some(path.to_owned());
        self.scroll_to_revealed();
    }

    /// The file being revealed scrolled to, once its row exists.
    fn scroll_to_revealed(&mut self) {
        let Some(path) = &self.revealing else { return };
        if let Some(at) = self.rows().iter().position(|r| &r.2 == path) {
            self.tree_scroll.scroll_to_item(at, gpui::ScrollStrategy::Center);
            self.revealing = None;
        } else if self.listing.is_empty() {
            // Every folder listed and it isn't there (gone, or a listing failed): let it go,
            // rather than jump to it later.
            self.revealing = None;
        }
    }

    fn selected_row(&self) -> Option<(usize, String, PathBuf, bool)> {
        let sel = self.tree_sel.as_ref()?;
        self.rows().iter().find(|r| &r.2 == sel).cloned()
    }

    /// The folder new files go into: the selected one, the selected file's, else the root.
    fn target_dir(&self) -> Option<PathBuf> {
        match self.selected_row() {
            Some((_, _, path, true)) => Some(path),
            Some((_, _, path, false)) => path.parent().map(Path::to_owned),
            None => self.project.clone(),
        }
    }

    /// A name asked for, in the tree: a new file or folder, or a new name.
    /// The entry selected in the tree, and whether it is a folder.
    pub fn selected(&self) -> Option<(PathBuf, bool)> {
        self.selected_row().map(|(_, _, path, dir)| (path, dir))
    }

    /// The palette's `verb` on the selected entry, as its menu does it.
    pub fn act_on_selected(&mut self, verb: &str, fg: [u8; 3], window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, dir)) = self.selected() else { return };
        match verb {
            "open" if dir => self.toggle_dir(path, cx),
            "open" => self.show(&path, fg, cx),
            "edit" => cx.emit(EditFile(path)),
            "app" => cx.open_with_system(&path),
            "reveal" => cx.reveal_path(&path),
            "mention" => cx.emit(Mention(path)),
            "copy" => cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.display().to_string())),
            "copy-rel" => {
                if let Some(rel) = self.project.as_ref().and_then(|root| path.strip_prefix(root).ok()) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.display().to_string()));
                }
            }
            "rename" => self.ask_name(Naming::Rename(path), window, cx),
            "trash" => self.confirm_trash(window, cx),
            _ => {}
        }
    }

    /// A new file (or `folder`) in the selected folder, its name asked (the palette's).
    pub fn new_entry(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = self.target_dir() {
            self.ask_name(if folder { Naming::Folder(dir) } else { Naming::File(dir) }, window, cx);
        }
    }

    fn ask_name(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let (label, start) = match &naming {
            Naming::File(_) => ("New file's name", String::new()),
            Naming::Folder(_) => ("New folder's name", String::new()),
            Naming::Rename(path) => ("New name", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        };
        let input = crate::field::new(label, format!("{label}, then Enter"), cx);
        input.update(cx, |i, cx| i.set_text(&start, cx));
        let what = naming.clone();
        cx.subscribe_in(&input, window, move |f, _, e: &InputEvent, window, cx| {
            let InputEvent::Submit(name) = e else { return };
            f.named(what.clone(), name.trim(), cx);
            f.tree_focus.focus(window, cx);
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.naming = Some((naming, input));
        cx.notify();
    }

    /// `name` given: the file or folder made, or the entry renamed; its folder listed again.
    fn named(&mut self, naming: Naming, name: &str, cx: &mut Context<Self>) {
        self.naming = None;
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            conn::tell("A name, without '/'.");
            return cx.notify();
        }
        let (result, dir, made) = match &naming {
            Naming::File(dir) => (std::fs::File::create_new(dir.join(name)).map(|_| ()), dir.clone(), dir.join(name)),
            Naming::Folder(dir) => (std::fs::create_dir(dir.join(name)), dir.clone(), dir.join(name)),
            Naming::Rename(path) => {
                let dir = path.parent().map(Path::to_owned).unwrap_or_default();
                let to = dir.join(name);
                let result = if to.exists() { Err(std::io::Error::other("that name is taken")) } else { std::fs::rename(path, &to) };
                (result, dir, to)
            }
        };
        match result {
            Ok(()) => {
                self.tree_sel = Some(made);
                self.list_dir(dir, cx);
                self.read_status(cx);
            }
            Err(err) => conn::tell_error(&format!("Not done: {err}")),
        }
        cx.notify();
    }

    /// A tree row's right-click menu (the row selected first).
    fn row_menu(&mut self, path: PathBuf, is_dir: bool, at: gpui::Point<gpui::Pixels>, fg: [u8; 3], window: &mut Window, cx: &mut Context<Self>) {
        self.tree_sel = Some(path.clone());
        let this = cx.entity().downgrade();
        let in_project = self.project.as_ref().and_then(|root| path.strip_prefix(root).ok()).map(|p| p.display().to_string());
        let (p1, p2, p3, p4, p5, p6) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone(), path.display().to_string());
        let open = is_dir && self.open.contains_key(&path);
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), window, cx);
            let menu = if is_dir {
                menu.item(if open { "Fold" } else { "Unfold" }, loom_ui::menu::on(&this, move |f, _, cx| f.toggle_dir(p1.clone(), cx)))
                    .section()
                    .item("Open in the file manager", move |_, cx| cx.open_with_system(&p2))
            } else {
                let edit = p1.clone();
                menu.item("Open", loom_ui::menu::on(&this, move |f, _, cx| f.show(&p1, fg, cx)))
                    .item("Edit", loom_ui::menu::on(&this, move |_, _, cx| cx.emit(EditFile(edit.clone()))))
                    .item("Open in its app", move |_, cx| cx.open_with_system(&p2))
                    .section()
                    .item("Show in the file manager", move |_, cx| cx.reveal_path(&p3))
            };
            let menu = menu.item("Mention in the chat", loom_ui::menu::on(&this, move |_, _, cx| cx.emit(Mention(p4.clone()))));
            let menu = menu.section().item("Copy its path", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(p6.clone())));
            let menu = match in_project {
                Some(rel) => menu.item("Copy its path in the project", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.clone()))),
                None => menu,
            };
            menu.section()
                .item("Rename…", loom_ui::menu::on(&this, move |f, w, cx| f.ask_name(Naming::Rename(p5.clone()), w, cx)))
                .hint("F2")
                .item("Move to the trash", loom_ui::menu::on(&this, |f, w, cx| f.confirm_trash(w, cx)))
                .hint("Delete")
                .danger()
        });
        loom_ui::menu::show(self, |v| &mut v.menu, menu, at, window, cx, |v, window, cx| {
            v.tree_focus.focus(window, cx);
        });
    }

    /// The selected entry to the desktop's trash, asked first.
    fn confirm_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, name, path, _)) = self.selected_row() else { return };
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(format!("Move {name} to the trash?"), "It can be restored from the trash in your file manager.", cx)
                .button("Keep it", |_, _| {}, cx)
                .button("Move to the trash", move |_, cx| {
                    let trash = loom_core::paths::data_dir().join("Trash");
                    match loom_core::files::to_desktop_trash(&trash, &path) {
                        Ok(_) => {
                            this.update(cx, |f, cx| {
                                if let Some(dir) = path.parent() {
                                    f.list_dir(dir.to_owned(), cx);
                                }
                                f.tree_sel = None;
                                f.read_status(cx);
                            })
                            .ok();
                        }
                        Err(err) => conn::tell_error(&format!("Not moved to the trash: {err}")),
                    }
                }, cx)
        });
        cx.subscribe(&dialog, |f, _, _: &gpui::DismissEvent, cx| {
            f.confirming = None;
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.confirming = Some(dialog);
        cx.notify();
    }

    /// Asks loomd for the agent's changes again (they arrive later: `changes` takes time).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_status(cx);
        // The open folders listed again: files an agent made or removed show without
        // closing and opening them.
        for folder in self.open.keys().cloned().collect::<Vec<_>>() {
            self.list_dir(folder, cx);
        }
        let Some(agent) = self.agent else { return };
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "changes", json!({ "agent": agent.to_string() }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default();
            let _ = done.try_send(files);
        });
        let project = self.project.clone();
        // The newest ask replaces an older one still reading (its slower answer can't land last).
        self._changes = Some(cx.spawn(async move |_, cx| {
            let Ok(files) = answer.recv().await else { return };
            // New files are read (their text is their diff): off the window's thread.
            let changes = cx.background_executor().spawn(async move { changes_of(&files, project.as_deref()) }).await;
            this.update(cx, |f, cx| {
                // An answer for the agent shown before is dropped (Revert would act on the
                // wrong one).
                if f.agent == Some(agent) {
                    f.changes = std::rc::Rc::new(changes);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The panel takes the keyboard (Ctrl+E or a tool opening it): its tool's keys work at once.
    pub fn focus_panel(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Tool `tab` shown (the graph read the first time).
    pub fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Graph && self.graph.is_none() {
            self.read_graph(cx);
        }
        cx.notify();
    }

    /// How many changed files the shown scope has (the right strip's badge).
    pub fn change_count(&self) -> usize {
        if self.repo_scope { self.repo_changes.len() } else { self.changes.len() }
    }

    /// Shows `path` read-only, coloured by its extension: read and coloured off the UI
    /// thread, at most MAX_BYTES and MAX_LINES of it.
    pub fn show(&mut self, path: &Path, fg: [u8; 3], cx: &mut Context<Self>) {
        // It reads beside the chat: the panel keeps its tool, and the diff open in it.
        self.go_to = None;
        self.reveal(path, cx);
        let path = path.to_owned();
        let work = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                use std::io::Read;
                let stamp = libnevis::file::stamp(&path);
                let mut bytes = Vec::new();
                let picture = picture_format(&path);
                let limit = if picture.is_some() { MAX_PICTURE_BYTES } else { MAX_BYTES };
                let read = std::fs::File::open(&path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes));
                read.and_then(|_| {
                    if let Some(format) = picture {
                        if bytes.len() as u64 > limit {
                            return Err(std::io::Error::other("the picture is over 64 MB"));
                        }
                        return Ok((Vec::new(), false, Some(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))), None));
                    }
                    let mut cut = bytes.len() as u64 > MAX_BYTES;
                    bytes.truncate(MAX_BYTES as usize);
                    let text = String::from_utf8_lossy(&bytes);
                    cut |= text.lines().count() > MAX_LINES;
                    let kept: String = text.lines().take(MAX_LINES).collect::<Vec<_>>().join("\n");
                    let lang = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
                    // A Markdown file is read rendered (whole: a cut one shows its lines).
                    let markdown = (matches!(lang.as_str(), "md" | "markdown") && !cut).then(|| (kept.clone(), stamp));
                    Ok((highlight(&lang, &kept, fg), cut, None, markdown))
                })
            }
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let shown = work.await;
            this.update(cx, |f, cx| {
                match shown {
                    Ok((lines, cut, picture, markdown)) => {
                        f.file_list.reset(lines.len());
                        if let Some(line) = f.go_to.take() {
                            f.file_list.scroll_to_reveal_item(line.saturating_sub(1));
                        }
                        // Another file (or this one again, changed): what was selected goes.
                        f.read_sel.borrow_mut().set_selection(None);
                        f.shown = Some(Shown { path, lines: lines.into(), cut, picture, markdown });
                    }
                    Err(err) => conn::tell_error(&format!("{}: {err}", path.display())),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Commit `hash` of the project shown: its message, the files it touched and its diff.
    fn show_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        let Some(repo) = self.project.clone() else { return };
        let asked = hash.clone();
        let read = cx.background_executor().spawn(async move { loom_core::files::git(&repo, &["-c", "core.quotePath=false", "show", "--stat", "-p", "--format=%H%n%an, %ar%n%n%B", &asked]) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let said = read.await.unwrap_or_else(|why| format!("git show failed: {why}"));
            this.update(cx, |f, cx| {
                f.diff_of = None;
                f.commit = Some((hash, said));
                cx.notify();
            })
            .ok();
        }));
    }

    /// The project's graph read (off the window's thread); kept only if the panel still shows
    /// that project when it comes.
    fn read_graph(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.project.clone() else { return };
        let asked = repo.clone();
        let read = cx.background_executor().spawn(async move {
            let commits = loom_core::lanes::read_graph(&repo, 0)?;
            let remotes = loom_core::files::git(&repo, &["remote"]).unwrap_or_default().lines().map(str::to_owned).collect();
            Ok((commits, remotes))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |f, cx| {
                if f.project.as_ref() == Some(&asked) {
                    f.graph = Some(read);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The file shown in the viewer, if one is.
    pub fn shown_path(&self) -> Option<PathBuf> {
        self.shown.as_ref().map(|s| s.path.clone())
    }

    /// Shows `path` (as `show`) at `line` (from 1).
    pub fn show_at(&mut self, path: &Path, line: usize, fg: [u8; 3], cx: &mut Context<Self>) {
        self.show(path, fg, cx);
        self.go_to = Some(line);
    }

    /// Revert can't be undone: asked first.
    fn confirm_revert(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(format!("Revert {path}?"), "Its changes since the last commit are thrown away. This can't be undone.", cx)
                .button("Keep it", |_, _| {}, cx)
                .button("Revert", move |_, cx| {
                    this.update(cx, |f, cx| f.revert(&path, cx)).ok();
                }, cx)
        });
        cx.subscribe(&dialog, |f, _, _: &gpui::DismissEvent, cx| {
            f.confirming = None;
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.confirming = Some(dialog);
        cx.notify();
    }

    fn revert(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<()>(1);
        conn::command_then("loom window", "revert", json!({ "agent": agent.to_string(), "path": path }), move |_| {
            let _ = done.try_send(());
        });
        cx.spawn(async move |_, cx| {
            if answer.recv().await.is_ok() {
                this.update(cx, |f, cx| {
                    f.diff_of = None;
                    f.refresh(cx);
                })
                .ok();
            }
        })
        .detach();
    }
}

/// A diff line's colour: added, removed, a hunk's head, or context.
fn diff_color(line: &str, theme: &Theme) -> Hsla {
    match line.as_bytes().first() {
        Some(b'+') if !line.starts_with("+++") => theme.ok,
        Some(b'-') if !line.starts_with("---") => theme.err,
        Some(b'@') => theme.accent,
        _ => theme.quiet,
    }
}

fn rgb([r, g, b]: [u8; 3]) -> Hsla {
    gpui::Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }.into()
}

/// A small icon button (a header's): its `id`, what it does (its label and tooltip), its icon,
/// and what a click, Enter or Space does.
fn icon_button(id: &'static str, label: &'static str, icon: &'static str, theme: &Theme, cx: &mut App, press: impl Fn(&mut Window, &mut App) + 'static) -> gpui::Stateful<gpui::Div> {
    let press = std::rc::Rc::new(press);
    let on_key = press.clone();
    let hover = theme.fg.opacity(0.06);
    loom_ui::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .key_context("Button")
        .on_action(move |_: &loom_ui::button::Press, window, cx| on_key(window, cx))
        .on_click(move |_, window, cx| press(window, cx))
        .p(px(2.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(id, cx), label, None))
        .child(crate::icons::icon(icon, theme.quiet, 16.))
}

/// A tab's header row: what it shows on the left, its buttons on the right.
fn header_row(theme: &Theme) -> gpui::Div {
    div().flex().items_center().gap(px(4.)).h(px(32.)).flex_shrink_0().pl(px(12.)).pr(px(8.)).text_size(px(12.)).text_color(theme.quiet)
}

/// A quiet line saying why a tab is empty.
fn empty(text: &'static str, theme: &Theme) -> gpui::AnyElement {
    div().px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.quiet).child(text).into_any_element()
}

/// The box a file, diff or commit is read in, under a tab's list.
fn reader(theme: &Theme) -> gpui::Div {
    div().flex_1().min_h_0().flex().flex_col().mx(px(8.)).mb(px(8.)).mt(px(4.)).rounded(px(8.)).bg(theme.sidebar).overflow_hidden()
}

impl Files {
    /// The tool's heading: its name, and for Changes the scope (this agent's or the repo's).
    fn heading(&self, label: &'static str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
            .when(self.tab == Tab::Changes, |d| {
                d.child(loom_ui::choice::Segmented::new("changes-scope", "Whose changes", &self.scope_focus, vec!["This agent".into(), "Repo".into()], usize::from(self.repo_scope), move |at, _, cx| {
                    this.update(cx, |f, cx| {
                        f.repo_scope = at == 1;
                        f.diff_of = None;
                        cx.notify();
                    })
                    .ok();
                }))
            })
    }


    /// The project's tree, its New file and New folder buttons over it; a file opened from it
    /// read below.
    fn files_tab(&mut self, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(root) = self.project.clone() else { return empty("Open an agent: its project's files show here.", theme) };
        let this = cx.entity().downgrade();
        let (new_file, new_folder) = (this.clone(), this.clone());
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let header = header_row(theme)
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(icon_button("new-file", "New file (in the selected folder)", crate::icons::FILE_PLUS, theme, cx, move |window, cx| {
                new_file.update(cx, |f, cx| if let Some(dir) = f.target_dir() { f.ask_name(Naming::File(dir), window, cx) }).ok();
            }))
            .child(icon_button("new-folder", "New folder (in the selected folder)", crate::icons::FOLDER_PLUS, theme, cx, move |window, cx| {
                new_folder.update(cx, |f, cx| if let Some(dir) = f.target_dir() { f.ask_name(Naming::Folder(dir), window, cx) }).ok();
            }));
        let (rows, open_dirs) = self.tree();
        let (sel, status) = (self.tree_sel.clone(), self.status.clone());
        const ROW: f32 = 24.;
        let count = rows.len();
        let drop_bg = theme.accent.opacity(0.14);
        let tree = loom_ui::focus::ring(div(), theme)
            .id("tree")
            .role(Role::Tree)
            .aria_label("Project files")
            .aria_description("Arrows move, Enter opens, F2 renames, Delete moves to the trash")
            .key_context("FileTree")
            .track_focus(&self.tree_focus)
            .tab_index(0)
            .on_action(cx.listener(|f, _: &TreeUp, _, cx| f.tree_step(-1, cx)))
            .on_action(cx.listener(|f, _: &TreeDown, _, cx| f.tree_step(1, cx)))
            .on_action(cx.listener(|f, _: &TreeIn, _, cx| {
                if let Some((_, _, path, true)) = f.selected_row()
                    && !f.open.contains_key(&path)
                {
                    f.toggle_dir(path, cx);
                }
            }))
            .on_action(cx.listener(|f, _: &TreeOut, _, cx| match f.selected_row() {
                Some((_, _, path, true)) if f.open.contains_key(&path) => f.toggle_dir(path, cx),
                // To the parent folder; at the top level the selection stays.
                Some((_, _, path, _)) => {
                    if let Some(parent) = path.parent().filter(|p| Some(*p) != f.project.as_deref()) {
                        f.tree_sel = Some(parent.to_owned());
                        f.tree_step(0, cx);
                    }
                }
                None => {}
            }))
            .on_action(cx.listener(move |f, _: &TreeOpen, _, cx| match f.selected_row() {
                Some((_, _, path, true)) => f.toggle_dir(path, cx),
                Some((_, _, path, false)) => f.show(&path, fg, cx),
                None => {}
            }))
            .on_action(cx.listener(|f, _: &TreeRename, window, cx| {
                if let Some((_, _, path, _)) = f.selected_row() {
                    f.ask_name(Naming::Rename(path), window, cx);
                }
            }))
            .on_action(cx.listener(|f, _: &TreeTrash, window, cx| f.confirm_trash(window, cx)))
            // Files from a file manager dropped on the tree: into the project's folder (a folder's row takes them itself).
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(drop_bg))
            .on_drop(cx.listener(move |f, paths: &gpui::ExternalPaths, _, cx| f.drop_into(root.clone(), paths.paths().to_vec(), cx)))
            .mx(px(4.))
            .rounded(px(8.))
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                // Only the rows in view are drawn: a tree of any size.
                uniform_list("tree-rows", count, move |range, _, cx| {
                    let theme = Theme::of(cx);
                    range
                        .map(|i| {
                            let (depth, name, path, is_dir) = rows[i].clone();
                            let open = is_dir && open_dirs.contains(&path);
                            let selected = sel.as_ref() == Some(&path);
                            let colour = match status.get(&path) {
                                Some('A') => theme.ok,
                                Some('D') | Some('U') => theme.err,
                                Some(_) => theme.wait,
                                None => theme.fg,
                            };
                            let (click, into, this, drop_this) = (path.clone(), path.clone(), this.clone(), this.clone());
                            let (menu_path, menu_this) = (path.clone(), this.clone());
                            div()
                                .id(SharedString::from(format!("tree-{}", path.display())))
                                .role(Role::TreeItem)
                                .aria_label(format!("{name}{}", match status.get(&path) { Some('A') => ", new", Some('D') => ", deleted", Some(_) => ", changed", None => "" }))
                                .aria_selected(selected)
                                .when(selected, |d| d.aria_active_descendant())
                                .aria_level(depth + 1)
                                .when(is_dir, |d| d.aria_expanded(open))
                                .w_full()
                                .h(px(ROW))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .pl(px(6. + depth as f32 * 16.))
                                .pr(px(8.))
                                .rounded(px(6.))
                                .text_size(px(13.))
                                .text_color(colour)
                                .cursor_pointer()
                                .when(selected, |d| d.bg(theme.selected()))
                                .when(!selected, |d| d.hover(|d| d.bg(theme.fg.opacity(0.06))))
                                .on_mouse_down(gpui::MouseButton::Right, move |e: &gpui::MouseDownEvent, window, cx| {
                                    menu_this.update(cx, |f, cx| f.row_menu(menu_path.clone(), is_dir, e.position, fg, window, cx)).ok();
                                })
                                .on_click(move |_, window, cx| {
                                    this.update(cx, |f, cx| {
                                        f.tree_sel = Some(click.clone());
                                        f.tree_focus.focus(window, cx);
                                        if is_dir { f.toggle_dir(click.clone(), cx) } else { f.show(&click, fg, cx) }
                                    })
                                    .ok();
                                })
                                .when(is_dir, |d| {
                                    d.drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(theme.accent.opacity(0.14))).on_drop(move |paths: &gpui::ExternalPaths, _, cx| {
                                        drop_this.update(cx, |f, cx| f.drop_into(into.clone(), paths.paths().to_vec(), cx)).ok();
                                        cx.stop_propagation();
                                    })
                                })
                                .child(div().w(px(12.)).flex_shrink_0().when(is_dir, |d| d.child(crate::icons::icon(if open { crate::icons::CHEVRON_DOWN } else { crate::icons::CHEVRON_RIGHT }, theme.quiet, 12.))))
                                .child(crate::icons::file_icon(&path, is_dir, 14.))
                                .child(div().min_w_0().truncate().child(name))
                        })
                        .collect()
                })
                .track_scroll(&self.tree_scroll)
                .size_full(),
            )
            // Over the list (after it), so its thumb can be taken.
            .child(libnevis::scrollbar::vertical("tree-bar", &self.tree_scroll).color(Theme::of(cx).fg));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(self.naming.as_ref().map(|(_, input)| {
                div()
                    .key_context("TreeName")
                    .on_action(cx.listener(|f, _: &TreeCancel, window, cx| {
                        f.naming = None;
                        // The keys back to the tree (the box they were in is gone).
                        f.tree_focus.focus(window, cx);
                        cx.notify();
                    }))
                    .px(px(8.))
                    .pb(px(4.))
                    .child(input.clone())
            }))
            .child(tree)
            .into_any_element()
    }

    /// The file read dropped (a view or page taking the middle; no focus to give back).
    pub fn drop_file(&mut self) {
        self.shown = None;
    }

    /// The file read closed.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = None;
        // The keys go back to the tree it came from (the close button they were on is gone).
        self.tree_focus.focus(window, cx);
        cx.notify();
    }

    /// The selection in the file read, copied (its lines joined by newlines); with none, the
    /// key goes on (the chat's selection, say).
    fn copy_read(&mut self, cx: &mut Context<Self>) {
        let (Some(shown), Some(selection)) = (self.shown.as_ref(), self.read_sel.borrow().selection().filter(|s| !s.is_empty())) else { return cx.propagate() };
        let lines = shown.lines.iter().enumerate().map(|(i, runs)| (i, runs.iter().map(|r| r.text.as_str()).collect::<String>()));
        let text = libnevis::select::selected_text(&selection, lines, |_, _| "\n");
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    /// The rendered view of the Markdown file shown, made the first time it is drawn: libnevis's
    /// mirror (the rendered half of its side-by-side view), which reads only, saves nothing and
    /// watches nothing. A double-click on it, as Edit, opens the file in the editor; a web link
    /// opens in the browser.
    fn rendered_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<libnevis::editor::Editor>> {
        let shown = self.shown.as_ref()?;
        let (text, stamp) = shown.markdown.as_ref()?;
        if let Some((path, editor)) = &self.rendered
            && *path == shown.path
        {
            return Some(editor.clone());
        }
        let path = shown.path.clone();
        // (the source, never drawn, only gives the mirror its text, links and look)
        let source = crate::editor::note_editor(path.clone(), text, *stamp, libnevis::Options::default(), window, cx);
        let view = source.update(cx, |s, cx| s.new_mirror(window, cx));
        let edit = path.clone();
        cx.subscribe(&view, move |_, _, event: &libnevis::editor::Event, cx| match event {
            libnevis::editor::Event::EditAt(_) => cx.emit(EditFile(edit.clone())),
            libnevis::editor::Event::OpenUrl(url) => cx.open_url(url),
            _ => {}
        })
        .detach();
        self.rendered = Some((path, view.clone()));
        Some(view)
    }

    /// The file opened (text or a picture), read-only, with Edit and Close: the pane the
    /// window shows beside the chat.
    pub fn file_reader(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let rendered = self.rendered_view(window, cx);
        let shown = self.shown.as_ref()?;
        let name = self.project.as_ref().and_then(|root| shown.path.strip_prefix(root).ok()).unwrap_or(&shown.path).display().to_string();
        let edit = (!shown.cut && shown.picture.is_none()).then(|| shown.path.clone());
        let this = cx.entity().downgrade();
        let header = header_row(theme)
            .child(crate::icons::file_icon(&shown.path, false, 14.))
            .child(div().flex_1().min_w_0().truncate().child(format!("{name}{}", if shown.cut { " (cut: too long to edit)" } else { "" })))
            // The file opened to edit, in place of the chat (a cut one is not: it would lose its end).
            .children(edit.map(|path| {
                loom_ui::button::small("edit-file", "Edit", theme, move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(EditFile(path.clone()))).ok();
                })
                .text_size(px(12.))
            }))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id("close-file")
                    .role(Role::Button)
                    .tab_index(0)
                    .p(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.fg.opacity(0.08)))
                    .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle("close-file", cx), "Close the file", Some("Esc")))
                    .on_click(cx.listener(|f, _, window, cx| f.close_file(window, cx)))
                    .child(crate::icons::icon(crate::icons::CLOSE, theme.quiet, 14.)),
            );
        let body = if let Some(editor) = rendered {
            div().flex_1().min_h_0().child(editor).into_any_element()
        } else if let Some(picture) = shown.picture.clone() {
            div()
                .id("picture")
                .role(Role::Image)
                .aria_label(shown.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                .flex_1()
                .min_h_0()
                .p(px(8.))
                .child(gpui::img(picture).size_full().object_fit(gpui::ObjectFit::ScaleDown))
                .into_any_element()
        } else {
            let lines = shown.lines.clone();
            let number = theme.quiet;
            let mono = fonts::font(fonts::MONO, FontWeight::NORMAL);
            // Long lines wrap (rows of any height; only those in view are drawn): each line one
            // selectable text (libnevis select: drag, double and triple clicks; Ctrl+C copies),
            // its runs' colours on it.
            self.read_sel.borrow_mut().begin_frame();
            let (sel, highlight) = (self.read_sel.clone(), theme.accent.opacity(0.3));
            let bold = fonts::font(fonts::MONO, FontWeight::BOLD);
            gpui::list(self.file_list.clone(), move |i, _, _| {
                let mut text = String::new();
                let mut text_runs = Vec::new();
                for r in &lines[i] {
                    text.push_str(&r.text);
                    let font = if r.bold { bold.clone() } else { mono.clone() };
                    text_runs.push(gpui::TextRun { len: r.text.len(), font, color: rgb(r.rgb), background_color: None, underline: None, strikethrough: None });
                }
                // The row's own width and font: a list hands its rows neither.
                div()
                    .w_full()
                    .flex()
                    .px(px(8.))
                    .font(mono.clone())
                    .text_size(px(12.))
                    .child(div().w(px(44.)).flex_shrink_0().text_color(number).child(format!("{}", i + 1)))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(libnevis::select::SelectableText::new(text.into(), text_runs, Vec::new(), i, sel.clone(), highlight)))
                    .into_any_element()
            })
            .w_full()
            .flex_1()
            .px(px(8.))
            .pb(px(8.))
            .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
            .text_size(px(12.))
            .into_any_element()
        };
        Some(
            div()
                .id("file-pane")
                .role(Role::Document)
                .aria_label(format!("{name}, read-only"))
                .key_context("FilePane")
                .track_focus(&self.pane_focus)
                // A press selects from there (its count: a word, the line); a drag extends it.
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|f, e: &gpui::MouseDownEvent, window, cx| {
                    f.pane_focus.focus(window, cx);
                    f.read_sel.borrow_mut().press_at(e.position, e.click_count, e.modifiers.shift);
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(|f, e: &gpui::MouseMoveEvent, _, cx| {
                    let mut sel = f.read_sel.borrow_mut();
                    if e.pressed_button != Some(gpui::MouseButton::Left) {
                        sel.end_drag();
                    } else if sel.drag_at(e.position) {
                        drop(sel);
                        cx.notify();
                    }
                }))
                .on_mouse_up(gpui::MouseButton::Left, cx.listener(|f, e: &gpui::MouseUpEvent, _, cx| {
                    f.read_sel.borrow_mut().release(e.position, e.click_count);
                    cx.notify();
                }))
                .on_action(cx.listener(|f, _: &CopyRead, _, cx| f.copy_read(cx)))
                .on_action(cx.listener(|f, _: &CloseFile, window, cx| f.close_file(window, cx)))
                .size_full()
                .flex()
                .flex_col()
                .child(div().px(px(8.)).py(px(4.)).border_b_1().border_color(theme.line).child(header))
                .child(body)
                .into_any_element(),
        )
    }

    /// The agent's changed files, by repository when there are several, each with its mark
    /// and lines added and removed; Review all; the diff of the one opened below.
    /// The agent's changed files (`git`: false) or git's for the project (true), each opening
    /// its diff below; Review all for the agent's.
    fn changes_tab(&mut self, git: bool, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> gpui::AnyElement {
        if !git && self.agent.is_none() {
            return empty("Open an agent: the files it writes show here.", theme);
        }
        if git && self.project.is_none() {
            return empty("Open a project: what git sees changed shows here.", theme);
        }
        // Shared, not copied: a render runs up to 30 times a second while an agent works.
        let changes = if git { self.repo_changes.clone() } else { self.changes.clone() };
        if git && changes.is_empty() {
            return empty("No changes: the project is as its last commit.", theme);
        }
        let more = if git { self.repo_more } else { 0 };
        let (added, removed) = changes.iter().fold((0, 0), |(a, r), c| (a + c.added, r + c.removed));
        let this = cx.entity().downgrade();
        let files = match changes.len() {
            0 => "No changes yet".to_owned(),
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        let header = header_row(theme)
            .child(div().child(files))
            .when(added + removed > 0, |d| d.child(div().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).child(counts(added, removed, theme))))
            .child(div().flex_1())
            .when(!git && !changes.is_empty(), |d| {
                d.child(
                    loom_ui::button::small("review-all", "Review all", theme, move |_, cx| {
                        this.update(cx, |_, cx| cx.emit(ReviewAll)).ok();
                    })
                    .text_size(px(12.))
                    .text_color(theme.fg),
                )
            });
        let grouped = changes.iter().map(|c| &c.repo).collect::<std::collections::HashSet<_>>().len() > 1;
        let reading = self.diff_of.is_some();
        let mut list = div()
            .id("changes")
            .role(Role::List)
            .aria_label("Changed files")
            .flex()
            .flex_col()
            .px(px(4.))
            .overflow_y_scroll()
            .map(|d| if reading { d.max_h(px(200.)).flex_shrink_0() } else { d.flex_1().min_h_0() });
        let mut group: Option<&Option<PathBuf>> = None;
        for c in changes.iter() {
            if grouped && group != Some(&c.repo) {
                group = Some(&c.repo);
                let name = c.repo.as_ref().and_then(|r| r.file_name()).map_or_else(|| "Not in a repository".to_owned(), |n| n.to_string_lossy().into_owned());
                list = list.child(div().id(SharedString::from(format!("group-{name}"))).role(Role::Heading).aria_level(3).px(px(8.)).pt(px(8.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(name));
            }
            let open = self.diff_of.as_deref() == Some(c.path.as_str());
            let (colour, word) = match c.mark {
                'A' => (theme.ok, "new"),
                'D' => (theme.err, "deleted"),
                _ => (theme.wait, "changed"),
            };
            let (click, key_click, full) = (c.path.clone(), c.path.clone(), PathBuf::from(&c.path));
            let toggle = move |f: &mut Files, path: &str, cx: &mut Context<Files>| {
                f.diff_of = if f.diff_of.as_deref() == Some(path) { None } else { Some(path.to_owned()) };
                cx.notify();
            };
            let hover = theme.fg.opacity(0.06);
            list = list.child(
                loom_ui::focus::ring(div(), theme)
                    .id(SharedString::from(format!("change-{}", c.path)))
                    .role(Role::ListItem)
                    .aria_label(format!("{}, {word}, {} added, {} removed", c.name, c.added, c.removed))
                    .aria_selected(open)
                    .tab_index(0)
                    .key_context("Button")
                    .on_action(cx.listener(move |f, _: &loom_ui::button::Press, _, cx| toggle(f, &key_click, cx)))
                    .on_click(cx.listener(move |f, e: &gpui::ClickEvent, _, cx| {
                        // A double click shows the file itself; one shows its diff.
                        if e.click_count() >= 2 {
                            f.show(&full, fg, cx);
                        } else {
                            toggle(f, &click, cx);
                        }
                    }))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(open, |d| d.bg(theme.selected()))
                    .when(!open, |d| d.hover(move |d| d.bg(hover)))
                    .child(div().w(px(12.)).flex_shrink_0().font(fonts::font(fonts::MONO, FontWeight::BOLD)).text_size(px(12.)).text_color(colour).child(c.mark.to_string()))
                    .child(div().flex_1().min_w_0().truncate().child(c.name.clone()))
                    .when(!c.diff.is_empty(), |d| d.child(div().flex_shrink_0().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(12.)).child(counts(c.added, c.removed, theme)))),
            );
        }
        if more > 0 {
            list = list.child(div().px(px(8.)).py(px(6.)).text_size(px(12.)).text_color(theme.quiet).child(format!("and {more} more not listed")));
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(list)
            .children(self.diff_reader(git, theme, fg, cx))
            .into_any_element()
    }

    /// The opened change's diff, with Revert.
    fn diff_reader(&mut self, git: bool, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let path = self.diff_of.clone()?;
        // Each tab reads its own list: the Agent tab's diff (and its Revert) never shows under
        // Changes, nor git's under Agent.
        let mine = !git;
        let list = if git { self.repo_changes.clone() } else { self.changes.clone() };
        let change = list.iter().find(|c| c.path == path)?;
        let (name, diff) = (change.name.clone(), change.diff.clone());
        let revert = path.clone();
        let err = theme.err;
        // Revert goes through loomd's agent revert: only for the agent's own changes.
        let header = header_row(theme).child(div().flex_1().min_w_0().truncate().child(name.clone())).when(mine, |d| d.child(
            loom_ui::focus::ring(div(), theme)
                .id("revert")
                .role(Role::Button)
                .aria_label(format!("Revert {name}"))
                .tab_index(0)
                .key_context("Button")
                .on_action(cx.listener({
                    let revert = revert.clone();
                    move |f, _: &loom_ui::button::Press, window, cx| f.confirm_revert(revert.clone(), window, cx)
                }))
                .px(px(8.))
                .py(px(1.))
                .rounded(px(6.))
                .text_color(theme.err)
                .text_size(px(12.))
                .cursor_pointer()
                .hover(move |d| d.bg(err.opacity(0.12)))
                .on_click(cx.listener(move |f, _, window, cx| f.confirm_revert(revert.clone(), window, cx)))
                .child("Revert file"),
        ));
        // Parsed and coloured when the diff is new, not on every frame.
        let key = (path.clone(), diff.len());
        if self.diff_hunks.as_ref().map(|(k, _)| k) != Some(&key) {
            let mut hunks = loom_proto::diff::parse_unified(&diff);
            loom_proto::diff::colour(&mut hunks, &crate::diffview::lang_of(&path), fg);
            self.diff_hunks = Some((key, std::rc::Rc::new(hunks)));
        }
        let hunks = self.diff_hunks.as_ref().map(|(_, h)| h.clone()).unwrap_or_default();
        let rows = crate::diffview::rows(&hunks);
        let body = if rows.is_empty() {
            empty("No diff to show (not in a repository, or not text).", theme)
        } else {
            div()
                .id("diff")
                .role(Role::Document)
                .aria_label(format!("Diff of {name}"))
                .flex_1()
                .min_h_0()
                .px(px(8.))
                .pb(px(8.))
                .child(
                    // Only the rows in view are drawn: a diff of any length.
                    uniform_list("diff-rows", rows.len(), move |range, _, cx| {
                        let theme = Theme::of(cx);
                        range.map(|i| crate::diffview::row(&hunks[rows[i].0], rows[i].1, &theme, 12.)).collect()
                    })
                    .size_full(),
                )
                .into_any_element()
        };
        Some(reader(theme).child(header).child(body).into_any_element())
    }

    /// The project's commit graph; a commit opened from it read below.
    fn graph_tab(&mut self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.project.is_none() {
            return empty("Open an agent: its project's commits show here.", theme);
        }
        let reading = self.commit.is_some();
        let graph = match &self.graph {
            None => empty("Reading…", theme),
            Some(Err(why)) => div().px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.quiet).child(format!("No graph: {why}")).into_any_element(),
            Some(Ok((commits, remotes))) => {
                let this = cx.entity().downgrade();
                let open: OpenCommit = std::rc::Rc::new(move |hash, cx| {
                    this.update(cx, |f, cx| f.show_commit(hash, cx)).ok();
                });
                graph_list(commits, remotes, theme, open).pt(px(4.)).map(|d| if reading { d.max_h(px(240.)).flex_shrink_0() } else { d.flex_1().min_h_0() }).into_any_element()
            }
        };
        let commit = self.commit.as_ref().map(|(hash, said)| {
            reader(theme)
                .child(header_row(theme).child(format!("Commit {hash}")))
                .child(
                    div()
                        .id("commit-shown")
                        .role(Role::Document)
                        .aria_label(format!("Commit {hash}"))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(12.))
                        .pb(px(8.))
                        .font(fonts::font(fonts::MONO, FontWeight::NORMAL))
                        .text_size(px(12.))
                        // Each line its own element: a huge commit is cut (git show has the rest).
                        .children(said.lines().take(COMMIT_LINES).map(|line| div().whitespace_nowrap().text_color(diff_color(line, theme)).child(line.to_owned())).collect::<Vec<_>>())
                        .when(said.lines().nth(COMMIT_LINES).is_some(), |d| d.child(div().pt(px(6.)).text_color(theme.quiet).child(format!("… cut at {COMMIT_LINES} lines")))),
                )
        });
        div().flex_1().min_h_0().flex().flex_col().child(graph).children(commit).into_any_element()
    }
}

/// "+3 −1": lines added (green) and removed (red).
fn counts(added: usize, removed: usize, theme: &Theme) -> impl IntoElement + use<> {
    div().flex().gap(px(6.)).child(div().text_color(theme.ok).child(format!("+{added}"))).child(div().text_color(theme.err).child(format!("−{removed}")))
}

impl Render for Files {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let fg = theme.fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let (body, label) = match self.tab {
            Tab::Files => (self.files_tab(&theme, fg, cx), "Files"),
            Tab::Changes => (self.changes_tab(self.repo_scope, &theme, fg, cx), "Changes"),
            Tab::Graph => (self.graph_tab(&theme, cx), "Graph"),
            Tab::Widgets => (div().p(px(16.)).text_color(theme.quiet).child("Widgets will live here.").into_any_element(), "Widgets"),
        };
        div()
            .id("files")
            .role(Role::Region)
            .aria_label("Files panel")
            .key_context("Files")
            .track_focus(&self.focus)
            // Esc in the panel closes the file read beside the chat (else it goes on).
            .on_action(cx.listener(|f, _: &CloseFile, window, cx| if f.shown.is_some() { f.close_file(window, cx) } else { cx.propagate() }))
            // Never past half the window (a width saved on a bigger screen).
            .w(px(self.width.min((f32::from(window.viewport_size().width) * 0.5).max(300.))))
            .h_full()
            .flex_shrink_0()
            .pl(px(2.))
            // An island as the chat's: raised on the window's colour, no edge line.
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    // A tool, not the work: a step below the chat's colour.
                    .bg(theme.window)
                    .shadow_md()
                    .overflow_hidden()
                    .child(self.heading(label, cx))
                    .child(div().id("files-tab-panel").role(Role::TabPanel).aria_label(label).flex_1().min_h_0().flex().flex_col().child(body)),
            )
            .children(self.confirming.clone())
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
    }
}

/// A lane's width, and its colours.
const LANE: f32 = 12.0;
const LANE_COLOURS: [u32; 7] = [0x7aa3f7, 0x9ecf6b, 0xe0b069, 0xf7758f, 0xba99f7, 0x7dcfff, 0xff9e64];

/// The commits as rows: each one's lanes drawn at its left (the lines crossing it, curving
/// between lanes at their ends; its dot, hollow for a merge), then its hash, branches and
/// tags, subject and age.
fn graph_list(commits: &[loom_core::lanes::GraphCommit], remotes: &[String], theme: &Theme, open: OpenCommit) -> gpui::Stateful<gpui::Div> {
    const ROW: f32 = 24.0;
    let pairs: Vec<(&str, Vec<&str>)> = commits.iter().map(|c| (c.hash.as_str(), c.parents.iter().map(String::as_str).collect())).collect();
    let layout = std::rc::Rc::new(loom_core::lanes::layout(&pairs));
    let rows = commits.len();
    let mut crossing: Vec<Vec<usize>> = vec![Vec::new(); rows];
    for (i, e) in layout.edges.iter().enumerate() {
        for row in crossing.iter_mut().take(e.to.unwrap_or(rows.saturating_sub(1)).min(rows.saturating_sub(1)) + 1).skip(e.row) {
            row.push(i);
        }
    }
    let width = layout.width as f32 * LANE + 4.0;
    div().id("graph").role(Role::List).aria_label("Commits, newest first").overflow_y_scroll().flex().flex_col().children(commits.iter().enumerate().map(|(r, c)| {
        let (layout, edges, merge, under) = (layout.clone(), std::mem::take(&mut crossing[r]), c.parents.len() > 1, theme.pane);
        let badges = loom_core::files::ref_badges(&c.refs, remotes);
        let (open, hash) = (open.clone(), c.hash.clone());
        div()
            .id(("commit", r))
            .role(Role::ListItem)
            .aria_label(format!("{} {}, {}, {}", c.hash, c.subject, c.author, c.age))
            .tab_index(0)
            .cursor_pointer()
            .hover(|d| d.bg(theme.fg.opacity(0.06)))
            .focus_visible(|d| d.bg(theme.accent.opacity(0.14)))
            .on_click(move |_, _, cx| open(hash.clone(), cx))
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .text_size(px(12.))
            .child(gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| paint_lanes(window, bounds, &layout, &edges, (r, rows), merge, under)).w(px(width)).h_full().flex_shrink_0())
            .child(div().font_family(loom_ui::fonts::MONO).text_color(theme.quiet).child(c.hash.clone()))
            .children(badges.into_iter().map(|(name, kind)| div().px(px(4.)).rounded(px(4.)).text_size(px(11.)).bg(if kind == "head" { theme.accent.opacity(0.25) } else { theme.pane }).child(name)))
            .child(div().flex_1().min_w_0().truncate().child(c.subject.clone()))
            .child(div().text_color(theme.quiet).child(short_age(&c.age)))
    }))
}

/// "4 minutes ago" as "4 min".
fn short_age(age: &str) -> String {
    let mut short = age.replace(" ago", "");
    for (long, s) in [(" minutes", " min"), (" minute", " min"), (" hours", " h"), (" hour", " h"), (" days", " d"), (" day", " d"), (" weeks", " w"), (" week", " w"), (" months", " mo"), (" month", " mo"), (" years", " y"), (" year", " y")] {
        short = short.replace(long, s);
    }
    short
}

/// Row `r`'s slice of the graph (of `rows`), in `bounds`: the lines crossing it, then its
/// commit's dot.
fn paint_lanes(window: &mut Window, bounds: gpui::Bounds<gpui::Pixels>, layout: &loom_core::lanes::Layout, edges: &[usize], (r, rows): (usize, usize), merge: bool, under: Hsla) {
    let h = f32::from(bounds.size.height);
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let x = |lane: usize| ox + lane as f32 * LANE + LANE / 2.0 + 2.0;
    let y = |row: usize| oy + (row as f32 - r as f32) * h + h / 2.0;
    let at = |x: f32, y: f32| gpui::point(px(x), px(y));
    let colour = |lane: usize| gpui::rgb(LANE_COLOURS[lane % LANE_COLOURS.len()]);
    for &i in edges {
        let e = layout.edges[i];
        let (x1, y1, xl) = (x(e.from), y(e.row), x(e.lane));
        let mut path = gpui::PathBuilder::stroke(px(2.));
        path.move_to(at(x1, y1));
        match e.to {
            None => {
                if e.from != e.lane {
                    path.cubic_bezier_to(at(xl, y1 + h), at(x1, y1 + h / 2.0), at(xl, y1 + h / 2.0));
                }
                path.line_to(at(xl, oy + (rows as f32 - r as f32) * h));
            }
            Some(to) => {
                let (x2, y2) = (x(e.at), y(to));
                if to == e.row + 1 || (e.from == e.lane && e.lane == e.at) {
                    if e.from == e.at {
                        path.line_to(at(x2, y2));
                    } else {
                        path.cubic_bezier_to(at(x2, y2), at(x1, y1 + h / 2.0), at(x2, y2 - h / 2.0));
                    }
                } else {
                    if e.from != e.lane {
                        path.cubic_bezier_to(at(xl, y1 + h), at(x1, y1 + h / 2.0), at(xl, y1 + h / 2.0));
                    }
                    path.line_to(at(xl, if e.lane == e.at { y2 } else { y2 - h }));
                    if e.lane != e.at {
                        path.cubic_bezier_to(at(x2, y2), at(xl, y2 - h / 2.0), at(x2, y2 - h / 2.0));
                    }
                }
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, colour(e.lane).opacity(0.9));
        }
    }
    let lane = layout.lanes[r];
    let (cx, cy, radius) = (x(lane), oy + h / 2.0, if merge { 3.5 } else { 4.0 });
    let dot = gpui::Bounds::new(at(cx - radius, cy - radius), gpui::size(px(radius * 2.0), px(radius * 2.0)));
    if merge {
        // hollow: a ring, the panel's colour inside (over the lines)
        window.paint_quad(gpui::quad(dot, px(radius), under, px(1.5), colour(lane), gpui::BorderStyle::Solid));
    } else {
        window.paint_quad(gpui::fill(dot, colour(lane)).corner_radii(px(radius)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_diff_cuts_into_its_files() {
        let whole = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/d/b.md b/d/b.md\n--- a/d/b.md\n+++ b/d/b.md\n@@ -1 +1,2 @@\n a\n+b\n";
        let parts = split_diff(whole, Path::new("/r"));
        assert_eq!(parts.len(), 2);
        assert!(parts[Path::new("/r/a.rs")].ends_with("+y\n"));
        assert!(parts[Path::new("/r/d/b.md")].starts_with("diff --git a/d/b.md"));
        assert!(split_diff("", Path::new("/r")).is_empty());
        let quoted = split_diff("diff --git \"a/x y\" \"b/x y\"\n+z\n", Path::new("/r"));
        assert!(quoted.contains_key(Path::new("/r/x y")));
    }

    #[test]
    fn a_new_file_of_the_repository_shows_its_lines() {
        let root = std::env::temp_dir().join(format!("loom-repo-new-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("new.txt"), "a\nb\n").unwrap();
        let staged = "@@ -0,0 +1 @@\n+s\n".to_owned();
        let diffs = std::collections::HashMap::from([(root.join("staged.txt"), staged)]);
        std::fs::write(root.join("staged.txt"), "s\n").unwrap();
        let listed = [status_entry(&root.join("new.txt"), Some('A'), &diffs, &root), status_entry(&root.join("staged.txt"), Some('A'), &diffs, &root)];
        let changes = changes_of(&listed, Some(&root));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(changes.iter().map(|c| (c.name.as_str(), c.mark, c.added, c.removed)).collect::<Vec<_>>(), [("new.txt", 'A', 2, 0), ("staged.txt", 'A', 1, 0)]);
        assert!(changes[0].diff.contains("+a\n+b"), "{}", changes[0].diff);
    }

    #[test]
    fn a_file_is_named_in_its_repository() {
        let files = [
            json!({ "path": "/nowhere/p/src/a.rs", "mark": "changed", "repo": "/nowhere/p", "diff": "@@ -1 +1,2 @@\n-x\n+y\n+z\n" }),
            json!({ "path": "/elsewhere/b.rs", "mark": "changed", "repo": null, "diff": null }),
        ];
        let changes = changes_of(&files, Some(Path::new("/nowhere/p")));
        let seen: Vec<(&str, char, usize, usize)> = changes.iter().map(|c| (c.name.as_str(), c.mark, c.added, c.removed)).collect();
        // (neither file exists here: both read as gone)
        assert_eq!(seen, [("src/a.rs", 'D', 2, 1), ("/elsewhere/b.rs", 'D', 0, 0)]);
    }
}
