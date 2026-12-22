//! The window drawn: Agents' render, and loom's wordmark and mark.

use super::*;

impl Render for Agents {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        if !self.drawn {
            cx.on_next_frame(window, |a, _, cx| {
                a.drawn = true;
                cx.notify();
            });
        }
        // Calm mode (calm.rs): drawn differently only, so leaving it the layout is as it was.
        let calm_mode = self.settings()["calm"] == true;
        // Only chats on screen pace their replies in (the shown one, the panes beside it); in
        // split view the focused one is marked.
        let shown = self.shown.as_ref().map(|c| c.entity_id());
        let split = !calm_mode && !self.panes.is_empty();
        for (id, chat) in &self.chats {
            let visible = (shown == Some(chat.entity_id()) || split && self.panes.contains(id)) && self.page.is_none() && self.view != View::Overview;
            let marked = visible && split && self.focused == Some(*id);
            if chat.read(cx).is_visible() != visible || chat.read(cx).is_marked() != marked {
                chat.update(cx, |c, cx| {
                    c.set_visible(visible);
                    c.set_marked(marked, cx);
                });
            }
        }
        // Home asks git and loomd only while in view.
        let home_shows = self.home_shows();
        if let Some(overview) = self.overview.clone().filter(|o| o.read(cx).shown() != home_shows) {
            cx.defer(move |cx| overview.update(cx, |o, cx| o.set_shown(home_shows, cx)));
        }
        // A narrow window (half a tiling WM's screen): the chat keeps 400 px, and the files
        // panel, opened on purpose, wins over the sidebar (it comes back as the window widens).
        // The right panel of the shown view: the Notes' tools, or the workshop's files panel.
        // Home has neither strip nor panel: the deck takes the width.
        let home = self.view == View::Overview;
        // Editing Home: its catalog where the panel is elsewhere; Home left, editing ends.
        let editing = self.overview.as_ref().is_some_and(|o| o.read(cx).editing());
        let catalog_shown = home && editing && !calm_mode && !self.zoomed;
        if editing && !home && let Some(overview) = self.overview.clone() {
            cx.defer(move |cx| overview.update(cx, |o, cx| o.stop_editing(cx)));
        }
        let files_shown = !calm_mode && !home && !self.zoomed && (self.jobs_open || match self.view {
            View::Notes => self.notes_panel_open && self.notes.is_some(),
            // (no project yet: nothing for the tools to show)
            _ => self.files_open && !self.bare(),
        });
        // The Widgets panel told whether it shows: it announces new asks only then.
        let widgets_shown = files_shown && !self.jobs_open && !(self.view == View::Notes && self.notes.is_some()) && self.files.read(cx).tab == crate::files::Tab::Widgets;
        if widgets_shown != self.widgets_shown {
            self.widgets_shown = widgets_shown;
            let todos = self.todos.clone();
            cx.defer(move |cx| todos.update(cx, |t, _| t.set_shown(widgets_shown)));
        }
        let room = f32::from(window.viewport_size().width);
        let panel_want = if self.view == View::Notes { self.notes_width } else { self.files.read(cx).width };
        let sidebar_want = (!self.zoomed && !self.sidebar_hidden && !calm_mode).then_some(self.sidebar_width);
        // (the catalog takes its room as a panel does: a narrow window hides the sidebar first)
        let (files_width, sidebar) = if catalog_shown { widths(room, CATALOG_WIDTH, true, sidebar_want) } else { widths(room, panel_want, files_shown, sidebar_want) };
        let (sidebar_drawn, sidebar_width) = (sidebar.is_some(), sidebar.unwrap_or_default());
        // The middle's width (the window less the strips, the sidebar, the panel and gaps).
        let centre_room = room - if calm_mode || home { 48. } else { 96. } - if sidebar_drawn { sidebar_width + 6. } else { 0. } - if files_shown { files_width + 6. } else { 0. } - if catalog_shown { CATALOG_WIDTH + 2. } else { 0. } - 8.;
        let dark = theme.window.l < 0.5;
        let terminal = self.terminal_shown.then(|| self.terminal_folder.clone()).flatten().and_then(|f| self.terminals.get(&f).cloned());
        // loom's mark at the top of the left strip, opening About; loomd's state a dot on its
        // corner (the story in its tooltip), and its words at the sidebar's top when it failed,
        // waits or stopped (a click there restarts it).
        let (state, words, tip) = self.loomd_sign.clone();
        // (a stopped loomd too: its line is the way to start it again)
        let calm = !matches!(state, "failed" | "blocked" | "suspended");
        let sign = match state {
            "done" => theme.ok,
            "failed" => theme.err,
            "blocked" => theme.wait,
            _ => theme.quiet,
        };
        let working = self.agents().iter().any(|a| matches!(a.status, Status::Working | Status::Starting));
        let logo = loom_ui::focus::ring(div(), &theme)
            .id("loomd")
            .role(Role::Button)
            .aria_label("About loom")
            .tab_index(0)
            // (it opens About; loomd's state is its description, as the tooltip tells it)
            .map(|d| crate::tips::tip_focus(d, &crate::tips::handle("loomd", cx), if tip.is_empty() { words.clone() } else { tip }, None))
            .relative()
            .size(px(36.))
            .mb(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover()))
            .on_click(cx.listener(|a, _, window, cx| a.about(window, cx)))
            .child(gpui::img(mark(dark)).size(px(24.)).object_fit(gpui::ObjectFit::Contain))
            // Agents at work: a quiet dot on its corner (still: the sidebar's marks breathe; the
            // gold is for what needs you); loomd's own trouble takes the corner instead.
            .when(state == "done" && working, |d| d.child(div().absolute().right(px(3.)).bottom(px(3.)).child(crate::icons::icon(crate::icons::MARK_DOT, theme.quiet, 9.))))
            // (all well: no dot, the tooltip says so)
            .when(state != "done", |d| d.child(div().absolute().right(px(3.)).bottom(px(3.)).size(px(9.)).rounded_full().border_2().border_color(theme.sidebar).bg(sign)));
        let trouble = (!calm).then(|| {
            loom_ui::focus::ring(div(), &theme)
                .id("loomd-trouble")
                .role(Role::Button)
                .aria_label(words.clone())
                .tab_index(0)
                .mx(px(8.))
                .mt(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(sign)
                .bg(sign.opacity(0.12))
                .cursor_pointer()
                .hover(|d| d.bg(sign.opacity(0.2)))
                .on_click(cx.listener(|a, _, window, cx| a.loomd_clicked(false, window, cx)))
                .child(words)
        });
        // In calm mode loomd's trouble shows over the island (no sidebar to hold it), and the
        // rail takes the left strip's place.
        let (trouble, calm_trouble) = if calm_mode { (None, trouble) } else { (trouble, None) };
        let left = if calm_mode { self.calm_rail(&theme, window, cx).into_any_element() } else { self.left_strip(&theme, logo.into_any_element(), cx).into_any_element() };
        let root = div()
            .id("loom")
            .relative()
            .role(Role::Application)
            .aria_label("loom")
            .key_context("Agents Window")
            .track_focus(&self.focus_handle)
            .capture_any_mouse_down(cx.listener(|a, _, _, _| a.touched = true))
            .on_action(loom_ui::focus::next)
            .on_action(loom_ui::focus::previous)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::rest))
            .on_action(cx.listener(Self::reopen))
            .on_action(cx.listener(Self::rename))
            // Shift+F10: the focused agent's menu (the sidebar's, with none), near the sidebar's top.
            .on_action(cx.listener(|a, _: &RowMenu, window, cx| {
                // From the focused agent's row, where it was last drawn (above it with no room below).
                // The agent of the row the keyboard is on, else the shown one.
                let agent = a.side_agent(window, cx).or(a.focused());
                let row = agent.and_then(|id| a.row_bounds.borrow().get(&id).copied());
                let top = gpui::point(px(24.), px(96.));
                // On a project's name: its menu (its board and a new agent in it are there).
                // (found by its key, not parsed back from it: a path needn't be UTF-8)
                let key = a.side_focused(window, cx);
                if let Some(path) = a.projects().iter().map(|p| p.path.clone()).find(|path| key.as_deref() == Some(format!("side-project-{}", path.display()).as_str())) {
                    return a.project_menu(path, top, window, cx);
                }
                match (agent, row) {
                    (Some(id), Some(row)) => a.agent_menu(id, row, window, cx),
                    (Some(id), None) => a.agent_menu(id, top, window, cx),
                    (None, _) => a.sidebar_menu(top, window, cx),
                }
            }))
            .on_action(cx.listener(Self::cancel_rename))
            .on_action(cx.listener(|a, _: &jobs::RunCommand, w, cx| {
                // (on Home, only the tray's command box: Home has no panel)
                a.jobs_open |= a.view != View::Overview;
                a.tray.update(cx, |t, cx| t.ask_command(w, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &jobs::PeekNewest, _, cx| {
                // (Home has no panel: its Jobs widget shows them)
                if a.view != View::Overview {
                    a.toggle_jobs(cx);
                }
            }))
            .on_action(cx.listener(|a, _: &jobs::ClearFinished, _, cx| a.tray.update(cx, |t, _| t.clear_finished())))
            .on_action(cx.listener(|a, _: &ShowCheatsheet, w, cx| a.cheatsheet(w, cx)))
            .on_action(cx.listener(|a, _: &crate::widgets::FoldWidgets, _, cx| a.todos.update(cx, |t, cx| t.fold_all(true, cx))))
            .on_action(cx.listener(|a, _: &crate::widgets::UnfoldWidgets, _, cx| a.todos.update(cx, |t, cx| t.fold_all(false, cx))))
            .on_action(cx.listener(|a, _: &ShowUsageHistory, w, cx| a.usage_history(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleFiles, window, cx| {
                // (calm and Home have no panel)
                if a.calm() || a.view == View::Overview {
                    return;
                }
                if std::mem::take(&mut a.jobs_open) {
                    return cx.notify();
                }
                if a.view == View::Notes {
                    a.notes_panel_open = !a.notes_panel_open;
                    return cx.notify();
                }
                a.files_open = !a.files_open;
                if a.files_open {
                    a.files.update(cx, |f, cx| f.refresh(cx));
                    let files = a.files.clone();
                    files.update(cx, |f, cx| f.focus_panel(window, cx));
                } else {
                    // Closed: only the keyboard moves (an open page, an editor with edits, stays):
                    // to the shown chat, else the window.
                    match (a.page.is_none(), a.shown.clone()) {
                        (true, Some(chat)) => chat.update(cx, |c, cx| c.focus(window, cx)),
                        _ => a.focus_handle.focus(window, cx),
                    }
                }
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &GoToAgent, w, cx| a.go_to_agent(w, cx)))
            .on_action(cx.listener(|a, _: &NewAgent, w, cx| a.new_agent_here(w, cx)))
            .on_action(cx.listener(|a, _: &TrustProject, w, cx| {
                if let Some(cwd) = a.focused().and_then(|id| a.agent_item(id)["cwd"].as_str().map(PathBuf::from)) {
                    a.trust_project(&cwd, w, cx);
                }
            }))
            .on_action(cx.listener(|a, _: &PickNewAgent, w, cx| a.new_agent(w, cx)))
            .on_action(cx.listener(|a, _: &Inbox, w, cx| a.inbox(w, cx)))
            .on_action(cx.listener(|a, _: &Palette, w, cx| a.palette(w, cx)))
            .on_action(cx.listener(|a, _: &ShowOverview, w, cx| a.open_overview(w, cx)))
            .on_action(cx.listener(|a, _: &crate::overview::EditHome, w, cx| {
                if a.view != View::Overview {
                    a.open_overview(w, cx);
                }
                if let Some(overview) = a.overview.clone() {
                    overview.update(cx, |o, cx| o.start_editing(w, cx));
                }
            }))
            .on_action(cx.listener(|a, _: &ToggleSplit, w, cx| if !a.calm() { a.toggle_split(w, cx) }))
            .on_action(cx.listener(|a, _: &FindFile, w, cx| a.find_file(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleNotes, w, cx| {
                // The Notes view, or back to the workshop.
                if a.view == View::Notes {
                    a.show_workshop(w, cx);
                } else {
                    a.show_notes(w, cx);
                }
            }))
            .on_action(cx.listener(|a, _: &ShowWorkshop, w, cx| a.show_workshop(w, cx)))
            .on_action(cx.listener(|a, _: &ShowNotes, w, cx| a.show_notes(w, cx)))
            .on_action(cx.listener(|a, Tool(n): &Tool, w, cx| a.pick_tool(*n, w, cx)))
            .on_action(cx.listener(|a, _: &PreviousPane, w, cx| if !a.calm() { a.step_pane(-1, w, cx) }))
            .on_action(cx.listener(|a, _: &NextPane, w, cx| if !a.calm() { a.step_pane(1, w, cx) }))
            .on_action(cx.listener(|a, _: &AddPane, w, cx| if !a.calm() { a.add_pane(w, cx) }))
            .on_action(cx.listener(|a, _: &ClosePane, w, cx| if !a.calm() { a.close_pane(w, cx) }))
            .on_action(cx.listener(|a, _: &Zoom, _, cx| {
                // (calm freezes the layout: leaving calm, it is as it was)
                if a.calm() {
                    return;
                }
                a.zoomed = !a.zoomed;
                a.sidebar_hidden = false;
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &ToggleSidebar, _, cx| {
                // (calm hides it anyway: leaving calm, the layout is as it was)
                if a.calm() {
                    return;
                }
                a.sidebar_hidden = !a.sidebar_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ToggleCalm, _, cx| toggle_calm(cx)))
            .on_action(cx.listener(|a, _: &ToggleHints, _, _| {
                conn::command("loom window", "set_settings", json!({ "changes": { "hint_bar": a.settings()["hint_bar"] == false } }));
            }))
            .on_action(cx.listener(|a, _: &TextBigger, _, _| zoom_text(0.1, a.settings()["text_scale"].as_f64().unwrap_or(1.0))))
            .on_action(cx.listener(|a, _: &TextSmaller, _, _| zoom_text(-0.1, a.settings()["text_scale"].as_f64().unwrap_or(1.0))))
            .on_action(cx.listener(|_, _: &TextReset, _, _| zoom_text(0.0, 1.0)))
            .on_action(cx.listener(|a, _: &ChooseAway, w, cx| a.choose_away(w, cx)))
            .on_action(cx.listener(|a, _: &HoldNotices, w, cx| a.choose_hold(w, cx)))
            .on_action(cx.listener(|a, _: &FindByMeaning, w, cx| a.find_by_meaning(w, cx)))
            .on_action(cx.listener(|a, _: &SearchPast, w, cx| a.search_past(w, cx)))
            .on_action(cx.listener(|a, _: &ClearConversation, _, _| {
                // As typing /clear: loomd starts a fresh conversation in this place.
                if let Some(agent) = a.focused() {
                    conn::command("loom window", "send", json!({ "agent": agent.to_string(), "text": "/clear" }));
                }
            }))
            .on_action(cx.listener(|a, _: &OpenFile, w, cx| a.open_file_dialog(w, cx)))
            .on_action(cx.listener(|a, _: &ExportConversation, w, cx| a.export_conversation(w, cx)))
            .on_action(cx.listener(|a, _: &ReviewChanges, w, cx| a.open_review(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleTerminal, w, cx| a.toggle_terminal(w, cx)))
            .on_action(cx.listener(|a, _: &EditLastMessage, w, cx| {
                let last = a.shown.as_ref().and_then(|c| c.read(cx).last_user_entry());
                match (a.focused, last) {
                    (Some(agent), Some(entry)) => a.ask_rewind(agent, entry, w, cx),
                    _ => a.show_toast("No message of yours here yet".into(), cx),
                }
            }))
            .on_action(cx.listener(|a, _: &OpenElsewhere, _, cx| match a.files.read(cx).shown_path() {
                Some(path) => conn::command("loom window", "edit_file", json!({ "path": path })),
                None => a.show_toast("Open a file first (Ctrl+O, Ctrl+P or the files panel)".into(), cx),
            }))
            .on_action(cx.listener(|a, _: &SendToBackground, _, _| {
                if let Some(agent) = a.focused() {
                    conn::command("loom window", "background", json!({ "agent": agent.to_string() }));
                }
            }))
            .on_action(cx.listener(|a, _: &OpenSettings, w, cx| {
                let settings = cx.new(|cx| crate::settings::Settings::new(w, cx));
                a.show_overlay(settings, w, cx);
            }))
            .on_action(cx.listener(|a, _: &OpenFolder, w, cx| a.open_folder_dialog(w, cx)))
            .on_action(cx.listener(|a, _: &MoveUp, _, _| a.move_by(-1)))
            .on_action(cx.listener(|a, _: &MoveDown, _, _| a.move_by(1)))
            .on_action(cx.listener(|a, _: &NextAgent, w, cx| a.step(1, w, cx)))
            .on_action(cx.listener(|a, _: &PreviousAgent, w, cx| a.step(-1, w, cx)))
            .on_action(cx.listener(|a, _: &Agent1, w, cx| a.running_nth(0, w, cx)))
            .on_action(cx.listener(|a, _: &Agent2, w, cx| a.running_nth(1, w, cx)))
            .on_action(cx.listener(|a, _: &Agent3, w, cx| a.running_nth(2, w, cx)))
            .on_action(cx.listener(|a, _: &Agent4, w, cx| a.running_nth(3, w, cx)))
            .on_action(cx.listener(|a, _: &Agent5, w, cx| a.running_nth(4, w, cx)))
            .on_action(cx.listener(|a, _: &Agent6, w, cx| a.running_nth(5, w, cx)))
            .on_action(cx.listener(|a, _: &Agent7, w, cx| a.running_nth(6, w, cx)))
            .on_action(cx.listener(|a, _: &Agent8, w, cx| a.running_nth(7, w, cx)))
            .on_action(cx.listener(|a, _: &Agent9, w, cx| a.running_nth(8, w, cx)))
            .size_full()
            .flex()
            .bg(theme.sidebar)
            // An edge dragged: its side's width follows the pointer, within bounds.
            .on_drag_move(cx.listener(|a, e: &gpui::DragMoveEvent<Resize>, window, cx| {
                let x = f32::from(e.event.position.x);
                match *e.drag(cx) {
                    Resize::Sidebar => a.sidebar_width = (x - 48.).clamp(220., 480.),
                    Resize::Files => {
                        let room = f32::from(window.viewport_size().width);
                        let width = (room - x - 56.).clamp(300., (room * 0.5).max(300.));
                        if a.view == View::Notes { a.notes_width = width } else { a.files.update(cx, |f, _| f.width = width) }
                    }
                }
                a.save_widths(cx);
                cx.notify();
            }))
            .text_color(theme.fg)
            .font(fonts::font(fonts::SANS, FontWeight::NORMAL))
            .text_size(px(14.))
            .child(left)
            .when(sidebar_drawn, |d| d.child(
                div()
                    .w(px(sidebar_width))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(theme.sidebar)
                    .pt(px(8.))
                    .children(trouble)
                    // Its list: a view of its own, drawn again only when this one notifies
                    // (not on every chat delta that redraws the window).
                    .child(div().flex_1().min_h_0().child(self.sidebar.clone().cached(gpui::StyleRefinement::default().size_full())))
                    // At the foot, what makes something new: the view's own.
                    .child(div().flex_shrink_0().flex().flex_col().gap(px(2.)).pt(px(6.)).pb(px(10.)).border_t_1().border_color(theme.line).map(|d| match (self.view, self.notes.clone()) {
                        (View::Notes, Some(notes)) => d.child(side_row("new-chat", "New chat", "Ctrl+N", false, &theme).tab_index(0).on_click(move |_, window, cx| notes.update(cx, |n, cx| n.open(None, window, cx)))),
                        _ => d
                            // (an agent needs a project: until there is one, that comes first)
                            .when(!self.bare(), |d| d.child(side_row("new-agent", "New agent", "Ctrl+N", false, &theme).tab_index(0).on_click(|_, window, cx| window.dispatch_action(Box::new(NewAgent), cx))))
                            .child(side_row("new-project", "New project", "Ctrl+Shift+N", false, &theme).tab_index(0).on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx))),
                    }))

            ).child(self.edge(Resize::Sidebar, &theme, cx)))
            .child(
                // The island: the page or chat on a raised card over the sidebar's
                // colour; under it the dock, the scratch terminal and the job tray.
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .pt(px(8.))
                    .pb(px(8.))
                    .pr(px(8.))
                    .children(calm_trouble)
                    // The chat's island and the files panel's side by side, ending on one line
                    // above the tray (which runs under both).
                    .child(div().flex_1().min_h_0().flex().child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size_full()
                                    .rounded(px(12.))
                                    .bg(theme.pane)
                                    .shadow_md()
                                    .overflow_hidden()
                                    .map(|d| match (self.view, self.page.clone(), if calm_mode { None } else { self.panes_view(&theme) }) {
                                        // The sidebar hidden (narrow, zoomed): the Notes chats beside the chat.
                                        (View::Notes, ..) if !sidebar_drawn => match self.notes.clone() {
                                            Some(notes) => d.flex().child(div().w(px(240.)).flex_shrink_0().h_full().py(px(8.)).border_r_1().border_color(theme.line).overflow_hidden().child(notes.update(cx, |n, cx| n.side(cx)))).child(div().flex_1().min_w_0().h_full().child(notes)),
                                            None => d,
                                        },
                                        (View::Notes, ..) => d.children(self.notes.clone().map(|n| n.cached(full()))),
                                        // Overview has the workshop's tools: a file opened from them reads here.
                                        (View::Overview, ..) => match self.files.read(cx).shown_path() {
                                            Some(_) => d.child(self.file_reader.clone().cached(full())),
                                            None => d.children(self.overview.clone().map(|o| o.cached(full()))),
                                        },
                                        (_, page, split) => {
                                            let main = match (page, split) {
                                                (Some(page), _) => page.cached(full()).into_any_element(),
                                                (None, Some(panes)) => panes,
                                                (None, None) => match (self.shown.clone(), self.overview.clone()) {
                                                    (Some(chat), _) => chat.cached(full()).into_any_element(),
                                                    // No agent open: the overview is the workshop's empty state.
                                                    (None, overview) => div().size_full().children(overview.map(|o| o.cached(full()))).into_any_element(),
                                                },
                                            };
                                            // A file opened to read: beside the chat, half and half (the
                                            // chat keeps 420 px); in a narrow middle, in its place.
                                            // A page (the editor, the review…) is the middle's alone.
                                            let file = (self.page.is_none() && self.files.read(cx).shown_path().is_some()).then(|| self.file_reader.clone().cached(full()).into_any_element());
                                            match file {
                                                Some(file) if centre_room >= 800. => d.flex().child(div().flex_1().min_w(px(420.)).h_full().child(main)).child(div().w(px(1.)).h_full().bg(theme.line)).child(div().flex_1().min_w_0().h_full().child(file)),
                                                Some(file) => d.child(file),
                                                None => d.child(main),
                                            }
                                        }
                                    }),
                            )
                            // The scratch terminal slides down over the island's top-right
                            // corner: nothing under it moves.
                            .children(terminal.map(|t| {
                                let folder = self.terminal_folder.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                // Opened by a key, often: no fade then; else a fade only (a moving
                                // margin would lay the terminal out again every frame).
                                let scratch = div()
                                        .absolute()
                                        .top(px(52.))
                                        .right(px(12.))
                                        .w(gpui::relative(0.55))
                                        .min_w(px(420.))
                                        .h(px(340.))
                                        .flex()
                                        .flex_col()
                                        // Raised by a shadow over the chat, with an edge: in dark the
                                        // shadow vanishes on navy, so it also sits on the darker window colour.
                                        .rounded(px(8.))
                                        .bg(if dark { theme.window } else { theme.pane })
                                        .border_1()
                                        .border_color(theme.line)
                                        .shadow_lg()
                                        .overflow_hidden()
                                        .occlude()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .px(px(12.))
                                                .py(px(6.))
                                                .border_b_1()
                                                .border_color(theme.fg.opacity(0.08))
                                                .text_size(px(12.))
                                                .child(crate::icons::icon(crate::icons::TERMINAL, theme.quiet, 14.))
                                                .child(div().text_color(theme.fg.opacity(0.85)).child(format!("Scratch · {folder}")))
                                                .child(div().flex_1())
                                                .child(div().text_color(theme.quiet).child("Ctrl+` hides it")),
                                        )
                                        .child(div().flex_1().min_h_0().child(t.cached(full())));
                                if self.terminal_keyed { scratch.into_any_element() } else { loom_ui::motion::fade_in(scratch, "scratch-in", 120).into_any_element() }
                            })),
                    ).when(files_shown, |d| {
                        let card = |body: gpui::AnyElement| div().w(px(files_width)).h_full().flex_shrink_0().pl(px(2.)).child(div().size_full().rounded(px(12.)).bg(theme.window).shadow_md().overflow_hidden().child(body)).into_any_element();
                        let panel = match (self.view, self.notes.clone()) {
                            _ if self.jobs_open => card(self.jobs_panel.clone().cached(full()).into_any_element()),
                            (View::Notes, Some(_)) => card(self.notes_panel.clone().map(|p| p.cached(full()).into_any_element()).unwrap_or_else(|| div().into_any_element())),
                            _ if self.files.read(cx).tab == crate::files::Tab::Widgets => card(self.todo_panel.clone().cached(full()).into_any_element()),
                            // (it sizes itself: its cache box is the same width)
                            _ => self.files.clone().cached(gpui::StyleRefinement::default().w(px(files_width)).h_full().flex_shrink_0()).into_any_element(),
                        };
                        d.child(self.edge(Resize::Files, &theme, cx)).child(panel)
                    })
                    .when_some(self.catalog.clone().filter(|_| catalog_shown), |d, catalog| {
                        d.child(div().w(px(CATALOG_WIDTH)).h_full().flex_shrink_0().pl(px(2.)).child(div().size_full().rounded(px(12.)).bg(theme.window).shadow_md().overflow_hidden().child(catalog.cached(full()))))
                    }))
                    .child(self.dock(window, cx)),
            )
            .when(!calm_mode && !home && !(self.bare() && self.view == View::Workshop), |d| d.child(self.right_strip(&theme, cx)))
            .children(self.overlay.clone().map(|view| {
                // (no fade: the palette opens by key many times a day)
                div().id("overlay").absolute().inset_0().flex().justify_center().pt(px(80.)).bg(theme.scrim()).occlude().child(view)
            }))
            .children(self.dialog.clone())
            .children(self.toast.clone())
            .child(self.tooltips.clone())
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
            .children(self.peek.as_ref().map(|(peek, at)| loom_ui::popover::place(*at, peek.clone())));
        crate::frame::wrap(root, window, cx)
    }
}

/// Home's catalog's width, while editing Home (the narrowest the right panel is elsewhere).
const CATALOG_WIDTH: f32 = 300.;

/// The right panel's width and the sidebar's (None: hidden) in a window `room` px wide, from
/// the widths they were given (`sidebar_want` None: hidden by the user).
/// A panel never goes past half the window (a width saved on a bigger screen) and gives way
/// first: the chat keeps 560 px beside it and the sidebar (the panel 300 at least). The
/// sidebar then gives up width (the chat keeps 400 px) and hides only when even its narrowest
/// (220) doesn't fit; the panel then takes the room it left.
fn widths(room: f32, panel_want: f32, panel_shown: bool, sidebar_want: Option<f32>) -> (f32, Option<f32>) {
    let panel = |beside: f32| panel_want.min((room * 0.5).min(room - 96. - 560. - beside).max(300.));
    if let Some(want) = sidebar_want {
        let with_sidebar = panel(want + 6.);
        let sidebar = want.min(room - 400. - 96. - if panel_shown { with_sidebar } else { 0. });
        if sidebar >= 220. {
            return (with_sidebar, Some(sidebar));
        }
    }
    (panel(0.), None)
}

/// A cached view's box: the whole of the room it is given.
pub(super) fn full() -> gpui::StyleRefinement {
    gpui::StyleRefinement::default().size_full()
}

/// What loom is, in a line.
pub(crate) const TAGLINE: &str = "Your Claude Code agents, side by side";

/// loom's wordmark for a dark or light window (decoded once): a PNG at twice the size About
/// draws it.
pub(super) fn wordmark(dark: bool) -> std::sync::Arc<gpui::Image> {
    static DARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    static LIGHT: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let (cell, bytes): (_, &'static [u8]) = if dark { (&DARK, include_bytes!("../../../data/logo/wordmark-small-dark.png")) } else { (&LIGHT, include_bytes!("../../../data/logo/wordmark-small-light.png")) };
    cell.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))).clone()
}

/// loom's mark (the fox, its small cut: thicker lines for 16 to 32 px) for a dark or light
/// window (decoded once): a PNG at twice the size it is drawn (GPUI rasterises an SVG image at
/// its viewBox size, ~740 px here, then shrinks it unfiltered).
pub(crate) fn mark(dark: bool) -> std::sync::Arc<gpui::Image> {
    static DARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    static LIGHT: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let (cell, bytes): (_, &'static [u8]) = if dark { (&DARK, include_bytes!("../../../data/logo/agile-l-small-dark.png")) } else { (&LIGHT, include_bytes!("../../../data/logo/agile-l-small-light.png")) };
    cell.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))).clone()
}

#[cfg(test)]
mod tests {
    use super::widths;

    #[test]
    fn the_panel_takes_the_room_of_a_sidebar_that_hides() {
        // 1000 px: the sidebar doesn't fit beside the panel, so the panel gets its room.
        assert_eq!(widths(1000., 400., true, Some(260.)), (344., None));
        // Panel closed: the sidebar fits.
        assert_eq!(widths(1000., 400., false, Some(260.)).1, Some(260.));
        assert_eq!(widths(1366., 400., true, Some(260.)), (400., Some(260.)));
        assert_eq!(widths(1366., 600., true, Some(260.)), (444., Some(260.)));
        assert_eq!(widths(1920., 400., true, Some(260.)), (400., Some(260.)));
        // Hidden by the user: the panel as if alone.
        assert_eq!(widths(1000., 400., true, None), (344., None));
    }
}
