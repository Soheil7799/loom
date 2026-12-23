//! The Changes tool: the agent's changed files or git's for the project, each one's diff,
//! and Revert.

use super::*;

/// At most this many of git's changed files are listed (and diffed); the rest are counted.
const MAX_REPO_CHANGES: usize = 500;
const NO_REPOSITORY: &str = "Not a git repository: there are no changes to show.";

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
pub(super) struct Change {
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
    /// Git's last commit doesn't have it: it goes to the trash, there is nothing to revert to.
    new: bool,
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
            let new = mark == 'A' && (repo.is_none() || new_to_git(file["status"].as_str().unwrap_or_default()));
            Change { path, repo, name, mark, new, added, removed, diff }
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
    pub(super) static PANEL: std::cell::RefCell<Option<gpui::WeakEntity<Files>>> = const { std::cell::RefCell::new(None) };
}

/// The panel lists `files` (as loomd's `changes` gives them) as the agent's changes (debug:
/// the test hook's way to show changes no agent made; the hooks themselves only run in debug
/// builds, so a release build never calls it).
pub fn fake_changes(files: Vec<Value>, cx: &mut App) {
    if let Some(panel) = PANEL.with(|p| p.borrow().clone()) {
        panel
            .update(cx, |f, cx| {
                f.changes = std::rc::Rc::new(changes_of(&files, f.project.as_deref()));
                f.changes_read = Some(Ok(()));
                cx.notify();
            })
            .ok();
    }
}

impl Files {

    /// The project's git status read again (off the window's thread): each changed file's
    /// letter, and 'M' on every folder holding one.
    pub(super) fn read_status(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.clone() else { return };
        let read = cx.background_executor().spawn({
            let root = root.clone();
            async move {
                if loom_core::repos::repo_of(&root).is_none() {
                    return Err(NO_REPOSITORY.to_owned());
                }
                // (asked first: a folder git can't read isn't "no changes")
                let top = PathBuf::from(loom_core::files::git(&root, &["rev-parse", "--show-toplevel"])?.trim());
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
                Ok::<_, String>((status, repo_changes, more))
            }
        });
        self._status = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |f, cx| {
                // Read for a project no longer shown: dropped.
                if f.project.as_ref() == Some(&root) {
                    f.repo_read = Some(read.as_ref().map(|_| ()).map_err(Clone::clone));
                    let (status, repo_changes, more) = read.unwrap_or_default();
                    f.status = std::rc::Rc::new(status);
                    f.repo_changes = std::rc::Rc::new(repo_changes);
                    f.repo_more = more;
                    cx.notify();
                }
            })
            .ok();
        }));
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
        let (done, answer) = async_channel::bounded::<Result<Vec<Value>, String>>(1);
        conn::command_result("loom window", "changes", json!({ "agent": agent.to_string() }), move |result| {
            let _ = done.try_send(result.map(|r| r["files"].as_array().cloned().unwrap_or_default()).map_err(|e| e.to_string()));
        });
        let project = self.project.clone();
        // The newest ask replaces an older one still reading (its slower answer can't land last).
        self._changes = Some(cx.spawn(async move |_, cx| {
            let Ok(answer) = answer.recv().await else { return };
            let (files, read) = match answer {
                Ok(files) => (files, Ok(())),
                Err(why) => (Vec::new(), Err(why)),
            };
            // New files are read (their text is their diff): off the window's thread.
            let changes = cx.background_executor().spawn(async move { changes_of(&files, project.as_deref()) }).await;
            this.update(cx, |f, cx| {
                // An answer for the agent shown before is dropped (Revert would act on the
                // wrong one).
                if f.agent == Some(agent) {
                    f.changes = std::rc::Rc::new(changes);
                    f.changes_read = Some(read);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Revert can't be undone: asked first.
    fn confirm_revert(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(format!("Revert {path}?"), "Its changes since the last commit are thrown away. This can't be undone.", cx)
                .destructive()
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

    /// The agent's changed files, by repository when there are several, each with its mark
    /// and lines added and removed; Review all; the diff of the one opened below.
    /// The agent's changed files (`git`: false) or git's for the project (true), each opening
    /// its diff below; Review all for the agent's.
    pub(super) fn changes_tab(&mut self, git: bool, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> gpui::AnyElement {
        if !git && self.agent.is_none() {
            return empty("Open an agent: the files it writes show here.", theme);
        }
        if git && self.project.is_none() {
            return empty("Open a project: what git sees changed shows here.", theme);
        }
        match if git { &self.repo_read } else { &self.changes_read } {
            None => return loading("changes-loading", theme),
            Some(Err(why)) if why == NO_REPOSITORY => return empty(NO_REPOSITORY, theme),
            Some(Err(why)) => return failed(format!("The changes couldn't be read: {why}"), theme),
            Some(Ok(())) => {}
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
        let rows = std::rc::Rc::new(change_rows(&changes, more));
        let reading = self.diff_of.is_some();
        let (this, count) = (cx.entity().downgrade(), rows.len());
        let (sel, opened) = (self.changes_walk.sel.clone(), self.diff_of.clone());
        let list = loom_ui::focus::ring(div(), theme)
            .id("changes")
            .role(Role::List)
            .aria_label("Changed files")
            .aria_description("Arrows move, Enter shows the diff")
            .key_context("FileList")
            .track_focus(&self.changes_walk.focus)
            .tab_index(0)
            .on_action(cx.listener(|f, _: &TreeUp, _, cx| f.step_changes(-1, cx)))
            .on_action(cx.listener(|f, _: &TreeDown, _, cx| f.step_changes(1, cx)))
            .on_action(cx.listener(|f, _: &TreeOpen, _, cx| {
                if let Some(path) = f.changes_walk.sel.clone() {
                    f.toggle_diff(path, cx);
                }
            }))
            .px(px(4.))
            .map(|d| if reading { d.h(px((count as f32 * CHANGE_ROW).min(200.))).flex_shrink_0() } else { d.flex_1().min_h_0() })
            .child(
                // Only the rows in view are drawn.
                uniform_list("change-rows", count, move |range, _, cx| {
                    let theme = Theme::of(cx);
                    range
                        .map(|i| {
                            let c = match &rows[i] {
                                ChangeRow::Repo(name) => {
                                    return div().id(("change-group", i)).role(Role::Heading).aria_label(name.clone()).aria_level(3).w_full().h(px(CHANGE_ROW)).flex().items_end().pb(px(4.)).px(px(8.)).text_size(px(12.)).text_color(theme.quiet).child(div().truncate().child(name.clone())).into_any_element();
                                }
                                ChangeRow::More(n) => {
                                    return div().w_full().h(px(CHANGE_ROW)).flex().items_center().px(px(8.)).text_size(px(12.)).text_color(theme.quiet).child(format!("and {n} more not listed")).into_any_element();
                                }
                                ChangeRow::File(at) => &changes[*at],
                            };
                            let (this, path) = (this.clone(), c.path.clone());
                            let selected = sel.as_deref() == Some(c.path.as_str());
                            change_row(c, opened.as_deref() == Some(c.path.as_str()), &theme)
                                .when(selected, |d| d.aria_active_descendant().bg(theme.selected()))
                                .on_click(move |e: &gpui::ClickEvent, window, cx| {
                                    this.update(cx, |f, cx| {
                                        f.changes_walk.sel = Some(path.clone());
                                        f.changes_walk.focus.focus(window, cx);
                                        // A double click shows the file itself; one shows its diff.
                                        if e.click_count() >= 2 {
                                            f.show(Path::new(&path), fg, cx);
                                        } else {
                                            f.toggle_diff(path.clone(), cx);
                                        }
                                    })
                                    .ok();
                                })
                                .into_any_element()
                        })
                        .collect()
                })
                .track_scroll(&self.changes_walk.scroll)
                .size_full(),
            );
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

    /// The arrows on the changed files' list.
    fn step_changes(&mut self, by: isize, cx: &mut Context<Self>) {
        let (changes, more) = if self.repo_scope { (self.repo_changes.clone(), self.repo_more) } else { (self.changes.clone(), 0) };
        let rows = change_rows(&changes, more);
        self.changes_walk.step(rows.iter().map(|row| if let ChangeRow::File(at) = row { Some(changes[*at].path.as_str()) } else { None }), by);
        cx.notify();
    }

    /// The diff of the changed file at `path` opened below the list, or closed.
    fn toggle_diff(&mut self, path: String, cx: &mut Context<Self>) {
        self.diff_of = if self.diff_of.as_ref() == Some(&path) { None } else { Some(path) };
        cx.notify();
    }

    /// The opened change's diff, with Revert.
    fn diff_reader(&mut self, git: bool, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let path = self.diff_of.clone()?;
        // Each tab reads its own list: the Agent tab's diff (and its Revert) never shows under
        // Changes, nor git's under Agent.
        let mine = !git;
        let list = if git { self.repo_changes.clone() } else { self.changes.clone() };
        let change = list.iter().find(|c| c.path == path)?;
        let (name, diff, new) = (change.name.clone(), change.diff.clone(), change.new);
        let err = theme.err;
        // Revert goes through loomd's agent revert: only for the agent's own changes.
        let header = header_row(theme).child(div().flex_1().min_w_0().truncate().child(name.clone())).when(mine, |d| {
            let (label, this) = (if new { "Move to trash" } else { "Revert file" }, cx.entity().downgrade());
            let (path, shown) = (path.clone(), name.clone());
            d.child(
                loom_ui::button::small("revert", label, theme, move |window, cx| {
                    this.update(cx, |f, cx| if new { f.ask_trash(&shown, path.clone().into(), window, cx) } else { f.confirm_revert(path.clone(), window, cx) }).ok();
                })
                .aria_label(format!("{label}: {name}"))
                .text_color(theme.err)
                .text_size(px(12.))
                .hover(move |d| d.bg(err.opacity(0.12))),
            )
        });
        // Parsed and coloured when the diff is new, not on every frame.
        let key = (path.clone(), diff.len(), fg);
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
}

/// A row of the changed files' list, every one as high (the list draws only those in view).
const CHANGE_ROW: f32 = 28.;

/// What a row of it is: a repository's name (only when there are several), a file (its place
/// in the changes), or how many more there are.
#[derive(Debug, PartialEq)]
enum ChangeRow {
    Repo(String),
    File(usize),
    More(usize),
}

fn change_rows(changes: &[Change], more: usize) -> Vec<ChangeRow> {
    let grouped = changes.windows(2).any(|w| w[0].repo != w[1].repo);
    let mut rows = Vec::with_capacity(changes.len() + 2);
    for (i, c) in changes.iter().enumerate() {
        if grouped && (i == 0 || changes[i - 1].repo != c.repo) {
            rows.push(ChangeRow::Repo(c.repo.as_ref().and_then(|r| r.file_name()).map_or_else(|| "Not in a repository".to_owned(), |n| n.to_string_lossy().into_owned())));
        }
        rows.push(ChangeRow::File(i));
    }
    if more > 0 {
        rows.push(ChangeRow::More(more));
    }
    rows
}

/// A changed file's row: its mark, name, and lines added and removed; `open`: its diff is
/// shown below.
fn change_row(c: &Change, open: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    let (colour, word) = match c.mark {
        'A' => (theme.ok, "new"),
        'D' => (theme.err, "deleted"),
        _ => (theme.wait, "changed"),
    };
    let hover = theme.fg.opacity(0.06);
    div()
        .id(SharedString::from(format!("change-{}", c.path)))
        .role(Role::ListItem)
        .aria_label(format!("{}, {word}, {} added, {} removed", c.name, c.added, c.removed))
        .aria_selected(open)
        .w_full()
        .h(px(CHANGE_ROW))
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
        .when(!c.diff.is_empty(), |d| d.child(div().flex_shrink_0().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(12.)).child(counts(c.added, c.removed, theme))))
}

/// "+3 −1": lines added (green) and removed (red).
fn counts(added: usize, removed: usize, theme: &Theme) -> impl IntoElement + use<> {
    div().flex().gap(px(6.)).child(div().text_color(theme.ok).child(format!("+{added}"))).child(div().text_color(theme.err).child(format!("−{removed}")))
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
    fn repositories_are_headed_only_when_there_are_several() {
        let file = |repo: &str| json!({ "path": format!("{repo}/a.rs"), "repo": repo, "diff": "" });
        let one = changes_of(&[file("/r/x"), file("/r/x")], None);
        assert_eq!(change_rows(&one, 3), [ChangeRow::File(0), ChangeRow::File(1), ChangeRow::More(3)]);
        let two = changes_of(&[file("/r/x"), file("/r/y")], None);
        assert_eq!(change_rows(&two, 0), [ChangeRow::Repo("x".into()), ChangeRow::File(0), ChangeRow::Repo("y".into()), ChangeRow::File(1)]);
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
