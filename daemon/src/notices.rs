//! Desktop notices kept in step with loom: each agent has one at most (a new one takes the
//! place of the one before), closed once its question is answered or the agent is opened;
//! and held for a while (Settings' `notices_held_until`): nothing pops then, and when the
//! hold ends one notice says what came meanwhile.
//!
//! A notice is closed through the `notify-send --wait` showing it: on SIGINT it closes its
//! notice and ends (libnotify 0.8).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

/// What a notice about an agent says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A permission question: done with once no question is left.
    Question,
    /// It needs the user otherwise (a file to fill in, a word of its own).
    Needs,
    /// Its work is done.
    Done,
    /// A summary the user asked for (away mode's end, the hold's own): never held.
    Summary,
}

/// Each agent's notice on screen: the notify-send process showing it, and whether it asks.
static SHOWN: Mutex<BTreeMap<u32, (u32, bool)>> = Mutex::new(BTreeMap::new());
static HELD: Mutex<Held> = Mutex::new(Held::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What came while notices were held: each agent once, as it last was.
#[derive(Debug, Default, PartialEq)]
pub struct Held {
    /// Agents that need the user (true: for a permission question).
    need: BTreeMap<u32, bool>,
    done: std::collections::BTreeSet<u32>,
    /// Notices about no agent.
    other: usize,
}

impl Held {
    const fn new() -> Held {
        Held { need: BTreeMap::new(), done: std::collections::BTreeSet::new(), other: 0 }
    }

    fn add(&mut self, agent: Option<u32>, kind: Kind) {
        let Some(agent) = agent else {
            self.other += 1;
            return;
        };
        if kind == Kind::Done {
            self.need.remove(&agent);
            self.done.insert(agent);
        } else {
            self.done.remove(&agent);
            let question = self.need.get(&agent).copied().unwrap_or(true) && kind == Kind::Question;
            self.need.insert(agent, question);
        }
    }

    /// `agent` seen in loom: nothing to tell about it any more.
    fn seen(&mut self, agent: u32) {
        self.need.remove(&agent);
        self.done.remove(&agent);
    }

    /// `agent`'s questions answered (elsewhere: Telegram, the pill): it needs the user no
    /// more, unless for something else too.
    fn answered(&mut self, agent: u32) {
        if self.need.get(&agent) == Some(&true) {
            self.need.remove(&agent);
        }
    }

    /// The one notice saying it all; None when nothing came.
    fn summary(&self) -> Option<String> {
        let agents = |n: usize| if n == 1 { "1 agent".to_owned() } else { format!("{n} agents") };
        let mut parts = Vec::new();
        match self.need.len() {
            0 => {}
            1 => parts.push("1 agent needs you".to_owned()),
            n => parts.push(format!("{} need you", agents(n))),
        }
        match self.done.len() {
            0 => {}
            n if parts.is_empty() => parts.push(format!("{} finished", agents(n))),
            n => parts.push(format!("{n} finished")),
        }
        match self.other {
            0 => {}
            1 => parts.push("1 other notice".to_owned()),
            n => parts.push(format!("{n} other notices")),
        }
        (!parts.is_empty()).then(|| format!("{}.", parts.join(", ")))
    }
}

/// While notices are held: this one counted, not shown (true). Else false: show it.
pub fn hold(agent: Option<u32>, kind: Kind) -> bool {
    if kind == Kind::Summary || !loom_core::settings::notices_held() {
        return false;
    }
    lock(&HELD).add(agent, kind);
    true
}

/// The hold over: what came meanwhile, in one line (None: nothing came, or still held).
pub fn release() -> Option<String> {
    if loom_core::settings::notices_held() {
        return None;
    }
    std::mem::take(&mut *lock(&HELD)).summary()
}

/// `agent`'s notice is shown by notify-send's process `pid`.
pub fn shown(agent: u32, pid: u32, kind: Kind) {
    lock(&SHOWN).insert(agent, (pid, kind == Kind::Question));
}

/// notify-send's `pid` for `agent` ends (its notice closed): before it is waited for, so a
/// close never signals a process id used again since.
pub fn gone(agent: u32, pid: u32) {
    let mut shown = lock(&SHOWN);
    if shown.get(&agent).is_some_and(|(p, _)| *p == pid) {
        shown.remove(&agent);
    }
}

/// `agent`'s notice, if one shows, closed.
pub fn close(agent: u32) {
    let mut shown = lock(&SHOWN);
    if let Some((pid, _)) = shown.remove(&agent) {
        interrupt(pid, &shown);
    }
}

/// Every notice shown closed (loomd stops: none is left to a notify-send of no one's).
pub fn close_all() {
    let mut shown = lock(&SHOWN);
    for (pid, _) in std::mem::take(&mut *shown).into_values() {
        interrupt(pid, &shown);
    }
}

/// notify-send's `pid` told to close its notice and end. Signalled only with `SHOWN` held:
/// its reaper calls `gone` (which takes `SHOWN`) before `wait`, so until the lock is let go
/// `pid` is still loomd's child, at worst a zombie, never a process id used again since.
/// std's `Child::kill` sends SIGKILL, which leaves the notice on screen.
fn interrupt(pid: u32, _shown: &MutexGuard<'_, BTreeMap<u32, (u32, bool)>>) {
    let Ok(pid) = i32::try_from(pid) else { return };
    // SAFETY: kill(2) takes no pointers; `pid` is a live or zombie child (see above).
    if unsafe { libc::kill(pid, libc::SIGINT) } != 0 {
        eprintln!("loomd: closing a notice: {}", std::io::Error::last_os_error());
    }
}

/// `agent` seen in loom's window: its notice closed, and the hold has nothing to say of it.
pub fn seen(agent: u32) {
    close(agent);
    lock(&HELD).seen(agent);
}

/// `agent` has no question left: a notice asking one is closed.
pub fn answered(agent: u32) {
    if lock(&SHOWN).get(&agent).is_some_and(|(_, question)| *question) {
        close(agent);
    }
    lock(&HELD).answered(agent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_sums_up_each_agent_once_as_it_last_was() {
        let mut held = Held::new();
        assert_eq!(held.summary(), None, "nothing came: no notice");
        held.add(Some(1), Kind::Question);
        held.add(Some(1), Kind::Question);
        held.add(Some(2), Kind::Needs);
        held.add(Some(3), Kind::Done);
        held.add(Some(4), Kind::Done);
        held.add(Some(5), Kind::Question);
        assert_eq!(held.summary().as_deref(), Some("3 agents need you, 2 finished."));
        // Answered elsewhere: no longer needs the user; finished after asking: finished.
        held.answered(1);
        held.answered(2);
        held.add(Some(5), Kind::Done);
        assert_eq!(held.summary().as_deref(), Some("1 agent needs you, 3 finished."));
        // Opened in loom: nothing to tell; asking again after finishing: needs the user.
        held.seen(2);
        held.seen(3);
        held.add(Some(4), Kind::Needs);
        held.add(None, Kind::Needs);
        assert_eq!(held.summary().as_deref(), Some("1 agent needs you, 1 finished, 1 other notice."));
        let mut done = Held::new();
        done.add(Some(7), Kind::Done);
        assert_eq!(done.summary().as_deref(), Some("1 agent finished."));
    }

    #[test]
    fn a_question_after_another_need_still_waits_for_that_need() {
        let mut held = Held::new();
        held.add(Some(1), Kind::Needs);
        held.add(Some(1), Kind::Question);
        held.answered(1);
        assert_eq!(held.summary().as_deref(), Some("1 agent needs you."), "the file to fill in still waits");
    }
}
