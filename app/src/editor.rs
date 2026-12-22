//! A file open to edit, in place of the chat: its path (● while unsaved), and libnevis's
//! editor, which does the rest (Ctrl+S saves safely, asking first if the file changed on disk;
//! Ctrl+F finds; closing with unsaved changes asks). Live Preview for Markdown, code colours
//! for the rest.

use std::path::{Path, PathBuf};

use gpui::{App, Context, Entity, EventEmitter, FontWeight, Focusable, Role, Window, div, prelude::*, px, relative};
use libnevis::editor::{Editor, Event};
use libnevis::{Options, Style};
use loom_core::window::conn;
use loom_ui::button::small;
use loom_ui::fonts;
use loom_ui::theme::Theme;

/// libnevis's actions and keys, under its own key context ("Editor"); once, at start.
pub fn bind_keys(cx: &mut App) {
    libnevis::init(cx);
    libnevis::fonts::load(cx);
    if let Err(err) = libnevis::bind_default_keys(cx, libnevis::keys::DEFAULT_CONTEXT) {
        eprintln!("loom: the editor's keys: {err}");
    }
}

/// The page asks to be closed.
pub struct Close;

impl EventEmitter<Close> for EditorPage {}

/// The file was saved: its path (a viewer showing it reads it again).
pub struct Saved(pub PathBuf);

impl EventEmitter<Saved> for EditorPage {}

/// What to go on with once the page's unsaved changes are saved or let go.
type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

pub struct EditorPage {
    path: PathBuf,
    editor: Entity<Editor>,
    then: Option<Then>,
}

/// `then` on `owner` once `page` may be left: at once with nothing unsaved in it (or no page),
/// else after its editor asked and the changes were saved or let go (`Close` comes first).
/// Cancel: never.
pub fn leave<V: 'static>(page: Option<Entity<EditorPage>>, owner: &mut V, then: impl FnOnce(&mut V, &mut Window, &mut Context<V>) + 'static, window: &mut Window, cx: &mut Context<V>) {
    let Some(page) = page.filter(|p| p.read(cx).is_modified(cx)) else { return then(owner, window, cx) };
    let owner = cx.entity().downgrade();
    page.update(cx, |p, _| {
        p.then = Some(Box::new(move |window, cx| {
            owner.update(cx, |v, cx| then(v, window, cx)).ok();
        }));
    });
    // (deferred: a palette or a picker this came from closes first, and the question keeps the keys)
    window.defer(cx, move |window, cx| {
        page.update(cx, |p, cx| p.ask_to_close(window, cx));
    });
}

/// loom's theme as libnevis's style (its README's mapping).
pub fn style(theme: &Theme) -> Style {
    Style::from_colors(theme.pane, theme.fg, theme.accent)
        .with_surface(theme.sidebar)
        .with_quiet(theme.quiet)
        .with_line(theme.line)
        .with_error(theme.err)
        .with_warning(theme.wait)
        .with_success(theme.ok)
        .with_fonts(fonts::SANS, fonts::MONO)
}

impl EditorPage {
    /// `path` read (off the window's thread) and opened to edit; None if it can't be read as
    /// text (said in a toast).
    pub fn open(path: PathBuf, window: &mut Window, cx: &mut App, done: impl FnOnce(Entity<EditorPage>, &mut Window, &mut App) + 'static) {
        let read = read(path.clone(), cx);
        window
            .spawn(cx, async move |cx| {
                match read.await {
                    Ok((text, stamp)) => {
                        cx.update(|window, cx| {
                            let page = cx.new(|cx| {
                                let editor = Self::editor(path.clone(), &text, stamp, window, cx);
                                EditorPage { path, editor, then: None }
                            });
                            done(page, window, cx);
                        })
                        .ok();
                    }
                    Err(err) => conn::tell_error(&format!("{}: {err}", path.display())),
                }
            })
            .detach();
    }

    /// The file this page edits.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// libnevis's editor for `path` (its `text`, read after `stamp`), focused, its events
    /// followed by this page.
    fn editor(path: PathBuf, text: &str, stamp: Option<libnevis::file::Stamp>, window: &mut Window, cx: &mut Context<Self>) -> Entity<Editor> {
        let editor = note_editor(path, text, stamp, Options::default(), window, cx);
        window.focus(&editor.focus_handle(cx), cx);
        // (no observe: the editor is this page's child view, so its redraws reach the page)
        cx.subscribe_in(&editor, window, Self::on_event).detach();
        editor
    }

    /// A link clicked (`[[Note]]`, `[a](b.md)`): the note it names, found as Obsidian finds it
    /// (`resolve`), opened in this page (a file that is not text: in its own app); not while
    /// this one has unsaved changes.
    fn follow(&mut self, target: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).is_modified() {
            conn::tell("Save first (Ctrl+S): following the link leaves this file.");
            return;
        }
        let from = self.path.clone();
        let find = cx.background_executor().spawn(async move { resolve(&target, &from).ok_or(target) });
        cx.spawn_in(window, async move |page, cx| {
            let path = match find.await {
                Ok(path) => path,
                Err(target) => return conn::tell(&format!("No file named {target} here")),
            };
            let Ok(read) = page.update(cx, |_, cx| read(path.clone(), cx)) else { return };
            match read.await {
                Ok((text, stamp)) => {
                    page.update_in(cx, |p, window, cx| {
                        p.editor = Self::editor(path.clone(), &text, stamp, window, cx);
                        p.path = path;
                        cx.notify();
                    })
                    .ok();
                }
                // A picture, a PDF…: opened in its own app (this page shows text alone)
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                    cx.update(|_, cx| crate::chat::open_linked_file(&path, cx)).ok();
                }
                Err(err) => conn::tell_error(&format!("{}: {err}", path.display())),
            }
        })
        .detach();
    }

    fn on_event(&mut self, editor: &Entity<Editor>, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::SaveRequested => {
                let adopted = adopt_links(editor, &self.path, cx);
                if editor.update(cx, |e, cx| e.save_now(window, cx)) {
                    if let Some(adopted) = adopted {
                        adopted.done();
                    }
                    cx.emit(Saved(self.path.clone()));
                }
            }
            Event::OpenUrl(url) => crate::chat::open_outside(url, cx),
            Event::Link { target, .. } => self.follow(target.clone(), window, cx),
            Event::Open { path, .. } => self.follow(path.to_string_lossy().into_owned(), window, cx),
            Event::CloseRequested => {
                cx.emit(Close);
                if let Some(then) = self.then.take() {
                    window.defer(cx, then);
                }
            }
            // shortcut: a link's #heading isn't scrolled to; Save as, tags, and the Notes vault's completion and backlinks (NotesVault's listing) are not wired.
            _ => {}
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let adopted = adopt_links(&self.editor, &self.path, cx);
        if self.editor.update(cx, |e, cx| e.save_now(window, cx)) {
            if let Some(adopted) = adopted {
                adopted.done();
            }
            cx.emit(Saved(self.path.clone()));
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (what a cancelled question would have gone on with is not wanted any more)
        self.then = None;
        self.ask_to_close(window, cx);
    }

    fn ask_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Unsaved changes: the editor asks, then sends CloseRequested.
        if self.editor.update(cx, |e, cx| e.may_close(window, cx)) {
            cx.emit(Close);
            if let Some(then) = self.then.take() {
                window.defer(cx, then);
            }
        }
    }
}

impl EditorPage {
    /// Whether it has changes not yet saved.
    pub fn is_modified(&self, cx: &App) -> bool {
        self.editor.read(cx).is_modified()
    }
}

impl Render for EditorPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let dirty = self.editor.read(cx).is_modified();
        let name = self.path.display().to_string();
        let file = self.path.file_name().map_or_else(|| name.clone(), |f| f.to_string_lossy().into_owned());
        let folder = self.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
        let this = cx.entity().downgrade();
        let (save_this, close_this, view_this) = (this.clone(), this.clone(), this);
        let reading = self.editor.read(cx).is_reading();
        let markdown = self.editor.read(cx).is_markdown();
        div()
            .id("editor-page")
            .role(Role::Region)
            .aria_label(format!("Editing {name}{}", if dirty { ", unsaved" } else { "" }))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.pane)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.line)
                    // The file's name first, its folder after it (cut first when room is short); the
                    // keys are in the buttons' tooltips.
                    .when(dirty, |d| d.child(crate::icons::icon(crate::icons::MARK_DOT, theme.fg, 9.)))
                    .child(div().flex_shrink_0().max_w(relative(0.6)).truncate().font_weight(FontWeight::SEMIBOLD).child(file))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(theme.quiet).child(folder))
                    // A note opens rendered: this goes to its source and back.
                    .when(markdown, |d| {
                        d.child(
                            small("editor-view", if reading { "Edit" } else { "Read" }, &theme, move |_, cx| {
                                view_this
                                    .update(cx, |p, cx| {
                                        p.editor.update(cx, |e, cx| e.set_reading(!reading, cx));
                                        cx.notify();
                                    })
                                    .ok();
                            })
                            .map(|b| crate::tips::tip(b, if reading { "Its source (or double-click a line)" } else { "As it reads" }, None)),
                        )
                    })
                    .child(
                        small("editor-save", "Save", &theme, move |window, cx| {
                            save_this.update(cx, |p, cx| p.save(window, cx)).ok();
                        })
                        .map(|b| crate::tips::tip(b, "Save", Some("Ctrl+S"))),
                    )
                    .child(small("editor-close", "Close", &theme, move |window, cx| {
                        close_this.update(cx, |p, cx| p.close(window, cx)).ok();
                    })),
            )
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
    }
}

/// libnevis's editor for the file `path` (its `text`, read after `stamp`): a Markdown note opens
/// rendered, and a vault's note finds its links (and draws its pictures) as Obsidian does,
/// from the vault's root too, not only beside the note.
pub fn note_editor(path: PathBuf, text: &str, stamp: Option<libnevis::file::Stamp>, options: Options, window: &mut Window, cx: &mut App) -> Entity<Editor> {
    let style = style(&Theme::of(cx));
    let vault = loom_core::vault::current().filter(|v| loom_core::history::real(path.parent().unwrap_or(&path)).starts_with(loom_core::history::real(v)));
    // The find bar's buttons (".*", "Sel"…) say what they are, and their keys.
    let tooltips = crate::tips::layer(window, cx);
    cx.new(|cx| {
        let mut editor = Editor::new(path, text, stamp, style, options, window, cx);
        editor.set_tooltips(Some(tooltips), cx);
        if let Some(vault) = vault {
            editor.set_vault(Some(std::sync::Arc::new(NotesVault(vault))), cx);
        }
        editor
    })
}

/// `path` read off the window's thread: its text, and its stamp taken first (a change made
/// after it is noticed, not lost).
fn read(path: PathBuf, cx: &App) -> gpui::Task<std::io::Result<(String, Option<libnevis::file::Stamp>)>> {
    cx.background_executor().spawn(async move {
        let stamp = libnevis::file::stamp(&path);
        let bytes = std::fs::read(&path)?;
        String::from_utf8(bytes).map(|t| (t, stamp)).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not text (UTF-8)"))
    })
}

/// The Notes vault, as libnevis asks about it: links resolved as `resolve` does (beside the
/// note, the root, then by name), so `![[Attachments/x.png]]` is drawn; its pastes and drops
/// saved in the vault's attachments folder.
/// shortcut: no completion listing or backlinks, wire them to loom's notes index when wanted.
struct NotesVault(PathBuf);

impl libnevis::Vault for NotesVault {
    fn root(&self, _note: Option<&Path>) -> Option<PathBuf> {
        Some(self.0.clone())
    }
    // Pastes and drops go where Scribe and the Notes chat put files, linked from the root.
    fn attachments(&self, _note: &Path) -> Option<libnevis::vault::Attachments> {
        Some(libnevis::vault::Attachments::obsidian(&self.0))
    }
    fn listing(&self, _note: Option<&Path>) -> libnevis::vault::Listing {
        libnevis::vault::Listing::default()
    }
    fn resolve(&self, link: &str, note: Option<&Path>) -> Option<PathBuf> {
        resolve_in(link, &note.map_or_else(|| self.0.join("note.md"), Path::to_path_buf), self.0.clone())
    }
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
    fn backlinks(&self, _note: &Path, _text: &str) -> Vec<libnevis::vault::Linked> {
        Vec::new()
    }
}

/// A note of the vault about to be saved: its links to files outside the notes (an absolute
/// path, a waiting `.loom/files/` one) brought into the attachments folder and linked from the
/// vault's root (`vault::adopt_links`), as Scribe and the Notes chat do. Only the changed span
/// is replaced, so the rest (and undo) stays as it was. What it brought in, to finish once
/// the note is saved (`Adopted::done`).
/// shortcut: files are copied on the window's thread, fine for documents and pictures; move
/// it off the thread if notes link videos.
fn adopt_links(editor: &Entity<Editor>, path: &Path, cx: &mut App) -> Option<loom_core::vault::Adopted> {
    let vault = loom_core::vault::current()?;
    if !loom_core::history::real(path.parent().unwrap_or(path)).starts_with(loom_core::history::real(&vault)) || path.extension().is_none_or(|e| e != "md") {
        return None;
    }
    let text = editor.read(cx).text();
    // (the user's own typing: absolute paths in the home folder are brought in too)
    let adopted = loom_core::vault::adopt_links(&vault, &text, true);
    if let Some((range, with)) = changed_span(&text, &adopted.text) {
        editor.update(cx, |e, cx| {
            e.replace(range, with);
            cx.notify();
        });
    }
    Some(adopted)
}

/// The one span of `old` that differs from `new` (bytes, on char boundaries), and what
/// replaces it.
fn changed_span<'a>(old: &str, new: &'a str) -> Option<(std::ops::Range<usize>, &'a str)> {
    if old == new {
        return None;
    }
    let start = old.char_indices().zip(new.chars()).find(|((_, a), b)| a != b).map_or(old.len().min(new.len()), |((i, _), _)| i);
    let start = (0..=start).rev().find(|&i| old.is_char_boundary(i) && new.is_char_boundary(i)).unwrap_or(0);
    let tail = old[start..].chars().rev().zip(new[start..].chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>();
    Some((start..old.len() - tail, &new[start..new.len() - tail]))
}

/// The folder links are found in: the nearest above `note` holding `.obsidian` (a vault) or
/// `.git` (a repository), else the note's own.
fn root_of(note: &Path) -> PathBuf {
    let dir = note.parent().unwrap_or(Path::new("/"));
    dir.ancestors().find(|d| d.join(".obsidian").is_dir() || d.join(".git").exists()).unwrap_or(dir).to_path_buf()
}

/// The file link `target` names, from `note`: beside it, at the root (`root_of`), then any
/// file of that name under the root (the shallowest), as Obsidian resolves `[[Note]]`; each
/// with `.md` added when the target has no extension.
fn resolve(target: &str, note: &Path) -> Option<PathBuf> {
    resolve_in(target, note, root_of(note))
}

/// `resolve`, from a root the caller knows (a vault's: it may have no `.obsidian` yet).
fn resolve_in(target: &str, note: &Path, root: PathBuf) -> Option<PathBuf> {
    let target = target.trim().trim_start_matches("./");
    if target.is_empty() {
        return None;
    }
    let target = Path::new(target);
    if target.is_absolute() {
        return target.is_file().then(|| target.to_path_buf());
    }
    let names: Vec<PathBuf> = if target.extension().is_some() { vec![target.to_path_buf()] } else { vec![target.with_extension("md"), target.to_path_buf()] };
    let dir = note.parent().unwrap_or(&root);
    for base in [dir, root.as_path()] {
        if let Some(found) = names.iter().map(|n| base.join(n)).find(|p| p.is_file()) {
            return Some(found);
        }
    }
    // By name anywhere under the root, breadth first: the shallowest wins.
    let wanted: Vec<&std::ffi::OsStr> = names.iter().filter_map(|n| n.file_name()).collect();
    let mut level = vec![root];
    for _ in 0..12 {
        let mut next = Vec::new();
        for dir in level {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let name = entry.file_name();
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() {
                    if !name.to_string_lossy().starts_with('.') && name != "target" && name != "node_modules" {
                        next.push(entry.path());
                    }
                } else if wanted.contains(&name.as_os_str()) && names.iter().any(|n| entry.path().ends_with(n)) {
                    return Some(entry.path());
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_changed_span_is_replaced() {
        let span = |a: &str, b: &str| changed_span(a, b).map(|(r, t)| (r, t.to_owned()));
        assert_eq!(span("same", "same"), None);
        assert_eq!(span("x ![[/h/a.png]] y", "x ![[Attachments/a.png]] y"), Some((5..7, "Attachments".to_owned())));
        assert_eq!(span("ab", "b"), Some((0..1, String::new())));
        assert_eq!(span("é [[/a]]", "é [[A/a]]"), Some((5..5, "A".to_owned())));
    }

    #[test]
    fn a_link_finds_its_note_as_obsidian_does() {
        let vault = std::env::temp_dir().join(format!("loom-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&vault);
        for dir in [".obsidian", "Daily", "Projects/loom", ".trash"] {
            std::fs::create_dir_all(vault.join(dir)).unwrap();
        }
        for file in ["Home.md", "Daily/Today.md", "Projects/loom/Plan.md", "Projects/loom/logo.png", ".trash/Gone.md"] {
            std::fs::write(vault.join(file), "x").unwrap();
        }
        let note = vault.join("Daily/Today.md");
        assert_eq!(resolve("Home", &note), Some(vault.join("Home.md")));
        assert_eq!(resolve("Plan", &note), Some(vault.join("Projects/loom/Plan.md")));
        assert_eq!(resolve("Projects/loom/Plan", &note), Some(vault.join("Projects/loom/Plan.md")));
        assert_eq!(resolve("logo.png", &note), Some(vault.join("Projects/loom/logo.png")));
        assert_eq!(resolve("Today.md", &vault.join("Home.md")), Some(vault.join("Daily/Today.md")));
        assert_eq!(resolve("Gone", &note), None, "hidden folders are not searched");
        assert_eq!(resolve("Missing", &note), None);
        std::fs::remove_dir_all(&vault).unwrap();
    }
}
