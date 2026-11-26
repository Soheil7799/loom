//! The files panel (Ctrl+E), beside the chat: the focused agent's changes (each file's diff,
//! and Revert), and a file shown read-only with its syntax coloured (one an agent opened for
//! the user with `loom_open`, or one picked from the changes).

use std::path::{Path, PathBuf};

use gpui::{
    Context, FontWeight, Hsla, Role, SharedString, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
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

/// A file shown read-only: its path and its lines, coloured (or, a picture, the picture).
struct Shown {
    path: PathBuf,
    lines: Vec<Vec<Run>>,
    cut: bool,
    picture: Option<std::sync::Arc<gpui::Image>>,
}

/// The picture format of a file, by its extension (none: shown as text).
fn picture_format(path: &Path) -> Option<gpui::ImageFormat> {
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

pub struct Files {
    agent: Option<u32>,
    /// The project's folder, its tree's root.
    project: Option<PathBuf>,
    /// The folders of the tree opened, and their entries as loomd listed them (name, path, dir).
    open: std::collections::HashMap<PathBuf, Vec<(String, PathBuf, bool)>>,
    tree_open: bool,
    /// The agent's changed files (`changes`), as loomd last answered.
    changes: Vec<Value>,
    /// The changed file whose diff is open.
    diff_of: Option<String>,
    shown: Option<Shown>,
    scroll: UniformListScrollHandle,
    /// The line the file being read is shown at (from 1), once read.
    go_to: Option<usize>,
    /// Revert's question, while it is asked.
    confirming: Option<gpui::Entity<loom_ui::dialog::Dialog>>,
}

impl Files {
    pub fn new() -> Files {
        Files { agent: None, project: None, open: std::collections::HashMap::new(), tree_open: true, changes: Vec::new(), diff_of: None, shown: None, scroll: UniformListScrollHandle::new(), go_to: None, confirming: None }
    }

    /// The panel follows `agent` from now on (its changes asked for again).
    pub fn set_agent(&mut self, agent: Option<u32>, cx: &mut Context<Self>) {
        if self.agent != agent {
            self.agent = agent;
            self.changes.clear();
            self.diff_of = None;
            self.refresh(cx);
        }
    }

    /// The tree shows `project` from now on (closed again).
    pub fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project.clone();
            self.open.clear();
            // Shown open, as the GTK window's: its first level listed now.
            if let Some(root) = project.filter(|_| self.tree_open) {
                self.toggle_dir(root, cx);
            }
            cx.notify();
        }
    }

    /// Opens folder `dir` in the tree (its entries asked of loomd), or closes it.
    fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.open.remove(&dir).is_some() {
            return cx.notify();
        }
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<(String, PathBuf, bool)>>(1);
        conn::command_then("loom window", "files_list", json!({ "folder": dir }), move |result| {
            let entries = result
                .and_then(|r| r["entries"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|e| Some((e["name"].as_str()?.to_owned(), PathBuf::from(e["path"].as_str()?), e["dir"].as_bool().unwrap_or(false))))
                .collect();
            let _ = done.try_send(entries);
        });
        cx.spawn(async move |_, cx| {
            if let Ok(entries) = answer.recv().await {
                this.update(cx, |f, cx| {
                    f.open.insert(dir, entries);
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
            if *is_dir && out.len() < 2000 {
                self.tree_rows(path, depth + 1, out);
            }
        }
    }

    /// Asks loomd for the agent's changes again (they arrive later: `changes` takes time).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "changes", json!({ "agent": agent.to_string() }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default();
            let _ = done.try_send(files);
        });
        cx.spawn(async move |_, cx| {
            if let Ok(files) = answer.recv().await {
                this.update(cx, |f, cx| {
                    // An answer for the agent shown before is dropped (Revert would act on the
                    // wrong one).
                    if f.agent == Some(agent) {
                        f.changes = files;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Shows `path` read-only, coloured by its extension: read and coloured off the UI
    /// thread, at most MAX_BYTES and MAX_LINES of it.
    pub fn show(&mut self, path: &Path, fg: [u8; 3], cx: &mut Context<Self>) {
        self.go_to = None;
        let path = path.to_owned();
        let work = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                use std::io::Read;
                let mut bytes = Vec::new();
                let picture = picture_format(&path);
                let limit = if picture.is_some() { MAX_PICTURE_BYTES } else { MAX_BYTES };
                let read = std::fs::File::open(&path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes));
                read.and_then(|_| {
                    if let Some(format) = picture {
                        if bytes.len() as u64 > limit {
                            return Err(std::io::Error::other("the picture is over 64 MB"));
                        }
                        return Ok((Vec::new(), false, Some(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes)))));
                    }
                    let mut cut = bytes.len() as u64 > MAX_BYTES;
                    bytes.truncate(MAX_BYTES as usize);
                    let text = String::from_utf8_lossy(&bytes);
                    cut |= text.lines().count() > MAX_LINES;
                    let kept: String = text.lines().take(MAX_LINES).collect::<Vec<_>>().join("\n");
                    let lang = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
                    Ok((highlight(&lang, &kept, fg), cut, None))
                })
            }
        });
        cx.spawn(async move |this, cx| {
            let shown = work.await;
            this.update(cx, |f, cx| {
                match shown {
                    Ok((lines, cut, picture)) => {
                        f.shown = Some(Shown { path, lines, cut, picture });
                        f.scroll = UniformListScrollHandle::new();
                        if let Some(line) = f.go_to.take() {
                            f.scroll.scroll_to_item(line.saturating_sub(1), gpui::ScrollStrategy::Center);
                        }
                    }
                    Err(err) => conn::tell(&format!("{}: {err}", path.display())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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

impl Render for Files {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let mono = fonts::font(fonts::MONO, FontWeight::NORMAL);
        let heading = |text: String| div().px(px(10.)).pt(px(10.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(text);
        let fg = theme.fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let mut panel = div()
            .id("files")
            .role(Role::Region)
            .aria_label("Files")
            .w(px(460.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_l_1()
            .border_color(theme.line)
            .child(heading(format!("Changes · {}", self.changes.len())));
        // The project's tree, opened by its heading.
        if let Some(root) = self.project.clone() {
            let opened = self.tree_open;
            panel = panel.child(
                div()
                    .id("tree-heading")
                    .role(Role::Button)
                    .aria_label("Project files")
                    .aria_expanded(opened)
                    .tab_index(0)
                    .px(px(10.))
                    .pt(px(8.))
                    .text_size(px(12.))
                    .text_color(theme.quiet)
                    .cursor_pointer()
                    .focus_visible(|d| d.text_color(theme.fg))
                    .on_click(cx.listener(move |f, _, _, cx| {
                        f.tree_open = !f.tree_open;
                        if f.tree_open && !f.open.contains_key(&root) {
                            f.toggle_dir(root.clone(), cx);
                        }
                        cx.notify();
                    }))
                    .child(format!("{} Project files", if opened { "▾" } else { "▸" })),
            );
            if opened {
                let mut rows = Vec::new();
                if let Some(root) = &self.project {
                    self.tree_rows(root, 0, &mut rows);
                }
                panel = panel.child(div().id("tree").role(Role::Tree).aria_label("Project files").max_h(px(260.)).overflow_y_scroll().children(rows.into_iter().map(|(depth, name, path, is_dir)| {
                    let open = is_dir && self.open.contains_key(&path);
                    let (click, key) = (path.clone(), path.clone());
                    div()
                        .id(SharedString::from(format!("tree-{}", path.display())))
                        .role(Role::TreeItem)
                        .aria_label(name.clone())
                        .when(is_dir, |d| d.aria_expanded(open))
                        .tab_index(0)
                        .pl(px(10. + depth as f32 * 14.))
                        .py(px(1.))
                        .text_size(px(12.))
                        .font(mono.clone())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.pane))
                        .focus_visible(|d| d.bg(theme.pane))
                        .on_click(cx.listener(move |f, _, _, cx| if is_dir { f.toggle_dir(click.clone(), cx) } else { f.show(&click, fg, cx) }))
                        .on_key_down(cx.listener(move |f, e: &gpui::KeyDownEvent, _, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                if is_dir { f.toggle_dir(key.clone(), cx) } else { f.show(&key, fg, cx) }
                                cx.stop_propagation();
                            }
                        }))
                        .child(format!("{}{name}", if is_dir { if open { "▾ " } else { "▸ " } } else { "  " }))
                })));
            }
        }
        let diff_of = self.diff_of.clone();
        panel = panel.child(
            div().id("changes").role(Role::List).aria_label("Changed files").flex().flex_col().max_h(px(220.)).overflow_y_scroll().children(self.changes.iter().map(|file| {
                let path = file["path"].as_str().unwrap_or_default().to_owned();
                let mark = if file["mark"] == "created" { "A" } else { "M" };
                let open = diff_of.as_deref() == Some(path.as_str());
                let (click, view, key) = (path.clone(), path.clone(), path.clone());
                let repo = file["repo"].as_str().map(PathBuf::from);
                div()
                    .id(SharedString::from(format!("change-{path}")))
                    .role(Role::ListItem)
                    .aria_label(format!("{path}, {}", if mark == "A" { "created" } else { "changed" }))
                    .aria_expanded(open)
                    .tab_index(0)
                    .flex()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(3.))
                    .cursor_pointer()
                    .when(open, |d| d.bg(theme.bubble))
                    .hover(|d| d.bg(theme.pane))
                    .focus_visible(|d| d.bg(theme.pane))
                    .on_click(cx.listener(move |f, e: &gpui::ClickEvent, _, cx| {
                        // A double click shows the file itself; one shows its diff.
                        if e.click_count() >= 2 {
                            let full = repo.clone().map_or_else(|| PathBuf::from(&view), |r| r.join(&view));
                            f.show(&full, fg, cx);
                        } else {
                            f.diff_of = if f.diff_of.as_deref() == Some(click.as_str()) { None } else { Some(click.clone()) };
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(move |f, e: &gpui::KeyDownEvent, _, cx| {
                        if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            f.diff_of = if f.diff_of.as_deref() == Some(key.as_str()) { None } else { Some(key.clone()) };
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(div().w(px(12.)).text_color(if mark == "A" { theme.ok } else { theme.wait }).child(mark))
                    .child(div().flex_1().min_w_0().truncate().font(mono.clone()).text_size(px(12.)).child(path))
            })),
        );
        if let Some(path) = self.diff_of.clone()
            && let Some(file) = self.changes.iter().find(|f| f["path"].as_str() == Some(path.as_str()))
        {
            let diff = file["diff"].as_str().unwrap_or_default().to_owned();
            let revert = path.clone();
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .pt(px(6.))
                    .child(div().flex_1().text_size(px(12.)).text_color(theme.quiet).child(format!("Diff · {path}")))
                    .child(
                        div()
                            .id("revert")
                            .role(Role::Button)
                            .aria_label(format!("Revert {path}"))
                            .tab_index(0)
                            .px(px(8.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme.err)
                            .text_color(theme.err)
                            .text_size(px(12.))
                            .cursor_pointer()
                            .focus_visible(|d| d.bg(theme.err.opacity(0.1)))
                            .on_click(cx.listener(move |f, _, window, cx| f.confirm_revert(revert.clone(), window, cx)))
                            .child("Revert file"),
                    ),
            );
            panel = panel.child(
                div()
                    .id("diff")
                    .role(Role::Document)
                    .aria_label(format!("Diff of {path}"))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(10.))
                    .font(mono.clone())
                    .text_size(px(12.))
                    .children(diff.lines().take(MAX_LINES).map(|line| div().whitespace_nowrap().text_color(diff_color(line, &theme)).child(line.to_owned())).collect::<Vec<_>>()),
            );
        } else if let Some(shown) = self.shown.as_ref().filter(|s| s.picture.is_some()) {
            let picture = shown.picture.clone().expect("filtered");
            panel = panel.child(heading(shown.path.display().to_string())).child(
                div()
                    .id("picture")
                    .role(Role::Image)
                    .aria_label(shown.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                    .flex_1()
                    .min_h_0()
                    .p(px(10.))
                    .child(gpui::img(picture).size_full().object_fit(gpui::ObjectFit::ScaleDown)),
            );
        } else if let Some(shown) = &self.shown {
            let lines = shown.lines.clone();
            panel = panel
                .child(heading(format!("{}{}", shown.path.display(), if shown.cut { " (cut: too long)" } else { "" })))
                .child(
                    uniform_list("file", lines.len(), move |range, _, _| {
                        range
                            .map(|i| {
                                let runs = &lines[i];
                                div()
                                    .flex()
                                    .whitespace_nowrap()
                                    .child(div().w(px(44.)).flex_shrink_0().text_color(gpui::hsla(0., 0., 0.5, 1.)).child(format!("{}", i + 1)))
                                    .children(runs.iter().map(|r| div().text_color(rgb(r.rgb)).when(r.bold, |d| d.font_weight(FontWeight::BOLD)).child(r.text.clone())))
                            })
                            .collect()
                    })
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .px(px(10.))
                    .font(mono)
                    .text_size(px(12.)),
                );
        }
        panel.children(self.confirming.clone())
    }
}
