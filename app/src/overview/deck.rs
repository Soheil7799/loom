//! Home as a deck: widgets on a grid (four columns, two when the main view is narrow), each a
//! glance at one thing, of the size the user gives it and packed in their order (grid.rs), at
//! least a row high and as tall as what it holds. A widget with nothing to show isn't drawn (Edit
//! Home lists it); one still loading shows its frame, never "nothing"; Needs you
//! comes first, full width, while it holds anything, two rows high when it holds more than three
//! (it has no size of its own); every other widget is drawn exactly at its size, rows past what
//! fits said as "and N more". The user orders, sizes and hides them (Settings, or Arrange… under
//! the deck); in loom's order: the time with the agents' states, the plan's limits as rings, what needs you, the
//! agents, today's prompts, the jobs, what got done today, the last 7 days' tokens, the repos
//! and who is on what, Claude Code's own sessions outside loom (read only, while its CLI can list
//! them); then the user's own (commands in Settings) and the agents' own cards
//! (`loom_widget`); and, shown from the catalog, While you were away, a Todo and the Decisions.
//! A row about an agent goes to it on a click. A bigger size shows more, never bigger text
//! (Small: one figure or one line). A failed command says why on its card, with Retry.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

use gpui::{AnyElement, Context, FocusHandle, FontWeight, Hsla, Role, SharedString, Window, div, prelude::*, px};
use loom_core::agent::Status;
use loom_core::schedule::Schedule;
use loom_core::window::feed::SideAgent;
use loom_ui::fonts;
use loom_ui::scale;
use loom_ui::theme::Theme;
use loom_core::window::conn;
use serde_json::{Value, json};

use super::grid::{self, Size};

mod edit;
pub(crate) use edit::{DraggedNew, DraggedWidget, Edit};
use super::{Open, Overview, overlap_pairs, todo_line};
use crate::agents::{Mark, status_mark, still_mark};

/// A widget's least height a grid row high: a card holding `FIT[0]` one-line rows (tested), so
/// a row or a job coming grows nothing; the others in its grid row stretch to it. And the gap
/// between widgets (and grid rows).
const ROW: f32 = 132.;
pub(super) const GAP: f32 = scale::SPACE_LG;
/// From this width, four columns; narrower, two.
pub(super) const FOUR_FROM: f32 = 720.;
/// The widest the deck grows.
pub(super) const WIDEST: f32 = 1180.;
/// How many one-line rows fit a widget one grid row high, and two high.
const FIT: [usize; 2] = [3, 9];

/// How many one-line rows fit a widget of `size` (columns, rows).
fn fit((_, h): (u16, u16)) -> usize {
    FIT[(h as usize).clamp(1, FIT.len()) - 1]
}

/// The columns for a deck `width` wide.
pub(super) fn columns(width: f32) -> u16 {
    if width >= FOUR_FROM { 4 } else { 2 }
}

/// A widget's frame, `h` rows high at least (its place on the grid is `cell`'s), its name over
/// what it holds.
fn shell(id: &str, label: SharedString, (_, h): (u16, u16), theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("deck-{id}")))
        .role(Role::Region)
        .aria_label(label)
        .flex_1()
        .min_h(px(ROW * h as f32 + GAP * (h as f32 - 1.)))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(scale::SPACE_SM))
        .p(px(scale::SPACE_LG))
        .rounded(px(scale::RADIUS_MD))
        .bg(theme.bubble)
        .overflow_hidden()
}

/// A card's place on the grid: `at`'s columns and rows, the card in it filling it (the others in
/// its grid row stretch to the tallest).
fn cell(at: grid::Cell) -> gpui::Div {
    // (a span first: it sets both ends, the start then overrides the first)
    div().col_span(at.w).col_start(at.col as i16 + 1).row_span(at.h).row_start(at.row as i16 + 1).min_w_0().flex().flex_col()
}

/// A widget with its name (and icon) at the top, `aside` at the right of it.
fn card(id: &str, title: &str, icon: &'static str, size: (u16, u16), aside: Option<AnyElement>, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    shell(id, SharedString::from(title.to_owned()), size, theme).child(
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(scale::TEXT_SM))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.quiet)
            .child(crate::icons::icon(icon, theme.quiet, scale::ICON))
            .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
            .children(aside),
    )
}

/// Under this long, a widget still loading shows only its frame and name; after it, two quiet
/// bars where its rows will be (shown sooner, a placeholder only flickers).
pub(super) const LATE: std::time::Duration = std::time::Duration::from_millis(300);

/// Whether `feed` has said what it holds (until then, an empty one isn't known to be empty).
fn synced(feed: &Option<loom_core::window::feed::Feed>) -> bool {
    feed.as_ref().is_some_and(|f| f.synced())
}

/// A widget as the deck draws it: its card, or nothing while it has nothing to show.
enum Drawn {
    /// Its card and the (columns, rows) it takes.
    Card((u16, u16), AnyElement),
    /// Its frame while its source hasn't answered.
    Loading((u16, u16), AnyElement),
    /// Nothing to show: its icon and words, for its card while Home is edited.
    Empty(&'static str, String),
}

/// What got done in `digest`'s projects: turns, files changed, commits and the steps done;
/// None when nothing was (the widget folds).
fn day_done(projects: &[Value]) -> Option<(usize, usize, usize, Vec<String>)> {
    let (mut turns, mut files, mut steps) = (0, 0, Vec::new());
    for a in projects.iter().flat_map(|p| p["agents"].as_array().into_iter().flatten()) {
        turns += a["turns"].as_u64().unwrap_or(0) as usize;
        files += a["files"].as_u64().unwrap_or(0) as usize;
        steps.extend(a["done"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
    }
    let commits: usize = projects.iter().map(|p| p["commits"].as_array().map_or(0, Vec::len)).sum();
    (turns > 0 || commits > 0).then_some((turns, files, commits, steps))
}

/// `rows`, as many as fit (`fit`), the last of them "and N more" when there are more.
fn capped(mut rows: Vec<AnyElement>, fit: usize, theme: &Theme) -> Vec<AnyElement> {
    if rows.len() > fit {
        let more = rows.len() - (fit - 1);
        rows.truncate(fit - 1);
        rows.push(div().pl(px(16.)).text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(format!("and {more} more")).into_any_element());
    }
    rows
}

/// A one-line row of a widget: its dot (an agent's: its state's mark), what it is, more about it, a time or place at the
/// right; with `agent`, it goes there (a stop of its widget's ↑/↓); with `ask`, the agent's
/// permission, answered from it.
struct Row {
    id: SharedString,
    dot: Hsla,
    mark: Option<AnyElement>,
    text: String,
    sub: Option<String>,
    aside: Option<String>,
    agent: Option<u32>,
    ask: Option<Ask>,
    /// What a screen reader hears, when more than it shows (its dot's meaning).
    said: Option<String>,
}

impl Row {
    fn new(id: SharedString, dot: Hsla, text: String, sub: Option<String>, aside: Option<String>, agent: Option<u32>) -> Row {
        Row { id, dot, mark: None, text, sub, aside, agent, ask: None, said: None }
    }

    /// Agent `a`'s row: its mark as the sidebar draws it, its state said by its name.
    fn of_agent(id: String, a: &SideAgent, sub: Option<String>, aside: Option<String>, theme: &Theme) -> Row {
        let state = Mark::of(a).name();
        let said = [Some(a.title.clone()), Some(state.to_owned()), sub.clone().filter(|s| s != state), aside.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
        Row { mark: Some(status_mark(a, theme, true)), said: Some(said), ..Row::new(id.into(), theme.quiet, a.title.clone(), sub, aside, Some(a.id)) }
    }
}

/// A permission answerable from Home: its question's entry, and since when it is shown.
#[derive(Clone)]
struct Ask {
    entry: String,
    since: Instant,
}

/// How long after an answer from it Needs you keeps its height (the next row stays put under
/// the pointer, as the answered one goes).
const HOLD: std::time::Duration = std::time::Duration::from_millis(1500);

/// The longest tool line Allow stands beside on Home: at two columns, a row wraps it to two
/// lines at most.
const READABLE: usize = 80;

/// The row ↑/↓ (`by`) goes to from row `at` of `len`: it stays at either end.
fn stopped_at(at: usize, by: isize, len: usize) -> usize {
    (at as isize + by).clamp(0, len as isize - 1) as usize
}

/// A count big, for a widget's header.
fn count(n: usize, color: Hsla) -> AnyElement {
    said(n.to_string(), color)
}

/// Needs you's count, said by a screen reader as it changes ("2 need you").
fn needs_count(n: usize, theme: &Theme) -> AnyElement {
    let said = format!("{n} {}", word(n, "needs you", "need you"));
    div()
        .id("deck-needs-count")
        .role(Role::Status)
        .aria_label(said.clone())
        .a11y_synthetic_children(move |b| {
            let node = b.parent_node();
            node.set_live(gpui::accesskit::Live::Polite);
            node.set_value(said.clone());
        })
        .child(count(n, theme.wait))
        .into_any_element()
}

/// A count with its words ("2 running"), for a widget's header.
fn said(text: String, color: Hsla) -> AnyElement {
    div().text_size(px(scale::TEXT_MD)).font(fonts::digits(FontWeight::SEMIBOLD)).text_color(color).child(text).into_any_element()
}

/// A Small widget's one figure, big, its words beside it ("2 running").
fn figure(value: String, words: &str, theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .items_end()
        .gap(px(scale::SPACE_SM))
        .min_w_0()
        .child(div().flex_shrink_0().text_size(px(scale::TEXT_BIG)).line_height(px(32.)).font(fonts::digits(FontWeight::LIGHT)).child(value))
        .child(div().min_w_0().pb(px(4.)).truncate().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(words.to_owned()))
}

/// A line under a widget's rows or figure, small, in `color`.
fn small_line(text: String, color: Hsla) -> gpui::Div {
    div().min_w_0().truncate().text_size(px(scale::TEXT_SM)).text_color(color).child(text)
}

/// A widget's state as a dot, for its header (an error: `theme.err`).
fn dot(color: Hsla) -> AnyElement {
    div().size(px(7.)).flex_shrink_0().rounded_full().bg(color).into_any_element()
}

/// Why a command failed, as its card says it: "Couldn't run: exit 3" (`how`: loomd's first
/// line of the failure).
fn couldnt_run(how: Option<&str>) -> String {
    let mut how = how.unwrap_or("it failed").chars();
    let first = how.next().map(|c| c.to_lowercase().chain(how).collect::<String>()).unwrap_or_default();
    format!("Couldn't run: {first}")
}

/// The lines a user's or an agent's card shows under its value (`valued`: it has one) at
/// `size`: Small one (two without a value), Medium two (four), Large eight.
fn card_lines(size: Size, valued: bool) -> usize {
    match (size, valued) {
        (Size::Large, _) => 8,
        (Size::Small, true) => 1,
        (_, true) | (Size::Small, false) => 2,
        _ => 4,
    }
}

/// The word for `n` of a thing: `one` at 1, `many` otherwise.
fn word<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 { one } else { many }
}

/// A share as a ring (0 to 1), from the top, clockwise.
fn ring(share: f32, color: Hsla, track: Hsla, size: f32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let centre = bounds.center();
            let r = bounds.size.width.min(bounds.size.height) / 2. - px(5.);
            let arc = |to: f32| {
                let n = (to * 96.).ceil().max(2.) as usize;
                let mut path = gpui::PathBuilder::stroke(px(7.));
                for i in 0..=n {
                    let a = to * TAU * i as f32 / n as f32 - FRAC_PI_2;
                    let at = gpui::point(centre.x + r * a.cos(), centre.y + r * a.sin());
                    if i == 0 { path.move_to(at) } else { path.line_to(at) }
                }
                path.build()
            };
            if let Ok(path) = arc(1.) {
                window.paint_path(path, track);
            }
            if share > 0.
                && let Ok(path) = arc(share.min(1.))
            {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(size))
    .flex_shrink_0()
}

/// A thin bar, `share` of it filled.
fn bar(share: f32, color: Hsla, theme: &Theme) -> impl IntoElement {
    div().w_full().h(px(4.)).rounded_full().bg(theme.fg.opacity(0.08)).child(div().h_full().rounded_full().bg(color).w(gpui::relative(share.clamp(0., 1.))))
}

/// A plan limit's name ("five_hour": "5-hour").
fn limit_name(kind: &str) -> String {
    match kind {
        "five_hour" => "5-hour limit".to_owned(),
        "seven_day" => "Weekly limit".to_owned(),
        other => {
            let words = other.replace("seven_day", "weekly").replace('_', " ");
            let mut chars = words.chars();
            chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// When a time given by the API is, said shortly: "16:40" today, "Mon 09:00" within a week,
/// "21 Dec" later.
fn when(time: &Value) -> Option<String> {
    let at = loom_core::api::seconds(time)?;
    let now = loom_core::state::now() as i64;
    let format = if loom_core::schedule::local(at, "%F") == loom_core::schedule::local(now, "%F") {
        "%H:%M"
    } else if (at - now).abs() < 6 * 86_400 {
        "%a %H:%M"
    } else {
        "%-d %b"
    };
    Some(loom_core::schedule::local(at, format))
}

/// Tokens said shortly: 950, 12 k, 1.2 M.
fn tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1} M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{} k", n / 1_000),
        n => n.to_string(),
    }
}

/// A day's tokens (`usage_history` day): its rows' input, output and cache writes (cache reads
/// left out: they are cheap and would drown the rest).
fn day_tokens(day: &Value) -> u64 {
    day["rows"].as_array().into_iter().flatten().map(|r| ["input", "output", "cache_write"].iter().map(|k| r[*k].as_u64().unwrap_or(0)).sum::<u64>()).sum()
}

/// Quiet this long, a session outside loom is left off Home (Claude Code keeps listing ones
/// left blocked for months).
const STALE: i64 = 7 * 86_400;

/// Whether session `s` (of `claude agents --json`) did something in the last `STALE`: its
/// conversation's file changed, else it started; shown when neither is known.
fn active_lately(s: &Value, now: i64) -> bool {
    s["updated"].as_i64().or(s["started"].as_i64()).is_none_or(|at| now - at < STALE)
}

/// Whether an agent waits for the user: a question, a permission, a failure.
fn needs_you(a: &SideAgent) -> bool {
    a.questions > 0 || matches!(a.status, Status::Blocked | Status::Failed)
}

/// Whether another of `agents` is called as `a` is: their rows then say their project.
fn shares_title(agents: &[SideAgent], a: &SideAgent) -> bool {
    agents.iter().any(|b| b.id != a.id && b.title == a.title)
}

/// The agents in the order the Agents widget lists them: what works first, then what waits,
/// then the rest by when it was last used.
fn by_state(agents: &[SideAgent]) -> Vec<&SideAgent> {
    let rank = |a: &SideAgent| match a.status {
        _ if needs_you(a) => 1,
        Status::Working | Status::Starting => 0,
        Status::Blocked | Status::Failed => 1,
        Status::Idle => 2,
        Status::Suspended => 3,
    };
    let mut sorted: Vec<&SideAgent> = agents.iter().collect();
    sorted.sort_by_key(|a| (rank(a), std::cmp::Reverse(a.used)));
    sorted
}

impl Overview {
    /// A widget whose source hasn't answered yet: its frame and name over an empty body (two
    /// quiet bars, in its rows' place, once it is `LATE`), never a claim that it is empty.
    fn loading(&self, id: &str, title: &str, icon: &'static str, size: (u16, u16), theme: &Theme) -> AnyElement {
        let late = self.shown_at.is_some_and(|at| at.elapsed() >= LATE);
        let bar = |share: f32| div().h(px(10.)).w(gpui::relative(share)).rounded(px(scale::RADIUS_XS)).bg(theme.fg.opacity(0.06));
        card(id, title, icon, size, None, theme).aria_label(format!("{title}, loading")).child(div().flex_1().flex().flex_col().gap(px(8.)).pt(px(4.)).when(late, |d| d.child(bar(0.7)).child(bar(0.45)))).into_any_element()
    }

    /// The focus handle of row `id` (made the first time it is drawn), a tab stop or not.
    fn handle(&self, id: &SharedString, stop: bool, cx: &mut Context<Self>) -> FocusHandle {
        // (editing Home, Tab goes from widget to widget, never into one)
        self.handles.borrow_mut().entry(id.clone()).or_insert_with(|| cx.focus_handle()).clone().tab_stop(stop && self.edit.is_none())
    }

    /// A widget's rows, as many as fit (`fit`; the last then "and N more"): one Tab stop for
    /// all those going somewhere (the one last stepped to, else the first), ↑/↓ between them.
    fn rows(&self, widget: &'static str, mut rows: Vec<Row>, fit: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let more = (rows.len() > fit).then(|| rows.len() - (fit - 1));
        if more.is_some() {
            rows.truncate(fit - 1);
        }
        let goes: Vec<(SharedString, u32)> = rows.iter().filter_map(|r| Some((r.id.clone(), r.agent?))).collect();
        let mut stops: Vec<SharedString> = goes.iter().map(|(id, _)| id.clone()).collect();
        // "and N more" of rows going to agents: a stop too, the agent switcher (Ctrl+K) on it.
        let more_id = SharedString::from(format!("deck-{widget}-more"));
        // (editing Home, the content is only a picture: no stops, no buttons)
        let switcher = more.is_some() && !stops.is_empty() && matches!(widget, "needs" | "agents") && self.edit.is_none();
        if switcher {
            stops.push(more_id.clone());
        }
        let entry = self.cursor.get(widget).filter(|c| stops.contains(c)).or(stops.first()).cloned();
        let asks: Vec<(SharedString, u32)> = rows.iter().filter(|r| r.ask.is_some()).filter_map(|r| Some((r.id.clone(), r.agent?))).collect();
        let drawn: Vec<AnyElement> = rows.into_iter().map(|r| self.row(r, &entry, theme, cx)).collect();
        let (up, yes, no) = (stops.clone(), (stops.clone(), asks.clone()), (stops.clone(), asks));
        let (step_up, step_down) = (cx.listener(move |o, _: &super::DeckUp, window, cx| o.step(widget, &up, -1, window, cx)), cx.listener(move |o, _: &super::DeckDown, window, cx| o.step(widget, &stops, 1, window, cx)));
        let allow = cx.listener(move |o, _: &crate::chat::Allow, window, cx| o.answer_focused(widget, &yes.0, &yes.1, true, window, cx));
        let deny = cx.listener(move |o, _: &crate::chat::Deny, window, cx| o.answer_focused(widget, &no.0, &no.1, false, window, cx));
        let peek = cx.listener(move |o, _: &crate::agents::PeekAgent, window, cx| o.peek_focused(&goes, window, cx));
        let more = more.map(|more| {
            let said = format!("and {more} more");
            let plain = div().id(more_id.clone()).pl(px(16.)).text_size(px(scale::TEXT_SM)).text_color(theme.quiet);
            if !switcher {
                return plain.child(said).into_any_element();
            }
            let handle = self.handle(&more_id, entry.as_ref() == Some(&more_id), cx);
            let selected = self.focused.as_ref() == Some(&handle);
            loom_ui::focus::ring(plain, theme)
                .track_focus(&handle)
                .role(Role::Button)
                .aria_label(format!("{said}: go to an agent"))
                .aria_keyshortcuts("Control+K")
                .rounded(px(scale::RADIUS_MD))
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.selected()).text_color(theme.on_selected_quiet()))
                .when(!selected, |d| d.hover(|d| d.bg(theme.hover())))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::agents::GoToAgent), cx))
                .child(said)
                .into_any_element()
        });
        div()
            .key_context("DeckWidget")
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_action(step_up)
            .on_action(step_down)
            .on_action(allow)
            .on_action(deny)
            .on_action(peek)
            .children(drawn)
            .children(more)
            .into_any_element()
    }

    /// ↑/↓ in a widget: the focus to the row before or after the focused one among `stops`.
    fn step(&mut self, widget: &'static str, stops: &[SharedString], by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let handles = self.handles.borrow();
        let Some(at) = stops.iter().position(|id| handles.get(id).is_some_and(|h| h.is_focused(window))) else { return };
        let next = stopped_at(at, by, stops.len());
        let Some(handle) = handles.get(&stops[next]).cloned() else { return };
        drop(handles);
        handle.focus(window, cx);
        self.cursor.insert(widget, stops[next].clone());
        cx.notify();
    }

    /// Alt+Y / Alt+N in a widget: the permission of the row with the keyboard answered, the
    /// keyboard then on the row after it (its own goes).
    fn answer_focused(&mut self, widget: &'static str, stops: &[SharedString], asks: &[(SharedString, u32)], allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let focused = {
            let handles = self.handles.borrow();
            asks.iter().find(|(id, _)| handles.get(id).is_some_and(|h| h.is_focused(window))).cloned()
        };
        let Some((id, agent)) = focused else { return };
        if self.answer(agent, allow, true, cx) {
            self.step(widget, stops, if stops.last() == Some(&id) { -1 } else { 1 }, window, cx);
        }
    }

    /// Space in a widget: a peek at the agent of the row with the keyboard (on another stop,
    /// the key goes on).
    fn peek_focused(&mut self, goes: &[(SharedString, u32)], window: &mut Window, cx: &mut Context<Self>) {
        let focused = {
            let handles = self.handles.borrow();
            goes.iter().find(|(id, _)| handles.get(id).is_some_and(|h| h.is_focused(window))).cloned()
        };
        match focused.and_then(|(id, agent)| Some((agent, *self.bounds.borrow().get(&id)?))) {
            Some((agent, below)) => cx.emit(super::Peek(agent, below)),
            None => cx.propagate(),
        }
    }

    /// Agent `agent`'s permission allowed or denied once, as loomd last said it (never a copy
    /// from an earlier frame), unless it isn't settled (`Settle`); `by_key`: from Alt+Y / Alt+N.
    /// True when sent.
    fn answer(&mut self, agent: u32, allow: bool, by_key: bool, cx: &mut Context<Self>) -> bool {
        // (editing Home, the cards take no input: a drag or a click never answers)
        if self.edit.is_some() {
            return false;
        }
        let id = agent.to_string();
        let question = self.overview.as_ref().and_then(|f| f.items().iter().find(|c| c["id"].as_str() == Some(id.as_str())).map(|c| c["questions"][0].clone()));
        let Some((entry, yes, no)) = question.as_ref().and_then(|q| crate::pill::permission(q).filter(|(_, yes, _)| crate::pill::readable(q, yes, READABLE))) else { return false };
        // (not taken in yet: not shown long enough either)
        let Some(since) = self.asks.get(&agent).filter(|(e, _)| *e == entry).map(|(_, at)| *at) else { return false };
        let now = Instant::now();
        if !self.settle.borrow().ready(agent, &entry, since, by_key, now) {
            return false;
        }
        conn::command("loom window", "answer", json!({ "agent": id, "entry": entry, "option": if allow { yes } else { no } }));
        self.settle.borrow_mut().answer(agent, entry, allow, by_key, now);
        self.notify_settled(cx);
        self.needs_held_until = Some(now + HOLD);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
        cx.notify();
        true
    }

    /// Drawn again once the settle delay from now has passed (the buttons take clicks again).
    fn notify_settled(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::pill::SETTLE).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// A one-line row; with `agent`, a button going to it, filled while it has the keyboard;
    /// `entry`: the row of its widget Tab stops at.
    fn row(&self, r: Row, entry: &Option<SharedString>, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = r.said.clone().unwrap_or_else(|| [Some(r.text.clone()), r.sub.clone(), r.aside.clone()].into_iter().flatten().collect::<Vec<_>>().join(", "));
        // (editing Home: a picture of the row, nothing in it to press or for a screen reader)
        let editing = self.edit.is_some();
        let handle = r.agent.filter(|_| !editing).map(|_| self.handle(&r.id, entry.as_ref() == Some(&r.id), cx));
        let selected = handle.is_some() && handle == self.focused;
        let quiet = if selected { theme.on_selected_quiet() } else { theme.quiet };
        let asks = r.ask.is_some();
        let id = r.id.clone();
        let row = div()
            .id(r.id)
            .when(!editing, |d| d.role(Role::ListItem).aria_label(label.clone()))
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .px(px(6.))
            // (one line height for every row, buttons too: `FIT` rows fill a widget, no more)
            .py(px(2.))
            .line_height(px(18.))
            .rounded(px(scale::RADIUS_MD))
            .text_size(px(scale::TEXT_MD))
            .child(r.mark.unwrap_or_else(|| dot(r.dot)))
            // (a permission's tool line is what to read: its name takes less)
            .child(div().flex_shrink_0().max_w(gpui::relative(if asks { 0.35 } else { 0.55 })).truncate().font_weight(FontWeight::MEDIUM).child(r.text))
            // (what it says takes the room left, the aside at the right either way)
            .when(r.sub.is_none(), |d| d.child(div().flex_1()))
            // (a permission's line wraps, never cut: Allow allows all of it)
            .children(r.sub.map(|s| div().flex_1().min_w_0().when(!asks, |d| d.truncate()).text_color(quiet).child(s)))
            .children(r.aside.map(|s| div().flex_shrink_0().max_w(gpui::relative(0.3)).truncate().text_size(px(scale::TEXT_SM)).font(fonts::digits(FontWeight::NORMAL)).text_color(quiet).child(s)))
            .when_some(r.ask.zip(r.agent).filter(|_| !editing), |d, (ask, agent)| {
                let settle = self.settle.borrow();
                // Answered here: said in the buttons' place (a second click there goes nowhere)
                // until loomd takes the row away.
                if let Some(allowed) = settle.answered(agent, &ask.entry) {
                    let said = if allowed { "Allowed" } else { "Denied" };
                    return d.child(div().id(SharedString::from(format!("deck-answered-{agent}"))).flex_shrink_0().text_size(px(scale::TEXT_SM)).text_color(quiet).on_click(|_, _, cx| cx.stop_propagation()).child(said));
                }
                // Just shown, just answered or just moved: the buttons look off, and take
                // nothing, until it settles.
                let settling = settle.settling(ask.since, Instant::now());
                let this = cx.entity().downgrade();
                let button = |what: &str, label: &'static str, keys: &'static str, allow: bool| {
                    let this = this.clone();
                    loom_ui::button::small(SharedString::from(format!("deck-{what}-{agent}")), label, theme, move |_, cx| {
                        // (the row under it goes to the agent: not on this click)
                        cx.stop_propagation();
                        this.update(cx, |o, cx| o.answer(agent, allow, false, cx)).ok();
                    })
                    // (Alt+Y / Alt+N from the row: the widget stays one Tab stop)
                    .tab_stop(false)
                    .aria_keyshortcuts(keys)
                    .py(px(0.))
                    .line_height(px(16.))
                    .text_size(px(scale::TEXT_SM))
                    .when(settling, |b| b.opacity(0.5))
                };
                d.child(button("allow", "Allow", "Alt+Y", true)).child(button("deny", "Deny", "Alt+N", false))
            });
        match (r.agent, handle) {
            (Some(agent), Some(handle)) => loom_ui::focus::ring(row, theme)
                // (where it is laid out: a peek opens under it)
                .relative()
                .child({
                    let (bounds, id) = (self.bounds.clone(), id.clone());
                    gpui::canvas(
                        move |b, _, _| {
                            bounds.borrow_mut().insert(id, b);
                        },
                        |_, _, _, _| {},
                    ).absolute().inset_0()
                })
                .track_focus(&handle)
                .role(Role::Button)
                .aria_label(format!("Go to it: {label}"))
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.selected()))
                // (the row with the keyboard keeps its fill under the pointer)
                .when(!selected, |d| d.hover(|d| d.bg(theme.hover())))
                // (not on a row the deck just moved under the pointer: as Allow, it waits to settle)
                .on_click(cx.listener(move |o, _, _, cx| {
                    if !o.settle.borrow().moving(Instant::now()) {
                        cx.emit(Open(agent));
                    }
                }))
                .into_any_element(),
            _ => row.into_any_element(),
        }
    }

    /// The time and date in a line, the agents' states under it (on the wallpaper, no card);
    /// "Nothing needs you" there once that is known, as Needs you then isn't drawn.
    fn clock(&self, agents: &[SideAgent], moves: usize, theme: &Theme) -> AnyElement {
        let now = loom_core::schedule::now();
        let need = agents.iter().filter(|a| needs_you(a)).count() + moves;
        let of = |marks: &[Mark]| agents.iter().filter(|a| marks.contains(&Mark::of(a))).count();
        let done = of(&[Mark::Done]);
        let states: Vec<(usize, &str, Mark)> = [
            (need, word(need, "needs you", "need you"), Mark::Blocked),
            (of(&[Mark::Working, Mark::Starting]), "working", Mark::Working),
            (done, word(done, "new reply", "new replies"), Mark::Done),
            (of(&[Mark::Idle]), "idle", Mark::Idle),
            (of(&[Mark::Resting]), "resting", Mark::Resting),
        ]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .collect();
        // (no agent: how to start one, in a project open, else how to open one)
        let projects = self.projects.as_ref().filter(|f| f.synced()).map(|f| !f.items().is_empty());
        let none = match projects {
            Some(true) => "No agents open: Ctrl+N starts one",
            Some(false) => "No agents open: Ctrl+Shift+N opens a project",
            None => "No agents open",
        };
        let calm = (need == 0 && self.agents.as_ref().is_some_and(|f| f.synced())).then_some(if agents.is_empty() { none } else { "Nothing needs you" });
        let said = calm.into_iter().map(str::to_owned).chain(states.iter().map(|(n, w, _)| format!("{n} {w}"))).collect::<Vec<_>>().join(", ");
        div()
            .id("deck-clock")
            .role(Role::Region)
            .aria_label(SharedString::from(format!("{}, {said}", now.strftime("%H:%M, %A %-d %B"))))
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(8.))
            .child(div().text_size(px(scale::TEXT_LG)).font(fonts::digits(FontWeight::NORMAL)).child(now.strftime("%H:%M · %A %-d %B").to_string()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(14.))
                    .text_size(px(scale::TEXT_MD))
                    .children(calm.map(|c| div().text_color(theme.quiet).child(c)))
                    .children(states.into_iter().map(|(n, word, mark)| div().flex().items_center().gap(px(6.)).child(still_mark(mark, theme)).child(div().font(fonts::digits(FontWeight::NORMAL)).child(format!("{n} {word}"))))),
            )
            .into_any_element()
    }

    /// The plan's limits as rings, each with its name and when it resets: Small, the one
    /// nearest its end; Medium, both.
    fn limits(&self, theme: &Theme) -> Drawn {
        let size = self.size("limits");
        let cells = size.cells();
        if !synced(&self.usage) {
            return Drawn::Loading(cells, self.loading("limits", "Plan limits", crate::icons::GAUGE, cells, theme));
        }
        let account = self.usage.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "account").cloned());
        let windows: Vec<Value> = account.as_ref().and_then(|a| a["windows"].as_array().cloned()).unwrap_or_default();
        if windows.is_empty() {
            return Drawn::Empty(crate::icons::GAUGE, "Plan limits after the first reply".to_owned());
        }
        let mut shown: Vec<(String, Option<f64>, Option<String>)> = windows.iter().take(2).map(|w| (limit_name(w["kind"].as_str().unwrap_or("limit")), w["utilization"].as_f64().map(loom_core::unattended::percent), when(&w["resets_at"]))).collect();
        if size == Size::Small {
            shown.sort_by(|a, b| b.1.unwrap_or(0.).total_cmp(&a.1.unwrap_or(0.)));
            shown.truncate(1);
        }
        let label = shown.iter().map(|(name, used, resets)| format!("{name}: {} used{}", used.map_or("not known".to_owned(), |u| format!("{u:.0}%")), resets.as_ref().map(|at| format!(", resets {at}")).unwrap_or_default())).collect::<Vec<_>>().join(". ");
        let rings = shown.into_iter().map(|(name, used, resets)| {
            let color = match used {
                Some(u) if u >= 100. => theme.err,
                Some(u) if u >= 80. => theme.wait,
                _ => theme.accent,
            };
            let said = used.map_or("—".to_owned(), |u| format!("{u:.0}%"));
            // (the ring at the left, its name and reset beside it: a row high, not two)
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(scale::SPACE_LG))
                .child(div().relative().size(px(64.)).flex_shrink_0().child(ring(used.unwrap_or(0.) as f32 / 100., color, theme.line, 64.)).child(div().absolute().inset_0().flex().items_center().justify_center().text_size(px(scale::TEXT_LG)).font(fonts::digits(FontWeight::SEMIBOLD)).child(said)))
                .child(div().min_w_0().flex().flex_col().gap(px(2.)).child(small_line(name, theme.fg)).children(resets.map(|at| small_line(format!("Resets {at}"), theme.quiet))))
        });
        Drawn::Card(cells, card("limits", "Plan limits", crate::icons::GAUGE, cells, None, theme).aria_label(format!("Plan limits. {label}")).child(div().flex_1().flex().items_center().gap(px(scale::SPACE_LG)).children(rings)).into_any_element())
    }

    /// What needs the user: agents' questions, permissions and failures, stalled turns, what
    /// they asked the user to do, and two agents on the same files.
    /// None while nothing does (the clock's line says so): Needs you is never folded away.
    /// With it, its (columns, rows) and its rows' ids in order.
    fn needs(&self, agents: &[SideAgent], moves: &[Value], theme: &Theme, cx: &mut Context<Self>) -> (Option<((u16, u16), AnyElement)>, Vec<SharedString>) {
        // (not known yet: not drawn, nothing claimed)
        if !synced(&self.agents) {
            return (None, Vec::new());
        }
        let cards: Vec<Value> = self.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let mut rows: Vec<Row> = Vec::new();
        for a in agents {
            // (the row's text says the state too: nothing more for a screen reader)
            let mark = needs_you(a).then(|| status_mark(a, theme, true));
            let place = shares_title(agents, a).then(|| a.project_name.clone());
            // A permission: what it wants, answered here.
            let first = cards.iter().find(|c| c["id"].as_str() == Some(a.id.to_string().as_str())).map(|c| c["questions"][0].clone()).unwrap_or_default();
            if a.questions > 0
                && a.status != Status::Failed
                && let Some((entry, allow, _)) = crate::pill::permission(&first)
            {
                let title = first["title"].as_str().unwrap_or("a tool");
                if !crate::pill::readable(&first, &allow, READABLE) {
                    // (more than the row can show: read in its conversation, answered there)
                    rows.push(Row { mark, ..Row::new(SharedString::from(format!("deck-need-{}", a.id)), theme.wait, a.title.clone(), Some(crate::pill::read_it_there(&first, &allow)), place, Some(a.id)) });
                    continue;
                }
                let since = self.asks.get(&a.id).filter(|(e, _)| *e == entry).map_or_else(Instant::now, |(_, at)| *at);
                let mut row = Row::new(SharedString::from(format!("deck-need-{}", a.id)), theme.wait, a.title.clone(), Some(format!("Wants to run: {title}")), place, Some(a.id));
                row.mark = mark;
                row.ask = Some(Ask { entry, since });
                rows.push(row);
                continue;
            }
            let (sub, color) = if a.status == Status::Failed || !a.failed.is_empty() && a.status != Status::Working {
                (format!("failed: {}", super::one_paragraph(&a.failed)), theme.err)
            } else if a.questions > 0 {
                (if a.questions == 1 { "asks you a question".to_owned() } else { format!("asks you {} questions", a.questions) }, theme.wait)
            } else if a.status == Status::Blocked {
                ("waits for your answer".to_owned(), theme.wait)
            } else if a.stalled {
                ("seems stuck".to_owned(), theme.wait)
            } else {
                continue;
            };
            rows.push(Row { mark, ..Row::new(SharedString::from(format!("deck-need-{}", a.id)), color, a.title.clone(), Some(sub), place, Some(a.id)) });
        }
        for (i, m) in moves.iter().enumerate() {
            let agent = agents.iter().find(|a| m["agent"].as_str() == Some(a.id.to_string().as_str()));
            let eta = m["eta"].as_str().filter(|e| !e.is_empty()).map(str::to_owned);
            rows.push(Row::new(SharedString::from(format!("deck-move-{i}")), theme.accent, m["text"].as_str().unwrap_or_default().to_owned(), agent.map(|a| format!("for {}", a.title)), eta, agent.map(|a| a.id)));
        }
        for ((a, b), said, files) in overlap_pairs(agents) {
            rows.push(Row::new(SharedString::from(format!("deck-overlap-{a}-{b}")), theme.wait, format!("{said} both edited"), Some(files), None, Some(a)));
        }
        let order: Vec<SharedString> = rows.iter().map(|r| r.id.clone()).collect();
        // Under the pointer, or just answered from: its last height kept, empty or not.
        let held = self.needs_hovered || self.needs_held_until.is_some_and(|until| Instant::now() < until);
        let n = rows.len();
        if n == 0 && !held {
            return (None, order);
        }
        let h = if n > FIT[0] { 2 } else { 1 };
        let size = (Size::Wide.cells().0, h as u16);
        let height = self.needs_height.clone();
        let measure = gpui::canvas(move |bounds, _, _| height.set(bounds.size.height / px(1.)), |_, _, _, _| {}).absolute().inset_0();
        let body = if n == 0 { div().text_size(px(scale::TEXT_MD)).text_color(theme.quiet).child("Nothing else needs you").into_any_element() } else { self.rows("needs", rows, FIT[h - 1], theme, cx) };
        let card = Some(
            card("needs", "Needs you", crate::icons::BELL, size, (n > 0).then(|| if self.edit.is_some() { count(n, theme.wait) } else { needs_count(n, theme) }), theme)
                .relative()
                .when(held, |d| d.min_h(px(self.needs_height.get())))
                // (the pointer resting on it while keys answer still holds it)
                .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                .on_hover(cx.listener(|o, hovered: &bool, _, cx| {
                    o.needs_hovered = *hovered;
                    // (the pointer gone: its height kept a moment more, so the card it went to
                    // doesn't jump up under it)
                    if !*hovered {
                        let until = Instant::now() + HOLD;
                        o.needs_held_until = Some(o.needs_held_until.map_or(until, |was| was.max(until)));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(HOLD).await;
                            this.update(cx, |_, cx| cx.notify()).ok();
                        })
                        .detach();
                    }
                    cx.notify();
                }))
                .child(measure)
                .child(body)
                .into_any_element(),
        )
        .map(|card| (size, card));
        (card, order)
    }

    /// Every agent: its state, what it does now or how far its todo is, going to it. Without
    /// any, no card (the clock's line says so, and how to start one).
    fn agents_widget(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        if !synced(&self.agents) {
            return Drawn::Loading(self.cells("agents"), self.loading("agents", "Agents", crate::icons::WORKSHOP, self.cells("agents"), theme));
        }
        if agents.is_empty() {
            return Drawn::Empty(crate::icons::WORKSHOP, "No agents open".to_owned());
        }
        // (Medium: what each does; Large and Wide, or two agents of one name: its project too)
        let projects = self.size("agents") != Size::Medium;
        let rows: Vec<Row> = by_state(agents)
            .into_iter()
            .map(|a| {
                let todo = self.todo_of(a.id).and_then(|t| todo_line(&t));
                let sub = match a.status {
                    Status::Working | Status::Starting => a.doing.clone().or(todo),
                    Status::Suspended => Some("resting".to_owned()),
                    _ => todo.or_else(|| (a.used > 0).then(|| loom_core::paths::ago((loom_core::state::now()).saturating_sub(a.used)))),
                };
                Row::of_agent(format!("deck-agent-{}", a.id), a, sub, (projects || shares_title(agents, a)).then(|| a.project_name.clone()), theme)
            })
            .collect();
        let n = rows.len();
        // (exactly its size: what doesn't fit is "and N more")
        let size = self.cells("agents");
        Drawn::Card(size, card("agents", "Agents", crate::icons::WORKSHOP, size, Some(count(n, theme.quiet)), theme).child(self.rows("agents", rows, fit(size), theme, cx)).into_any_element())
    }

    /// Today's scheduled prompts, time first; how many come later.
    fn today(&self, theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        if !synced(&self.schedules) {
            return Drawn::Loading(self.cells("today"), self.loading("today", "Today", crate::icons::CLOCK, self.cells("today"), theme));
        }
        let now = loom_core::schedule::now();
        let schedules: Vec<Value> = self.schedules.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let (mut today, later): (Vec<&Value>, Vec<&Value>) = schedules.iter().partition(|s| s["paused"] != true && Schedule::from_item(s).is_some_and(|s| loom_core::schedule::due_today(&s, &now)));
        today.sort_by_key(|s| loom_core::api::seconds(&s["next"]).unwrap_or(i64::MAX));
        let rows: Vec<Row> = today
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let at = when(&s["next"]).unwrap_or_else(|| "today".to_owned());
                Row::new(SharedString::from(format!("deck-today-{i}")), theme.accent, at, Some(super::one_paragraph(s["prompt"].as_str().unwrap_or_default())), s["title"].as_str().map(str::to_owned), None)
            })
            .collect();
        if rows.is_empty() {
            return Drawn::Empty(crate::icons::CLOCK, if later.is_empty() { "No prompts scheduled".to_owned() } else { format!("Nothing scheduled for today, {} later", later.len()) });
        }
        let size = self.cells("today");
        let rows = self.rows("today", rows, if later.is_empty() { fit(size) } else { fit(size) - 1 }, theme, cx);
        let later = (!later.is_empty()).then(|| div().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(format!("{} more scheduled later", later.len())));
        Drawn::Card(size, card("today", "Today", crate::icons::CLOCK, size, None, theme).child(rows).children(later).into_any_element())
    }

    /// The jobs: those running with how long, then the last finished ones.
    fn jobs_widget(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        if !synced(&self.jobs) {
            return Drawn::Loading(self.cells("jobs"), self.loading("jobs", "Jobs", crate::icons::JOBS, self.cells("jobs"), theme));
        }
        let mut jobs: Vec<Value> = self.jobs.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let running = |j: &Value| j["status"] != "exited";
        let ended = |j: &Value| loom_core::api::seconds(&j["ended"]).unwrap_or(0);
        jobs.sort_by_key(|j| (!running(j), std::cmp::Reverse(ended(j))));
        let now = loom_core::state::now() as i64;
        let n = jobs.iter().filter(|j| running(j)).count();
        let rows: Vec<Row> = jobs
            .iter()
            .map(|j| {
                let (color, aside) = match (j["status"].as_str(), j["exit_code"].as_i64()) {
                    (Some("exited"), code) => (if code == Some(0) { theme.ok } else { theme.err }, format!("{} {}", if code == Some(0) { "done" } else { "failed" }, loom_core::paths::ago(now.saturating_sub(ended(j)).max(0) as u64))),
                    _ => (theme.accent, loom_core::api::seconds(&j["started"]).map(|s| format!("running {}", ago_short(now - s))).unwrap_or_else(|| "running".to_owned())),
                };
                let by = j["agent"].as_str().and_then(|a| a.parse::<u32>().ok()).filter(|a| agents.iter().any(|s| s.id == *a));
                let name = j["name"].as_str().filter(|n| !n.is_empty()).or(j["command"].as_str()).unwrap_or("job").to_owned();
                Row::new(SharedString::from(format!("deck-job-{}", j["id"].as_str().unwrap_or_default())), color, name, None, Some(aside), by)
            })
            .collect();
        if rows.is_empty() {
            return Drawn::Empty(crate::icons::JOBS, "No jobs".to_owned());
        }
        let size = self.size("jobs");
        let cells = size.cells();
        if size == Size::Small {
            // (how many run, big; under it, how many failed, else how many are done)
            let failed = jobs.iter().filter(|j| !running(j) && j["exit_code"].as_i64() != Some(0)).count();
            let (line, color) = if failed > 0 { (format!("{failed} failed"), theme.err) } else { (format!("{} done", jobs.len() - n), theme.quiet) };
            let label = format!("Jobs: {n} running, {line}");
            return Drawn::Card(cells, card("jobs", "Jobs", crate::icons::JOBS, cells, None, theme).aria_label(label).child(figure(n.to_string(), "running", theme)).child(small_line(line, color)).into_any_element());
        }
        Drawn::Card(cells, card("jobs", "Jobs", crate::icons::JOBS, cells, (n > 0).then(|| said(format!("{n} running"), theme.accent)), theme).child(self.rows("jobs", rows, fit(cells), theme, cx)).into_any_element())
    }

    /// What got done since midnight (`digest`): turns, files, commits and todo steps, big.
    fn done_today(&self, theme: &Theme) -> Drawn {
        let size = self.cells("done");
        let Some(done) = &self.done else { return Drawn::Loading(size, self.loading("done", "Done today", crate::icons::CIRCLE_CHECK, size, theme)) };
        let Some((turns, files, commits, steps)) = day_done(done.as_array().map(Vec::as_slice).unwrap_or_default()) else {
            return Drawn::Empty(crate::icons::CIRCLE_CHECK, "Nothing done yet today".to_owned());
        };
        let kind = self.size("done");
        let stats = [(turns, "turn", "turns"), (files, "file changed", "files changed"), (commits, "commit", "commits"), (steps.len(), "step done", "steps done")];
        if kind == Size::Small {
            // (one figure: the commits, else the turns)
            let (n, one, many) = if commits > 0 { stats[2] } else { stats[0] };
            return Drawn::Card(size, card("done", "Done today", crate::icons::CIRCLE_CHECK, size, None, theme).aria_label(format!("Done today: {n} {}", word(n, one, many))).child(figure(n.to_string(), word(n, one, many), theme)).into_any_element());
        }
        let stat = |(n, one, many): (usize, &str, &str)| div().flex().flex_col().child(div().text_size(px(scale::TEXT_BIG)).font(fonts::digits(FontWeight::LIGHT)).child(n.to_string())).child(div().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(word(n, one, many).to_owned()));
        // Large: the last steps done, newest first; else the last one.
        let last: Vec<&String> = steps.iter().rev().take(if kind == Size::Large { 6 } else { 1 }).collect();
        // (what the figures say, for a screen reader)
        let did = stats.iter().filter(|(n, ..)| *n > 0).map(|(n, one, many)| format!("{n} {}", word(*n, one, many))).collect::<Vec<_>>().join(", ");
        let label = format!("Done today: {did}{}", last.iter().enumerate().map(|(i, s)| format!("{}{s}", if i == 0 { ". Last done: " } else { "; " })).collect::<String>());
        let body = div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(scale::SPACE_SM))
            // (only what was done: no row of big zeros)
            .child(div().flex().flex_wrap().gap_x(px(22.)).children(stats.into_iter().filter(|(n, ..)| *n > 0).map(stat)))
            .when(kind != Size::Large, |d| d.children(last.first().map(|last| small_line(format!("Last done: {last}"), theme.quiet))))
            .when(kind == Size::Large && !last.is_empty(), |d| d.child(div().flex().flex_col().gap(px(2.)).child(small_line("Last done".to_owned(), theme.quiet)).children(last.iter().map(|s| div().flex().items_center().gap(px(6.)).min_w_0().child(crate::icons::icon(crate::icons::CIRCLE_CHECK, theme.ok, scale::ICON_SM)).child(div().min_w_0().truncate().text_size(px(scale::TEXT_MD)).child((*s).clone()))))));
        Drawn::Card(size, card("done", "Done today", crate::icons::CIRCLE_CHECK, size, None, theme).aria_label(label).child(body).into_any_element())
    }

    /// The last 7 days' tokens as bars, today's at the right.
    fn tokens_widget(&self, theme: &Theme) -> Drawn {
        let size = self.cells("tokens");
        let Some(days) = &self.days else { return Drawn::Loading(size, self.loading("tokens", "Tokens, last 7 days", crate::icons::CHART, size, theme)) };
        let week: Vec<(String, u64)> = days.iter().take(7).rev().map(|d| (d["day"].as_str().unwrap_or_default().to_owned(), day_tokens(d))).collect();
        let most = week.iter().map(|(_, n)| *n).max().unwrap_or(0);
        let today = week.last().map_or(0, |(_, n)| *n);
        if most == 0 {
            return Drawn::Empty(crate::icons::CHART, "No tokens used this week".to_owned());
        }
        let kind = self.size("tokens");
        if kind == Size::Small {
            return Drawn::Card(size, card("tokens", "Tokens, last 7 days", crate::icons::CHART, size, None, theme).aria_label(format!("Tokens today: {}", tokens(today))).child(figure(tokens(today), "today", theme)).into_any_element());
        }
        // (Wide: each day's tokens under its bar)
        let values = kind == Size::Wide;
        let last = week.len().saturating_sub(1);
        let label = format!("Tokens, last 7 days: {}", week.iter().map(|(day, n)| format!("{} {}", weekday_of(day), tokens(*n))).collect::<Vec<_>>().join(", "));
        let body = div()
                .flex_1()
                .flex()
                .items_end()
                .gap(px(10.))
                .children(week.into_iter().enumerate().map(|(i, (day, n))| {
                    let weekday = weekday_of(&day);
                    div()
                        .flex_1()
                        .h_full()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .items_center()
                        .gap(px(4.))
                        .child(div().w_full().max_w(px(28.)).rounded(px(scale::RADIUS_XS)).bg(if i == last { theme.accent } else { theme.fg.opacity(0.16) }).h(px((n as f32 / most as f32 * 62.).max(2.))))
                        .when(values, |d| d.child(div().text_size(px(scale::TEXT_XS)).font(fonts::digits(FontWeight::NORMAL)).child(tokens(n))))
                        .child(div().text_size(px(scale::TEXT_XS)).text_color(theme.quiet).child(weekday))
                }));
        Drawn::Card(
            size,
            card("tokens", "Tokens, last 7 days", crate::icons::CHART, size, Some(div().text_size(px(scale::TEXT_SM)).font(fonts::digits(FontWeight::NORMAL)).text_color(theme.quiet).child(format!("today {}", tokens(today))).into_any_element()), theme)
                .aria_label(label)
                .child(body)
                .into_any_element(),
        )
    }

    /// The repos with something to say: branch, changes, commits not pushed.
    fn repos(&self, theme: &Theme) -> Drawn {
        if !synced(&self.projects) || !self.branches.known() {
            return Drawn::Loading(self.cells("repos"), self.loading("repos", "Repos", crate::icons::GRAPH, self.cells("repos"), theme));
        }
        let rows = self.branches.rows(theme);
        if rows.is_empty() {
            return Drawn::Empty(crate::icons::GRAPH, "Every repo is clean".to_owned());
        }
        let size = self.cells("repos");
        Drawn::Card(size, card("repos", "Repos", crate::icons::GRAPH, size, None, theme).child(div().flex_1().flex().flex_col().gap(px(4.)).children(capped(rows, fit(size), theme))).into_any_element())
    }

    /// The files each agent edited lately, newest first.
    fn who(&self, theme: &Theme) -> Drawn {
        if self.edits.is_null() {
            return Drawn::Loading(self.cells("who"), self.loading("who", "Who's on what", crate::icons::CHANGES, self.cells("who"), theme));
        }
        let mut edits: Vec<&Value> = self.edits["projects"].as_array().into_iter().flatten().flat_map(|p| p["edits"].as_array().into_iter().flatten()).collect();
        edits.sort_by_key(|e| e["minutes"].as_u64().unwrap_or(u64::MAX));
        let rows: Vec<AnyElement> = edits
            .iter()
            .map(|e| {
                div()
                    .flex()
                    .gap(px(8.))
                    .min_w_0()
                    .text_size(px(scale::TEXT_MD))
                    .child(div().flex_shrink_0().max_w(px(160.)).truncate().font_weight(FontWeight::MEDIUM).child(e["title"].as_str().unwrap_or_default().to_owned()))
                    .child(div().flex_1().min_w_0().truncate().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(e["file"].as_str().unwrap_or_default().to_owned()))
                    .child(div().flex_shrink_0().text_size(px(scale::TEXT_SM)).font(fonts::digits(FontWeight::NORMAL)).text_color(theme.quiet).child(loom_core::paths::ago(e["minutes"].as_u64().unwrap_or(0) * 60)))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            return Drawn::Empty(crate::icons::CHANGES, "No files edited lately".to_owned());
        }
        let size = self.cells("who");
        Drawn::Card(size, card("who", "Who's on what", crate::icons::CHANGES, size, None, theme).child(div().flex_1().flex().flex_col().gap(px(4.)).children(capped(rows, fit(size), theme))).into_any_element())
    }

    /// The agents' own cards (`loom_widget`): a big value, a bar, a few lines; whose, at the
    /// top right, going to it. Medium when it has lines, Small without, unless the user sized them.
    fn agent_cards(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Vec<Drawn> {
        let mut cards: Vec<Value> = self.widgets.as_ref().map(|f| f.items().iter().filter(|w| agents.iter().any(|a| w["agent"].as_str() == Some(a.id.to_string().as_str()))).cloned().collect()).unwrap_or_default();
        if cards.is_empty() {
            return vec![Drawn::Empty(crate::icons::WIDGETS, "Agents can pin cards here".to_owned())];
        }
        let lines = |w: &Value| w["lines"].as_array().map_or(0, Vec::len);
        // (wide ones first: the narrow ones then pair up)
        cards.sort_by_key(|w| lines(w) == 0);
        cards
            .iter()
            .filter_map(|w| {
                let agent = agents.iter().find(|a| w["agent"].as_str() == Some(a.id.to_string().as_str()))?;
                let id = agent.id;
                let title = w["title"].as_str().unwrap_or_default();
                let kind = self.chosen("cards").unwrap_or(if lines(w) > 0 { Size::Medium } else { Size::Small });
                let size = kind.cells();
                let whose = div().max_w(px(140.)).truncate().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(agent.title.clone()).into_any_element();
                let key = SharedString::from(format!("agent-{}", w["id"].as_str().unwrap_or_default()));
                let card = card(&key, title, crate::icons::WIDGETS, size, Some(whose), theme);
                // (editing Home: a picture of it, nothing to press)
                let card = if self.edit.is_some() {
                    card
                } else {
                    let handle = self.handle(&key, true, cx);
                    loom_ui::focus::ring(card, theme)
                        .track_focus(&handle)
                        .role(Role::Button)
                        .aria_label(format!("{title}, from {}: go to it", agent.title))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.hover()))
                        .on_click(cx.listener(move |o, _, _, cx| {
                            if !o.settle.borrow().moving(Instant::now()) {
                                cx.emit(Open(id));
                            }
                        }))
                };
                let card = card
                    .when_some(w["value"].as_str(), |d, v| d.child(div().text_size(px(scale::TEXT_BIG)).line_height(px(32.)).font_weight(FontWeight::LIGHT).truncate().child(v.to_owned())))
                    .when_some(w["progress"].as_f64(), |d, p| d.child(bar(p as f32, theme.accent, theme)))
                    .children(w["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).take(card_lines(kind, w["value"].is_string())).map(|l| div().truncate().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(l.to_owned())));
                Some(Drawn::Card(size, card.into_any_element()))
            })
            .collect()
    }

    /// Claude Code's own sessions, outside loom (its background ones, those in a terminal), read
    /// only: each one's state, name and folder. Nothing under the deck when its CLI can't list
    /// them (or before it was asked).
    fn outside(&self, theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        let Some(all) = self.outside.as_ref() else { return Drawn::Empty(crate::icons::OUTSIDE, "This Claude Code can't list its sessions".to_owned()) };
        // (one loom resumed is loom's)
        let ours: Vec<String> = self.overview.as_ref().map(|f| f.items().iter().filter_map(|c| c["session"].as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let now = loom_core::state::now() as i64;
        let rows: Vec<Row> = all
            .iter()
            .filter(|s| !ours.iter().any(|o| s["session"].as_str() == Some(o.as_str())) && active_lately(s, now))
            .map(|s| {
                let state = s["state"].as_str().unwrap_or_default();
                let color = match state {
                    "working" | "running" => theme.accent,
                    "blocked" | "waiting" => theme.wait,
                    "failed" | "error" => theme.err,
                    _ => theme.quiet,
                };
                let folder = s["cwd"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_owned();
                let name = s["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Unnamed session").to_owned();
                let sub = [Some(state.to_owned()), (!folder.is_empty()).then_some(folder)].into_iter().flatten().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
                let started = s["started"].as_i64().map(|at| loom_core::paths::ago(now.saturating_sub(at).max(0) as u64));
                Row::new(SharedString::from(format!("deck-outside-{}", s["id"].as_str().unwrap_or_default())), color, name, Some(sub).filter(|s| !s.is_empty()), started, None)
            })
            .collect();
        let n = rows.len();
        if n == 0 {
            return Drawn::Empty(crate::icons::OUTSIDE, "No Claude Code sessions outside loom".to_owned());
        }
        let size = self.size("outside");
        let cells = size.cells();
        if size == Size::Small {
            // (a working one's dot is the accent)
            let working = rows.iter().filter(|r| r.dot == theme.accent).count();
            let line = (working > 0).then(|| format!("{working} working"));
            let label = [Some(format!("Outside loom: {n} {}", word(n, "session", "sessions"))), line.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
            return Drawn::Card(cells, card("outside", "Outside loom", crate::icons::OUTSIDE, cells, None, theme).aria_label(label).child(figure(n.to_string(), word(n, "session", "sessions"), theme)).children(line.map(|l| small_line(l, theme.accent))).into_any_element());
        }
        Drawn::Card(cells, card("outside", "Outside loom", crate::icons::OUTSIDE, cells, Some(count(n, theme.quiet)), theme).child(self.rows("outside", rows, fit(cells), theme, cx)).into_any_element())
    }

    /// The user's own cards (commands in Settings, run by loomd): a big value and a few lines.
    /// Medium when it has lines, Small without, unless the user sized them. A failed one says
    /// why in the error colour, a dot in its header, and has Retry (its command run again now).
    fn yours(&self, theme: &Theme) -> Vec<Drawn> {
        let cards: Vec<Value> = self.widgets.as_ref().map(|f| f.items().iter().filter(|w| w["yours"] == true).cloned().collect()).unwrap_or_default();
        if cards.is_empty() {
            return vec![Drawn::Empty(crate::icons::WIDGETS, "Your commands show here: add one in Settings".to_owned())];
        }
        cards
            .iter()
            .map(|w| {
                let title = w["title"].as_str().unwrap_or_default();
                let lines: Vec<String> = w["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                let kind = self.chosen("yours").unwrap_or(if lines.is_empty() { Size::Small } else { Size::Medium });
                let size = kind.cells();
                let card = card(&format!("yours-{title}"), title, crate::icons::WIDGETS, size, (w["failed"] == true).then(|| dot(theme.err)), theme);
                if w["failed"] == true {
                    // (loomd's first line says how it ended, the rest its last words)
                    let why = couldnt_run(lines.first().map(String::as_str));
                    let said: Vec<String> = lines.into_iter().skip(1).take(card_lines(kind, true) - 1).collect();
                    let title_ = title.to_owned();
                    let retry = loom_ui::button::small(SharedString::from(format!("deck-retry-{title}")), "Retry", theme, move |_, _| {
                        conn::command("loom window", "run_widget", json!({ "title": title_ }));
                    })
                    .aria_label(format!("Run {title} again"));
                    let label = [title.to_owned(), why.clone()].into_iter().chain(said.iter().cloned()).collect::<Vec<_>>().join(", ");
                    let body = div().flex().flex_col().gap(px(2.)).child(small_line(why, theme.err)).children(said.into_iter().map(|l| small_line(l, theme.quiet)));
                    return Drawn::Card(size, card.aria_label(label).child(body).when(self.edit.is_none(), |d| d.child(div().flex().child(retry))).into_any_element());
                }
                let label = [Some(title.to_owned()), w["value"].as_str().map(str::to_owned)].into_iter().flatten().chain(lines.iter().cloned()).collect::<Vec<_>>().join(", ");
                let card = card
                    .aria_label(label)
                    .when_some(w["value"].as_str(), |d, v| d.child(div().text_size(px(scale::TEXT_BIG)).line_height(px(32.)).font_weight(FontWeight::LIGHT).truncate().child(v.to_owned())))
                    .children(lines.into_iter().take(card_lines(kind, w["value"].is_string())).map(|l| div().truncate().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(l)))
                    .into_any_element();
                Drawn::Card(size, card)
            })
            .collect()
    }

    /// While you were away (until dismissed): the projects' commits and each agent that did
    /// something, in a line (what it did, its project at the right); Dismiss in its header (its
    /// one Tab stop). Nothing under the deck without it: it comes after an absence only.
    fn digest_widget(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        use crate::digest::{Tone, agent_lines, away_for, commits_line};
        let size = self.cells("digest");
        let Some((away, projects)) = self.digest.read(cx).shown.clone() else { return Drawn::Empty(crate::icons::HISTORY, "Nothing new while you were away".to_owned()) };
        let mut rows = Vec::new();
        for (i, p) in projects.iter().enumerate() {
            let id = p["project"].as_str().unwrap_or_default();
            let name = agents.iter().find(|a| a.project.to_string_lossy() == id).map_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned(), |a| a.project_name.clone());
            if let Some(line) = commits_line(p) {
                rows.push(Row::new(SharedString::from(format!("deck-digest-{i}")), theme.ok, name.clone(), Some(line), None, None));
            }
            for (j, a) in p["agents"].as_array().into_iter().flatten().enumerate() {
                let lines = agent_lines(a);
                let has = |tone: Tone| lines.iter().any(|(_, t)| *t == tone);
                let color = if has(Tone::Failed) { theme.err } else if has(Tone::Waiting) { theme.wait } else { theme.accent };
                let did = lines.into_iter().map(|(line, _)| line).collect::<Vec<_>>().join(" · ");
                rows.push(Row::new(SharedString::from(format!("deck-digest-{i}-{j}")), color, a["title"].as_str().unwrap_or_default().to_owned(), Some(did).filter(|d| !d.is_empty()), Some(name.clone()), None));
            }
        }
        let digest = self.digest.downgrade();
        let dismiss = loom_ui::button::small("deck-digest-dismiss", "Dismiss", theme, move |_, cx| {
            digest.update(cx, |d, cx| d.dismiss(cx)).ok();
        })
        .aria_label("Dismiss what happened while you were away")
        // (no taller than the header's line)
        .py(px(0.))
        .line_height(px(16.))
        .into_any_element();
        let title = format!("While you were away ({})", away_for(away));
        Drawn::Card(size, card("digest", &title, crate::icons::HISTORY, size, self.edit.is_none().then_some(dismiss), theme).child(self.rows("digest", rows, fit(size), theme, cx)).into_any_element())
    }

    /// The todo of the agent working, else the one last used, that keeps one: how far it is (a
    /// bar, "4 of 9"), the agent and what it does now, going to it; Large, the steps to come.
    fn todo_widget(&self, agents: &[SideAgent], theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        let size = self.size("todo");
        let cells = size.cells();
        if !synced(&self.agents) {
            return Drawn::Loading(cells, self.loading("todo", "Todo", crate::icons::TODO, cells, theme));
        }
        let Some((agent, todo)) = by_state(agents).into_iter().find_map(|a| Some((a, self.todo_of(a.id).filter(|t| loom_core::todo::progress(t).1 > 0)?))) else {
            return Drawn::Empty(crate::icons::TODO, "No agent keeps a todo".to_owned());
        };
        let (done, all) = loom_core::todo::progress(&todo);
        let steps = todo["steps"].as_array().cloned().unwrap_or_default();
        let current = steps.iter().position(|s| s["status"] == "doing");
        let text = |key: &str| todo[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let now = text("now").or_else(|| current.and_then(|i| steps[i]["title"].as_str().map(str::to_owned))).or_else(|| text("goal"));
        let mut rows = vec![Row::of_agent(format!("deck-todo-{}", agent.id), agent, now, None, theme)];
        if size == Size::Large {
            // (the steps not finished, and the one being done)
            let open = |(i, s): &(usize, &Value)| Some(*i) == current || !matches!(s["status"].as_str(), Some("done" | "skipped"));
            rows.extend(steps.iter().enumerate().filter(open).map(|(i, s)| {
                let (icon, color) = crate::widgets::step_mark(s["status"].as_str().unwrap_or("todo"), theme);
                let mark = Some(crate::icons::icon(icon, color, scale::MARK).into_any_element());
                Row { mark, ..Row::new(SharedString::from(format!("deck-todo-step-{i}")), color, format!("{}.", i + 1), s["title"].as_str().map(str::to_owned), None, None) }
            }));
        }
        let share = if all == 0 { 0. } else { done as f32 / all as f32 };
        let body = div().flex_1().flex().flex_col().gap(px(scale::SPACE_SM)).child(bar(share, theme.ok, theme)).child(self.rows("todo", rows, fit(cells) - 1, theme, cx));
        Drawn::Card(cells, card("todo", "Todo", crate::icons::TODO, cells, Some(said(format!("{done} of {all}"), theme.quiet)), theme).aria_label(format!("Todo of {}: {done} of {all} done", agent.title)).child(body).into_any_element())
    }

    /// The decisions agents kept with the user, every project's: those to confirm first, then
    /// the newest; what, why, the project at the right (confirmed in the Widgets panel).
    fn decisions_widget(&self, theme: &Theme, cx: &mut Context<Self>) -> Drawn {
        let cells = self.cells("decisions");
        if !synced(&self.decisions) {
            return Drawn::Loading(cells, self.loading("decisions", "Decisions", crate::icons::SCRIBE, cells, theme));
        }
        let mut all: Vec<Value> = self.decisions.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        if all.is_empty() {
            return Drawn::Empty(crate::icons::SCRIBE, "No decisions kept yet".to_owned());
        }
        // (newest first, as loomd gives them; those to confirm before the rest)
        all.sort_by_key(|d| d["state"] == "confirmed");
        let proposed = all.iter().filter(|d| d["state"] != "confirmed").count();
        // (Large: each one's project at the right)
        let projects = cells == Size::Large.cells();
        let rows: Vec<Row> = all
            .iter()
            .map(|d| {
                let open = d["state"] != "confirmed";
                let text = |key: &str| d[key].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
                let (what, why, project) = (text("what").unwrap_or_default(), text("why"), text("project_name"));
                let said = [Some(format!("{}: {what}", if open { "To confirm" } else { "Decision" })), why.clone().map(|w| format!("because {w}")), project.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
                let mut row = Row::new(SharedString::from(format!("deck-decision-{}", d["id"].as_str().unwrap_or_default())), if open { theme.wait } else { theme.ok }, what, why, project.filter(|_| projects), None);
                row.said = Some(said);
                row
            })
            .collect();
        Drawn::Card(cells, card("decisions", "Decisions", crate::icons::SCRIBE, cells, (proposed > 0).then(|| said(format!("{proposed} to confirm"), theme.wait)), theme).child(self.rows("decisions", rows, fit(cells), theme, cx)).into_any_element())
    }

    /// The deck, `cols` columns, in the user's order (Settings, or Arrange… below it), the
    /// widgets they hid left out, each card in its place on the grid (`grid::place`); `left_off`
    /// (Where you left off) the full width under Needs you, not while editing.
    pub(super) fn deck(&self, agents: &[SideAgent], cols: u16, left_off: Option<AnyElement>, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let moves: Vec<Value> = self.moves.as_ref().map(|f| f.items().iter().rev().filter(|m| m["done"] != true).cloned().collect()).unwrap_or_default();
        let (order, hidden) = self.deck_settings();
        let mut drawn: Vec<(&'static str, Drawn)> = Vec::new();
        let mut needs = Vec::new();
        let mut clock = None;
        for (key, hidden) in loom_core::settings::deck(&order, &hidden) {
            if hidden {
                continue;
            }
            let mut add = |d: Drawn| drawn.push((key, d));
            match key {
                "clock" => {
                    clock = Some(drawn.len());
                    drawn.push((key, Drawn::Card(Size::Wide.cells(), self.clock(agents, moves.len(), theme))));
                }
                "limits" => add(self.limits(theme)),
                "needs" => {
                    let card;
                    (card, needs) = self.needs(agents, &moves, theme, cx);
                    if let Some((size, card)) = card {
                        add(Drawn::Card(size, card));
                    }
                }
                "agents" => add(self.agents_widget(agents, theme, cx)),
                "today" => add(self.today(theme, cx)),
                "jobs" => add(self.jobs_widget(agents, theme, cx)),
                "done" => add(self.done_today(theme)),
                "tokens" => add(self.tokens_widget(theme)),
                "repos" => add(self.repos(theme)),
                "who" => add(self.who(theme)),
                "outside" => add(self.outside(theme, cx)),
                "yours" => self.yours(theme).into_iter().for_each(add),
                "cards" => self.agent_cards(agents, theme, cx).into_iter().for_each(add),
                "digest" => add(self.digest_widget(agents, theme, cx)),
                "todo" => add(self.todo_widget(agents, theme, cx)),
                "decisions" => add(self.decisions_widget(theme, cx)),
                _ => {}
            }
        }
        // Home just shown with some still loading, or its width not measured yet: the clock
        // alone (it spans every column) until all is known or `LATE`, so the deck lays out once,
        // not as each answer comes (or in four columns, then two).
        let late = self.shown_at.is_none_or(|at| at.elapsed() >= LATE);
        if self.width.get() <= 0. || !late && drawn.iter().any(|(_, d)| matches!(d, Drawn::Loading(..))) {
            self.needs_order.borrow_mut().clear();
            drawn = clock.map(|at| drawn.swap_remove(at)).into_iter().collect();
        } else if *self.needs_order.borrow() != needs {
            // Needs you's rows moved (one came, went or changed places): what is now under the
            // pointer, or has the keyboard, waits the settle delay before it takes an answer.
            self.needs_order.replace(needs);
            self.settle.borrow_mut().moved(Instant::now());
            self.notify_settled(cx);
        }
        if self.edit.is_some() {
            return self.edit_deck(drawn, cols, theme, cx);
        }
        let mut cards: Vec<(&'static str, (u16, u16), AnyElement)> = Vec::new();
        for (key, d) in drawn {
            match d {
                Drawn::Card(size, card) | Drawn::Loading(size, card) => cards.push((key, size, card)),
                Drawn::Empty(..) => {}
            }
        }
        if let Some(left_off) = left_off {
            // (first of the rest: `place` puts it right under Needs you, wherever that is in the order)
            cards.insert(0, ("leftoff", Size::Wide.cells(), left_off));
        }
        let cells = grid::place(&cards.iter().map(|(key, size, _)| (*key, *size)).collect::<Vec<_>>(), cols);
        // The cards moved (one folded, grew or came): what is now under the pointer waits the
        // settle delay before a click takes it, a row going to an agent as Allow.
        let layout: Vec<(&'static str, grid::Cell)> = cards.iter().map(|(key, ..)| *key).zip(cells.iter().copied()).collect();
        let was = self.layout.replace(layout.clone());
        if !was.is_empty() && was != layout {
            self.settle.borrow_mut().moved(Instant::now());
            self.notify_settled(cx);
        }
        cards.into_iter().zip(cells).map(|((.., card), at)| cell(at).child(card).into_any_element()).collect()
    }

    /// The size the user gave widget `key` (Settings, or Arrange…), if it can take it.
    fn chosen(&self, key: &str) -> Option<Size> {
        if let Some(edit) = &self.edit {
            return grid::chosen(key, edit.sizes.get(key).and_then(Value::as_str));
        }
        let saved = self.settings.as_ref().and_then(|f| f.items().first().and_then(|i| i["deck_sizes"][key].as_str().map(str::to_owned)));
        grid::chosen(key, saved.as_deref())
    }

    /// Widget `key`'s size: the user's for it, else its own.
    fn size(&self, key: &str) -> Size {
        self.chosen(key).unwrap_or_else(|| grid::size(key, None))
    }

    /// Widget `key`'s (columns, rows).
    fn cells(&self, key: &str) -> (u16, u16) {
        self.size(key).cells()
    }

    /// Whether widget `key` is on Home (not hidden).
    pub(super) fn on_deck(&self, key: &str) -> bool {
        let (order, hidden) = self.deck_settings();
        loom_core::settings::deck(&order, &hidden).iter().any(|(k, hidden)| *k == key && !hidden)
    }

    /// The deck's order and the widgets hidden, as loomd's settings say.
    fn deck_settings(&self) -> (Vec<String>, Vec<String>) {
        // (while editing, as the user is making it)
        if let Some(edit) = &self.edit {
            return (edit.order.clone(), edit.hidden.clone());
        }
        let item = self.settings.as_ref().and_then(|f| f.items().first().cloned()).unwrap_or_default();
        let strings = |key: &str| item[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
        (strings("deck_order"), strings("deck_hidden"))
    }

    /// The sizes the user gave the deck's widgets, as loomd's settings say.
    fn deck_sizes(&self) -> Value {
        self.settings.as_ref().and_then(|f| f.items().first().map(|i| i["deck_sizes"].clone())).unwrap_or_default()
    }

    /// Under the deck: Edit Home (none while editing: the bar above the deck has Done).
    pub(super) fn arrange(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.edit.is_some() {
            return None;
        }
        let this = cx.entity().downgrade();
        let edit = move |window: &mut gpui::Window, cx: &mut gpui::App| {
            this.update(cx, |o, cx| o.start_editing(window, cx)).ok();
        };
        Some(div().flex().justify_center().child(loom_ui::button::small("deck-arrange", "Edit Home", theme, edit).aria_label("Edit Home: move, size, add or remove its widgets")).into_any_element())
    }
}

/// Each of Home's widgets in order, a row with its name, its size (a click: the next it can
/// take) and Earlier, Later and Hide (or Show), saved at once (Home's Arrange… and Settings show
/// the same list). `sizes`: the setting's (`deck_sizes`).
pub(crate) fn arrange_rows(order: &[String], hidden: &[String], sizes: &Value, theme: &Theme) -> AnyElement {
    let deck = loom_core::settings::deck(order, hidden);
    let last = deck.len().saturating_sub(1);
    let rows = deck
        .iter()
        .enumerate()
        .map(|(i, (key, off))| {
            let name = loom_core::settings::DECK.iter().find(|(k, _)| k == key).map_or(*key, |(_, n)| *n);
            let change = |by: isize, flip: bool| {
                let (order, hidden, key) = (order.to_vec(), hidden.to_vec(), *key);
                move |_: &mut gpui::Window, _: &mut gpui::App| {
                    let (order, hidden) = loom_core::settings::deck_change(&order, &hidden, key, by, flip);
                    loom_core::window::conn::command("loom window", "set_settings", serde_json::json!({ "changes": { "deck_order": order, "deck_hidden": hidden } }));
                }
            };
            let button = |what: &str, label: String, by: isize, flip: bool| loom_ui::button::small(SharedString::from(format!("deck-{what}-{key}")), label, theme, change(by, flip));
            // (Your widgets and the agents' cards, unsized, are Small or Medium by what they hold)
            let saved = grid::chosen(key, sizes[*key].as_str());
            let by_content = saved.is_none() && matches!(*key, "yours" | "cards");
            let now = saved.unwrap_or_else(|| grid::size(key, None));
            let resize = (grid::allowed(key).len() > 1).then(|| {
                let next = if by_content { now } else { grid::next(key, now) };
                let said = if by_content { "Auto" } else { now.name() };
                let mut sizes = sizes.as_object().cloned().unwrap_or_default();
                sizes.insert((*key).to_owned(), Value::from(next.key()));
                loom_ui::button::small(SharedString::from(format!("deck-size-{key}")), said, theme, move |_, _| {
                    loom_core::window::conn::command("loom window", "set_settings", serde_json::json!({ "changes": { "deck_sizes": sizes } }));
                })
                .aria_label(format!("Size of {name}: {said}. Change to {}", next.name()))
                // (one width for every size: the buttons beside it stay put)
                .min_w(px(72.))
                .flex()
                .justify_center()
            });
            div()
                .id(SharedString::from(format!("deck-row-{key}")))
                .role(Role::ListItem)
                .aria_label(format!("{name}{}", if *off { ", hidden" } else { "" }))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(4.))
                .child(div().flex_1().min_w_0().truncate().text_color(if *off { theme.quiet } else { theme.fg }).child(if *off { format!("{name} (hidden)") } else { name.to_owned() }))
                .children(resize)
                .when(i > 0, |d| d.child(button("earlier", "Earlier".into(), -1, false).aria_label(format!("Move {name} earlier"))))
                .when(i < last, |d| d.child(button("later", "Later".into(), 1, false).aria_label(format!("Move {name} later"))))
                .child(button("hide", if *off { "Show" } else { "Hide" }.into(), 0, true).aria_label(format!("{} {name}", if *off { "Show" } else { "Hide" })))
        });
    div().id("deck-arrange-list").role(Role::List).aria_label("Home's widgets").flex().flex_col().children(rows).into_any_element()
}

/// How long, shortly: 45s, 12m, 3h 5m.
fn ago_short(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

/// A `YYYY-MM-DD` day's weekday, in two letters ("Mo").
fn weekday_of(day: &str) -> String {
    let at = format!("{day}T12:00:00Z");
    loom_core::api::seconds(&Value::String(at)).map(|t| loom_core::schedule::local(t, "%a").chars().take(2).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_row_holds_what_fits_in_it() {
        // A card holding `rows` one-line rows: its padding, its header line (an icon 16, a 12 px
        // line), the gap under it, each row (18 px line, 2 px above and below) and the 2 px
        // between rows.
        let card = |rows: usize| 2. * scale::SPACE_LG + 20. + scale::SPACE_SM + rows as f32 * 22. + (rows as f32 - 1.) * 2.;
        assert!(card(FIT[0]) <= ROW, "{} > {ROW}", card(FIT[0]));
        assert!(card(FIT[1]) <= 2. * ROW + GAP, "{} > {}", card(FIT[1]), 2. * ROW + GAP);
    }

    #[test]
    fn four_columns_from_a_wide_view_two_below() {
        assert_eq!((columns(FOUR_FROM), columns(FOUR_FROM - 1.), columns(0.)), (4, 2, 2));
    }

    #[test]
    fn a_days_tokens_leave_cache_reads_out() {
        let day = json!({ "rows": [{ "input": 10, "output": 5, "cache_read": 1000, "cache_write": 2 }, { "input": 1 }] });
        assert_eq!(day_tokens(&day), 18);
        assert_eq!((tokens(950), tokens(12_400), tokens(1_250_000)), ("950".to_owned(), "12 k".to_owned(), "1.2 M".to_owned()));
    }

    #[test]
    fn sessions_outside_quiet_for_a_week_are_left_off() {
        let now = 100 * 86_400;
        assert!(active_lately(&json!({ "started": now - 148 * 86_400, "updated": now - 3600 }), now), "busy today, started long ago");
        assert!(!active_lately(&json!({ "started": now - 148 * 86_400, "updated": null }), now), "no file: its start tells");
        assert!(!active_lately(&json!({ "started": now - 9 * 86_400, "updated": now - 8 * 86_400 }), now));
        assert!(active_lately(&json!({}), now), "nothing known: shown");
    }

    #[test]
    fn a_day_with_nothing_done_folds() {
        assert_eq!(day_done(&[]), None);
        let idle = [json!({ "agents": [{ "turns": 0, "files": 0, "done": [] }], "commits": [] })];
        assert_eq!(day_done(&idle), None, "agents with no turns: nothing done");
        let busy = [json!({ "agents": [{ "turns": 2, "files": 3, "done": ["Write the test"] }], "commits": ["abc"] })];
        assert_eq!(day_done(&busy), Some((2, 3, 1, vec!["Write the test".to_owned()])));
    }

    #[test]
    fn arrows_stop_at_a_widgets_ends() {
        assert_eq!((stopped_at(0, -1, 3), stopped_at(0, 1, 3), stopped_at(2, 1, 3), stopped_at(1, -1, 3)), (0, 1, 2, 0));
    }

    #[test]
    fn one_of_a_thing_is_singular() {
        assert_eq!((word(1, "commit", "commits"), word(0, "commit", "commits"), word(2, "commit", "commits")), ("commit", "commits", "commits"));
    }

    #[test]
    fn limits_and_durations_read_as_words() {
        assert_eq!((limit_name("five_hour"), limit_name("seven_day"), limit_name("seven_day_opus")), ("5-hour limit".to_owned(), "Weekly limit".to_owned(), "Weekly opus".to_owned()));
        assert_eq!((ago_short(42), ago_short(600), ago_short(3900)), ("42s".to_owned(), "10m".to_owned(), "1h 5m".to_owned()));
    }
}
