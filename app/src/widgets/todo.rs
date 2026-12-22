//! The Todo widget: where the focused agent is in its work (the todo it keeps with its loom
//! tools, `todo/<agent>`): its progress, goal, what it does now, what stops it, the steps to
//! come; its done steps folded into one row. Read at a glance, without its conversation.

use std::collections::HashMap;
use std::path::Path;

use gpui::{Hsla, Role, SharedString, div, prelude::*, px};
use loom_ui::theme::Theme;
use serde_json::Value;

use super::state::Kind;
use super::{OpenFile, Todos};

/// A step's mark (an icon of icons.rs) and its colour.
pub(crate) fn mark(status: &str, theme: &Theme) -> (&'static str, Hsla) {
    match status {
        "done" => (crate::icons::MARK_CHECK, theme.ok),
        "doing" => (crate::icons::MARK_DOT, theme.accent),
        "blocked" => (crate::icons::MARK_CROSS, theme.err),
        "skipped" => (crate::icons::MINIMIZE, theme.quiet),
        _ => (crate::icons::MARK_RING, theme.quiet),
    }
}

/// Whether a todo has a step (or a step's step) being done.
pub(super) fn doing(todo: &Value) -> bool {
    todo["steps"].as_array().into_iter().flatten().any(|s| s["status"] == "doing" || s["steps"].as_array().into_iter().flatten().any(|s| s["status"] == "doing"))
}

/// A step's time, in a line: how long it takes and whose time, how long it has run (a doing
/// step), and its job's progress ("~10 min · running 4 min · build 494/866").
fn step_time(s: &Value, now: u64, progress: &dyn Fn(&str) -> Option<String>) -> String {
    let mut said = Vec::new();
    let eta = s["eta"].as_str().unwrap_or_default();
    match (eta.is_empty(), s["who"] == "user") {
        (false, true) => said.push(format!("{eta} of your time")),
        (false, false) => said.push(eta.to_owned()),
        (true, true) => said.push("your time".to_owned()),
        (true, false) => {}
    }
    if let Some(started) = s["started"].as_u64().filter(|_| s["status"] == "doing") {
        let ran = now.saturating_sub(started);
        said.push(match ran {
            r if r < 60 => "started just now".to_owned(),
            r if r < 3600 => format!("running {} min", r / 60),
            r => format!("running {}", loom_core::paths::elapsed(r)),
        });
    }
    let job = s["job"].as_str().unwrap_or_default();
    if !job.is_empty() && s["status"] == "doing" {
        said.push(match progress(job) {
            Some(p) => format!("{job} {p}"),
            None => format!("job {job}"),
        });
    }
    said.join(" · ")
}

/// What the cards need beyond the todo: the time now, the jobs' progress, where the pictures
/// are, and the widget (a picture clicked goes through it).
pub(super) struct Look<'a> {
    pub now: u64,
    pub progress: &'a HashMap<(u32, String), String>,
    pub pictures: &'a Path,
    pub me: gpui::WeakEntity<Todos>,
}

/// A step's evidence: its numbers as chips, its pictures as thumbnails (a click opens one in
/// loom's viewer; `thumbs` false: a "2 pictures" chip); None without any.
fn evidence(s: &Value, place: &str, thumbs: bool, look: &Look, theme: &Theme) -> Option<gpui::Div> {
    let numbers = s["evidence"]["numbers"].as_object().filter(|n| !n.is_empty());
    let images: Vec<&str> = s["evidence"]["images"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if numbers.is_none() && images.is_empty() {
        return None;
    }
    let chip = || div().flex().gap(px(4.)).px(px(6.)).py(px(1.)).rounded(px(4.)).bg(theme.fg.opacity(0.06)).text_size(px(11.));
    let chips = numbers.into_iter().flatten().map(|(label, value)| {
        chip()
            .child(div().text_color(theme.quiet).child(label.clone()))
            .child(div().text_color(theme.fg).child(value.as_str().unwrap_or_default().to_owned()))
    });
    let title = s["title"].as_str().unwrap_or_default().to_owned();
    let count = images.len();
    let pictures = (!thumbs && count > 0).then(|| chip().text_color(theme.quiet).child(super::state::count(count, "picture", "pictures")));
    let thumbs = images.into_iter().filter(|_| thumbs).enumerate().map(|(i, name)| {
        let path = look.pictures.join(name);
        let me = look.me.clone();
        let open = path.clone();
        loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("evidence-{place}-{i}")))
            .role(Role::Button)
            .aria_label(format!("Open picture {} of {count} for {title}", i + 1))
            .tab_index(0)
            .w(px(72.))
            .h(px(48.))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(theme.fg.opacity(0.06))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                me.update(cx, |_, cx| cx.emit(OpenFile(open.clone()))).ok();
            })
            .child(gpui::img(path).size_full().object_fit(gpui::ObjectFit::Cover))
    });
    Some(div().flex().flex_wrap().gap(px(4.)).pt(px(2.)).children(chips).children(pictures).children(thumbs))
}

/// The focused agent's todo, in its box: the progress bar, goal, now, what blocks it, its
/// finished steps in one "5 done" row (`done_shown`: listed under it), then the step being
/// done (with none, the last one done) and those to come. Thumbnails only on that step; the
/// other steps say how many pictures they have.
pub(super) fn body(agent: u32, todo: &Value, done_shown: bool, theme: &Theme, look: &Look) -> Vec<gpui::AnyElement> {
    let progress = |job: &str| look.progress.get(&(agent, job.to_owned())).cloned();
    let text = |field: &str| todo[field].as_str().unwrap_or_default().to_owned();
    let steps = todo["steps"].as_array().cloned().unwrap_or_default();
    let finished = |s: &Value| matches!(s["status"].as_str(), Some("done" | "skipped"));
    let (done, all) = loom_core::todo::progress(todo);
    let share = if all == 0 { 0. } else { done as f32 / all as f32 };
    let (goal, now, blocked) = (text("goal"), text("now"), text("blocked"));
    let current = steps.iter().position(|s| s["status"] == "doing").or_else(|| steps.iter().rposition(|s| s["status"] == "done"));
    let step_row = |s: &Value, place: String, inner: bool, thumbs: bool| {
        let status = s["status"].as_str().unwrap_or("todo");
        let (icon, colour) = mark(status, theme);
        let note = s["note"].as_str().unwrap_or_default().to_owned();
        let time = step_time(s, look.now, &progress);
        div()
            .flex()
            .gap(px(8.))
            .when(inner, |d| d.pl(px(18.)))
            .text_size(px(12.))
            // (as high as the title's first line, the mark at its middle)
            .child(div().w(px(10.)).h(px(19.)).flex_shrink_0().flex().items_center().child(crate::icons::icon(icon, colour, loom_ui::scale::MARK)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(super::rows::text(s["title"].as_str().unwrap_or_default().to_owned()).text_color(if status == "doing" { theme.fg } else if finished(s) { theme.quiet } else { theme.fg.opacity(0.85) }).when(status == "skipped", |d| d.line_through()))
                    .when(!time.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(if status == "doing" { theme.accent } else { theme.quiet }).child(time)))
                    .when(!note.is_empty(), |d| d.child(super::rows::text(note).line_clamp(3).text_size(px(12.)).text_color(theme.quiet)))
                    .children(evidence(s, &format!("{agent}-{place}"), thumbs, look, theme)),
            )
            .into_any_element()
    };
    let mut rows = vec![div().h(px(3.)).w_full().rounded_full().bg(theme.fg.opacity(0.08)).child(div().h_full().rounded_full().bg(theme.ok).w(gpui::relative(share))).into_any_element()];
    if !goal.is_empty() {
        rows.push(super::rows::text(goal).text_size(px(12.)).text_color(theme.fg.opacity(0.85)).into_any_element());
    }
    if !now.is_empty() {
        rows.push(super::rows::text(format!("Now: {now}")).text_size(px(12.)).text_color(theme.accent).into_any_element());
    }
    if !blocked.is_empty() {
        rows.push(super::rows::text(format!("Blocked: {blocked}")).text_size(px(12.)).text_color(theme.wait).into_any_element());
    }
    if let Some(label) = super::state::done_label(todo) {
        let me = look.me.clone();
        rows.push(
            loom_ui::button::small(SharedString::from(format!("todo-done-{agent}")), label.clone(), theme, move |_, cx| {
                me.update(cx, |t, cx| t.toggle_more(Kind::Todo(agent), cx)).ok();
            })
            .self_start()
            .text_size(px(12.))
            .text_color(theme.ok)
            .flex()
            .items_center()
            .gap(px(6.))
            .child(crate::icons::icon(crate::icons::MARK_CHECK, theme.ok, loom_ui::scale::MARK))
            .aria_label(format!("{} the finished steps: {}", if done_shown { "Hide" } else { "Show" }, label))
            .aria_expanded(done_shown)
            .into_any_element(),
        );
    }
    // (with no step being done, the last one done stays out with its pictures)
    for (i, s) in steps.iter().enumerate().filter(|(i, s)| done_shown || !finished(s) || Some(*i) == current) {
        rows.push(step_row(s, format!("{}", i + 1), false, Some(i) == current));
        for (j, inner) in s["steps"].as_array().into_iter().flatten().enumerate() {
            rows.push(step_row(inner, format!("{}.{}", i + 1, j + 1), true, inner["status"] == "doing"));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_step_says_its_time_whose_and_its_job() {
        let none = |_: &str| None;
        let built = |job: &str| (job == "build").then(|| "494/866".to_owned());
        assert_eq!(step_time(&json!({ "status": "todo", "eta": "~10 min", "who": "agent" }), 1000, &none), "~10 min");
        assert_eq!(step_time(&json!({ "status": "todo", "eta": "~1 min", "who": "user" }), 1000, &none), "~1 min of your time");
        let doing = json!({ "status": "doing", "eta": "~10 min", "started": 1000 - 240, "job": "build" });
        assert_eq!(step_time(&doing, 1000, &built), "~10 min · running 4 min · build 494/866");
        assert_eq!(step_time(&doing, 1000, &none), "~10 min · running 4 min · job build");
        assert_eq!(step_time(&json!({ "status": "done", "started": 1, "job": "build" }), 1000, &built), "", "a finished step says nothing of it");
    }
}
