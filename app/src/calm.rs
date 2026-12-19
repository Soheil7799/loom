//! Calm mode (Ctrl+B .): one agent in view, full width; the others out of sight until they
//! need the user, then a mark on a slim rail; a quiet line at the foot says what goes on
//! meanwhile. Only drawn differently: leaving it, the layout is as it was.

use loom_core::agent::Status;
use loom_core::window::feed::SideAgent;

/// The key that turns it on and off, as the line says it.
pub const KEY: &str = "Ctrl+B .";

/// Whether `a` needs the user (as the inbox has it): it asks, it failed, or it finished with
/// a reply not seen yet.
fn needs_you(a: &SideAgent) -> bool {
    match a.status {
        Status::Blocked | Status::Failed => true,
        Status::Working | Status::Starting => false,
        Status::Idle | Status::Suspended => a.unseen || a.questions > 0,
    }
}

/// The rail's marks: the agents other than the one in view (`shown`) that need the user,
/// those asking first, then failed, then finished, each kind in the list's order.
pub fn marks(agents: &[SideAgent], shown: Option<u32>) -> Vec<&SideAgent> {
    let mut out: Vec<&SideAgent> = agents.iter().filter(|a| Some(a.id) != shown && needs_you(a)).collect();
    out.sort_by_key(|a| match a.status {
        Status::Blocked => 0,
        Status::Failed => 1,
        _ => 2,
    });
    out
}

/// The foot's quiet line: how many others work and how many wait on the user, and the way
/// out ("3 others working · 1 waits on you — Ctrl+B . to leave").
pub fn line(agents: &[SideAgent], shown: Option<u32>) -> String {
    let working = agents.iter().filter(|a| Some(a.id) != shown && matches!(a.status, Status::Working | Status::Starting)).count();
    let waiting = marks(agents, shown).len();
    let mut parts = Vec::new();
    match working {
        0 => {}
        1 => parts.push("1 other working".to_owned()),
        n => parts.push(format!("{n} others working")),
    }
    match waiting {
        0 => {}
        1 => parts.push("1 waits on you".to_owned()),
        n => parts.push(format!("{n} wait on you")),
    }
    let said = if parts.is_empty() { "Nothing else going on".to_owned() } else { parts.join(" · ") };
    format!("{said} — {KEY} to leave")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: u32, status: Status, unseen: bool) -> SideAgent {
        SideAgent { id, title: String::new(), project: Default::default(), project_name: String::new(), status, unseen, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new(), questions: 0, overlaps: Vec::new(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None }
    }

    #[test]
    fn the_rail_marks_who_needs_you_asking_first_never_the_one_in_view() {
        let agents = [
            agent(1, Status::Idle, true),
            agent(2, Status::Failed, false),
            agent(3, Status::Blocked, false),
            agent(4, Status::Working, true),
            agent(5, Status::Idle, false),
            agent(6, Status::Blocked, false),
            agent(7, Status::Suspended, true),
        ];
        let ids = |shown| marks(&agents, shown).iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(None), [3, 6, 2, 1, 7]);
        assert_eq!(ids(Some(3)), [6, 2, 1, 7]);
    }

    #[test]
    fn the_line_counts_the_others_and_says_the_way_out() {
        let agents = [agent(1, Status::Working, false), agent(2, Status::Starting, false), agent(3, Status::Working, false), agent(4, Status::Working, false), agent(5, Status::Blocked, false)];
        assert_eq!(line(&agents, Some(1)), "3 others working · 1 waits on you — Ctrl+B . to leave");
        assert_eq!(line(&agents[..2], Some(1)), "1 other working — Ctrl+B . to leave");
        assert_eq!(line(&[agent(1, Status::Idle, true), agent(2, Status::Failed, false)], None), "2 wait on you — Ctrl+B . to leave");
        assert_eq!(line(&agents[..1], Some(1)), "Nothing else going on — Ctrl+B . to leave");
    }
}
