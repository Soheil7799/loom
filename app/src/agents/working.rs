//! The Open list: the user's working set. An agent stays in it until the user takes it out,
//! whether it works, waits or rests; it is kept across restarts (by each agent's session, in
//! the window's file beside the widths), with the agent in view and the split panes.
//! Ctrl+W rests an agent and takes it out (it stays in its project's list); Ctrl+Shift+W
//! removes it (order.rs's close).

use super::*;

/// What Open is after loomd's agents changed. `listed`: every agent now, each with whether
/// it has a process (not resting); `awake`: those that had one last time; `keep`: one still to
/// be listed (just made, focused). Gone agents leave; one that wakes joins at the end (a
/// schedule, another agent); one resting stays.
pub(super) fn follow(open: &mut Vec<u32>, awake: &mut Vec<u32>, listed: &[(u32, bool)], keep: Option<u32>) {
    open.retain(|id| Some(*id) == keep || listed.iter().any(|(a, _)| a == id));
    let now: Vec<u32> = listed.iter().filter(|(_, live)| *live).map(|(id, _)| *id).collect();
    for id in &now {
        if !awake.contains(id) && !open.contains(id) {
            open.push(*id);
        }
    }
    *awake = now;
}

/// Open as kept: its agents, the one in view and the split's panes, each by session
/// (`cards`: the overview feed's items). Agents with no conversation yet are left out.
pub(super) fn kept(open: &[u32], focused: Option<u32>, panes: &[u32], cards: &[Value]) -> Value {
    json!({ "open": grid::to_set(open, cards), "focused": grid::to_set(&Vec::from_iter(focused), cards), "panes": grid::to_set(panes, cards) })
}

/// What `kept` saved, among the agents there are now: Open's agents, the one that was in
/// view, and the split's panes (none: not split).
pub(super) fn restored(saved: &Value, cards: &[Value]) -> (Vec<u32>, Option<u32>, Vec<u32>) {
    let set = |key: &str| saved[key].as_array().cloned().unwrap_or_default();
    let open = grid::from_set(&set("open"), cards, usize::MAX);
    let focused = grid::from_set(&set("focused"), cards, 1).first().copied().filter(|f| open.contains(f));
    let panes = grid::from_set(&set("panes"), cards, grid::MOST).into_iter().filter(|p| open.contains(p)).collect::<Vec<_>>();
    (open, focused, if panes.len() < 2 { Vec::new() } else { panes })
}

impl Agents {
    /// Open as it was, once loomd's agents and their sessions are known (from the start, with
    /// nothing kept: as good as restored). The agents rest until opened; the home shows them
    /// (Where you left off) and going to the workshop brings back the one in view.
    pub(super) fn restore_open(&mut self, cx: &mut Context<Self>) {
        let synced = |f: &Option<Feed>| f.as_ref().is_some_and(Feed::synced);
        if self.open_restored || !synced(&self.feeds.agents) || !synced(&self.feeds.overview) {
            return;
        }
        self.open_restored = true;
        let Some(saved) = self.open_saved.take() else { return };
        let cards = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let (open, focused, panes) = restored(&saved, &cards);
        if open.is_empty() {
            return;
        }
        self.running = open.clone();
        self.resume = focused.map(|f| (f, panes));
        // Each one's last reply: from loomd if it has it, else from Claude's own file of the
        // conversation (read off the window's thread: a long one is megabytes).
        let sessions: Vec<(u32, Option<String>, Option<String>)> = open
            .iter()
            .map(|id| {
                let card = cards.iter().find(|c| c["id"].as_str() == Some(&id.to_string()));
                let field = |key: &str| card.and_then(|c| c[key].as_str()).map(str::to_owned);
                (*id, field("reply"), field("session"))
            })
            .collect();
        let digest = self.digest.clone();
        let read = cx.background_executor().spawn(async move {
            // (its start only: the card shows a line of it)
            sessions.into_iter().map(|(id, reply, session)| (id, reply.or_else(|| session.and_then(|s| loom_core::compacted::last_reply(&s))).unwrap_or_default().chars().take(240).collect())).collect::<Vec<_>>()
        });
        cx.spawn(async move |_, cx| {
            let replies = read.await;
            digest.update(cx, |d, cx| d.left_off(replies, focused, cx));
        })
        .detach();
    }

    /// Open, the agent in view and the panes written to the window's file when they changed
    /// (never before Open was restored: it would write over what is to be restored).
    pub(super) fn keep_open(&mut self, cx: &mut Context<Self>) {
        if !self.open_restored {
            return;
        }
        let cards = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let kept = kept(&self.running, self.focused().or(self.resume.as_ref().map(|r| r.0)), &self.panes, &cards);
        if kept != self.open_kept {
            self.open_kept = kept;
            self.save_widths(cx);
        }
    }

    /// Ctrl+W: the agent in front rests (its process stopped) and leaves Open; it stays in its
    /// project's list, a click brings it back. Not while it works: that would cut its turn.
    pub(super) fn rest(&mut self, _: &RestAgent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.focused() {
            self.rest_agent(agent, window, cx);
        }
    }

    pub(super) fn rest_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let item = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&agent.to_string())).cloned()).unwrap_or_default();
        if item["busy"] == true {
            return self.show_toast("It is working: stop it first (Esc), then Ctrl+W rests it.".into(), cx);
        }
        if item["status"] != "suspended" {
            conn::command("loom window", "suspend", json!({ "agent": agent.to_string() }));
        }
        self.running.retain(|id| *id != agent);
        // Split view: its pane goes, the one in its place focused; alone, the home shows (the
        // next agent's chat would wake it).
        let next = grid::remove(&mut self.panes, agent);
        self.lay_out_split(cx);
        if self.focused == Some(agent) {
            self.shown = None;
            self.focused = None;
            match next {
                Some(next) => self.focus(next, window, cx),
                None => self.focus_handle.focus(window, cx),
            }
        }
        self.keep_open(cx);
        cx.notify();
    }

    /// Back to the workshop with nothing in view after a start: the agent that was, and its
    /// split, brought back.
    pub(super) fn resume_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((agent, _)) = self.resume.clone() else { return false };
        if self.shown.is_some() || !self.agents().iter().any(|a| a.id == agent) {
            return false;
        }
        self.focus(agent, window, cx);
        true
    }

    /// The first agent opened after a start: the split it was in comes back with it.
    pub(super) fn resume_split(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, panes)) = self.resume.take() else { return };
        if self.panes.is_empty() && panes.contains(&agent) {
            for &pane in &panes {
                self.chat_of(pane, window, cx);
            }
            self.panes = panes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_keeps_resting_agents_and_takes_in_waking_ones() {
        let (mut open, mut awake) = (vec![1, 2], vec![1, 2]);
        // 2 rests, 3 is new and starting, 4 is new and resting (restored, never opened)
        follow(&mut open, &mut awake, &[(1, true), (2, false), (3, true), (4, false)], None);
        assert_eq!(open, [1, 2, 3], "a resting agent stays; a waking one joins; a resting new one doesn't");
        // taken out (Ctrl+W) while it still runs: not back until it rests and wakes again
        open.retain(|id| *id != 1);
        follow(&mut open, &mut awake, &[(1, true), (2, false), (3, true), (4, false)], None);
        assert_eq!(open, [2, 3]);
        follow(&mut open, &mut awake, &[(1, false), (2, false), (3, true), (4, false)], None);
        follow(&mut open, &mut awake, &[(1, true), (2, false), (3, true), (4, false)], None);
        assert_eq!(open, [2, 3, 1], "woken again (a schedule): back in Open, at the end");
        // removed: gone from loomd, gone from Open; one just made and not listed yet kept
        open.push(9);
        follow(&mut open, &mut awake, &[(1, true), (3, true)], Some(9));
        assert_eq!(open, [3, 1, 9]);
    }

    #[test]
    fn open_comes_back_by_session_after_a_restart() {
        let before = [json!({ "id": "1", "session": "s1" }), json!({ "id": "2", "session": "s2" }), json!({ "id": "3", "session": "s3" }), json!({ "id": "4", "session": null })];
        let saved = kept(&[3, 1, 2, 4], Some(1), &[1, 3], &before);
        // loomd restarted: new ids, the same sessions; s2 was removed meanwhile
        let after = [json!({ "id": "11", "session": "s1" }), json!({ "id": "13", "session": "s3" })];
        assert_eq!(restored(&saved, &after), (vec![13, 11], Some(11), vec![11, 13]));
        // the one in view gone, the split down to one: none of either
        let after = [json!({ "id": "13", "session": "s3" })];
        assert_eq!(restored(&saved, &after), (vec![13], None, Vec::new()));
        assert_eq!(restored(&json!({}), &after), (Vec::new(), None, Vec::new()), "nothing kept (an older loom)");
    }
}
