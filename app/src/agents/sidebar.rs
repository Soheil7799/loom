//! The sidebar: projects and their agents as rows and cards, kept in view as focus moves.

use super::*;

/// The row's label's words of its overlapping edits (`overlap_words`), or nothing.
fn overlap_said(a: &SideAgent, agents: &[SideAgent]) -> String {
    overlap_words(a, agents).map(|w| format!(", edits overlap: {w}")).unwrap_or_default()
}

/// Rows (id, the agent that started it) in the order to draw them: each under the one that
/// started it when that one is listed too (its helpers' helpers as well, one level in), the
/// rest as given. Each with whether it nests.
pub(super) fn nested(rows: &[(u32, Option<u32>)]) -> Vec<(u32, bool)> {
    fn add(id: u32, nests: bool, rows: &[(u32, Option<u32>)], out: &mut Vec<(u32, bool)>) {
        // (a loop of parents would come back to one already drawn)
        if out.iter().any(|(o, _)| *o == id) {
            return;
        }
        out.push((id, nests));
        for &(child, parent) in rows {
            if parent == Some(id) {
                add(child, true, rows, out);
            }
        }
    }
    let listed = |id: u32| rows.iter().any(|(r, _)| *r == id);
    let mut out = Vec::with_capacity(rows.len());
    for &(id, parent) in rows {
        if parent.is_none_or(|p| p == id || !listed(p)) {
            add(id, false, rows, &mut out);
        }
    }
    // Only a loop of parents is left: drawn at the top level.
    for &(id, _) in rows {
        add(id, false, rows, &mut out);
    }
    out
}

/// `items` in the order `held` lists their keys; those it doesn't list (new since) after
/// them, as given.
pub(super) fn in_held_order<T: Clone, K: PartialEq>(items: &[T], held: &[K], key: impl Fn(&T) -> K) -> Vec<T> {
    let mut out = items.to_vec();
    out.sort_by_cached_key(|item| {
        let key = key(item);
        held.iter().position(|h| *h == key).unwrap_or(usize::MAX)
    });
    out
}

/// The row's label's words of the agent that started it, when it nests under that one.
fn started_by(a: &SideAgent, nests: bool, agents: &[SideAgent]) -> String {
    let parent = a.parent.filter(|_| nests).and_then(|p| agents.iter().find(|o| o.id == p));
    parent.map(|p| format!(", started by {}", p.title)).unwrap_or_default()
}

impl Agents {
    /// Open's agents in the order Ctrl+1…9 numbers them (as opened, never moved by nesting).
    pub(super) fn open_ids(&self, agents: &[SideAgent]) -> Vec<u32> {
        self.running.iter().copied().filter(|id| agents.iter().any(|a| a.id == *id)).collect()
    }

    /// Open's agents as drawn: helpers under the agent that started them.
    pub(super) fn open_rows<'a>(&self, agents: &'a [SideAgent]) -> Vec<(&'a SideAgent, bool)> {
        let listed: Vec<(u32, Option<u32>)> = self.running.iter().filter_map(|id| agents.iter().find(|a| a.id == *id)).map(|a| (a.id, a.parent)).collect();
        nested(&listed).into_iter().filter_map(|(id, nests)| agents.iter().find(|a| a.id == id).map(|a| (a, nests))).collect()
    }

    /// The focus handle of sidebar row `key`: a tab stop only if it is where Tab enters the
    /// list (the row last stepped to, else the first).
    pub(super) fn side_handle(&self, key: impl Into<SharedString>, cx: &mut App) -> FocusHandle {
        let key = key.into();
        let entry = self.side_cursor.as_ref().filter(|c| self.side_order.contains(c)).or(self.side_order.first());
        crate::tips::handle(key.clone(), cx).tab_stop(entry == Some(&key))
    }

    /// ↑/↓ in the sidebar: the row before or after the focused one.
    pub(super) fn side_step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let handles: Vec<FocusHandle> = self.side_order.iter().map(|k| crate::tips::handle(k.clone(), cx)).collect();
        let Some(at) = handles.iter().position(|h| h.is_focused(window)) else {
            // Not on a row (an input inside the list): the key is its.
            return cx.propagate();
        };
        let next = (at as isize + by).clamp(0, handles.len() as isize - 1) as usize;
        handles[next].focus(window, cx);
        self.side_cursor = Some(self.side_order[next].clone());
        // An agent's row stepped to is scrolled into view (a project's name sits just above
        // its first agent's).
        // shortcut: section heads and project names aren't measured; measure them too if a
        // long list hides one stepped to.
        if let Some(id) = self.side_agent(window, cx) {
            self.reveal_row(id);
        }
        cx.notify();
    }

    /// The agent of the sidebar row that has the focus (in Running or under its project).
    pub(super) fn side_agent(&self, window: &Window, cx: &mut App) -> Option<u32> {
        let key = self.side_focused(window, cx)?;
        key.strip_prefix("side-agent-").or(key.strip_prefix("side-run-"))?.parse().ok()
    }

    /// The sidebar row that has the focus, if one has (its key).
    pub(super) fn side_focused(&self, window: &Window, cx: &mut App) -> Option<SharedString> {
        self.side_order.iter().find(|k| crate::tips::handle((*k).clone(), cx).is_focused(window)).cloned()
    }

    /// A section's heading (Running, Projects): its chevron, name and count, folding it; the
    /// Projects one also moves the focused agent's project up and down.
    pub(super) fn section_head(&self, id: &'static str, name: &str, count: String, folded: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = theme.quiet;
        div()
            .flex()
            .items_center()
            .mx(px(8.))
            .mt(px(12.))
            .mb(px(4.))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id(id)
                    // The whole width is the heading's: its hover and click reach the edge.
                    .flex_1()
                    .role(Role::Button)
                    .aria_label(format!("{name}, {count}"))
                    .aria_expanded(!folded)
                    .track_focus(&self.side_handle(format!("side-{id}"), cx))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(2.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.hover()))
                    .on_click(cx.listener(move |a, _, _, cx| {
                        if id == "running" { a.running_folded = !a.running_folded } else { a.projects_folded = !a.projects_folded }
                        cx.notify();
                    }))
                    .child(crate::icons::icon(if folded { crate::icons::CHEVRON_RIGHT } else { crate::icons::CHEVRON_DOWN }, quiet, 12.))
                    .child(div().text_color(theme.fg.opacity(0.75)).child(format!("{name} ·")))
                    .child(div().font_weight(FontWeight::MEDIUM).child(count)),
            )
    }

    /// A project's icon (its file, or its first letter on a tile while it is looked for), with
    /// the agent's state as a bead on its corner when `bead` is given.
    pub(super) fn project_icon(name: &str, icon: Option<PathBuf>, size: f32, bead: Option<gpui::AnyElement>, theme: &Theme) -> impl IntoElement + use<> {
        let face = match icon {
            Some(path) => gpui::img(path).size(px(size)).rounded(px(6.)).into_any_element(),
            None => div()
                .size(px(size))
                .rounded(px(6.))
                .bg(theme.bubble)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size * 0.5))
                .child(name.chars().find(|c| c.is_alphanumeric()).unwrap_or('·').to_uppercase().to_string())
                .into_any_element(),
        };
        div().relative().flex_shrink_0().size(px(size)).child(face).children(bead.map(|colour| {
            div().absolute().right(px(-3.)).bottom(px(-3.)).p(px(2.)).rounded_full().bg(theme.sidebar).child(colour)
        }))
    }

    /// What an agent is doing, in a few words (the Running list's second line).
    pub(super) fn doing(a: &SideAgent) -> String {
        match Mark::of(a) {
            // The status line's words, cut to the row (a stall said as such).
            Mark::Working if a.stalled => "No word from Claude".into(),
            Mark::Working => a.doing.as_deref().map_or_else(|| "Working…".into(), |doing| match doing.char_indices().nth(24) {
                Some((at, _)) => format!("{}…", doing[..at].trim_end()),
                None => doing.to_owned(),
            }),
            Mark::Starting => "Starting…".into(),
            Mark::Blocked => "Needs you".into(),
            Mark::Asked => "Asks you a question".into(),
            Mark::Failed if !a.failed.is_empty() => a.failed.clone(),
            Mark::Failed => "Failed".into(),
            Mark::Resting => "Resting".into(),
            Mark::Done => "Done · new reply".into(),
            Mark::Idle if a.used > 0 => format!("Idle · {}", loom_core::vault::ago(a.used)),
            Mark::Idle => "Idle".into(),
        }
    }

    /// An agent of the Running list: its project's icon (its state on it), its title and
    /// project, what it does, and its number (Ctrl+n).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn running_row(&self, a: &SideAgent, number: Option<usize>, nests: bool, focused: bool, still: bool, icon: Option<PathBuf>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = a.id;
        let doing = Self::doing(a);
        let muted = self.agent_item(id)["quiet"] == true;
        let agents = self.agents();
        // (read once, by the row: its mark has no name of its own)
        let state = match Mark::of(a) {
            Mark::Failed if !a.failed.is_empty() => format!("failed: {}", a.failed),
            mark => mark.name().to_owned(),
        };
        // Done and seen, or resting: nothing to do there now, so it steps back (resting ones
        // stay in Open, dimmed so).
        let calm = !focused && (a.status == Status::Suspended || a.status == Status::Idle && !a.unseen);
        loom_ui::focus::ring(div(), theme)
            .id(("running", a.id as usize))
            .role(Role::ListItem)
            .aria_label(format!("{}, {}, {state}{}{}{}{}", a.title, a.project_name, started_by(a, nests, &agents), kept_said(a, muted), overlap_said(a, &agents), number.map(|n| format!(", Ctrl+{n}")).unwrap_or_default()))
            .aria_selected(focused)
            .track_focus(&self.side_handle(format!("side-run-{id}"), cx))
            .flex()
            .items_center()
            .relative()
            .gap(px(10.))
            .mx(px(8.))
            // A helper, under the agent that started it.
            .when(nests, |d| d.ml(px(20.)))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(8.))
            .when(focused, |d| d.bg(theme.selected()).child(super::chrome::selected_bar(theme)))
            .when(!focused, |d| d.hover(|d| d.bg(theme.hover())).active(|d| d.bg(theme.pressed())))
            .cursor_pointer()
            .on_click(cx.listener(move |agents, _, window, cx| agents.focus(id, window, cx)))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |agents, e: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                agents.agent_menu(id, e.position, window, cx);
            }))
            .child(Self::project_icon(&a.project_name, icon, 28., Some(status_mark(a, theme, still)), theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).when(calm, |t| t.text_color(theme.quiet)).child(a.title.clone()))
                            .children(overlap_badge(a, &agents, theme))
                            .child(div().flex_shrink_0().max_w(gpui::relative(0.4)).truncate().px(px(6.)).rounded(px(4.)).bg(theme.fg.opacity(0.08)).text_size(px(12.)).text_color(theme.fg.opacity(0.75)).child(a.project_name.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            // (on the focused row's tint quiet and wait fall under 4.5:1; its mark still says waiting)
                            .child(div().flex_1().min_w_0().truncate().text_color(if focused { theme.on_selected_quiet() } else if a.status == Status::Blocked { theme.wait } else { theme.quiet }).child(doing))
                            .children(number.map(|n| div().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_color(if focused { theme.on_selected_quiet() } else { theme.quiet }).child(n.to_string()))),
                    ),
            )
            .children(setting_marks(a, muted, "run", theme))
    }

    /// A project's card: its icon and name over its agents' cards (`still`: whose mark holds
    /// still).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn project_card(&self, p: &SideProject, mine: &[&SideAgent], focused: Option<u32>, still: &dyn Fn(u32) -> bool, icon: Option<PathBuf>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (path, collapsed) = (p.path.clone(), p.collapsed);
        let project = path.to_string_lossy().into_owned();
        let (menu_path, board_of, new_in) = (path.clone(), path, project.clone());
        let many = mine.len() > 1;
        // Its name folds it (a button, so the keyboard reaches it too); the board and + beside it,
        // all in the project's heading.
        let fold = loom_ui::focus::ring(div(), theme)
            .id(SharedString::from(format!("project-{project}")))
            .role(Role::Button)
            .aria_label(format!("{}, {} agents", p.name, mine.len()))
            .aria_expanded(!collapsed)
            .track_focus(&self.side_handle(format!("side-project-{}", p.path.display()), cx))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover()))
            .on_click(move |_, _, _| conn::command("loom window", "set_collapsed", json!({ "project": project, "collapsed": !collapsed })))
            .child(Self::project_icon(&p.name, icon, 24., None, theme))
            .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(p.name.clone()))
            .child(div().text_size(px(12.)).text_color(theme.quiet).child(if collapsed { format!("{} hidden", mine.len()) } else { mine.len().to_string() }));
        let head = div()
            .id(SharedString::from(format!("project-head-{}", p.path.display())))
            .role(Role::Heading)
            .aria_label(p.name.clone())
            // Its menu anywhere on it (the name, the board, the +).
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |a, e: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                a.project_menu(menu_path.clone(), e.position, window, cx);
            }))
            .flex()
            .items_center()
            .gap(px(2.))
            .child(fold)
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id(SharedString::from(format!("board-{}", board_of.display())))
                    .role(Role::Button)
                    .aria_label(format!("{}'s board and past conversations", p.name))
                    .p(px(1.))
                    .rounded(px(6.))
                    .hover(|d| d.bg(theme.hover()))
                    // (not a tab stop: Shift+F10 on the project has it too)
                    .map(|d| crate::tips::tip(d, "Board and conversations", None))
                    .on_click(cx.listener(move |a, _, window, cx| {
                        cx.stop_propagation();
                        a.open_board(board_of.clone(), window, cx);
                    }))
                    .child(crate::icons::icon(crate::icons::BOARD, theme.quiet, 14.)),
            )
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id(SharedString::from(format!("new-in-{new_in}")))
                    .role(Role::Button)
                    .aria_label(format!("New agent in {}", p.name))
                    .p(px(1.))
                    .rounded(px(6.))
                    .hover(|d| d.bg(theme.hover()))
                    .map(|d| crate::tips::tip(d, "New agent here", None))
                    .on_click(cx.listener(move |a, _, window, cx| {
                        cx.stop_propagation();
                        a.run_then_focus("new_agent", json!({ "folder": new_in }), window, cx);
                    }))
                    .child(crate::icons::icon(crate::icons::PLUS, theme.quiet, 14.)),
            );
        div()
            .mx(px(8.))
            // Flat: the project's name over its sessions, set in; no card around them.
            .mt(px(20.))
            .px(px(4.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(head)
            // Its sessions hang from the project's icon on a thin line: what belongs to it reads
            // as one group, the next project's name as a new one.
            .when(!collapsed && !mine.is_empty(), |d| {
                d.child(
                    div()
                        .ml(px(21.))
                        .pl(px(4.))
                        .border_l_1()
                        .border_color(theme.line)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(nested(&mine.iter().map(|a| (a.id, a.parent)).collect::<Vec<_>>()).into_iter().enumerate().filter_map(|(at, (id, nests))| {
                            let a = mine.iter().find(|a| a.id == id)?;
                            Some(self.row(a, at, nests, many, focused == Some(a.id), still(a.id), theme, cx))
                        })),
                )
            })
    }

    /// Agent `a`'s row, `at` its place among its project's agents as drawn; `nests`: under the
    /// agent that started it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn row(&self, a: &SideAgent, at: usize, nests: bool, show_used: bool, focused: bool, still: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = a.id;
        let agents = self.agents();
        let muted = self.agent_item(id)["quiet"] == true;
        let label: SharedString = format!("{}, {}, {}{}{}{}{}", a.title, a.project_name, Mark::of(a).name(), started_by(a, nests, &agents), if a.unseen && Mark::of(a) != Mark::Done { ", new" } else { "" }, kept_said(a, muted), overlap_said(a, &agents)).into();
        let renaming = self.renaming.as_ref().filter(|(r, _)| *r == id).map(|(_, input)| input.clone());
        let resting = a.status == Status::Suspended;
        // Quiet: only the status mark takes the wait colour; on the focused row's tint (and a
        // failed one's) the quiet colour falls under 4.5:1.
        let meta = if focused || a.status == Status::Failed { theme.on_selected_quiet() } else { theme.quiet };
        let title = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(div().min_w_0().truncate().text_size(px(13.)).font_weight(if a.unseen { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).when(resting && !focused, |t| t.text_color(theme.quiet)).child(a.title.clone()))
            .children(overlap_badge(a, &agents, theme))
            .when(show_used && a.used > 0, |t| t.child(div().flex_shrink_0().text_size(px(12.)).text_color(meta).child(format!("· {}", loom_core::vault::ago(a.used)))));
        // (what changed goes on the title's line: on one of its own it pushed every row below as
        // an agent's first change came)
        let (branch, marks) = place_parts(&a.place);
        let title = title.when(!marks.is_empty(), |t| {
            let marks = div().id(("changed", id as usize)).flex_shrink_0().text_size(px(12.)).text_color(meta).child(marks);
            t.child(crate::tips::tip(marks, "± files changed, ↑ commits to push, ↓ commits to pull", None))
        });
        let title = div().flex_1().min_w_0().flex().flex_col().child(title).when_some(branch, |d, branch| d.child(div().truncate().text_size(px(12.)).text_color(meta).child(branch)));
        let placed = self.row_bounds.clone();
        let row_id = a.id;
        loom_ui::focus::ring(div(), theme)
            .child(gpui::canvas(move |b, _, _| { placed.borrow_mut().insert(row_id, b); }, |_, _, _, _| {}).absolute().inset_0())
            .id(("agent", a.id as usize))
            .role(Role::ListItem)
            .aria_label(label)
            .aria_selected(focused)
            .track_focus(&self.side_handle(format!("side-agent-{id}"), cx))
            .flex()
            .items_center()
            .relative()
            .gap(px(10.))
            .pl(px(10.))
            .when(nests, |row| row.ml(px(12.)))
            .pr(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            // Flat until it matters: a failed agent, the focused one, the pointer (a waiting one
            // says so by its mark and line, not a slab of gold).
            .map(|row| match (a.status, focused) {
                (_, true) => row.bg(theme.selected()),
                (Status::Failed, false) => row.bg(theme.err_tint()),
                _ => row,
            })
            .when(!focused, |row| row.hover(|s| s.bg(theme.hover())).active(|s| s.bg(theme.pressed())))
            // (still: Alt+↑/↓ steps through the list, and list steps don't animate)
            .when(focused, |row| row.child(super::chrome::selected_bar(theme)))
            .cursor_pointer()
            .on_click(cx.listener(move |agents, _, window, cx| agents.focus(id, window, cx)))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |agents, e: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                agents.agent_menu(id, e.position, window, cx);
            }))
            // Dragged onto another agent of its project: it takes that one's place.
            .on_drag(DraggedAgent { id, project: a.project.clone(), title: a.title.clone(), at }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .drag_over::<DraggedAgent>({
                let (project, accent) = (a.project.clone(), theme.accent);
                // Where it will land: above this row when moving up, below it when moving down.
                move |style, dragged: &DraggedAgent, _, _| match (dragged.project == project, dragged.at.cmp(&at)) {
                    (true, std::cmp::Ordering::Greater) => style.border_t_2().border_color(accent),
                    (true, std::cmp::Ordering::Less) => style.border_b_2().border_color(accent),
                    _ => style,
                }
            })
            .on_drop(cx.listener(move |agents, dragged: &DraggedAgent, _, _| agents.drop_agent(dragged, id)))
            .child(status_mark(a, theme, still))
            .child(match renaming {
                Some(input) => div().flex_1().key_context("Rename").child(input).into_any_element(),
                None => title.into_any_element(),
            })
            .children(setting_marks(a, muted, "row", theme))
    }

    /// The focused agent's row scrolled into the sidebar's view once, after it became focused
    /// (by Ctrl+Tab, Alt+↓, Ctrl+1…9 or a click).
    pub(super) fn reveal_focused(&mut self) {
        let focused = self.focused();
        if focused == self.revealed {
            return;
        }
        let Some(id) = focused else {
            self.revealed = None;
            return;
        };
        // Not listed yet (just made): its row comes once loomd lists it.
        if !self.agents().iter().any(|a| a.id == id) {
            return;
        }
        // Another agent focused before the last one showed: its own tries.
        if self.reveal_tries.0 != Some(id) {
            self.reveal_tries = (Some(id), 0);
        }
        // Once, just after it became focused: a row not drawn by then (its project folded)
        // is left, or unfolding a project later would yank the list to it.
        self.reveal_tries.1 += 1;
        if self.reveal_row(id) || self.reveal_tries.1 >= 3 {
            self.revealed = focused;
            self.reveal_tries = (None, 0);
        }
    }

    /// Agent `id`'s row scrolled into the sidebar's view; false if it isn't drawn yet.
    pub(super) fn reveal_row(&mut self, id: u32) -> bool {
        let view = self.sidebar_scroll.bounds();
        // Drawn yet (a first frame has no bounds): tried again on the next.
        let Some(row) = self.row_bounds.borrow().get(&id).copied() else { return false };
        if view.size.height <= px(0.) {
            return false;
        }
        let mut offset = self.sidebar_scroll.offset();
        if row.top() < view.top() {
            offset.y += view.top() - row.top();
        } else if row.bottom() > view.bottom() {
            offset.y -= row.bottom() - view.bottom();
        }
        self.sidebar_scroll.set_offset(offset);
        true
    }

    /// The sidebar's list (the agents and projects, or the Notes chats), as its `Part` draws it.
    pub(super) fn side_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        // Tab comes back into the list where the focus last was in it, however it got there.
        if let Some(key) = self.side_focused(window, cx) {
            self.side_cursor = Some(key);
        }
        let theme = Theme::of(cx);
        let synced = self.feeds.agents.as_ref().is_some_and(Feed::synced);
        // Under the pointer or the keyboard the rows hold still: a waiting agent going up (or
        // back) would move a row between aim and click. Let go, they take their order at once.
        let holding = self.side_hovered || self.side_focused(window, cx).is_some();
        let (agents, all_projects) = if holding {
            let (projects, ids) = &self.side_drawn;
            (std::rc::Rc::new(in_held_order(&self.agents(), ids, |a| a.id)), std::rc::Rc::new(in_held_order(&self.projects(), projects, |p| p.path.clone())))
        } else {
            (self.agents(), self.projects())
        };
        self.side_drawn = (all_projects.iter().map(|p| p.path.clone()).collect(), agents.iter().map(|a| a.id).collect());
        // The one row marked selected: the focused agent's while its chat shows (not under
        // Home, Notes or a page), in Open when listed there, else under its project.
        let focused = self.focused().filter(|_| self.view == View::Workshop && self.page.is_none());
        let dark = theme.window.l < 0.5;
        let paths: Vec<PathBuf> = all_projects.iter().map(|p| p.path.clone()).collect();
        let mut icons = HashMap::new();
        for p in &paths {
            let icon = self.project_icons.entry((p.clone(), dark)).or_insert_with(|| loom_core::project_icon::ready(p, &paths, dark)).clone();
            if icon.is_none() && !self.icons_asked {
                // Its logo is still looked for: asked again in a moment.
                self.icons_asked = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                    this.update(cx, |a, cx| {
                        a.project_icons.retain(|_, icon| icon.is_some());
                        a.icons_asked = false;
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            icons.insert(p.clone(), icon);
        }
        // Open: the working set (resting ones too, dimmed), numbered for Ctrl+1…9 (never moved:
        // a helper nested under its agent keeps its own number, so the drawn ones can skip).
        let open_rows = self.open_rows(&agents);
        let numbers = self.open_ids(&agents);
        let running: Vec<&SideAgent> = open_rows.iter().map(|(a, _)| *a).collect();
        // The rows ↑/↓ go through, in the order they are drawn (one tab stop among them).
        let mut order: Vec<SharedString> = vec!["side-overview".into()];
        if !self.bare() {
            order.push("side-running".into());
        }
        if !self.running_folded {
            order.extend(running.iter().map(|a| SharedString::from(format!("side-run-{}", a.id))));
        }
        if !self.bare() {
            order.push("side-projects".into());
        }
        if !self.projects_folded {
            for p in all_projects.iter() {
                order.push(format!("side-project-{}", p.path.display()).into());
                if !p.collapsed {
                    let mine: Vec<(u32, Option<u32>)> = agents.iter().filter(|a| a.project == p.path).map(|a| (a.id, a.parent)).collect();
                    order.extend(nested(&mine).into_iter().map(|(id, _)| SharedString::from(format!("side-agent-{id}"))));
                }
            }
        }
        crate::tips::retain(|key| !key.starts_with("side-") || order.contains(key));
        self.side_order = order;
        let mut list = div()
            .id("agents")
            .role(Role::List)
            .aria_label("Agents")
            .key_context("SideList")
            .on_action(cx.listener(|a, _: &SideUp, window, cx| a.side_step(-1, window, cx)))
            .on_action(cx.listener(|a, _: &SideDown, window, cx| a.side_step(1, window, cx)))
            // Not on an agent's row (a project's, or the rename box): the key is its.
            .on_action(cx.listener(|a, _: &PeekAgent, window, cx| match a.side_agent(window, cx) {
                Some(id) => a.peek(id, window, cx),
                None => cx.propagate(),
            }))
            .flex()
            .flex_col();
        if agents.is_empty() && !synced {
            list = list.child(div().p(px(16.)).text_color(theme.quiet).child("Starting loom's background service…"));
        }
        // One pulse per working agent: its row in Open breathes, its row under its project only
        // while Open doesn't show it; none while the window isn't in front.
        let still = cx.reduce_motion() || !window.is_window_active();
        // Home on top (the new agent and project rows sit at the foot).
        list = list.child(side_row("overview-row", "Home", "Ctrl+Alt+3", self.view == View::Overview, &theme).track_focus(&self.side_handle("side-overview", cx)).on_click(|_, window, cx| window.dispatch_action(Box::new(ShowOverview), cx)));
        // (no project yet: one thing to do, open one, which Home says)
        let bare = self.bare();
        // Open is always there else (the working set); its count says how many work or wait.
        list = list.when(!bare, |d| d.child(self.section_head("running", "Open", open_count(&running), self.running_folded, &theme, cx)));
        if !self.running_folded {
            for (a, nests) in &open_rows {
                let icon = icons.get(&a.project).cloned().flatten();
                let number = numbers.iter().position(|id| *id == a.id).filter(|i| *i < 9).map(|i| i + 1);
                list = list.child(self.running_row(a, number, *nests, focused == Some(a.id), still, icon, &theme, cx));
            }
        }
        let shown_in_open: Vec<u32> = if self.running_folded { Vec::new() } else { running.iter().map(|a| a.id).collect() };
        let holds = move |id: u32| still || shown_in_open.contains(&id);
        let in_open = !self.running_folded && running.iter().any(|a| Some(a.id) == focused);
        let focused = focused.filter(|_| !in_open);
        list = list.when(!bare, |d| d.child(self.section_head("projects", "Projects", all_projects.len().to_string(), self.projects_folded, &theme, cx)));
        if !self.projects_folded {
            for p in all_projects.iter() {
                let mine: Vec<&SideAgent> = agents.iter().filter(|a| a.project == p.path).collect();
                let icon = icons.get(&p.path).cloned().flatten();
                list = list.child(self.project_card(p, &mine, focused, &holds, icon, &theme, cx));
            }
        }
        // Away mode on: said at the top of the sidebar, with the button that ends it.
        let away_until = self.settings()["away_until"].as_u64().unwrap_or(0);
        let away_banner = (away_until > loom_core::state::now()).then(|| {
            div()
                .id("away")
                .role(Role::Group)
                .aria_label("Away: Claude decides its own questions and notes them on the board; permissions still wait for you.")
                .flex()
                .items_center()
                .gap(px(8.))
                .mb(px(6.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(theme.wait.opacity(0.18))
                .text_size(px(12.))
                .child(div().flex_1().min_w_0().child(format!("Away until {}: agents decide", loom_core::settings::clock(away_until))))
                .child(loom_ui::button::small("away-end", "End", &theme, |_, _| conn::command("loom window", "set_settings", json!({ "changes": { "away_until": 0 } }))).flex_shrink_0().text_size(px(12.)).aria_label("End away mode"))
        });
        self.reveal_focused();
        // Drawn again below: a row not drawn this frame (a folded project) has no place.
        self.row_bounds.borrow_mut().clear();
        let bar = libnevis::scrollbar::vertical("sidebar-bar", &self.sidebar_scroll).color(Theme::of(cx).fg);
        let scrolled = div()
            .id("sidebar")
            .size_full()
            .pb(px(8.))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            // Entering keeps the order as drawn (no redraw needed); leaving lets it go.
            .on_hover(cx.listener(|a, hovered: &bool, _, cx| {
                a.side_hovered = *hovered;
                if !hovered {
                    cx.notify();
                }
            }))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(|a, e: &gpui::MouseDownEvent, window, cx| if a.view != View::Notes { a.sidebar_menu(e.position, window, cx) }))
            .children(away_banner)
            .map(|d| match (self.view, self.notes.clone()) {
                (View::Notes, Some(notes)) => d.child(notes.update(cx, |n, cx| n.side(cx))),
                _ => d.child(list),
            });
        // The bar over the scrolling list, not inside it (it would scroll away with it).
        div().relative().size_full().child(scrolled).child(bar).into_any_element()
    }
}

/// A place ("main · 3 changed ↑1", core's `Repo::summary`, after its repository's name in a
/// project with several) as its row shows it: the branch, unless it is the usual one, and
/// what changed ("±3 ↑1").
// shortcut: "main"/"master" by name; compare with the repo's default branch if a project on
// trunk or develop shows it on every row.
fn place_parts(place: &str) -> (Option<String>, String) {
    let (at, arrows) = place.find(" ↑").or_else(|| place.find(" ↓")).map_or((place, ""), |i| place.split_at(i));
    let (branch, changed) = at.strip_suffix(" changed").and_then(|p| p.rsplit_once(" · ")).map_or((at, None), |(branch, n)| (branch, Some(format!("±{n}"))));
    let marks = changed.into_iter().chain((!arrows.is_empty()).then(|| arrows.trim().to_owned())).collect::<Vec<_>>().join(" ");
    (Some(branch.to_owned()).filter(|b| !matches!(b.as_str(), "" | "main" | "master")), marks)
}

/// What the user set on an agent, for its row's label.
fn kept_said(a: &SideAgent, muted: bool) -> String {
    format!("{}{}", if a.awake { ", kept awake" } else { "" }, if muted { ", desktop notices muted" } else { "" })
}

/// The same as marks at the row's end: quiet (the gold is for what needs the user), each with
/// its tooltip. `list`: Open's or the projects', an agent is in both.
fn setting_marks(a: &SideAgent, muted: bool, list: &str, theme: &Theme) -> Vec<gpui::AnyElement> {
    let mark = |on: bool, name: &str, icon: &'static str, says: &'static str| {
        on.then(|| crate::tips::tip(div().id(SharedString::from(format!("{name}-{list}-{}", a.id))).flex_shrink_0().child(crate::icons::icon(icon, theme.quiet, 14.)), says, None).into_any_element())
    };
    [mark(muted, "muted", crate::icons::BELL_OFF, "Its desktop notices are muted"), mark(a.awake, "awake", crate::icons::CUP, "Kept awake: it doesn't rest when idle")].into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::{in_held_order, place_parts};

    #[test]
    fn a_place_gives_its_changes_to_the_title_and_the_usual_branch_no_line() {
        let parts = |place: &str| {
            let (branch, marks) = place_parts(place);
            (branch.unwrap_or_default(), marks)
        };
        let pair = |branch: &str, marks: &str| (branch.to_owned(), marks.to_owned());
        assert_eq!(parts(""), pair("", ""));
        assert_eq!(parts("main"), pair("", ""));
        assert_eq!(parts("main · 3 changed"), pair("", "±3"));
        assert_eq!(parts("main ↓2"), pair("", "↓2"));
        assert_eq!(parts("fix-login · 12 changed ↑1 ↓2"), pair("fix-login", "±12 ↑1 ↓2"));
        assert_eq!(parts("api · main · 1 changed"), pair("api · main", "±1"));
    }

    #[test]
    fn held_rows_keep_their_order_and_new_ones_go_last() {
        // 3 went up as it started waiting: drawn as held (1, 2, 3); 4 is new, after them.
        assert_eq!(in_held_order(&[3, 1, 4, 2], &[1, 2, 3], |n| *n), vec![1, 2, 3, 4]);
        // One gone since is skipped; nothing held: the order as given.
        assert_eq!(in_held_order(&[2, 1], &[1, 5, 2], |n| *n), vec![1, 2]);
        assert_eq!(in_held_order(&[2, 1], &[], |n: &i32| *n), vec![2, 1]);
    }
}
