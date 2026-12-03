//! The window's frame around the views: resize edges, a dragged agent, the dock, calm mode's rail, the hint bar and status marks.

use super::*;

/// A row of the sidebar's own (Overview, New agent…): its label, its keys at the right.
pub(super) fn side_row(id: &'static str, label: &'static str, keys: &'static str, on: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    loom_ui::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_keyshortcuts(keys)
        .aria_selected(on)
        .flex()
        .items_center()
        .gap(px(8.))
        .mx(px(8.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .relative()
        .when(on, |d| d.bg(theme.fg.opacity(0.09)).child(div().absolute().left(px(2.)).top(px(7.)).bottom(px(7.)).w(px(3.)).rounded_full().bg(theme.accent)))
        .when(!on, |d| d.hover(|d| d.bg(theme.fg.opacity(0.05))))
        .active(|d| d.bg(theme.fg.opacity(0.1)))
        .child(div().flex_1().child(label))
        .child(div().text_size(px(12.)).text_color(theme.quiet).child(keys))
}

/// A side's edge being dragged to resize it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Resize {
    Sidebar,
    Files,
}

impl Render for Resize {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Agents {
    /// A side's edge: 6 px to grab (a resize cursor, a line in the accent while hovered or
    /// dragged); a double click puts the width back.
    pub(super) fn edge(&self, side: Resize, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let accent = theme.accent;
        div()
            .id(match side {
                Resize::Sidebar => "sidebar-edge",
                Resize::Files => "files-edge",
            })
            .flex_shrink_0()
            .w(px(6.))
            .h_full()
            .flex()
            .justify_center()
            .cursor(gpui::CursorStyle::ResizeColumn)
            .group("edge")
            .child(div().w(px(2.)).h_full().rounded_full().group_hover("edge", move |d| d.bg(accent.opacity(0.5))))
            .on_drag(side, |side, _, _, cx| cx.new(|_| *side))
            .on_click(cx.listener(move |a, e: &gpui::ClickEvent, _, cx| {
                if e.click_count() >= 2 {
                    match side {
                        Resize::Sidebar => a.sidebar_width = SIDEBAR_WIDTH,
                        Resize::Files if a.view == View::Notes => a.notes_width = crate::files::PANEL_WIDTH,
                        Resize::Files => a.files.update(cx, |f, _| f.width = crate::files::PANEL_WIDTH),
                    }
                    a.save_widths(cx);
                    cx.notify();
                }
            }))
    }
}

/// An agent being dragged to another place in its project: its id, its project, and its title
/// (drawn under the pointer).
#[derive(Clone)]
pub(super) struct DraggedAgent {
    pub(super) id: u32,
    pub(super) project: PathBuf,
    pub(super) title: String,
    /// Its place among its project's agents as the drag began.
    pub(super) at: usize,
}

impl Render for DraggedAgent {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div().w(px(260.)).px(px(10.)).py(px(6.)).rounded(px(8.)).bg(theme.bubble).border_1().border_color(theme.accent).text_color(theme.fg).opacity(0.9).child(self.title.clone())
    }
}

impl Agents {
    /// Under the island: the pinned job's output, when one is.
    pub(super) fn dock(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(self.tray.clone())
            .children(self.hint_bar(window, cx))
            .children(self.calm_line(cx))
    }

    /// Calm mode is on (Settings' `calm`).
    pub(super) fn calm(&self) -> bool {
        self.settings()["calm"] == true
    }

    /// The agent drawn in the middle: the focused one, unless a page or the home covers it.
    pub(super) fn shown_agent(&self) -> Option<u32> {
        self.focused().filter(|_| self.page.is_none() && self.view == View::Workshop)
    }

    /// Calm mode's rail, in place of the left strip and the sidebar: a mark for each agent
    /// that needs the user (calm.rs), its project's icon with its state on it; a click goes
    /// to it.
    pub(super) fn calm_rail(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let dark = theme.window.l < 0.5;
        let agents = self.agents();
        // (the agent in the middle, if one is: a page or the home hides it, and then it counts)
        let marks = crate::calm::marks(&agents, self.shown_agent());
        let reduce = cx.reduce_motion();
        div()
            .id("calm-rail")
            .role(Role::List)
            .aria_label("Agents that need you")
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .pt(px(14.))
            .children(marks.into_iter().map(|a| {
                let id = a.id;
                let icon = self.project_icons.get(&(a.project.clone(), dark)).cloned().flatten();
                let label = format!("{}, {}: {}", a.title, a.project_name, Self::doing(a));
                loom_ui::focus::ring(div(), theme)
                    .id(("calm-mark", id as usize))
                    .role(Role::ListItem)
                    .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(format!("calm-mark-{id}"), cx), label, None))
                    .p(px(3.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.fg.opacity(0.06)))
                    .on_click(cx.listener(move |agents, _, window, cx| agents.focus(id, window, cx)))
                    .child(Self::project_icon(&a.project_name, icon, 28., Some(status_mark(a.status, theme, reduce)), theme))
            }))
    }

    /// Calm mode's one line at the foot (calm.rs); a click on it leaves calm mode.
    pub(super) fn calm_line(&self, cx: &App) -> Option<gpui::Stateful<gpui::Div>> {
        if !self.calm() || !self.drawn {
            return None;
        }
        let theme = Theme::of(cx);
        let line = crate::calm::line(&self.agents(), self.shown_agent());
        Some(
            div()
                .id("calm-line")
                // (a line to read; Ctrl+B . leaves, the click is a shortcut for the mouse)
                .role(Role::Label)
                .aria_label(line.clone())
                .px(px(12.))
                .pt(px(6.))
                .text_size(px(12.))
                .text_color(theme.quiet)
                .cursor_pointer()
                .hover(|d| d.text_color(theme.fg))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleCalm), cx))
                .child(line),
        )
    }

    /// A slim bar under the tray: the keys that matter where the focus is, as bound now (the
    /// window's own where the focus has none, a dialog's); always there at one height, so it
    /// never comes and goes; none when Settings hide it.
    pub(super) fn hint_bar(&self, window: &Window, cx: &App) -> Option<gpui::Stateful<gpui::Div>> {
        if self.settings()["hint_bar"] == false || self.settings()["calm"] == true {
            return None;
        }
        let theme = Theme::of(cx);
        let focus = window.focused(cx);
        // Its turn under way (a question waits inside one too): Esc stops it.
        let busy = self.focused().and_then(|id| self.agents().iter().find(|a| a.id == id).map(|a| matches!(a.status, Status::Working | Status::Starting | Status::Blocked))).unwrap_or(false);
        let bound = |pane: Option<Pane>, focus: Option<&gpui::FocusHandle>| -> Vec<(String, &'static str)> {
            hints(pane, busy)
                .into_iter()
                .filter_map(|(what, action)| {
                    let key = match focus {
                        Some(focus) => loom_ui::kbd::binding_in(&*action, focus, window),
                        // (the root's: GPUI's own lookup goes by the last drawn context, empty after a frame)
                    None => loom_ui::kbd::binding_in(&*action, &self.focus_handle, window),
                    };
                    Some((key?, what))
                })
                .take(5)
                .collect()
        };
        // (not on the first frame: the keys are looked up from what was drawn last)
        let mut keys = if self.drawn { bound(pane_of(&window.context_stack()), focus.as_ref()) } else { Vec::new() };
        if keys.is_empty() && self.drawn {
            keys = bound(None, None);
        }
        Some(
            div()
                .id("hint-bar")
                .role(Role::List)
                .aria_label("Keys for where you are")
                .flex()
                .flex_wrap()
                .h(px(24.))
                .overflow_hidden()
                .gap(px(16.))
                .px(px(12.))
                .pt(px(6.))
                .text_size(px(12.))
                .text_color(theme.quiet)
                .children(keys.into_iter().enumerate().map(|(i, (key, what))| {
                    div()
                        .id(("hint", i))
                        .role(Role::ListItem)
                        .aria_label(format!("{key}: {what}"))
                        .flex()
                        .gap(px(6.))
                        .child(div().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_color(theme.fg.opacity(0.8)).child(key))
                        .child(what)
                })),
        )
    }
}

/// The Open section's count: how many, how many of them work, and how many wait for the
/// user ("3 · 1 working · 1 waiting"); done ones aren't counted apart (a resting one isn't
/// in the section at all).
pub(super) fn open_count(open: &[&SideAgent]) -> String {
    let working = open.iter().filter(|a| matches!(a.status, Status::Working | Status::Starting)).count();
    let waiting = open.iter().filter(|a| a.status == Status::Blocked).count();
    let mut said = open.len().to_string();
    if working > 0 {
        said.push_str(&format!(" · {working} working"));
    }
    if waiting > 0 {
        said.push_str(&format!(" · {waiting} waiting"));
    }
    said
}

/// The panes the hint bar knows, by where the focus is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Pane {
    Chat,
    Sidebar,
    Files,
    Review,
}

/// The pane holding the focus, from the key contexts on its path (the innermost known one).
pub(super) fn pane_of(stack: &[gpui::KeyContext]) -> Option<Pane> {
    const PANES: [(&str, Pane); 5] = [("Review", Pane::Review), ("FileTree", Pane::Files), ("Files", Pane::Files), ("SideList", Pane::Sidebar), ("Chat", Pane::Chat)];
    stack.iter().rev().find_map(|context| PANES.iter().find(|(name, _)| context.contains(name)).map(|(_, pane)| *pane))
}

/// What the hint bar offers in `pane` (none: wherever else the focus is), most used first;
/// those with no key there are left out. Stopping and sending into the turn only while the
/// agent in view is `busy`.
pub(super) fn hints(pane: Option<Pane>, busy: bool) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    match pane {
        Some(Pane::Chat) if busy => vec![("stop", Box::new(crate::chat::Stop)), ("send into the turn", Box::new(crate::chat::SendNow)), ("next mode", Box::new(crate::chat::NextMode)), ("find", Box::new(crate::chat::Find)), ("every action", Box::new(Palette))],
        Some(Pane::Chat) => vec![("next mode", Box::new(crate::chat::NextMode)), ("find", Box::new(crate::chat::Find)), ("every action", Box::new(Palette))],
        Some(Pane::Sidebar) => vec![("next", Box::new(SideDown)), ("previous", Box::new(SideUp)), ("rename", Box::new(Rename)), ("its menu", Box::new(RowMenu)), ("close", Box::new(CloseAgent))],
        Some(Pane::Files) => vec![("open", Box::new(crate::files::TreeOpen)), ("unfold", Box::new(crate::files::TreeIn)), ("rename", Box::new(crate::files::TreeRename)), ("trash", Box::new(crate::files::TreeTrash)), ("find a file", Box::new(FindFile))],
        Some(Pane::Review) => vec![("next", Box::new(crate::review::NextHunk)), ("previous", Box::new(crate::review::PreviousHunk)), ("viewed", Box::new(crate::review::ViewedFile)), ("revert", Box::new(crate::review::RevertHunk)), ("comment", Box::new(crate::review::CommentHere)), ("send comments", Box::new(crate::review::SendComments)), ("close", Box::new(crate::review::CloseReview))],
        None => vec![("every action", Box::new(Palette)), ("go to an agent", Box::new(GoToAgent)), ("new agent", Box::new(NewAgent)), ("every key", Box::new(ShowCheatsheet))],
    }
}

/// Whether the window's appearance (the desktop's) is dark.
pub(super) fn appearance_dark(window: &Window) -> bool {
    matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)
}

/// Keys with nothing focused: GPUI dispatches them from the window's root, above the `Window`
/// and `Agents` key contexts, so their bindings match nothing there. The same with the focus on
/// something not drawn (a chat hidden behind a page, the board, the overview): treated as none. As gpui-base's Root does
/// for Tab: a key no binding took, with nothing focused, moves the focus (Tab, Shift+Tab), or
/// gives it to the window's root and runs the key again there (Ctrl+Shift+P and the rest).
pub(super) fn unfocused_tab(window: &Window, cx: &mut Context<Agents>) -> gpui::Subscription {
    let handle = window.window_handle();
    cx.observe_keystrokes(move |agents, event, window, cx| {
        if event.action.is_some() || window.window_handle() != handle || agents.focus_handle.contains_focused(window, cx) {
            return;
        }
        let bound_to = |action: &dyn gpui::Action, cx: &App| {
            cx.key_bindings().borrow().bindings_for_action(action).any(|b| b.match_keystrokes(std::slice::from_ref(&event.keystroke)) == Some(false))
        };
        if bound_to(&loom_ui::focus::Next, cx) {
            window.focus_next(cx);
        } else if bound_to(&loom_ui::focus::Previous, cx) {
            window.focus_prev(cx);
        } else if event.keystroke.modifiers.modified() || event.keystroke.key.starts_with('f') && event.keystroke.key.len() > 1 {
            // (only shortcuts: a letter typed with nothing focused is no command)
            agents.focus_handle.focus(window, cx);
            let keystroke = event.keystroke.clone();
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            });
        }
    })
}

/// `status` as the sidebar draws it: a ring while starting, working or resting (in the
/// accent while it works), a small dot when done, a diamond while it waits for you, a square
/// when it failed.
pub(super) fn status_mark(status: Status, theme: &Theme, reduce: bool) -> gpui::AnyElement {
    // What works breathes (every working agent in step, on the GPU); the rest stays still.
    if matches!(status, Status::Working | Status::Starting) {
        return div().flex_shrink_0().size(px(9.)).child(loom_ui::motion::breathing(crate::icons::MARK_RING, theme.accent, 9., reduce)).into_any_element();
    }
    status_shape(status, theme).into_any_element()
}

pub(super) fn status_shape(status: Status, theme: &Theme) -> gpui::Div {
    let base = div().flex_shrink_0().size(px(9.)).flex().items_center().justify_center();
    match status {
        Status::Working | Status::Starting => base.child(div().size(px(9.)).rounded_full().border_2().border_color(theme.accent)),
        Status::Suspended => base.child(div().size(px(9.)).rounded_full().border_1().border_color(theme.fg.opacity(0.45))),
        Status::Idle => base.child(div().size(px(6.)).rounded_full().bg(theme.ok)),
        // shortcut: a square, not a 45° diamond (GPUI turns no boxes); the colour tells it.
        Status::Blocked => base.child(div().size(px(8.)).rounded(px(2.)).bg(theme.wait)),
        Status::Failed => base.child(div().size(px(8.)).rounded(px(1.)).bg(theme.err)),
    }
}
