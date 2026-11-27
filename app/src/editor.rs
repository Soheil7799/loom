//! A file open to edit, in place of the chat: its path (● while unsaved), and libnevis's
//! editor, which does the rest (Ctrl+S saves safely, asking first if the file changed on disk;
//! Ctrl+F finds; closing with unsaved changes asks). Live Preview for Markdown, code colours
//! for the rest.

use std::path::PathBuf;

use gpui::{App, Context, Entity, EventEmitter, FontWeight, Focusable, Role, Window, div, prelude::*, px};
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

pub struct EditorPage {
    path: PathBuf,
    editor: Entity<Editor>,
}

/// loom's theme as libnevis's style (its README's mapping).
fn style(theme: &Theme) -> Style {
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
        let read_path = path.clone();
        let read = cx.background_executor().spawn(async move {
            // The stamp first: a change made after it is noticed, not lost.
            let stamp = libnevis::file::stamp(&read_path);
            let bytes = std::fs::read(&read_path)?;
            String::from_utf8(bytes).map(|t| (t, stamp)).map_err(|_| std::io::Error::other("not text (UTF-8)"))
        });
        window
            .spawn(cx, async move |cx| {
                match read.await {
                    Ok((text, stamp)) => {
                        cx.update(|window, cx| {
                            let style = style(&Theme::of(cx));
                            let editor = cx.new(|cx| Editor::new(path.clone(), &text, stamp, style, Options::default().with_open_rendered(false), window, cx));
                            window.focus(&editor.focus_handle(cx), cx);
                            let page = cx.new(|cx| {
                                cx.observe(&editor, |_, _, cx| cx.notify()).detach();
                                cx.subscribe_in(&editor, window, Self::on_event).detach();
                                EditorPage { path, editor }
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

    fn on_event(&mut self, editor: &Entity<Editor>, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::SaveRequested => {
                if editor.update(cx, |e, cx| e.save_now(window, cx)) {
                    cx.emit(Saved(self.path.clone()));
                }
            }
            Event::OpenUrl(url) => cx.open_url(url),
            Event::CloseRequested => cx.emit(Close),
            // shortcut: links to other notes, Save as and the Notes vault (libnevis's Vault) are not wired; wire them when the Notes view edits through libnevis for real.
            _ => {}
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.update(cx, |e, cx| e.save_now(window, cx)) {
            cx.emit(Saved(self.path.clone()));
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Unsaved changes: the editor asks, then sends CloseRequested.
        if self.editor.update(cx, |e, cx| e.may_close(window, cx)) {
            cx.emit(Close);
        }
    }
}

impl Render for EditorPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let dirty = self.editor.read(cx).is_modified();
        let name = self.path.display().to_string();
        let this = cx.entity().downgrade();
        let (save_this, close_this) = (this.clone(), this);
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
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(format!("{}{name}", if dirty { "● " } else { "" })))
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Ctrl+S saves · Ctrl+F finds"))
                    .child(small("editor-save", "Save", &theme, move |window, cx| {
                        save_this.update(cx, |p, cx| p.save(window, cx)).ok();
                    }))
                    .child(small("editor-close", "Close", &theme, move |window, cx| {
                        close_this.update(cx, |p, cx| p.close(window, cx)).ok();
                    })),
            )
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
    }
}
