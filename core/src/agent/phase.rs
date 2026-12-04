//! What an agent does now, in one line: its phase (a question for the user, the usage limit,
//! an API retry, compacting, a tool, subagents, thinking, writing, waiting for the API), when
//! that began and, for a wait with an end, when it ends. The window's status line and sidebar
//! say it; a long quiet counts as a stall only where nothing else accounts for it.

use super::*;

/// What the agent's own stream said last in a turn: what it is at between tool calls.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Lull {
    /// Nothing streams: the request is out (after a tool, at a turn's start).
    Api,
    Thinking,
    Writing,
}

/// What an agent does now (see the module's docs). Times are Unix seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    /// `starting`, `blocked`, `limited`, `retrying`, `compacting`, `tool`, `background`,
    /// `thinking`, `writing`, `api`, `autonomous`.
    pub kind: &'static str,
    pub text: String,
    /// When it began, when its time is worth saying.
    pub since: Option<i64>,
    /// When what it waits for comes (a retry, the usage limit's reset).
    pub until: Option<i64>,
    /// The subagents it waits for (`background`).
    pub count: usize,
    /// A long quiet in it is a stall: no tool, subagent or question accounts for it.
    pub stalls: bool,
}

impl Phase {
    fn new(kind: &'static str, text: impl Into<String>, since: Option<i64>) -> Phase {
        Phase { kind, text: text.into(), since, until: None, count: 0, stalls: matches!(kind, "thinking" | "writing" | "api" | "autonomous") }
    }

    /// As the API's `agents` item has it (`phase`).
    pub fn json(&self) -> Value {
        json!({
            "kind": self.kind,
            "text": self.text,
            "since": self.since.map(crate::api::time),
            "until": self.until.map(crate::api::time),
            "count": self.count,
            "stalls": self.stalls,
        })
    }
}

/// What a phase is worked out from (times in Unix seconds).
#[derive(Default)]
struct Facts {
    starting: bool,
    blocked: bool,
    /// What holds it, and until when.
    limited: Option<(&'static str, i64)>,
    /// An API retry: what it says, since, until.
    retry: Option<(String, i64, Option<i64>)>,
    compacting: Option<i64>,
    /// Its own tool call running: what it says, since.
    tool: Option<(String, i64)>,
    /// Subagents (and workflows) running: how many, since the first began.
    background: Option<(usize, Option<i64>)>,
    turn: Option<i64>,
    autonomous: Option<i64>,
    /// A turn ended with work left going: "done" waits for it.
    owed: bool,
    lull: Option<(Lull, i64)>,
}

/// The phase, by precedence: the first that holds.
fn phase_of(f: Facts) -> Option<Phase> {
    if f.starting {
        return Some(Phase::new("starting", "Starting Claude Code", None));
    }
    if f.blocked {
        return Some(Phase::new("blocked", "Waiting for your answer", None));
    }
    if let Some((text, until)) = f.limited {
        return Some(Phase { until: Some(until), ..Phase::new("limited", text, None) });
    }
    let working = f.turn.or(f.autonomous);
    if working.is_none() && !(f.owed && f.background.is_some()) {
        return None;
    }
    if let Some((text, since, until)) = f.retry {
        return Some(Phase { until, ..Phase::new("retrying", text, Some(since)) });
    }
    if let Some(since) = f.compacting {
        return Some(Phase::new("compacting", "Compacting the conversation", Some(since)));
    }
    if let Some((text, since)) = f.tool {
        return Some(Phase::new("tool", text, Some(since)));
    }
    let lull = f.lull.filter(|_| working.is_some());
    match lull {
        Some((Lull::Thinking, since)) => return Some(Phase::new("thinking", "Thinking", Some(since))),
        Some((Lull::Writing, since)) => return Some(Phase::new("writing", "Writing", Some(since))),
        _ => {}
    }
    if let Some((count, since)) = f.background {
        let agents = if count == 1 { "1 subagent".to_owned() } else { format!("{count} subagents") };
        let text = if working.is_some() { format!("Waiting for {agents}") } else { format!("Done · waiting for {agents} to report") };
        return Some(Phase { count, ..Phase::new("background", text, since.or(working)) });
    }
    if let Some(since) = f.autonomous {
        return Some(Phase::new("autonomous", "Claude went on by itself", Some(since)));
    }
    let since = lull.map(|(_, since)| since).or(working);
    working.map(|_| Phase::new("api", "Waiting for the API", since))
}

/// `at` as Unix seconds.
pub(super) fn unix(at: Instant) -> i64 {
    crate::state::now() as i64 - at.elapsed().as_secs() as i64
}

impl Agent {
    /// What it does now; None when idle (see the module's docs).
    pub fn phase(&self) -> Option<Phase> {
        let status = self.status.get();
        let turn = self.turn.get().then(|| unix(self.turn_since.get()));
        let autonomous = self.autonomous.get().map(unix);
        let running: Vec<Instant> = self.subs.borrow().iter().filter(|s| s.ended.get().is_none() && s.state.borrow().as_deref() == Some("running")).map(|s| s.started).collect();
        let workflows = self.workflows.borrow().iter().filter(|w| !w.done()).count();
        let count = running.len() + workflows;
        let tool = turn.or(autonomous).and_then(|from| {
            // (a second early: the call's start is the wall clock's, the turn's a monotonic one)
            let (title, kind, started) = self.recorded.transcript.borrow().running_tool(((from - 1).max(0) * 1000) as u64)?;
            let title = if title.is_empty() { "a tool".to_owned() } else { title };
            let text = if kind == "execute" { format!("Running {title}") } else { title };
            Some((text, (started / 1000) as i64))
        });
        let limited = match (self.continue_at.get(), self.held_until.get()) {
            (Some(at), _) => Some(("Usage limit reached · goes on by itself", at)),
            (None, Some(at)) => Some(("Held by the usage brake · goes on by itself", at)),
            _ => None,
        };
        let (lull, lull_at) = self.lull.get();
        phase_of(Facts {
            starting: status == Status::Starting,
            blocked: status == Status::Blocked,
            limited,
            retry: self.retry.borrow().as_ref().map(|(text, at, until)| (text.clone(), unix(*at), *until)),
            compacting: self.compacting.get().map(unix),
            tool,
            background: (count > 0).then(|| (count, running.iter().min().copied().map(unix))),
            turn,
            autonomous,
            owed: self.done_owed.get(),
            lull: Some((lull, unix(lull_at))),
        })
    }

    /// A turn under way that has said nothing for `quiet`, with nothing to account for it (a
    /// tool running, subagents, a question).
    pub fn stalled(&self, quiet: Duration) -> bool {
        self.last_heard.get().elapsed() >= quiet && self.phase().is_some_and(|p| p.stalls)
    }

    /// The stream says it is at `lull` now (from when it changed).
    pub(super) fn set_lull(&self, lull: Lull) {
        if self.lull.get().0 != lull {
            self.lull.set((lull, Instant::now()));
        }
    }

    /// Its phase changed since it was last told: told (the `agents` item says it).
    pub(super) fn phase_check(self: &Rc<Self>) {
        let now = self.phase().map(|p| p.json().to_string()).unwrap_or_default();
        if *self.phase_told.borrow() != now {
            *self.phase_told.borrow_mut() = now;
            self.emit(Event::Changed);
        }
    }
}

/// A long quiet in a phase that `stalls` is a stall after this long: three minutes (a debug
/// build takes `LOOM_STALLED_SECS` instead, for tests).
pub fn stalled_after() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(secs) = std::env::var("LOOM_STALLED_SECS").ok().and_then(|s| s.parse().ok()) {
        return Duration::from_secs(secs);
    }
    crate::workspace::STALLED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(f: Facts) -> Option<&'static str> {
        phase_of(f).map(|p| p.kind)
    }

    #[test]
    fn phases_go_by_precedence() {
        let turn = || Facts { turn: Some(100), lull: Some((Lull::Api, 100)), ..Facts::default() };
        assert_eq!(kind(Facts::default()), None, "idle");
        assert_eq!(kind(Facts { starting: true, ..turn() }), Some("starting"));
        assert_eq!(kind(Facts { blocked: true, retry: Some(("r".into(), 1, None)), ..turn() }), Some("blocked"));
        assert_eq!(kind(Facts { limited: Some(("held", 900)), ..Facts::default() }), Some("limited"), "held, though idle");
        let all = || Facts { retry: Some(("API busy".into(), 120, Some(130))), compacting: Some(110), tool: Some(("Running ls".into(), 105)), background: Some((2, Some(101))), ..turn() };
        assert_eq!(kind(all()), Some("retrying"));
        assert_eq!(phase_of(all()).and_then(|p| p.until), Some(130));
        assert_eq!(kind(Facts { retry: None, ..all() }), Some("compacting"));
        assert_eq!(kind(Facts { retry: None, compacting: None, ..all() }), Some("tool"));
        let waiting = phase_of(Facts { retry: None, compacting: None, tool: None, ..all() }).unwrap();
        assert_eq!((waiting.kind, waiting.text.as_str(), waiting.count, waiting.stalls), ("background", "Waiting for 2 subagents", 2, false));
        assert_eq!(kind(Facts { lull: Some((Lull::Writing, 140)), background: Some((2, None)), ..turn() }), Some("writing"), "its own words come first");
        assert_eq!(kind(Facts { lull: Some((Lull::Thinking, 140)), ..turn() }), Some("thinking"));
        let api = phase_of(turn()).unwrap();
        assert_eq!((api.kind, api.since, api.stalls), ("api", Some(100), true));
    }

    #[test]
    fn outside_a_turn_only_what_was_left_going_counts() {
        let owed = phase_of(Facts { owed: true, background: Some((1, Some(50))), lull: Some((Lull::Writing, 90)), ..Facts::default() }).unwrap();
        assert_eq!((owed.kind, owed.text.as_str(), owed.since, owed.stalls), ("background", "Done · waiting for 1 subagent to report", Some(50), false));
        assert_eq!(kind(Facts { owed: true, ..Facts::default() }), None, "done owed, nothing left going: idle");
        assert_eq!(kind(Facts { background: Some((1, None)), ..Facts::default() }), None, "not owed: the user's to see in the strip");
        let by_itself = phase_of(Facts { autonomous: Some(70), lull: Some((Lull::Api, 60)), ..Facts::default() }).unwrap();
        assert_eq!((by_itself.kind, by_itself.since, by_itself.stalls), ("autonomous", Some(70), true));
        assert_eq!(kind(Facts { autonomous: Some(70), tool: Some(("Read a".into(), 71)), ..Facts::default() }), Some("tool"));
    }
}
