//! The window's views (the workshop, the Notes, the overview), their tools, the strips that switch them, and the saved widths.

use super::*;

impl Agents {
    /// A project's page (its board, its past conversations) in place of the chat.
    pub fn open_board(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.projects().iter().find(|&p| p.path == project).cloned().map_or_else(|| project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), |p| p.name);
        // The session settings an agent offers (its project's first): what tries can pick from.
        let here = project.to_string_lossy().into_owned();
        let options = self.feeds.agents.as_ref().and_then(|f| f.items().iter().filter(|a| a["options"].as_array().is_some_and(|o| o.iter().any(|o| o["id"] == "model"))).min_by_key(|a| a["project_id"].as_str() != Some(here.as_str())).map(|a| a["options"].clone())).unwrap_or_default();
        let board = cx.new(|cx| Board::new(project, name, options, cx));
        cx.subscribe_in(&board, window, |a, _, Resume(session, folder, title), window, cx| {
            a.run_then_focus("resume", json!({ "session": session, "folder": folder, "title": title }), window, cx);
        })
        .detach();
        cx.subscribe_in(&board, window, |a, _, _: &crate::board::Close, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
        })
        .detach();
        cx.subscribe_in(&board, window, |a, _, KeepTry(agent, method), window, cx| a.worktree_git(*agent, method, window, cx)).detach();
        self.leave_page(
            move |a, window, cx| {
                // (focus left on a chat no longer drawn would swallow the window's keys)
                board.read(cx).focus_handle.clone().focus(window, cx);
                a.page = Some(board.into());
                // (Overview would stay drawn over it)
                a.view = View::Workshop;
                cx.notify();
            },
            window,
            cx,
        );
    }

    /// Home (the overview: today, usage, who is on what), in place of the chat.
    pub fn open_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (kept from last time, its scroll place too: its data is asked for again as it shows)
        self.ensure_overview(window, cx);
        self.view = View::Overview;
        // A file left open in the workshop isn't the overview's.
        self.files.update(cx, |f, _| f.drop_file());
        // The view's keys work at once (what had the keyboard may have gone with the old view).
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Home is in view: its own view, or the workshop's empty state (no page, no chat).
    pub(super) fn home_shows(&self) -> bool {
        self.view == View::Overview || self.view == View::Workshop && self.page.is_none() && self.shown.is_none() && self.panes.is_empty()
    }

    /// loom knows no project yet: the first screen, where one thing is offered.
    pub(super) fn bare(&self) -> bool {
        // (known, not just not heard yet: else every start would draw this for a moment)
        self.feeds.projects.as_ref().is_some_and(Feed::synced) && self.projects().is_empty() && self.agents().is_empty()
    }

    /// Where the window keeps its sides' widths (its own file, beside loom's state; a test
    /// instance's apart).
    pub(super) fn widths_path() -> PathBuf {
        let id = Self::app_id();
        loom_core::state::dir().join(match loom_core::state::suffix(&id) {
            None => "gpui-widths.json".to_owned(),
            Some(suffix) => format!("gpui-widths-{suffix}.json"),
        })
    }

    /// The widths saved last time (the defaults when none were).
    pub(super) fn load_widths(&mut self, cx: &mut Context<Self>) {
        let Ok(text) = std::fs::read_to_string(Self::widths_path()) else { return };
        let Ok(saved) = serde_json::from_str::<Value>(&text) else { return };
        let (sidebar, panel, notes) = saved_widths(&saved);
        (self.sidebar_width, self.notes_width) = (sidebar, notes);
        self.files.update(cx, |f, _| f.width = panel);
        self.sets = saved["sets"].as_array().cloned().unwrap_or_default();
        // (Open itself, once loomd's agents are known: working.rs)
        self.open_saved = Some(saved);
    }

    /// The widths saved, 300 ms after the last change (a drag moves many times a second).
    pub(super) fn save_widths(&mut self, cx: &mut Context<Self>) {
        let saved = self.saved_widths(cx);
        let executor = cx.background_executor().clone();
        self._save_widths = Some(cx.background_executor().spawn(async move {
            executor.timer(std::time::Duration::from_millis(300)).await;
            if let Err(why) = Agents::write_widths(&saved) {
                loom_core::log::error("window", &format!("the sides' widths not saved to {}: {why}", Agents::widths_path().display()));
            }
        }));
    }

    /// What `widths_path` keeps: the sides' widths and the split sets.
    pub(super) fn saved_widths(&self, cx: &App) -> Value {
        let mut saved = json!({ "sidebar": self.sidebar_width, "workshop_panel": self.files.read(cx).width, "notes_panel": self.notes_width, "sets": self.sets });
        // Open (working.rs): kept with them, as last written (as read, until it is restored).
        let open = if self.open_restored { &self.open_kept } else { self.open_saved.as_ref().unwrap_or(&Value::Null) };
        for key in ["open", "focused", "panes"] {
            saved[key] = open[key].clone();
        }
        saved
    }

    pub(super) fn write_widths(saved: &Value) -> std::io::Result<()> {
        let path = Agents::widths_path();
        path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, saved.to_string()))
    }

    /// The workshop: the agents' sidebar and the shown chat, which takes the keyboard.
    pub(super) fn show_workshop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Workshop;
        if self.resume_view(window, cx) {
            return;
        }
        self.ensure_overview(window, cx);
        match self.shown.clone() {
            Some(chat) if self.page.is_none() => chat.update(cx, |c, cx| c.focus(window, cx)),
            _ => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// The overview made (once; the workshop shows it when no agent is open).
    pub(super) fn ensure_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overview.is_none() {
            let digest = self.digest.clone();
            let overview = cx.new(|cx| Overview::new(digest, cx));
            cx.subscribe_in(&overview, window, |a, _, Open(id), window, cx| a.focus(*id, window, cx)).detach();
            cx.subscribe_in(&overview, window, |a, _, crate::overview::Peek(id, below), window, cx| a.peek_at(*id, loom_ui::popover::Place::Below(*below), window, cx)).detach();
            cx.subscribe_in(&overview, window, |a, _, crate::overview::RestartLoomd, window, cx| a.loomd_clicked(true, window, cx)).detach();
            // (editing Home shows its catalog beside it)
            cx.subscribe(&overview, |_, _, _: &crate::overview::EditingChanged, cx| cx.notify()).detach();
            self.catalog = Some(cx.new(|cx| crate::part::Part::new(&overview, |o, window, cx| o.catalog(window, cx), cx)));
            self.overview = Some(overview);
        }
    }

    /// The Notes view: its chats on the left, the chat, its tools on the right.
    pub(super) fn show_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notes.is_none() {
            let notes = cx.new(|cx| crate::notes::Notes::new(window, cx));
            self.notes_panel = Some(cx.new(|cx| crate::part::Part::new(&notes, |n, _, cx| n.panel(cx), cx)));
            // Its side list and panel are drawn here: redrawn as it changes, while it shows.
            cx.observe(&notes, |a, _, cx| {
                if a.view == View::Notes {
                    cx.notify();
                }
            })
            .detach();
            self.notes = Some(notes);
        }
        self.view = View::Notes;
        // Its keys from now (Ctrl+N a new Notes chat, not a new agent).
        if let Some(notes) = &self.notes {
            notes.read(cx).focus_handle.clone().focus(window, cx);
        }
        cx.notify();
    }

    /// The jobs in the right panel, or the panel back to the view's tool (closed if it was).
    pub(super) fn toggle_jobs(&mut self, cx: &mut Context<Self>) {
        self.jobs_open = !self.jobs_open;
        cx.notify();
    }

    /// Tool `n` (from 0) of the shown view's right strip shown; the shown one again hides the
    /// panel.
    pub(super) fn pick_tool(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        // (calm freezes the layout: leaving calm, it is as it was; Home has no strip)
        if self.calm() || self.view == View::Overview {
            return;
        }
        // From the jobs, a tool shows (even the one under them).
        let from_jobs = std::mem::take(&mut self.jobs_open);
        match self.view {
            View::Notes => {
                let Some(notes) = self.notes.clone() else { return };
                let Some(&(tool, ..)) = NOTES_TOOLS.get(n) else { return };
                let same = notes.read(cx).tool == tool;
                if same && self.notes_panel_open && !from_jobs {
                    self.notes_panel_open = false;
                } else {
                    notes.update(cx, |n, cx| n.pick(tool, window, cx));
                    self.notes_panel_open = true;
                }
            }
            View::Workshop | View::Overview => {
                let Some(&(tab, ..)) = WORKSHOP_TOOLS.get(n) else { return };
                let same = self.files.read(cx).tab == tab;
                if same && self.files_open && !from_jobs {
                    self.files_open = false;
                } else {
                    let opening = !self.files_open;
                    self.files.update(cx, |f, cx| f.pick_tab(tab, cx));
                    self.files_open = true;
                    self.jobs_open = false;
                    if opening {
                        self.files.update(cx, |f, cx| f.refresh(cx));
                        let files = self.files.clone();
                        files.update(cx, |f, cx| f.focus_panel(window, cx));
                    }
                }
            }
        }
        cx.notify();
    }
}

/// The workshop's tools on the right strip: the panel's tab, its icon and name.
pub(super) const WORKSHOP_TOOLS: [(crate::files::Tab, &str, &str); 4] = [
    (crate::files::Tab::Changes, crate::icons::CHANGES, "Changes"),
    (crate::files::Tab::Files, crate::icons::FILES, "Files"),
    (crate::files::Tab::Graph, crate::icons::GRAPH, "Graph"),
    (crate::files::Tab::Widgets, crate::icons::WIDGETS, "Widgets"),
];

/// The tools' keys, by their place on the strip.
pub(super) const TOOL_KEYS: [&str; 4] = ["Alt+1", "Alt+2", "Alt+3", "Alt+4"];

/// The Notes view's tools on the right strip.
pub(super) const NOTES_TOOLS: [(crate::notes::Tool, &str, &str); 4] = [
    (crate::notes::Tool::Scribe, crate::icons::SCRIBE, "Scribe"),
    (crate::notes::Tool::Vault, crate::icons::VAULT, "Vault"),
    (crate::notes::Tool::Topics, crate::icons::TOPICS, "Topics"),
    (crate::notes::Tool::History, crate::icons::HISTORY, "History"),
];

/// A strip's button: its icon, shown (a fill, and an accent bar on the window's edge side), a
/// count on its corner when given; its name and key in its tooltip.
#[allow(clippy::too_many_arguments)]
pub(super) fn strip_button(id: SharedString, icon: &'static str, label: String, keys: &'static str, on: bool, bar_left: bool, badge: Option<usize>, theme: &Theme, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    let accent = theme.accent;
    loom_ui::focus::ring(div(), theme)
        .id(id.clone())
        .role(Role::Tab)
        .aria_selected(on)
        .tab_index(0)
        .relative()
        .size(px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .when(on, |d| d.bg(theme.selected()))
        .when(!on, |d| d.hover(|d| d.bg(theme.hover())))
        .active(|d| d.bg(theme.pressed()))
        .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(id, cx), label.clone(), Some(keys)))
        .child(crate::icons::icon(icon, if on { theme.fg } else { theme.quiet }, loom_ui::scale::ICON_STRIP))
        .when(on, |d| {
            let bar = div().absolute().top(px(8.)).bottom(px(8.)).w(px(2.)).rounded_full().bg(accent);
            d.child(if bar_left { bar.left(px(-4.)) } else { bar.right(px(-4.)) })
        })
        .children(badge.map(|n| {
            div().absolute().right(px(1.)).bottom(px(1.)).px(px(3.)).rounded(px(6.)).bg(theme.sidebar).text_size(px(loom_ui::scale::TEXT_XS)).text_color(theme.fg.opacity(0.85)).child(if n > 99 { "99+".to_owned() } else { n.to_string() })
        }))
}

impl Agents {
    /// The left strip: the views (the workshop, the Notes, the overview); settings and every key
    /// at its foot.
    pub(super) fn left_strip(&self, theme: &Theme, logo: gpui::AnyElement, cx: &mut App) -> impl IntoElement + use<> {
        let view_button = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, view: View, action: fn() -> Box<dyn gpui::Action>| {
            // The overview is part of the workshop: its button stays lit there.
            let on = self.view == view || (view == View::Workshop && self.view == View::Overview);
            strip_button(id.into(), icon, label.to_owned(), keys, on, true, None, theme, cx).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        let foot = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, action: fn() -> Box<dyn gpui::Action>| {
            strip_button(id.into(), icon, label.to_owned(), keys, false, true, None, theme, cx).role(Role::Button).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        div()
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(10.))
            .pb(px(8.))
            .child(logo)
            // The views are tabs (one shows); settings and the keys, at the foot, are buttons.
            .child(
                div()
                    .id("views")
                    .role(Role::TabList)
                    .aria_label("Views")
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(view_button(cx, "view-workshop", crate::icons::WORKSHOP, "Workshop", "Ctrl+Alt+1", View::Workshop, || Box::new(ShowWorkshop)))
                    .child({
                        // Scribe waiting on an answer: its count on the Notes button, in gold until
                        // it is answered (still: an animation here would draw the whole window
                        // every frame for as long as a question waits).
                        let asks = self.feeds.scribe.as_ref().map_or(0, |f| f.items().iter().filter(|i| i["list"] == "question").count());
                        let label = if asks == 0 { "Notes".to_owned() } else { format!("Notes, Scribe asks {asks}") };
                        strip_button("view-notes".into(), crate::icons::NOTES, label, "Ctrl+Alt+2", self.view == View::Notes, true, None, theme, cx)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowNotes), cx))
                            .when(asks > 0, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .right(px(1.))
                                        .top(px(1.))
                                        .min_w(px(15.))
                                        .h(px(15.))
                                        .px(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(theme.wait)
                                        .text_size(px(loom_ui::scale::TEXT_XS))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.window)
                                        .child(if asks > 99 { "99+".to_owned() } else { asks.to_string() }),
                                )
                            })
                    }),
            )
            .child(div().flex_1())
            .child(foot(cx, "strip-settings", crate::icons::GEAR, "Settings", "Ctrl+,", || Box::new(OpenSettings)))
            .child(foot(cx, "strip-help", crate::icons::HELP, "Every key", "Ctrl+/", || Box::new(ShowCheatsheet)))
    }

    /// The right strip: the shown view's tools (Alt+1 to 4); the shown one again hides the
    /// panel.
    pub(super) fn right_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut strip = div()
            .id("tools")
            .role(Role::TabList)
            .aria_label("Tools")
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(10.))
            .pb(px(8.));
        match (self.view, self.notes.clone()) {
            (View::Notes, Some(notes)) => {
                let tool = notes.read(cx).tool;
                for (i, &(t, icon, name)) in NOTES_TOOLS.iter().enumerate() {
                    let on = !self.jobs_open && self.notes_panel_open && tool == t;
                    strip = strip.child(strip_button(SharedString::from(format!("tool-{i}")), icon, name.to_owned(), TOOL_KEYS[i], on, false, None, theme, cx).on_click(cx.listener(move |a, _, w, cx| a.pick_tool(i, w, cx))));
                }
            }
            _ => {
                let files = self.files.read(cx);
                let (tab, count) = (files.tab, files.change_count());
                for (i, &(t, icon, name)) in WORKSHOP_TOOLS.iter().enumerate() {
                    let on = !self.jobs_open && self.files_open && tab == t;
                    let badge = (t == crate::files::Tab::Changes && count > 0).then_some(count);
                    strip = strip.child(strip_button(SharedString::from(format!("tool-{i}")), icon, name.to_owned(), TOOL_KEYS[i], on, false, badge, theme, cx).on_click(cx.listener(move |a, _, w, cx| a.pick_tool(i, w, cx))));
                }
            }
        }
        // At its foot, what runs beside the chat: the browser, the scratch terminal (buttons).
        let foot = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, action: fn() -> Box<dyn gpui::Action>| {
            strip_button(id.into(), icon, label.to_owned(), keys, false, false, None, theme, cx).role(Role::Button).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        strip
            .child(div().flex_1())
            .child(
                strip_button("strip-browser".into(), crate::icons::GLOBE, "The project's browser".to_owned(), "", false, false, None, theme, cx)
                    .role(Role::Button)
                    .on_click(cx.listener(|a, _, window, cx| a.open_browser(None, None, window, cx))),
            )
            .child(foot(cx, "strip-terminal", crate::icons::TERMINAL, "Scratch terminal", "Ctrl+`", || Box::new(ToggleTerminal)))
            .child({
                // The project's jobs, their count on it while there are some: a tool, their cards
                // in the panel.
                let count = self.tray.read(cx).count();
                strip_button("strip-jobs".into(), crate::icons::JOBS, format!("Jobs, {count}"), "Ctrl+Shift+J", self.jobs_open, false, Some(count).filter(|n| *n > 0), theme, cx)
                    .on_click(cx.listener(|a, _, _, cx| a.toggle_jobs(cx)))
            })
    }
}

/// The saved widths (sidebar, workshop panel, Notes panel), each kept within what a drag
/// allows (the defaults for any missing or not a number).
pub(super) fn saved_widths(saved: &Value) -> (f32, f32, f32) {
    let get = |key: &str, default: f32, (low, high): (f32, f32)| saved[key].as_f64().map_or(default, |w| (w as f32).clamp(low, high));
    (get("sidebar", SIDEBAR_WIDTH, (220., 480.)), get("workshop_panel", crate::files::PANEL_WIDTH, (300., 1200.)), get("notes_panel", crate::files::PANEL_WIDTH, (300., 1200.)))
}
