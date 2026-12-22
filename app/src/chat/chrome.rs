//! What frames the conversation: the crew strip, the header, the usage chip, the plan card
//! and the rail of marks left of the column.

use super::*;

impl Chat {
    /// The agent's subagents, above the composer while they run: each one's name, what it
    /// did last and its state, to open (its own conversation) or stop.
    pub(super) fn crew_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let agent = self.agent?;
        let crew: Vec<Value> = self.crew.as_ref()?.items().iter().filter(|c| c["ended"].is_null()).cloned().collect();
        if crew.is_empty() || self.crew_hidden {
            return None;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let this = cx.entity().downgrade();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).child(
                div()
                    .id("crew")
                    .role(A11yRole::List)
                    .aria_label(format!("Subagents, {} running", crew.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pb(px(6.))
                    .children(crew.into_iter().enumerate().map(|(i, c)| {
                        let id = c["id"].as_str().unwrap_or_default().to_owned();
                        let name = c["name"].as_str().unwrap_or("A subagent").to_owned();
                        let (open, stop, this, stop_this) = (id.clone(), id, this.clone(), this.clone());
                        let open_name = name.clone();
                        div()
                            .id(("subagent", i))
                            .role(A11yRole::ListItem)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(8.))
                            .bg(theme.pane)
                            .text_size(px(12.))
                            .child(div().size(px(7.)).rounded_full().flex_shrink_0().bg(if c["state"] == "requires_action" { theme.wait } else { theme.accent }))
                            .child(div().flex_shrink_0().child(name.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_color(theme.quiet).child(c["step"].as_str().unwrap_or_default().to_owned()))
                            // How long it has run (a background one may run long after the turn).
                            .children(loom_core::api::seconds(&c["started"]).map(|at| div().flex_shrink_0().font(loom_ui::fonts::digits(gpui::FontWeight::NORMAL)).text_color(theme.quiet).child(loom_core::window::status::clock(now - at))))
                            .child(loom_ui::button::small(gpui::SharedString::from(format!("open-sub-{i}")), "Open", theme, move |_, cx| {
                                this.update(cx, |_, cx| cx.emit(OpenSubagent(agent, open.clone(), open_name.clone()))).ok();
                            }).aria_label(format!("Open {name}'s conversation")))
                            .child(loom_ui::button::small(gpui::SharedString::from(format!("stop-sub-{i}")), "Stop", theme, move |_, cx| {
                                if stop_this.upgrade().is_some_and(|c| c.read(cx).strips_settled()) {
                                    conn::command("loom window", "stop_subagent", serde_json::json!({ "agent": agent.to_string(), "subagent": stop }));
                                }
                            }).aria_label(format!("Stop {name}")))
                    })),
            ),
        )
    }

    /// What sits over the message box while the agent works: the queued messages, its subagents,
    /// its jobs and its plan (last: it can be long, and asks nothing). At most three tenths of
    /// the chat, scrolling inside: the conversation keeps the rest.
    pub(super) fn strips(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (queue, crew, jobs, plan) = (self.queue_strip(theme, cx), self.crew_strip(theme, cx), self.jobs_strip(theme, cx), self.plan_card(theme));
        if queue.is_none() && crew.is_none() && jobs.is_none() && plan.is_none() {
            return None;
        }
        Some(
            div()
                .relative()
                .flex_shrink_0()
                .max_h(relative(0.3))
                .flex()
                .flex_col()
                .child(div().id("strips").min_h_0().overflow_y_scroll().track_scroll(&self.strips_scroll).child(div().children(queue).children(crew).children(jobs).children(plan)))
                .child(libnevis::scrollbar::vertical("strips-bar", &self.strips_scroll).color(theme.fg)),
        )
    }

    /// What the rows with a button over the message box stand for: the queued messages, the
    /// subagents and the jobs.
    pub(super) fn strip_rows(&self) -> Vec<String> {
        let crew = self.crew.as_ref().map(|c| c.items().iter().filter(|c| c["ended"].is_null() && !self.crew_hidden).map(|c| c["id"].to_string()).collect::<Vec<_>>()).unwrap_or_default();
        self.queued().into_iter().chain(crew).chain(self.own_jobs().iter().map(|j| j["id"].to_string())).collect()
    }

    /// Whether those rows have kept still for the settle delay: until then a click does
    /// nothing, as another row may have come under the pointer.
    pub(super) fn strips_settled(&self) -> bool {
        self.strips.1.is_none_or(|at| at.elapsed() >= crate::pill::SETTLE)
    }

    /// The agent's own jobs still running (loom_run), each with how long it has run and Stop:
    /// what it waits on, in view (the tray shows them too).
    fn own_jobs(&self) -> Vec<Value> {
        let Some(agent) = self.agent else { return Vec::new() };
        self.jobs.as_ref().map(|f| f.items().iter().filter(|j| j["agent"].as_u64() == Some(u64::from(agent)) && j["status"] != "exited").cloned().collect()).unwrap_or_default()
    }

    /// In how many seconds a time its jobs show changes: each second through a job's first
    /// minute, then at its next whole minute (a job running for hours redraws the chat once a
    /// minute, not each second). None when none runs.
    pub(super) fn jobs_tick(&self) -> Option<u64> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        self.own_jobs().iter().filter_map(|j| loom_core::api::seconds(&j["started"])).map(|at| (now - at).max(0)).map(|age| if age < 60 { 1 } else { (60 - age % 60) as u64 }).min()
    }

    pub(super) fn jobs_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let jobs = self.own_jobs();
        if jobs.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).child(
                div()
                    .id("own-jobs")
                    .role(A11yRole::List)
                    .aria_label(format!("Its jobs, {} running", jobs.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pb(px(6.))
                    .children(jobs.into_iter().enumerate().map(|(i, j)| {
                        let id = j["id"].as_str().unwrap_or_default().to_owned();
                        let name = j["name"].as_str().unwrap_or("A job").to_owned();
                        // Behind a lock (a shared build's): not started yet, though it runs.
                        let queued = j["queued"] == true;
                        let this = this.clone();
                        div()
                            .id(("own-job", i))
                            .role(A11yRole::ListItem)
                            .aria_label(format!("Job {name}"))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(8.))
                            .bg(theme.pane)
                            .text_size(px(12.))
                            .child(div().size(px(7.)).rounded_full().flex_shrink_0().bg(if queued { theme.wait } else { theme.accent }))
                            .child(div().flex_shrink_0().font(fonts::font(fonts::MONO, gpui::FontWeight::NORMAL)).child(name.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_color(theme.quiet).child(if queued { loom_core::jobs::QUEUED.to_owned() } else { j["command"].as_str().unwrap_or_default().to_owned() }))
                            .children(loom_core::api::seconds(&j["started"]).map(|at| div().flex_shrink_0().font(loom_ui::fonts::digits(gpui::FontWeight::NORMAL)).text_color(theme.quiet).child(loom_core::window::status::minutes(now - at))))
                            // The tray's own Stop.
                            .child(loom_ui::button::small(gpui::SharedString::from(format!("stop-job-{i}")), "Stop", theme, move |_, cx| {
                                if this.upgrade().is_some_and(|c| c.read(cx).strips_settled()) {
                                    conn::command("loom window", "stop_job", serde_json::json!({ "job": id }));
                                }
                            }).aria_label(format!("Stop the job {name}")))
                    })),
            ),
        )
    }

    /// The agent's context, as a chip: used of its size and how full, warning from 80 % (or
    /// near where it compacts); what fills it, its cost and the account's limits in its tip.
    /// The chat's header: project / where it works › title, and its
    /// context and cost on the right.
    pub(super) fn header(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let me = self.mine(&self.agents)?;
        let (project, place, title) = (me["project"].as_str().unwrap_or_default().to_owned(), me["place"].as_str().unwrap_or_default().to_owned(), me["title"].as_str().unwrap_or_default().to_owned());
        let crumb = if place.is_empty() { project } else { format!("{project} / {place}") };
        // The sidebar's own mark (still: one pulse for an agent is enough), its name spoken.
        let state = loom_core::window::feed::SideAgent::from(&me).map(|a| {
            let name = crate::agents::Mark::of(&a).name();
            div().id("header-state").role(A11yRole::Status).aria_label(name).child(crate::agents::status_mark(&a, theme, true))
        });
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(20.))
                // The file reader's header beside it (files.rs) is 40 px over its line: so is this.
                .h(px(41.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(theme.line)
                .child(div().min_w_0().max_w(relative(0.4)).truncate().text_size(px(13.)).text_color(theme.quiet).child(crumb))
                .child(div().text_size(px(13.)).text_color(theme.quiet).child("›"))
                .children(state)
                .child(div().flex_1().min_w_0().truncate().text_size(px(15.)).font_weight(gpui::FontWeight::MEDIUM).child(title))
                .children(self.usage_chip(theme).map(|c| div().text_size(px(13.)).child(c))),
        )
    }

    pub(super) fn usage_chip(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let me = self.mine(&self.usage)?;
        let (used, size) = (me["used"].as_u64()?, me["size"].as_u64().filter(|s| *s > 0)?);
        let pct = used * 100 / size;
        let near = me["compacts_at"].as_u64().is_some_and(|at| used * 10 >= at * 9);
        let k = |n: u64| match n {
            n if n >= 1_000_000 && n % 1_000_000 == 0 => format!("{}M", n / 1_000_000),
            n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
            n if n >= 10_000 => format!("{}k", n / 1000),
            n => format!("{:.1}k", n as f64 / 1000.0),
        };
        let mut tip = vec![format!("Context: {} of {} tokens ({pct} %)", k(used), k(size))];
        for part in me["parts"].as_array().into_iter().flatten() {
            let tokens = part["tokens"].as_u64().unwrap_or(0);
            tip.push(format!("  {}: {} ({} %)", part["name"].as_str().unwrap_or_default(), k(tokens), tokens * 100 / used.max(1)));
        }
        if let Some(at) = me["compacts_at"].as_u64() {
            tip.push(format!("Compacts at {}", k(at)));
        }
        if let Some(amount) = me["cost"]["amount"].as_f64() {
            tip.push(format!("Cost: {amount:.2} {}", me["cost"]["currency"].as_str().unwrap_or("USD")));
        }
        let account = self.usage.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "account").cloned());
        for w in account.as_ref().and_then(|a| a["windows"].as_array().cloned()).unwrap_or_default() {
            let used = w["utilization"].as_f64().map_or(0.0, loom_core::unattended::percent);
            tip.push(format!("Plan, {}: {used:.0} %", w["kind"].as_str().unwrap_or_default().replace('_', " ")));
        }
        let tip = tip.join("\n");
        let warn = pct >= 80 || near;
        Some(
            div()
                .id("usage")
                .role(A11yRole::Status)
                .map(|d| crate::tips::tip_label(d, tip, None))
                .px(px(8.))
                .rounded(px(10.))
                .bg(theme.fg.opacity(0.06))
                .text_color(if warn { theme.wait } else { theme.quiet })
                .child(format!("{} / {} · {pct} %", k(used), k(size))),
        )
    }

    /// The plan card above the composer, while the plan has steps left.
    pub(super) fn plan_card(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let plan = self.plan.as_ref()?;
        let steps: Vec<(String, String)> = plan.items().iter().map(|s| (s["content"].as_str().unwrap_or_default().to_owned(), s["status"].as_str().unwrap_or_default().to_owned())).collect();
        if steps.is_empty() || steps.iter().all(|(_, status)| status == "completed") {
            return None;
        }
        let done = steps.iter().filter(|(_, s)| s == "completed").count();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(8.)).child(
                div()
                    .id("plan")
                    .role(A11yRole::List)
                    .aria_label(format!("Plan, {done} of {} done", steps.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .child(div().text_color(theme.quiet).child(format!("Plan · {done}/{}", steps.len())))
                    .children(steps.into_iter().enumerate().map(|(i, (step, status))| {
                        let (mark, color) = match status.as_str() {
                            "completed" => (crate::icons::MARK_CHECK, theme.quiet),
                            "in_progress" => (crate::icons::MARK_DOT, theme.accent),
                            _ => (crate::icons::MARK_RING, theme.fg),
                        };
                        div().id(("step", i)).role(A11yRole::ListItem).aria_label(format!("{step}, {status}")).flex().gap(px(8.)).text_color(color)
                            // (its mark at the middle of its first line)
                            .child(div().flex_shrink_0().h(px(20.)).flex().items_center().child(crate::icons::icon(mark, color, 10.)))
                            .child(div().flex_1().min_w_0().child(step))
                    })),
            ),
        )
    }
}

/// A mark on the rail, at the first row of a message: the sidebar's shape for the same thing.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mark {
    /// One of the user's messages: a dot.
    Turn,
    /// A permission asked: a diamond.
    Allow,
    /// A question asked: a question mark.
    Ask,
    /// A tool call that failed: a cross.
    Failed,
}

/// Where a mark sits from its row's top: the middle of the first line.
pub(super) const MARK_Y: f32 = 22.;

/// One row's piece of the rail, left of the column: the line through it (from the mark on the
/// `first` turn's row; to the end of the content on the last row, where `working` adds a
/// ring), and the row's mark. Each row draws its own, so the virtual list needs no
/// positions of rows off screen; `below` (the row's bottom padding) is covered too, so the
/// pieces join. Decorative to a screen reader: every jump is a key too (Ctrl+↑/↓, F8).
#[allow(clippy::too_many_arguments)]
pub(super) fn rail(ix: usize, msg: usize, mark: Option<Mark>, first: bool, working: Option<bool>, below: f32, label: &str, reduce: bool, act: &render::Do) -> gpui::AnyElement {
    const WIDTH: f32 = 24.;
    let theme = render::theme();
    let line_top = if first { MARK_Y } else { 0. };
    // The last row: the line stops at the content's end (at the ring's middle while working).
    let line_bottom = match working {
        Some(true) => below - 5.,
        Some(false) => below,
        None => 0.,
    };
    let mut rail = div()
        .absolute()
        .top_0()
        .bottom(px(-below))
        // 14 px left of the text, in the column's gutter (CHAT_PADDING's 28).
        .left(px(-15. - WIDTH / 2.))
        .w(px(WIDTH))
        .child(div().absolute().top(px(line_top)).bottom(px(line_bottom.max(0.))).left(px(WIDTH / 2. - 1.)).w(px(2.)).bg(theme.accent.opacity(0.24)));
    if working == Some(true) {
        let ring = loom_ui::motion::breathing(crate::icons::MARK_RING, theme.accent, 10., reduce);
        rail = rail.child(div().absolute().bottom(px(below - 10.)).left(px(WIDTH / 2. - 5.)).size(px(10.)).child(ring));
    }
    if let Some(mark) = mark {
        // (its ground covers the line behind it)
        let on_line = |shape, colour| div().size(px(12.)).flex().items_center().justify_center().bg(theme.pane).child(crate::icons::icon(shape, colour, 10.)).into_any_element();
        let shape = match mark {
            // Your turns on the rail: neutral (gold is kept for what waits for you).
            Mark::Turn => div().size(px(12.)).flex().items_center().justify_center().rounded_full().bg(theme.pane).child(div().size(px(8.)).rounded_full().bg(theme.fg.opacity(0.6))).into_any_element(),
            Mark::Allow => on_line(crate::icons::MARK_DIAMOND, theme.wait),
            Mark::Ask => on_line(crate::icons::MARK_ASK, theme.wait),
            Mark::Failed => on_line(crate::icons::MARK_CROSS, theme.err),
        };
        let key = if mark == Mark::Turn { "Ctrl+↑/↓" } else { "F8" };
        let words: String = label.chars().take(70).collect();
        let tip = format!("{}{}", words.replace('\n', " "), if label.chars().count() > 70 { "…" } else { "" });
        let act = act.clone();
        rail = rail.child(
            div()
                .id(("rail-mark", ix))
                .absolute()
                // A failed call's row is one short line: its middle is higher.
                .top(px(if mark == Mark::Failed { 13. } else { MARK_Y } - WIDTH / 2.))
                .left_0()
                .size(px(WIDTH))
                .flex()
                .items_center()
                .justify_center()
                .role(A11yRole::Button)
                .cursor_pointer()
                .map(|d| crate::tips::tip_label(d, tip, Some(key)))
                .on_click(move |_, window, cx| act(render::Act::Reveal(msg), window, cx))
                .child(shape),
        );
    }
    rail.into_any_element()
}
