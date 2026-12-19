//! The inbox: the agents that need the user, sorted into its tabs, snoozed or marked seen.

use super::*;

impl Agents {
    /// The agents as the inbox weighs them (`with_asks`).
    pub(super) fn inbox_agents(&self) -> Vec<Value> {
        let agents = self.feeds.agents.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        with_asks(agents, &self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default())
    }

    /// Ctrl+I: every agent that needs the user, to go to one: its questions first, then
    /// failed, then finished with something not seen yet, in three tabs (Tab, Shift+Tab: needs
    /// you, finished, all). 1–9 go to a row's agent; Ctrl+Enter marks the selected one seen;
    /// Alt+S snoozes it until it has news; Ctrl+K on one: go, mark it seen or snooze it.
    pub(super) fn inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.inbox_agents();
        keep_snoozed(&mut self.snoozed, &raw);
        let (items, counts) = inbox_items(&raw, &self.snoozed, INBOX_ALL);
        if items.is_empty() {
            return self.show_toast("Nothing needs you: no questions, failures or unseen replies".into(), cx);
        }
        // The first tab with something on it; only snoozed ones: All, with its row to show them.
        let tab = (0..INBOX_ALL).find(|t| counts[*t] > 0).unwrap_or(INBOX_ALL);
        let (items, counts) = inbox_items(&raw, &self.snoozed, tab);
        let picker = cx.new(|cx| {
            let mut picker = Picker::new("What needs you", items, window, cx);
            picker.set_placeholder("Filter", cx);
            picker.set_foot("1–9 goes · Ctrl+Enter marks it seen · Alt+S snoozes · Tab switches", cx);
            picker.set_tabs(inbox_tabs(counts), tab, cx);
            picker
        });
        // The rows marked seen while it is open, each with its activity then (loomd's word on
        // them comes a moment later; news before it brings the row back).
        let done: std::rc::Rc<std::cell::RefCell<HashMap<String, Value>>> = Default::default();
        // Listed again after each change; nothing left anywhere, not even snoozed, it closes.
        let relist = {
            let done = done.clone();
            move |a: &mut Agents, picker: &Entity<Picker>, window: &mut Window, cx: &mut Context<Agents>| {
                let mut raw = a.inbox_agents();
                drop_marked(&mut raw, &done.borrow());
                let tab = picker.read(cx).tab();
                let (items, counts) = inbox_items(&raw, &a.snoozed, tab);
                if counts[INBOX_ALL] == 0 && items.is_empty() {
                    return a.close_overlay(window, cx);
                }
                picker.update(cx, |p, cx| {
                    p.set_items(items, cx);
                    p.set_tabs(inbox_tabs(counts), tab, cx);
                });
            }
        };
        let snooze = |a: &mut Agents, agent: &str| {
            if let Some(item) = a.inbox_agents().into_iter().find(|i| i["id"].as_str() == Some(agent)) {
                a.snoozed.insert(agent.to_owned(), activity(&item));
            }
        };
        cx.subscribe_in(&picker, window, {
            let (done, relist) = (done.clone(), relist.clone());
            move |a, picker, crate::picker::SecondOf(id): &crate::picker::SecondOf, window, cx| {
                let Some(agent) = id.strip_prefix("go:") else { return };
                conn::command("loom window", "mark_seen", json!({ "agent": agent }));
                if let Some(item) = a.inbox_agents().into_iter().find(|i| i["id"].as_str() == Some(agent)) {
                    done.borrow_mut().insert(agent.to_owned(), activity(&item));
                }
                // From the agent's own page (Ctrl+K): done with it, back to the list.
                picker.update(cx, |p, cx| p.to_first(cx));
                relist(a, picker, window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&picker, window, {
            let relist = relist.clone();
            move |a, picker, crate::picker::SnoozeOf(id): &crate::picker::SnoozeOf, window, cx| {
                // A row of the list (`go:<id>`) or of an agent's own page (`<verb>:<id>`), which
                // goes back to the list after.
                let Some((_, agent)) = id.split_once(':') else { return };
                snooze(a, agent);
                picker.update(cx, |p, cx| p.to_first(cx));
                relist(a, picker, window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&picker, window, {
            let relist = relist.clone();
            move |a, picker, _: &crate::picker::Tabbed, window, cx| relist(a, picker, window, cx)
        })
        .detach();
        cx.subscribe_in(&picker, window, move |a, picker, Picked(id): &Picked, window, cx| {
            let (verb, agent) = id.split_once(':').unwrap_or((id, ""));
            match verb {
                "seen" => conn::command("loom window", "mark_seen", json!({ "agent": agent })),
                "all-seen" => conn::command("loom window", "mark_seen", json!({ "all": true })),
                "snooze" => snooze(a, agent),
                "unsnooze" => {
                    a.snoozed.clear();
                    return relist(a, picker, window, cx);
                }
                _ => {
                    if let Ok(id) = agent.parse() {
                        a.close_overlay(window, cx);
                        a.focus(id, window, cx);
                    }
                    return;
                }
            }
            a.close_overlay(window, cx);
        })
        .detach();
        cx.subscribe_in(&picker, window, |_, picker, crate::picker::MoreOf(id): &crate::picker::MoreOf, _, cx| {
            let Some(agent) = id.strip_prefix("go:") else { return };
            let items = vec![
                crate::picker::Item::new(format!("go:{agent}"), "Go to it"),
                crate::picker::Item::new(format!("seen:{agent}"), "Mark it seen"),
                crate::picker::Item::new(format!("snooze:{agent}"), "Snooze it until it has news").key(Some("Alt+S".into())),
            ];
            picker.update(cx, |p, cx| p.push("The agent", items, cx));
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }
}

/// The inbox's tabs (Tab, Shift+Tab): the agents asking or failed, those finished with
/// something unseen, and all of them.
pub(super) const INBOX_TABS: [&str; 3] = ["Needs you", "Finished", "All"];
pub(super) const INBOX_ALL: usize = 2;

/// What an agent needs from the user, as the inbox sorts it: 0 it asks (and how many
/// questions), 1 it failed, 2 it finished with something unseen; None: nothing.
pub(super) fn inbox_kind(a: &Value) -> Option<(usize, u64)> {
    let n = a["questions"].as_u64().unwrap_or(0);
    if n > 0 || a["status"] == "blocked" {
        Some((0, n.max(1)))
    } else if a["status"] == "failed" {
        Some((1, 0))
    } else if a["unseen"] == true && !matches!(a["status"].as_str(), Some("working" | "starting")) {
        Some((2, 0))
    } else {
        None
    }
}

/// Whether a row of `kind` (`inbox_kind`) is on inbox tab `tab`.
pub(super) fn on_tab((kind, _): (usize, u64), tab: usize) -> bool {
    match tab {
        0 => kind < 2,
        1 => kind == 2,
        _ => true,
    }
}

/// What changes when an agent has news (a question asked or answered, a turn started or
/// ended, a failure): a snooze lasts while it stays the same.
pub(super) fn activity(a: &Value) -> Value {
    json!([a["asking"], a["questions"], a["status"] == "blocked", a["status"] == "failed", a["busy"], a["last_turn"]["turns"], a["failed"]["times"]])
}

/// `agents` (`agents` items), each with `asking`: its questions' entries, from `overview`.
/// An entry is new with every question, so one answered and another asked is news even
/// though the count stays the same.
pub(super) fn with_asks(mut agents: Vec<Value>, overview: &[Value]) -> Vec<Value> {
    for a in &mut agents {
        let card = overview.iter().find(|o| o["id"] == a["id"]);
        a["asking"] = card.and_then(|o| o["questions"].as_array()).into_iter().flatten().map(|q| q["entry"].clone()).collect();
    }
    agents
}

/// `agents` without those marked seen (`marked`: each with its activity then) that have had
/// no news since.
pub(super) fn drop_marked(agents: &mut Vec<Value>, marked: &HashMap<String, Value>) {
    agents.retain(|a| a["id"].as_str().and_then(|id| marked.get(id)) != Some(&activity(a)));
}

/// The snoozes still holding among `agents` (`agents` items): their agent still there, still
/// needing the user and with no news since.
pub(super) fn keep_snoozed(snoozed: &mut HashMap<String, Value>, agents: &[Value]) {
    snoozed.retain(|id, then| agents.iter().any(|a| a["id"].as_str() == Some(id) && inbox_kind(a).is_some() && activity(a) == *then));
}

/// The inbox's tab labels, each with its count.
pub(super) fn inbox_tabs(counts: [usize; 3]) -> Vec<SharedString> {
    INBOX_TABS.iter().zip(counts).map(|(tab, n)| format!("{tab} {n}").into()).collect()
}

/// The inbox's rows on `tab` (`INBOX_TABS`) and each tab's count, from `agents` (`agents`
/// items): agents asking, then failed, then finished with something unseen; each goes to its
/// agent (`go:<id>`), the first nine keyed 1–9. Those `snoozed` with no news since are left
/// out, a last row on every tab showing them again (all of them: one tab's being empty
/// mustn't hide the way back); with finished ones listed, a row marks all seen.
pub(super) fn inbox_items(agents: &[Value], snoozed: &HashMap<String, Value>, tab: usize) -> (Vec<crate::picker::Item>, [usize; 3]) {
    let name = |a: &Value| format!("{} · {}", a["title"].as_str().unwrap_or_default(), a["project"].as_str().unwrap_or_default());
    let mut rows: [Vec<crate::picker::Item>; 3] = Default::default();
    let mut counts = [0; 3];
    let mut hidden = 0;
    for a in agents {
        let (Some(id), Some(need)) = (a["id"].as_str(), inbox_kind(a)) else { continue };
        if snoozed.get(id) == Some(&activity(a)) {
            hidden += 1;
            continue;
        }
        for (t, count) in counts.iter_mut().enumerate() {
            *count += usize::from(on_tab(need, t));
        }
        if !on_tab(need, tab) {
            continue;
        }
        let (label, group) = match need {
            (0, n) => (format!("{} · {n} question{}", name(a), if n == 1 { "" } else { "s" }), "Asking you"),
            (1, _) => (name(a), "Failed"),
            _ => (name(a), "Finished, not seen"),
        };
        rows[need.0].push(crate::picker::Item::new(format!("go:{id}"), label).group(group).more());
    }
    let any_unseen = !rows[2].is_empty();
    let mut items: Vec<crate::picker::Item> = rows.into_iter().flatten().collect();
    for (n, item) in items.iter_mut().take(9).enumerate() {
        item.key = Some((n + 1).to_string());
    }
    if any_unseen {
        items.push(crate::picker::Item::new("all-seen", "Mark every agent seen").group("Finished, not seen"));
    }
    if hidden > 0 {
        items.push(crate::picker::Item::new("unsnooze", format!("{hidden} snoozed: show {}", if hidden == 1 { "it" } else { "them" })).group("Snoozed"));
    }
    (items, counts)
}
