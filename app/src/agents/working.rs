//! The Open list: the user's working set. An agent stays in it until the user takes it out,
//! whether it works, waits or rests; it is kept across restarts (by each agent's session, in
//! the window's file beside the widths), with the agent in view and the split panes.
//! Ctrl+W rests an agent and takes it out (it stays in its project's list); Ctrl+Shift+W
//! removes it (order.rs's close).

use std::collections::HashMap;

use super::*;

/// An agent as Open follows it: its id, whether it has a process (not resting), and whether
/// it needs the user (a permission or a question waits, or it failed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Listed {
    pub id: u32,
    pub live: bool,
    pub needs_you: bool,
}

impl Listed {
    pub(super) fn of(a: &SideAgent) -> Listed {
        Listed { id: a.id, live: a.status != Status::Suspended, needs_you: matches!(Mark::of(a), Mark::Blocked | Mark::Asked | Mark::Failed) }
    }
}

/// What Open is after loomd's agents changed. `listed`: every agent now; `awake`: those that
/// had a process last time; `keep`: one still to be listed (just made, focused). Gone agents
/// leave; one that wakes (a schedule, another agent) or needs the user joins at the end; one
/// resting stays.
pub(super) fn follow(open: &mut Vec<u32>, awake: &mut Vec<u32>, listed: &[Listed], keep: Option<u32>) {
    open.retain(|id| Some(*id) == keep || listed.iter().any(|a| a.id == *id));
    for a in listed {
        let woke = a.live && !awake.contains(&a.id);
        if (woke || a.needs_you) && !open.contains(&a.id) {
            open.push(a.id);
        }
    }
    *awake = listed.iter().filter(|a| a.live).map(|a| a.id).collect();
}

/// Ids whose agent now has another id (`cards`: the overview feed's items): `known` is each
/// id's session as last seen; one whose id names another conversation now, while its own
/// session is under another id, moved there (a loomd restart numbers its agents from 1 again).
/// A session gone everywhere is a new conversation of the same agent (/clear): not moved.
pub(super) fn moved(known: &HashMap<u32, String>, cards: &[Value]) -> HashMap<u32, u32> {
    let session_of = |id: u32| cards.iter().find(|c| c["id"].as_str() == Some(id.to_string().as_str())).and_then(|c| c["session"].as_str());
    let id_of = |session: &str| cards.iter().find(|c| c["session"].as_str() == Some(session)).and_then(|c| c["id"].as_str()?.parse::<u32>().ok());
    known.iter().filter(|(id, s)| session_of(**id) != Some(s.as_str())).filter_map(|(id, s)| Some((*id, id_of(s)?))).filter(|(old, new)| old != new).collect()
}

/// `ids` with the moved ones (`moved`) at their new ids, none twice.
pub(super) fn remap(ids: &mut Vec<u32>, moved: &HashMap<u32, u32>) {
    let mut out: Vec<u32> = Vec::with_capacity(ids.len());
    for id in ids.iter().map(|id| moved.get(id).copied().unwrap_or(*id)) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    *ids = out;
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

/// Whether the saved Open can be restored now: loomd's agents and their sessions known, and
/// some agent listed unless nothing was saved (an empty first answer would restore nothing,
/// then write over the file).
pub(super) fn ready_to_restore(synced: bool, listed: usize, saved: Option<&Value>) -> bool {
    let saved_some = saved.is_some_and(|s| s["open"].as_array().is_some_and(|o| !o.is_empty()));
    synced && (listed > 0 || !saved_some)
}

/// Restored Open first, then those already in it (live agents that joined meanwhile).
pub(super) fn merge(restored: Vec<u32>, open: &[u32]) -> Vec<u32> {
    let mut out = restored;
    out.extend(open.iter().filter(|id| !out.contains(id)).copied().collect::<Vec<_>>());
    out
}

/// Why `item` (an `agents` feed item) can't rest or be removed now, if it can't: a turn under
/// way would be cut; `rest` also refuses while a question waits (suspending drops it).
pub(super) fn refusal(item: &Value, rest: bool) -> Option<&'static str> {
    if item["busy"] == true {
        return Some(if rest { "It is working: stop it first (Esc), then Ctrl+W rests it." } else { "It is working: stop it first (Esc), then Ctrl+Shift+W removes it." });
    }
    (rest && item["questions"].as_u64().unwrap_or(0) > 0).then_some("A question of its waits for you: answer it first, then Ctrl+W rests it.")
}

impl Agents {
    /// The `agents` feed's item of agent `id` (Null: not listed).
    pub(super) fn agent_item(&self, id: u32) -> Value {
        self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(id.to_string().as_str())).cloned()).unwrap_or_default()
    }

    /// Open follows loomd's agents: ids made right by session (after a loomd restart), the
    /// saved Open restored once, then who joins and who goes. Nothing while loomd lists no
    /// agent (restarting: an empty list would empty Open).
    pub(super) fn follow_open(&mut self, cx: &mut Context<Self>) {
        let agents = self.agents();
        let synced = |f: &Option<Feed>| f.as_ref().is_some_and(Feed::synced);
        let both = synced(&self.feeds.agents) && synced(&self.feeds.overview);
        if both && !agents.is_empty() {
            let cards = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
            let moved = moved(&self.open_sessions, &cards);
            if !moved.is_empty() {
                remap(&mut self.running, &moved);
                self.awake_seen.clear();
            }
            self.open_sessions = self.running.iter().filter_map(|id| Some((*id, cards.iter().find(|c| c["id"].as_str() == Some(id.to_string().as_str()))?["session"].as_str()?.to_owned()))).collect();
        }
        if !self.open_restored && ready_to_restore(both, agents.len(), self.open_saved.as_ref()) {
            self.restore_open(cx);
        }
        if !agents.is_empty() || !both {
            let listed: Vec<Listed> = agents.iter().map(Listed::of).collect();
            follow(&mut self.running, &mut self.awake_seen, &listed, self.focused);
        }
    }

    /// Open as it was (merged before the agents that joined meanwhile). The agents rest until
    /// opened; the home shows them (Where you left off) and going to the workshop brings back
    /// the one in view.
    fn restore_open(&mut self, cx: &mut Context<Self>) {
        self.open_restored = true;
        let Some(saved) = self.open_saved.take() else { return };
        let cards = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let (open, focused, panes) = restored(&saved, &cards);
        if open.is_empty() {
            return;
        }
        self.running = merge(open.clone(), &self.running);
        self.resume = focused.map(|f| (f, panes));
        // Each one's last reply: from loomd if it has it, else from Claude's own file of the
        // conversation (read off the window's thread).
        let sessions: Vec<(u32, Option<String>, Option<String>)> = open
            .iter()
            .map(|id| {
                let card = cards.iter().find(|c| c["id"].as_str() == Some(id.to_string().as_str()));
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
    /// (never before Open was restored, nor while loomd lists no agent: either would write
    /// over what is to be restored).
    pub(super) fn keep_open(&mut self, cx: &mut Context<Self>) {
        if !self.open_restored || self.agents().is_empty() {
            return;
        }
        let cards = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let kept = kept(&self.running, self.focused().or(self.resume.as_ref().map(|r| r.0)), &self.panes, &cards);
        if kept != self.open_kept {
            self.open_kept = kept;
            self.save_widths(cx);
        }
    }

    /// The agent the keys act on: the sidebar row the keyboard is on, else the one in front.
    fn key_target(&self, window: &Window, cx: &mut App) -> Option<u32> {
        self.side_agent(window, cx).or(self.focused())
    }

    /// Ctrl+W: the agent rests (its process stopped) and leaves Open; it stays in its
    /// project's list, a click brings it back.
    pub(super) fn rest(&mut self, _: &RestAgent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.key_target(window, cx) {
            self.rest_agent(agent, window, cx);
        }
    }

    /// Ctrl+Shift+W: the agent removed (order.rs's close).
    pub(super) fn close(&mut self, _: &CloseAgent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.key_target(window, cx) {
            self.close_agent(agent, window, cx);
        }
    }

    /// Agent `agent` suspended, then out of Open once loomd took it (a refusal leaves it in
    /// Open and says why). Refused here while it works or a question of its waits.
    pub(super) fn rest_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let item = self.agent_item(agent);
        if let Some(why) = refusal(&item, true) {
            return self.show_toast(why.into(), cx);
        }
        if item["status"] == "suspended" {
            return self.leave_open(agent, window, cx);
        }
        let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
        conn::command_result("loom window", "suspend", json!({ "agent": agent.to_string() }), move |result| {
            let _ = done.try_send(result.map(|_| ()).map_err(|e| e.to_string()));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update_in(cx, |a, window, cx| match result {
                Ok(()) => a.leave_open(agent, window, cx),
                Err(why) => a.show_toast(format!("It didn't rest: {why}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// `agent` out of Open (resting): its pane goes, the one in its place focused; alone, the
    /// home shows (the next agent's chat would wake it).
    fn leave_open(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.running.retain(|id| *id != agent);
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
        // (a file open to edit is what the user comes back to)
        if self.shown.is_some() || self.page.is_some() || !self.agents().iter().any(|a| a.id == agent) {
            return false;
        }
        self.focus(agent, window, cx);
        true
    }

    /// The first agent opened after a start: the split it was in comes back with it (and the
    /// card's "was in view" goes: used).
    pub(super) fn resume_split(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, panes)) = self.resume.take() else { return };
        self.digest.update(cx, |d, cx| d.forget_in_view(cx));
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

    fn listed(id: u32, live: bool) -> Listed {
        Listed { id, live, needs_you: false }
    }

    #[test]
    fn open_keeps_resting_agents_and_takes_in_waking_ones() {
        let (mut open, mut awake) = (vec![1, 2], vec![1, 2]);
        // 2 rests, 3 is new and starting, 4 is new and resting (restored, never opened)
        follow(&mut open, &mut awake, &[listed(1, true), listed(2, false), listed(3, true), listed(4, false)], None);
        assert_eq!(open, [1, 2, 3], "a resting agent stays; a waking one joins; a resting new one doesn't");
        // rested (Ctrl+W): out, and not back while it rests
        open.retain(|id| *id != 1);
        follow(&mut open, &mut awake, &[listed(1, false), listed(2, false), listed(3, true), listed(4, false)], None);
        assert_eq!(open, [2, 3]);
        follow(&mut open, &mut awake, &[listed(1, true), listed(2, false), listed(3, true), listed(4, false)], None);
        assert_eq!(open, [2, 3, 1], "woken again (a schedule): back in Open, at the end");
        // removed: gone from loomd, gone from Open; one just made and not listed yet kept
        open.push(9);
        follow(&mut open, &mut awake, &[listed(1, true), listed(3, true)], Some(9));
        assert_eq!(open, [3, 1, 9]);
        // one resting outside Open that needs the user (a question came, it failed): back in
        follow(&mut open, &mut awake, &[listed(1, true), listed(3, true), Listed { id: 4, live: false, needs_you: true }], None);
        assert_eq!(open, [3, 1, 4]);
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

    #[test]
    fn restore_waits_for_agents_and_merges() {
        let saved = json!({ "open": [{ "session": "s1" }] });
        assert!(!ready_to_restore(false, 3, Some(&saved)), "loomd's lists not known yet");
        assert!(!ready_to_restore(true, 0, Some(&saved)), "an empty first answer: wait, don't restore nothing");
        assert!(ready_to_restore(true, 2, Some(&saved)));
        assert!(ready_to_restore(true, 0, None) && ready_to_restore(true, 0, Some(&json!({ "open": [] }))), "nothing to restore: done at once");
        assert_eq!(merge(vec![3, 1], &[5, 1]), [3, 1, 5], "restored first, then those that joined meanwhile");
    }

    #[test]
    fn open_follows_its_agents_by_session_when_loomd_numbers_them_again() {
        let known: HashMap<u32, String> = [(1, "s1".to_owned()), (2, "s2".to_owned())].into();
        // loomd restarted: s2 is agent 1 now, s1 agent 3; agent 2 is a new one
        let cards = [json!({ "id": "1", "session": "s2" }), json!({ "id": "2", "session": "s9" }), json!({ "id": "3", "session": "s1" })];
        let mut open = vec![1, 2];
        remap(&mut open, &moved(&known, &cards));
        assert_eq!(open, [3, 1]);
        // /clear gave agent 1 a new session (the old one is nowhere): it stays agent 1
        let cards = [json!({ "id": "1", "session": "s7" }), json!({ "id": "2", "session": "s2" })];
        assert!(super::moved(&known, &cards).is_empty());
    }

    #[test]
    fn rest_and_remove_refuse_a_turn_under_way_and_rest_a_waiting_question() {
        assert!(refusal(&json!({ "busy": true }), true).is_some_and(|w| w.contains("Ctrl+W")));
        assert!(refusal(&json!({ "busy": true }), false).is_some_and(|w| w.contains("Ctrl+Shift+W")));
        assert!(refusal(&json!({ "questions": 1 }), true).is_some_and(|w| w.contains("question")));
        assert_eq!(refusal(&json!({ "questions": 1 }), false), None, "removing is meant to drop what it asked");
        assert_eq!(refusal(&json!({ "busy": false, "questions": 0, "status": "idle" }), true), None);
    }
}
