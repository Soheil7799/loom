//! A file open to edit, in place of the chat: its path (● while unsaved), the editor, Ctrl+S
//! to save (refused once if the file changed on disk since it was read: a second Ctrl+S
//! overwrites), Ctrl+F to find in it, and Close (asking first if there are unsaved changes).

use std::path::PathBuf;
use std::time::SystemTime;

use gpui::{App, Context, Entity, EventEmitter, FontWeight, KeyBinding, Role, Window, actions, div, prelude::*, px};
use loom_core::window::conn;
use loom_ui::button::small;
use loom_ui::code_editor::CodeEditor;
use loom_ui::text_input::{Submit, TextInput};
use loom_ui::theme::Theme;

actions!(editor_page, [Save, Find, CloseFind, FindPrevious]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-s", Save, Some("EditorPage")),
        KeyBinding::new("ctrl-f", Find, Some("EditorPage")),
        KeyBinding::new("escape", CloseFind, Some("EditorFind")),
        KeyBinding::new("shift-enter", FindPrevious, Some("EditorFind > TextInput")),
    ]);
}

/// The page asks to be closed.
pub struct Close;

impl EventEmitter<Close> for EditorPage {}

/// The file was saved: its path (a viewer showing it reads it again).
pub struct Saved(pub PathBuf);

impl EventEmitter<Saved> for EditorPage {}

pub struct EditorPage {
    path: PathBuf,
    editor: Entity<CodeEditor>,
    /// When the file was last read or written (a change on disk since: save asks first).
    modified: Option<SystemTime>,
    /// The disk's change was said once: the next save overwrites it.
    overwrite: bool,
    finding: Option<Entity<TextInput>>,
    /// Closing with unsaved changes was asked: the question shows.
    asking_close: bool,
}

impl EditorPage {
    /// `path` read (off the window's thread) and opened to edit; None if it can't be read as
    /// text (said in a toast).
    pub fn open(path: PathBuf, window: &mut Window, cx: &mut App, done: impl FnOnce(Entity<EditorPage>, &mut Window, &mut App) + 'static) {
        let read_path = path.clone();
        let read = cx.background_executor().spawn(async move {
            let modified = std::fs::metadata(&read_path).and_then(|m| m.modified()).ok();
            let bytes = std::fs::read(&read_path)?;
            String::from_utf8(bytes).map(|t| (t, modified)).map_err(|_| std::io::Error::other("not text (UTF-8)"))
        });
        window
            .spawn(cx, async move |cx| {
                match read.await {
                    Ok((text, modified)) => {
                        cx.update(|window, cx| {
                            let fg = Theme::of(cx).fg.to_rgb();
                            let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                            let lang = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
                            let editor = cx.new(|cx| CodeEditor::new(&text, &lang, fg, cx));
                            editor.read(cx).focus_handle.clone().focus(window, cx);
                            let page = cx.new(|cx| {
                                cx.observe(&editor, |_, _, cx| cx.notify()).detach();
                                EditorPage { path, editor, modified, overwrite: false, finding: None, asking_close: false }
                            });
                            done(page, window, cx);
                        })
                        .ok();
                    }
                    Err(err) => conn::tell(&format!("{}: {err}", path.display())),
                }
            })
            .detach();
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        let on_disk = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if on_disk.is_some() && on_disk != self.modified && !self.overwrite {
            self.overwrite = true;
            conn::tell("The file changed on disk since it was opened: Ctrl+S again overwrites it with yours.");
            return;
        }
        let text = self.editor.read(cx).text().to_owned();
        match std::fs::write(&self.path, text) {
            Ok(()) => {
                self.modified = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
                self.overwrite = false;
                self.editor.update(cx, |e, cx| e.mark_saved(cx));
                cx.emit(Saved(self.path.clone()));
            }
            Err(err) => conn::tell(&format!("Not saved: {err}")),
        }
        cx.notify();
    }

    fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.finding.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("Find in the file", "Find… Enter: next, Shift+Enter: before", cx));
            cx.subscribe(&input, |p, input, Submit(query): &Submit, cx| {
                let found = p.editor.update(cx, |e, cx| e.find(query, false, cx));
                if !found {
                    conn::tell("Not in this file");
                }
                // (the box empties itself on Enter: the query is put back for the next one)
                input.update(cx, |i, cx| i.set_text(query.clone(), true, cx));
            })
            .detach();
            input
        });
        input.read(cx).focus_handle.clone().focus(window, cx);
        cx.notify();
    }

    fn find_previous(&mut self, _: &FindPrevious, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.finding {
            let query = input.read(cx).content.to_string();
            self.editor.update(cx, |e, cx| e.find(&query, true, cx));
        }
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = None;
        self.editor.read(cx).focus_handle.clone().focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.editor.read(cx).dirty {
            self.asking_close = true;
            cx.notify();
        } else {
            cx.emit(Close);
        }
    }
}

impl Render for EditorPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let dirty = self.editor.read(cx).dirty;
        let name = self.path.display().to_string();
        let this = cx.entity().downgrade();
        let (save_this, close_this) = (this.clone(), this.clone());
        div()
            .id("editor-page")
            .role(Role::Region)
            .aria_label(format!("Editing {name}{}", if dirty { ", unsaved" } else { "" }))
            .key_context("EditorPage")
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::find))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(format!("{}{name}", if dirty { "● " } else { "" })))
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Ctrl+S saves · Ctrl+F finds"))
                    .child(small("editor-save", "Save", &theme, move |window, cx| {
                        save_this.update(cx, |p, cx| p.save(&Save, window, cx)).ok();
                    }))
                    .child(small("editor-close", "Close", &theme, move |_, cx| {
                        close_this.update(cx, |p, cx| p.close(cx)).ok();
                    })),
            )
            .when(self.asking_close, |d| {
                let (keep, drop) = (this.clone(), this.clone());
                d.child(
                    div()
                        .id("close-unsaved")
                        .role(Role::AlertDialog)
                        .aria_label("Unsaved changes")
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .bg(theme.wait.opacity(0.15))
                        .child(div().flex_1().child("Close without saving? Your changes are lost."))
                        .child(small("keep-editing", "Keep editing", &theme, move |_, cx| {
                            keep.update(cx, |p, cx| {
                                p.asking_close = false;
                                cx.notify();
                            })
                            .ok();
                        }))
                        .child(small("discard", "Close without saving", &theme, move |_, cx| {
                            drop.update(cx, |_, cx| cx.emit(Close)).ok();
                        })),
                )
            })
            .children(self.finding.clone().map(|input| {
                div()
                    .key_context("EditorFind")
                    .on_action(cx.listener(Self::close_find))
                    .on_action(cx.listener(Self::find_previous))
                    .px(px(12.))
                    .py(px(4.))
                    .child(input)
            }))
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
    }
}
