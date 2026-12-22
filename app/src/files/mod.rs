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

actions!(file_tree, [TreeUp, TreeDown, TreeIn, TreeOut, TreeOpen, TreeRename, TreeTrash, TreeCancel, CloseFile, CopyRead, SelectAllRead]);

/// The tree's keys, once it has focus (a row clicked, or Tab to it). The panel's tools are
/// picked from the window's right strip (Alt+1 to 4).
pub fn bind_keys(cx: &mut App) {
    let c = Some("FileTree");
    cx.bind_keys([
        // The file read beside the chat closes on Esc from it or from the panel (not the tree's
        // naming box, which takes its own Esc).
        KeyBinding::new("escape", CloseFile, Some("FilePane")),
        KeyBinding::new("ctrl-c", CopyRead, Some("FilePane")),
        // (a Markdown file's rendered view, deeper, has its own Ctrl+A and Ctrl+C)
        KeyBinding::new("ctrl-a", SelectAllRead, Some("FilePane")),
        KeyBinding::new("escape", CloseFile, Some("Files")),
        KeyBinding::new("up", TreeUp, c),
        KeyBinding::new("down", TreeDown, c),
        KeyBinding::new("right", TreeIn, c),
        KeyBinding::new("left", TreeOut, c),
        KeyBinding::new("enter", TreeOpen, c),
        KeyBinding::new("f2", TreeRename, c),
        KeyBinding::new("delete", TreeTrash, c),
        // (the changed files and the commits: walked as the tree, but nothing to rename there)
        KeyBinding::new("up", TreeUp, Some("FileList")),
        KeyBinding::new("down", TreeDown, Some("FileList")),
        KeyBinding::new("enter", TreeOpen, Some("FileList")),
        KeyBinding::new("escape", TreeCancel, Some("TreeName")),
    ]);
}

use loom_core::window::conn;
use loom_proto::blocks::{Run, highlight};
use loom_ui::fonts;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

mod changes;
mod graph;
mod parts;
mod tree;
mod viewer;

use changes::{Change, PANEL};
pub use changes::fake_changes;
use parts::{Walk, empty, header_row, icon_button, reader, rgb};
pub use parts::{failed, loading, new_to_git, trash_dialog};
use tree::Naming;
use viewer::Shown;
pub use viewer::picture_format;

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

/// The commit graph as read, laid out.
type Graph = std::rc::Rc<graph::Rows>;
/// What a coloured diff was made from: the file's path, its diff's length, and the theme's
/// text colour (its code colours follow the theme).
type DiffKey = (String, usize, [u8; 3]);

/// The panel's width at first, and after a double click on its edge.
pub const PANEL_WIDTH: f32 = 360.;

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
    /// A commit opened from the graph: its hash, and the lines `git show` says of it.
    commit: Option<(String, std::rc::Rc<Vec<SharedString>>)>,
    /// The commits' selection and scroll, and the changed files'.
    graph_walk: Walk,
    changes_walk: Walk,
    /// The agent's changed files (`changes`), as loomd last answered; the last agent's until
    /// `changes_read` says this one's came (or why they couldn't be read).
    changes: std::rc::Rc<Vec<Change>>,
    changes_read: Option<Result<(), String>>,
    /// What git says changed in the project's repository (the Changes tab).
    repo_changes: std::rc::Rc<Vec<Change>>,
    repo_read: Option<Result<(), String>>,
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
        // The theme changed: the file read coloured for the new one.
        cx.observe_global::<Theme>(|f: &mut Files, cx| f.recolour(cx)).detach();
        Files { width: PANEL_WIDTH, menu: None, tree_focus: cx.focus_handle(), pane_focus: cx.focus_handle(), scope_focus: cx.focus_handle(), tree_sel: None, status: Default::default(), naming: None, agent: None, project: None, open: std::collections::HashMap::new(), tree_cache: Default::default(), tab: Tab::Changes, repo_scope: false, focus: cx.focus_handle(), graph: None, diff_hunks: None, commit: None, graph_walk: Walk::new(cx), changes_walk: Walk::new(cx), changes: std::rc::Rc::default(), changes_read: None, repo_changes: std::rc::Rc::default(), repo_read: None, repo_more: 0, _status: None, _changes: None, diff_of: None, shown: None, rendered: None, file_list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.)), go_to: None, reading: None, confirming: None, tree_scroll: gpui::UniformListScrollHandle::new(), listing: Default::default(), listed: 0, revealing: None, watch: None, read_sel: Default::default() }
    }

    /// The panel follows `agent` from now on (its changes asked for again).
    pub fn set_agent(&mut self, agent: Option<u32>, cx: &mut Context<Self>) {
        if self.agent != agent {
            self.agent = agent;
            // (the count stays until the new one comes, or the strip's badge would blink)
            self.changes_read = None;
            if agent.is_none() {
                self.changes = std::rc::Rc::default();
            }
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
            (self.repo_changes, self.repo_more, self.repo_read) = (std::rc::Rc::default(), 0, None);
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

}

impl Render for Files {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let fg = theme.fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let (body, label) = match self.tab {
            // (Widgets: the window draws its todo panel instead of this view)
            Tab::Files | Tab::Widgets => (self.files_tab(&theme, fg, cx), "Files"),
            Tab::Changes => (self.changes_tab(self.repo_scope, &theme, fg, cx), "Changes"),
            Tab::Graph => (self.graph_tab(&theme, cx), "Graph"),
        };
        div()
            .id("files")
            .role(Role::Region)
            .aria_label("Files panel")
            .key_context("Files")
            .track_focus(&self.focus)
            // Esc in the panel closes the file read beside the chat (else it goes on).
            .on_action(cx.listener(|f, _: &CloseFile, window, cx| if f.shown.is_some() { f.close_file(window, cx) } else { cx.propagate() }))
            // As wide as the box the window gives it (which keeps the chat its room).
            .w_full()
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
