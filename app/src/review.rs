//! Every change the agent made, in one scrolling view in place of the chat: each changed
//! file's hunks under its name (+/− counts), each hunk with Revert (asked first); j and k go
//! to the next and previous hunk.

use std::rc::Rc;

use gpui::{App, Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyBinding, Role, SharedString, UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list};
use loom_core::window::conn;
use loom_proto::diff::Hunk;
use loom_ui::button::small;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(review, [NextHunk, PreviousHunk, CloseReview, RevertHunk]);

pub fn bind_keys(cx: &mut App) {
    let c = Some("Review");
    cx.bind_keys([
        KeyBinding::new("j", NextHunk, c),
        KeyBinding::new("k", PreviousHunk, c),
        KeyBinding::new("escape", CloseReview, c),
        KeyBinding::new("r", RevertHunk, c),
    ]);
}

/// The review asks to be closed.
pub struct Close;

impl EventEmitter<Close> for ReviewPage {}

/// One changed file: its path, shown name, and hunks (coloured once).
struct File {
    path: String,
    name: String,
    hunks: Vec<Hunk>,
}

/// A row of the view: a file's header, a hunk's head, or a hunk's line.
#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Head(usize, usize),
    Line(usize, usize, usize),
}

pub struct ReviewPage {
    agent: u32,
    files: Rc<Vec<File>>,
    rows: Rc<Vec<Row>>,
    scroll: UniformListScrollHandle,
    /// The hunk last gone to (its row).
    at: usize,
    focus_handle: FocusHandle,
    confirming: Option<Entity<loom_ui::dialog::Dialog>>,
}

/// A hunk as git shows it, from its @@ line (what loomd's revert checks it against).
fn hunk_text(h: &Hunk) -> String {
    std::iter::once(h.head.clone()).chain(h.lines.iter().map(|l| format!("{}{}", l.sign, l.text))).collect::<Vec<_>>().join("\n")
}

impl ReviewPage {
    pub fn new(agent: u32, window: &mut Window, cx: &mut Context<Self>) -> ReviewPage {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let page = ReviewPage { agent, files: Rc::default(), rows: Rc::default(), scroll: UniformListScrollHandle::new(), at: 0, focus_handle, confirming: None };
        page.read(cx);
        page
    }

    /// The agent's changes asked for again (loomd's `changes`), parsed and coloured.
    fn read(&self, cx: &mut Context<Self>) {
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "changes", json!({ "agent": self.agent.to_string() }), move |result| {
            let _ = done.try_send(result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |this, cx| {
            let Ok(changes) = answer.recv().await else { return };
            let files: Vec<File> = changes
                .iter()
                .map(|f| {
                    let path = f["path"].as_str().unwrap_or_default().to_owned();
                    let repo = f["repo"].as_str().unwrap_or_default();
                    let name = std::path::Path::new(&path).strip_prefix(repo).ok().filter(|_| !repo.is_empty()).map_or(path.clone(), |p| p.display().to_string());
                    let mut hunks = loom_proto::diff::parse_unified(f["diff"].as_str().unwrap_or_default());
                    loom_proto::diff::colour(&mut hunks, &crate::diffview::lang_of(&path), fg);
                    File { path, name, hunks }
                })
                .collect();
            let mut rows = Vec::new();
            for (fi, f) in files.iter().enumerate() {
                rows.push(Row::File(fi));
                for (hi, h) in f.hunks.iter().enumerate() {
                    rows.push(Row::Head(fi, hi));
                    rows.extend((0..h.lines.len()).map(|li| Row::Line(fi, hi, li)));
                }
            }
            this.update(cx, |p, cx| {
                p.files = Rc::new(files);
                p.rows = Rc::new(rows);
                p.at = p.at.min(p.rows.len().saturating_sub(1));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The hunk last gone to reverted (asked first): R, or the palette.
    pub fn revert_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::Head(file, hunk)) = self.rows.get(self.at).cloned() {
            self.confirm_revert(file, hunk, window, cx);
        }
    }

    /// The next (or previous) hunk's head brought to the top.
    pub fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let heads: Vec<usize> = self.rows.iter().enumerate().filter(|(_, r)| matches!(r, Row::Head(..))).map(|(i, _)| i).collect();
        let next = if forward { heads.iter().find(|i| **i > self.at).or(heads.last()) } else { heads.iter().rev().find(|i| **i < self.at).or(heads.first()) };
        if let Some(&row) = next {
            self.at = row;
            self.scroll.scroll_to_item(row, gpui::ScrollStrategy::Top);
            cx.notify();
        }
    }

    /// Hunk `hunk` of file `file` reverted (asked first), then everything read again.
    fn confirm_revert(&mut self, file: usize, hunk: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.files.get(file) else { return };
        let (path, name, text, agent) = (f.path.clone(), f.name.clone(), f.hunks.get(hunk).map(hunk_text).unwrap_or_default(), self.agent);
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(format!("Revert this change to {name}?"), "Its lines go back to the last commit. This can't be undone.", cx)
                .button("Keep it", |_, _| {}, cx)
                .button("Revert it", move |_, cx| {
                    let this = this.clone();
                    let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
                    conn::command_result("loom window", "revert", json!({ "agent": agent.to_string(), "path": path, "hunk": hunk, "hunk_text": text }), move |r| {
                        let _ = done.try_send(r.map(|_| ()).map_err(|e| e.to_string()));
                    });
                    cx.spawn(async move |cx| {
                        if let Ok(result) = answer.recv().await {
                            if let Err(why) = result {
                                conn::tell(&format!("Not reverted: {why}"));
                            }
                            this.update(cx, |p, cx| p.read(cx)).ok();
                        }
                    })
                    .detach();
                }, cx)
        });
        cx.subscribe(&dialog, |p, _, _: &gpui::DismissEvent, cx| {
            p.confirming = None;
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.confirming = Some(dialog);
        cx.notify();
    }
}

impl Render for ReviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let (files, rows) = (self.files.clone(), self.rows.clone());
        let (added, removed) = files.iter().map(|f| loom_proto::diff::counts(&f.hunks)).fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
        let this = cx.entity().downgrade();
        let close = this.clone();
        div()
            .id("review")
            .role(Role::Region)
            .aria_label(format!("Every change: {} files, {added} lines added, {removed} removed", files.len()))
            .key_context("Review")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|p, _: &NextHunk, _, cx| p.step(true, cx)))
            .on_action(cx.listener(|p, _: &PreviousHunk, _, cx| p.step(false, cx)))
            .on_action(cx.listener(|_, _: &CloseReview, _, cx| cx.emit(Close)))
            .on_action(cx.listener(|p, _: &RevertHunk, window, cx| p.revert_here(window, cx)))
            .size_full()
            .relative()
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
                    .child(div().font_weight(FontWeight::BOLD).child(format!("Every change · {} files", files.len())))
                    .child(div().text_color(theme.ok).child(format!("+{added}")))
                    .child(div().text_color(theme.err).child(format!("−{removed}")))
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("j / k: next / previous change · R reverts it · Esc closes"))
                    .child(small("review-close", "Close", &theme, move |_, cx| {
                        close.update(cx, |_, cx| cx.emit(Close)).ok();
                    })),
            )
            .when(files.is_empty(), |d| d.child(div().p(px(16.)).text_color(theme.quiet).child("No changes: the agent's files are as the last commit has them.")))
            .child(
                div().flex_1().min_h_0().px(px(12.)).child(
                    uniform_list("review-rows", rows.len(), move |range, _, cx| {
                        let theme = Theme::of(cx);
                        // (a uniform list: every row as high as the others)
                        range
                            .map(|i| div().w_full().h(px(22.)).flex().items_center().overflow_hidden().child(match rows[i] {
                                Row::File(fi) => {
                                    let f = &files[fi];
                                    let (a, r) = loom_proto::diff::counts(&f.hunks);
                                    div().flex().gap(px(8.)).font_weight(FontWeight::BOLD).child(f.name.clone()).child(div().text_color(theme.ok).child(format!("+{a}"))).child(div().text_color(theme.err).child(format!("−{r}"))).into_any_element()
                                }
                                Row::Head(fi, hi) => {
                                    let this = this.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(div().flex_1().min_w_0().child(crate::diffview::row(&files[fi].hunks[hi], None, &theme, 12.)))
                                        .child(small(SharedString::from(format!("revert-{fi}-{hi}")), "Revert", &theme, move |window, cx| {
                                            this.update(cx, |p, cx| p.confirm_revert(fi, hi, window, cx)).ok();
                                        }).text_size(px(11.)).aria_label(format!("Revert this change to {}", files[fi].name)))
                                        .into_any_element()
                                }
                                Row::Line(fi, hi, li) => crate::diffview::row(&files[fi].hunks[hi], Some(li), &theme, 12.),
                            }))
                            .collect()
                    })
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
            )
            .children(self.confirming.clone())
    }
}
