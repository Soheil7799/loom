//! The rows the widgets list, shared with Home and the project page: an ask of the user, a
//! decision, a file made.

use std::path::{Path, PathBuf};

use gpui::{Role, SharedString, div, prelude::*, px};
use loom_ui::theme::Theme;
use serde_json::Value;

use super::{OpenFile, Todos};

/// Goes to an agent (its id): Home's rows open their agent; the widget's are its own.
pub type OpenAgent = std::rc::Rc<dyn Fn(u32, &mut gpui::Window, &mut gpui::App)>;

/// Whether a row's text reads right to left (Persian, Arabic, Hebrew), as chat lines decide.
pub(super) fn rtl(text: &str) -> bool {
    loom_proto::blocks::first_strong_rtl(text)
}

/// A row's text: at most 3 lines, right-aligned when it reads right to left.
pub(super) fn text(text: String) -> gpui::Div {
    let rtl = rtl(&text);
    div().line_clamp(3).when(rtl, |d| d.text_right()).child(text)
}

/// One thing an agent asked the user to do (a `your_move` item): its box to tick off, its
/// text, the user's time, how long it has waited (past half an hour), its agent (`agent`: on
/// Home, going to it) and what to copy.
pub fn move_row(item: &Value, agent: Option<(u32, String)>, theme: &Theme, open: OpenAgent) -> gpui::AnyElement {
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let said = |field: &str| item[field].as_str().unwrap_or_default().to_owned();
    let (words, eta, copy) = (said("text"), said("eta"), said("copy"));
    let waited = loom_core::api::seconds(&item["at"]).and_then(|at| super::state::waiting(at.max(0) as u64, loom_core::state::now()));
    let tick = id.clone();
    // (a right-to-left ask: its box on the right, its lines from the right)
    let rtl = rtl(&words);
    div()
        .id(SharedString::from(format!("move-{id}")))
        .role(Role::ListItem)
        .aria_label(match &waited {
            Some(waited) => format!("{words}, {waited}"),
            None => words.clone(),
        })
        .flex()
        .when(rtl, |d| d.flex_row_reverse())
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            loom_ui::focus::ring(div(), theme)
                .id(SharedString::from(format!("move-tick-{id}")))
                .role(Role::CheckBox)
                .aria_label(format!("Done: {words}"))
                .aria_toggled(gpui::Toggled::False)
                .tab_index(0)
                .mt(px(1.))
                .size(px(16.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(theme.fg.opacity(0.08))
                .cursor_pointer()
                .hover(|d| d.bg(theme.accent.opacity(0.3)))
                .on_click(move |_, _, _| loom_core::window::conn::command("loom window", "your_move_done", serde_json::json!({ "id": tick }))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .min_w_0()
                .flex_1()
                .child(text(words).text_color(theme.fg))
                .when(!eta.is_empty() || waited.is_some() || agent.is_some(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .when(rtl, |d| d.justify_end())
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(theme.quiet)
                            .when(!eta.is_empty(), |d| d.child(eta))
                            .when_some(waited, |d, waited| d.child(div().text_color(theme.wait).child(waited)))
                            .when_some(agent, |d, (agent, title)| {
                                d.child(loom_ui::button::small(SharedString::from(format!("move-agent-{id}")), title.clone(), theme, move |window, cx| open(agent, window, cx)).aria_label(format!("Go to {title}")))
                            }),
                    )
                })
                .when(!copy.is_empty(), |d| {
                    let copied = copy.clone();
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(div().flex_1().min_w_0().truncate().px(px(6.)).py(px(2.)).rounded(px(4.)).bg(theme.fg.opacity(0.06)).font(loom_ui::fonts::font(loom_ui::fonts::MONO, gpui::FontWeight::NORMAL)).text_size(px(12.)).child(copy.clone()))
                            .child(loom_ui::button::small(SharedString::from(format!("move-copy-{id}")), "Copy", theme, move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()))).aria_label(format!("Copy {copy}"))),
                    )
                }),
        )
        .into_any_element()
}

/// A decision (`decisions`): what, then why (and, with `by`, which agent proposed it and
/// when); proposed, Confirm and Drop; confirmed, Remove.
pub fn decision_row(d: &Value, by: bool, theme: &Theme) -> gpui::AnyElement {
    let said = |field: &str| d[field].as_str().unwrap_or_default().to_owned();
    let (what, why, id) = (said("what"), said("why"), said("id"));
    let proposed = d["state"] != "confirmed";
    let act = |command: &'static str| {
        let id = id.clone();
        move |_: &mut gpui::Window, _: &mut gpui::App| loom_core::window::conn::command("loom window", command, serde_json::json!({ "id": id }))
    };
    let buttons = div()
        .flex()
        .gap(px(6.))
        .when(proposed, |d| {
            d.child(loom_ui::button::small(SharedString::from(format!("decision-confirm-{id}")), "Confirm", theme, act("decision_confirm")).aria_label(format!("Confirm the decision: {what}")))
                .child(loom_ui::button::small(SharedString::from(format!("decision-drop-{id}")), "Drop", theme, act("decision_remove")).aria_label(format!("Drop the proposed decision: {what}")))
        })
        .when(!proposed, |d| d.child(loom_ui::button::small(SharedString::from(format!("decision-remove-{id}")), "Remove", theme, act("decision_remove")).aria_label(format!("Remove the decision: {what}"))));
    let date: String = said("at").chars().take(10).collect();
    let under = [why.clone(), if by { format!("{} · {date}", said("agent")) } else { String::new() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    div()
        .id(SharedString::from(format!("decision-{}", said("id"))))
        .role(Role::ListItem)
        .aria_label(format!("{}: {what}{}", if proposed { "Proposed decision" } else { "Decision" }, if why.is_empty() { String::new() } else { format!(", because {why}") }))
        .flex()
        .flex_col()
        .gap(px(2.))
        .text_size(px(13.))
        .child(div().flex().gap(px(6.)).when(proposed, |d| d.child(div().flex_shrink_0().text_color(theme.wait).child("Proposed"))).child(text(what.clone()).flex_1().min_w_0().text_color(theme.fg)))
        .when(!under.is_empty(), |d| d.child(text(under).text_size(px(12.)).text_color(theme.quiet)))
        .child(buttons)
        .into_any_element()
}

/// A file the agent made for the user: its name, folder and when; a click opens it in loom's
/// viewer (a folder in the file manager), Folder opens where it is. Gone: struck out.
/// `state`: (there, a folder, its folder there), as last looked at (None: not yet).
pub(super) fn made_row(item: &Value, state: Option<(bool, bool, bool)>, me: &gpui::WeakEntity<Todos>, theme: &Theme) -> gpui::AnyElement {
    let path = PathBuf::from(item["path"].as_str().unwrap_or_default());
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let when = loom_core::api::seconds(&item["at"]).map(|at| loom_core::paths::ago(loom_core::state::now().saturating_sub(at.max(0) as u64))).unwrap_or_default();
    let (there, is_dir, folder_there) = state.unwrap_or((true, false, false));
    let (me, open) = (me.clone(), path.clone());
    let row = loom_ui::focus::ring(div(), theme)
        .id(SharedString::from(format!("made-{id}")))
        .role(Role::Button)
        .aria_label(if there { format!("Open {name}, made {when}") } else { format!("{name}, made {when}, no longer there") })
        .tab_index(0)
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .px(px(4.))
        .rounded(px(4.))
        .when(there, |d| {
            d.cursor_pointer().hover(|d| d.bg(theme.fg.opacity(0.06))).on_click(move |_, _, cx| {
                if is_dir {
                    cx.open_with_system(&open);
                } else {
                    me.update(cx, |_, cx| cx.emit(OpenFile(open.clone()))).ok();
                }
            })
        })
        .child(div().text_size(px(13.)).truncate().text_color(if there { theme.fg } else { theme.quiet }).when(!there, |d| d.line_through()).child(name))
        .child(div().text_size(px(11.)).truncate().text_color(theme.quiet).child(format!("{} · {when}", folder.display())));
    div()
        .id(SharedString::from(format!("made-row-{id}")))
        .role(Role::ListItem)
        .flex()
        .items_center()
        .gap(px(6.))
        .child(row)
        .when(folder_there, |d| d.child(loom_ui::button::small(SharedString::from(format!("made-folder-{id}")), "Folder", theme, move |_, cx| cx.open_with_system(&folder)).aria_label("Open its folder in the file manager")))
        .into_any_element()
}

pub(super) fn quiet(text: &str, theme: &Theme) -> gpui::Div {
    div().text_size(px(12.)).text_color(theme.quiet).child(text.to_owned())
}
