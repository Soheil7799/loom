//! Split view's panes: up to four agents side by side, in reading order, two to a row. Kept
//! apart from the window so the rules (who takes which place, where focus goes) are tested.

use serde_json::{Value, json};

/// The most agents shown at once.
pub const MOST: usize = 4;

/// Panes after `agent` is focused while `focused` was: one already shown keeps its place,
/// another takes the focused one's (as it took the single chat's place before split view).
pub fn focus(panes: &mut [u32], focused: Option<u32>, agent: u32) {
    if panes.contains(&agent) {
        return;
    }
    if let Some(place) = panes.iter_mut().find(|p| Some(**p) == focused) {
        *place = agent;
    }
}

/// The pane `by` places from `focused`, round the grid (None: not split).
pub fn step(panes: &[u32], focused: Option<u32>, by: isize) -> Option<u32> {
    let at = panes.iter().position(|p| Some(*p) == focused)?;
    let count = panes.len() as isize;
    panes.get((at as isize + by).rem_euclid(count) as usize).copied()
}

/// The agent a new pane shows: the one focused before, if it isn't shown, or else the first
/// in the sidebar's order that isn't.
pub fn next_to_add(panes: &[u32], previous: Option<u32>, order: &[u32]) -> Option<u32> {
    previous.filter(|p| !panes.contains(p)).or_else(|| order.iter().copied().find(|a| !panes.contains(a)))
}

/// Takes `agent`'s pane away; the agent to focus in its stead (the one now in its place, or
/// the last). One pane left is no split: the list is emptied.
pub fn remove(panes: &mut Vec<u32>, agent: u32) -> Option<u32> {
    let at = panes.iter().position(|p| *p == agent)?;
    panes.remove(at);
    let next = panes.get(at).or(panes.last()).copied();
    if panes.len() < 2 {
        panes.clear();
    }
    next
}

/// A split kept as a set (`agents`: the agents feed's items): each pane's agent by its
/// session, or by its id while it has none (ids last only as long as loomd runs).
pub fn to_set(panes: &[u32], agents: &[Value]) -> Vec<Value> {
    panes
        .iter()
        .map(|id| match agents.iter().find(|a| a["id"].as_str() == Some(&id.to_string())).and_then(|a| a["session"].as_str()) {
            Some(session) => json!({ "session": session }),
            None => json!({ "agent": id }),
        })
        .collect()
}

/// A set's panes among the agents open now: the gone skipped, none twice, four at most.
pub fn from_set(set: &[Value], agents: &[Value]) -> Vec<u32> {
    let mut panes = Vec::new();
    for pane in set {
        let found = match pane["session"].as_str() {
            Some(session) => agents.iter().find(|a| a["session"].as_str() == Some(session)),
            None => pane["agent"].as_u64().and_then(|id| agents.iter().find(|a| a["id"].as_str() == Some(&id.to_string()))),
        };
        if let Some(id) = found.and_then(|a| a["id"].as_str()?.parse::<u32>().ok())
            && !panes.contains(&id)
            && panes.len() < MOST
        {
            panes.push(id);
        }
    }
    panes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_finds_its_agents_by_session_and_skips_the_gone() {
        let agents = [json!({ "id": "1", "session": "s1" }), json!({ "id": "2", "session": null }), json!({ "id": "3", "session": "s3" })];
        let set = to_set(&[3, 2, 1], &agents);
        assert_eq!(set, [json!({ "session": "s3" }), json!({ "agent": 2 }), json!({ "session": "s1" })]);
        assert_eq!(from_set(&set, &agents), [3, 2, 1]);
        // loomd restarted: new ids, the same sessions; agent 2 (no session) is another now
        let now = [json!({ "id": "7", "session": "s1" }), json!({ "id": "8", "session": "s3" })];
        assert_eq!(from_set(&set, &now), [8, 7]);
        assert_eq!(from_set(&[json!({ "session": "s1" }), json!({ "session": "s1" }), json!("junk")], &agents), [1]);
    }

    #[test]
    fn focusing_a_shown_agent_keeps_the_grid_and_another_takes_the_focused_place() {
        let mut panes = vec![1, 2, 3];
        focus(&mut panes, Some(2), 3);
        assert_eq!(panes, [1, 2, 3]);
        focus(&mut panes, Some(2), 7);
        assert_eq!(panes, [1, 7, 3]);
        let mut none: Vec<u32> = Vec::new();
        focus(&mut none, Some(1), 2);
        assert!(none.is_empty(), "not split: nothing to place");
    }

    #[test]
    fn focus_steps_round_the_grid() {
        let panes = [1, 2, 3, 4];
        assert_eq!(step(&panes, Some(4), 1), Some(1));
        assert_eq!(step(&panes, Some(1), -1), Some(4));
        assert_eq!(step(&panes, Some(2), 1), Some(3));
        assert_eq!(step(&[], Some(2), 1), None);
        assert_eq!(step(&panes, Some(9), 1), None, "focus outside the grid");
    }

    #[test]
    fn a_new_pane_shows_the_previous_agent_or_the_next_not_shown() {
        assert_eq!(next_to_add(&[1, 2], Some(5), &[1, 2, 3]), Some(5));
        assert_eq!(next_to_add(&[1, 2], Some(2), &[1, 2, 3]), Some(3));
        assert_eq!(next_to_add(&[1, 2], None, &[1, 2]), None);
    }

    #[test]
    fn closing_a_pane_focuses_its_neighbour_and_one_left_ends_the_split() {
        let mut panes = vec![1, 2, 3];
        assert_eq!(remove(&mut panes, 2), Some(3));
        assert_eq!(panes, [1, 3]);
        assert_eq!(remove(&mut panes, 3), Some(1));
        assert!(panes.is_empty());
        let mut panes = vec![1, 2, 3];
        assert_eq!(remove(&mut panes, 9), None);
        assert_eq!(panes, [1, 2, 3]);
    }
}
