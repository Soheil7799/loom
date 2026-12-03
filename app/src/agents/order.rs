//! The agents' order: stepping through them, closing, reopening, renaming and moving them.

use super::*;

impl Agents {
    pub(super) fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.order();
        if order.is_empty() {
            return;
        }
        let at = self.focused.and_then(|id| order.iter().position(|o| *o == id));
        let next = match at {
            Some(at) => (at as isize + by).rem_euclid(order.len() as isize) as usize,
            None => 0,
        };
        self.focus(order[next], window, cx);
    }

    /// Ctrl+n: the nth agent of Open as the sidebar numbers it (those loomd lists).
    pub(super) fn running_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let agents = self.agents();
        if let Some(&id) = self.running.iter().filter(|id| agents.iter().any(|a| a.id == **id)).nth(n) {
            self.focus(id, window, cx);
        }
    }

    /// Agent `agent` removed: stopped, out of its project, into the closed conversations.
    /// Refused while it works (it would cut its turn).
    pub(super) fn close_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = working::refusal(&self.agent_item(agent), false) {
            return self.show_toast(why.into(), cx);
        }
        conn::command("loom window", "close_agent", json!({ "agent": agent.to_string() }));
        // Split view: its pane goes, the one in its place focused if it was.
        let next = grid::remove(&mut self.panes, agent);
        self.chats.remove(&agent);
        self.lay_out_split(cx);
        if self.focused == Some(agent) {
            self.shown = None;
            self.focused = None;
            match next {
                Some(next) => self.focus(next, window, cx),
                // The chat's composer had the focus: the shell takes it back, so keys still work.
                None => self.focus_handle.focus(window, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn reopen(&mut self, _: &ReopenClosed, _: &mut Window, _: &mut Context<Self>) {
        let newest = self.feeds.closed.as_ref().and_then(|f| f.items().first().and_then(|c| c["id"].as_str().map(str::to_owned)));
        if let Some(session) = newest {
            conn::command("loom window", "reopen", json!({ "session": session }));
        }
    }

    pub(super) fn rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.side_agent(window, cx).or(self.focused()) {
            self.rename_agent(agent, window, cx);
        }
    }

    pub(super) fn rename_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.agents().iter().find(|a| a.id == agent).cloned().map(|a| a.title).unwrap_or_default();
        let input = crate::field::new("New name", "A name for the agent", cx);
        input.update(cx, |i, cx| {
            i.set_text(&title, cx);
            i.select_all(cx);
        });
        cx.subscribe_in(&input, window, move |agents, _, e: &InputEvent, window, cx| {
            let InputEvent::Submit(name) = e else { return };
            conn::command("loom window", "rename", json!({ "agent": agent.to_string(), "title": name.trim() }));
            agents.renaming = None;
            agents.focus_handle.focus(window, cx);
            cx.notify();
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.renaming = Some((agent, input));
        cx.notify();
    }

    pub(super) fn cancel_rename(&mut self, _: &CancelRename, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// `dragged` dropped on agent `onto`: moved to its place, if both are of one project.
    pub(super) fn drop_agent(&mut self, dragged: &DraggedAgent, onto: u32) {
        let mine: Vec<u32> = self.agents().iter().filter(|a| a.project == dragged.project).map(|a| a.id).collect();
        if let (Some(from), Some(to)) = (mine.iter().position(|a| *a == dragged.id), mine.iter().position(|a| *a == onto)) {
            let by = to as i64 - from as i64;
            if by != 0 {
                conn::command("loom window", "move_agent", json!({ "agent": dragged.id.to_string(), "by": by }));
            }
        }
    }

    pub(super) fn move_by(&mut self, by: i64) {
        if let Some(agent) = self.focused() {
            conn::command("loom window", "move_agent", json!({ "agent": agent.to_string(), "by": by }));
        }
    }
}
