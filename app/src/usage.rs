//! Usage history (from the palette): what the agents' turns used, as loomd keeps it
//! (`usage_history`): each day's tokens and cost, and for the range chosen (today, 7, 14, 30
//! or 90 days) each project and model's. The cost shows when Claude Code gave one, the tokens always.
//! Esc closes it.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, FontWeight, KeyBinding, Role, SharedString, Window, actions, div, prelude::*, px};
use loom_core::window::conn;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(usage_history, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("UsageHistory"))]);
}

/// The ranges to choose from: their names and how many days each covers.
const RANGES: [(&str, usize); 5] = [("Today", 1), ("7 days", 7), ("14 days", 14), ("30 days", 30), ("90 days", 90)];

/// A token count, short: 950, 1.2k, 34k, 1.5M.
pub fn tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 && n % 1_000_000 == 0 => format!("{}M", n / 1_000_000),
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
        n if n >= 10_000 => format!("{}k", n / 1000),
        n if n >= 1000 => format!("{:.1}k", n as f64 / 1000.0),
        n => n.to_string(),
    }
}

/// What some rows used together: tokens in, out and through the cache (read and written), and
/// the cost (None: none of them had one, as on a subscription).
#[derive(Clone, Debug, Default, PartialEq)]
struct Sum {
    input: u64,
    output: u64,
    cache: u64,
    cost: Option<f64>,
}

impl Sum {
    /// `row` (a `usage_history` row) added.
    fn add(&mut self, row: &Value) {
        let n = |k: &str| row[k].as_u64().unwrap_or(0);
        self.input += n("input");
        self.output += n("output");
        self.cache += n("cache_read") + n("cache_write");
        if let Some(cost) = row["cost"].as_f64() {
            self.cost = Some(self.cost.unwrap_or(0.0) + cost);
        }
    }

    fn of<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Sum {
        let mut sum = Sum::default();
        rows.into_iter().for_each(|r| sum.add(r));
        sum
    }

    fn cells(&self) -> [String; 4] {
        let count = |n: u64| if n == 0 { "–".to_owned() } else { tokens(n) };
        [count(self.input), count(self.output), count(self.cache), self.cost.map_or("–".to_owned(), |c| format!("${c:.2}"))]
    }
}

fn rows(day: &Value) -> impl Iterator<Item = &Value> {
    day["rows"].as_array().into_iter().flatten()
}

/// Each project (its folder's name) and model's use over `days`, the most tokens first.
fn by_project_and_model(days: &[Value]) -> Vec<(String, Sum)> {
    let mut sums: Vec<((String, String), Sum)> = Vec::new();
    for row in days.iter().flat_map(rows) {
        let project = row["project"].as_str().unwrap_or_default();
        let key = (std::path::Path::new(project).file_name().map_or_else(|| project.to_owned(), |n| n.to_string_lossy().into_owned()), row["model"].as_str().unwrap_or_default().to_owned());
        match sums.iter_mut().find(|(k, _)| *k == key) {
            Some((_, sum)) => sum.add(row),
            None => sums.push((key, Sum::of([row]))),
        }
    }
    sums.sort_by_key(|(_, s)| std::cmp::Reverse(s.input + s.output + s.cache));
    sums.into_iter().map(|((project, model), sum)| (format!("{project} · {model}"), sum)).collect()
}

pub struct UsageHistory {
    focus_handle: FocusHandle,
    range_focus: FocusHandle,
    /// The days as loomd told them, today first (None: not yet).
    days: Option<Vec<Value>>,
    /// The range chosen (one of `RANGES`).
    range: usize,
}

impl EventEmitter<DismissEvent> for UsageHistory {}

impl UsageHistory {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> UsageHistory {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        // A failure is told by conn (a toast); the page then says nothing was used.
        conn::command_then("loom window", "usage_history", json!({}), move |result| {
            let _ = done.try_send(result.and_then(|r| r["days"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |_, cx| {
            if let Ok(days) = answer.recv().await {
                this.update(cx, |u, cx| {
                    u.days = Some(days);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        UsageHistory { focus_handle, range_focus: cx.focus_handle(), days: None, range: 1 }
    }
}

/// A table: its header (what the first column is) and its rows (a label and its sums).
fn table(id: &'static str, first: &str, rows: Vec<(String, Sum)>, theme: &Theme) -> impl IntoElement + use<> {
    let line = |label: String, cells: [String; 4], head: bool| {
        div()
            .flex()
            .gap(px(12.))
            .py(px(3.))
            .when(head, |d| d.text_color(theme.quiet).border_b_1().border_color(theme.line))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(cells.into_iter().map(|c| div().w(px(64.)).flex_shrink_0().text_right().child(c)))
    };
    div()
        .id(id)
        .role(Role::Table)
        .aria_label(SharedString::from(first.to_owned()))
        .flex()
        .flex_col()
        .text_size(px(13.))
        .child(line(first.to_owned(), ["In".into(), "Out".into(), "Cache".into(), "Cost".into()], true))
        .children(rows.into_iter().enumerate().map(|(i, (label, sum))| {
            let cells = sum.cells();
            let said = format!("{label}: {} in, {} out, {} cache, cost {}", cells[0], cells[1], cells[2], cells[3]);
            div().id((id, i)).role(Role::Row).aria_label(said).child(line(label, cells, false))
        }))
}

impl Render for UsageHistory {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let shown: Vec<Value> = self.days.iter().flatten().take(RANGES[self.range].1).cloned().collect();
        let used = shown.iter().any(|d| rows(d).next().is_some());
        // Past two weeks, only the days something was used (90 rows of dashes say nothing).
        let long = shown.len() > 14;
        let per_day = shown.iter().enumerate().filter(|(i, d)| !long || *i == 0 || rows(d).next().is_some()).map(|(i, d)| (if i == 0 { "Today".to_owned() } else { d["day"].as_str().unwrap_or_default().to_owned() }, Sum::of(rows(d)))).collect();
        let total = Sum::of(shown.iter().flat_map(rows)).cells();
        let close = this.clone();
        div()
            .id("usage-history")
            .role(Role::Dialog)
            .aria_label("Usage history")
            .key_context("UsageHistory")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .w(px(640.))
            // As tall as what it holds (the overlay would stretch it), up to 640 px.
            .self_start()
            .max_h(px(640.))
            .overflow_y_scroll()
            .p(px(20.))
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(theme.fg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Usage history"))
                    .child(loom_ui::choice::Segmented::new("usage-range", "Range", &self.range_focus, RANGES.iter().map(|(name, _)| (*name).into()).collect(), self.range, move |at, _, cx| {
                        this.update(cx, |u, cx| {
                            u.range = at;
                            cx.notify();
                        })
                        .ok();
                    })),
            )
            .map(|d| match (&self.days, used) {
                (None, _) => d.child(div().text_color(theme.quiet).child("Reading…")),
                (Some(_), false) => d.child(div().text_color(theme.quiet).child("Nothing used in this range yet. Each turn's tokens are kept here as it ends.")),
                (Some(_), true) => d
                    .child(div().text_size(px(13.)).text_color(theme.quiet).child(format!("{} in · {} out · {} cache · cost {}", total[0], total[1], total[2], total[3])))
                    .child(table("by-day", "Day", per_day, &theme))
                    .child(table("by-project", "Project · model", by_project_and_model(&shown), &theme)),
            })
            .child(div().flex().justify_end().child(loom_ui::button::small("usage-close", "Close", &theme, move |_, cx| {
                close.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
            })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_go_by_project_and_model_and_cost_stays_unknown_without_one() {
        let row = |project: &str, model: &str, cost: Value| json!({ "project": project, "model": model, "input": 1000, "output": 200, "cache_read": 50, "cache_write": 10, "cost": cost });
        let days = vec![
            json!({ "day": "2026-11-30", "rows": [row("/w/app", "opus", json!(0.5)), row("/w/site", "haiku", Value::Null)] }),
            json!({ "day": "2026-11-29", "rows": [row("/w/app", "opus", json!(0.25))] }),
        ];
        let sums = by_project_and_model(&days);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[0], ("app · opus".to_owned(), Sum { input: 2000, output: 400, cache: 120, cost: Some(0.75) }));
        assert_eq!(sums[1].1.cost, None);
        assert_eq!(sums[1].1.cells(), ["1.0k".to_owned(), "200".into(), "60".into(), "–".into()]);
        assert_eq!(Sum::default().cells()[0], "–");
    }

    #[test]
    fn token_counts_are_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(1234), "1.2k");
        assert_eq!(tokens(34_567), "34k");
        assert_eq!(tokens(2_000_000), "2M");
        assert_eq!(tokens(1_500_000), "1.5M");
    }
}
