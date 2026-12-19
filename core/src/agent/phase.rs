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

/// What kind of thing it does now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Starting,
    Blocked,
    Limited,
    Retrying,
    Compacting,
    Tool,
    Background,
    Thinking,
    Writing,
    Api,
    Autonomous,
}

impl Kind {
    /// As the API says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Starting => "starting",
            Kind::Blocked => "blocked",
            Kind::Limited => "limited",
            Kind::Retrying => "retrying",
            Kind::Compacting => "compacting",
            Kind::Tool => "tool",
            Kind::Background => "background",
            Kind::Thinking => "thinking",
            Kind::Writing => "writing",
            Kind::Api => "api",
            Kind::Autonomous => "autonomous",
        }
    }

    /// A long quiet in it is a stall: no tool, subagent or question accounts for it.
    pub fn stalls(self) -> bool {
        matches!(self, Kind::Thinking | Kind::Writing | Kind::Api | Kind::Autonomous)
    }
}

/// What an agent does now (see the module's docs). Times are Unix seconds, each kept when its
/// event happened (never worked out again from a clock: a publish says the same as the last).
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    pub kind: Kind,
    pub text: String,
    /// When it began, when its time is worth saying.
    pub since: Option<i64>,
    /// When what it waits for comes (a retry, the usage limit's reset).
    pub until: Option<i64>,
    /// The subagents it waits for (`Background`).
    pub count: usize,
}

impl Phase {
    fn new(kind: Kind, text: impl Into<String>, since: Option<i64>) -> Phase {
        Phase { kind, text: text.into(), since, until: None, count: 0 }
    }

    /// As the API's `agents` item has it (`phase`).
    pub fn json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "text": self.text,
            "since": self.since.map(crate::api::time),
            "until": self.until.map(crate::api::time),
            "count": self.count,
            "stalls": self.kind.stalls(),
        })
    }
}

/// A compaction this long is taken as stuck (they take a minute or two).
const COMPACTING_STUCK: i64 = 15 * 60;

/// Whether a phase (`kind`, `since`, `until`) last heard from at `heard` is a stall at `now`
/// (Unix seconds): quiet past `after` where only the model could be at work, a retry that
/// should have gone `after` ago, a compaction past any usual length. The API's `stalled` and
/// the window's status line both ask this.
pub fn is_stalled(kind: &str, since: Option<i64>, until: Option<i64>, heard: Option<i64>, now: i64, after: Duration) -> bool {
    if !can_stall(kind) {
        return false;
    }
    let after = after.as_secs() as i64;
    match kind {
        "thinking" | "writing" | "api" | "autonomous" => heard.is_some_and(|h| now - h >= after),
        "retrying" => until.is_some_and(|u| now - u >= after),
        "compacting" => since.is_some_and(|s| now - s >= COMPACTING_STUCK.max(after)),
        _ => false,
    }
}

/// Whether a phase of `kind` can turn into a stall as time passes (`is_stalled`): a view
/// saying stalls watches the clock only while one can.
pub fn can_stall(kind: &str) -> bool {
    matches!(kind, "thinking" | "writing" | "api" | "autonomous" | "retrying" | "compacting")
}

/// What a phase is worked out from (times in Unix seconds).
#[derive(Default)]
struct Facts {
    starting: bool,
    /// A question waits for the user.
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
    /// Tokens thought so far in this stretch of thinking (an estimate; 0: not told).
    thought: u64,
}

/// The phase, by precedence: the first that holds.
fn phase_of(f: Facts) -> Option<Phase> {
    if f.blocked {
        return Some(Phase::new(Kind::Blocked, "Waiting for your answer", None));
    }
    if f.starting {
        return Some(Phase::new(Kind::Starting, "Starting Claude Code", None));
    }
    if let Some((text, until)) = f.limited {
        return Some(Phase { until: Some(until), ..Phase::new(Kind::Limited, text, None) });
    }
    let working = f.turn.or(f.autonomous);
    if working.is_none() && !(f.owed && f.background.is_some()) {
        return None;
    }
    if let Some((text, since, until)) = f.retry {
        return Some(Phase { until, ..Phase::new(Kind::Retrying, text, Some(since)) });
    }
    if let Some(since) = f.compacting {
        return Some(Phase::new(Kind::Compacting, "Compacting the conversation", Some(since)));
    }
    if let Some((text, since)) = f.tool {
        return Some(Phase::new(Kind::Tool, text, Some(since)));
    }
    let lull = f.lull.filter(|_| working.is_some());
    match lull {
        Some((Lull::Thinking, since)) if f.thought > 0 => return Some(Phase::new(Kind::Thinking, format!("Thinking · ~{} tokens", f.thought), Some(since))),
        Some((Lull::Thinking, since)) => return Some(Phase::new(Kind::Thinking, "Thinking", Some(since))),
        Some((Lull::Writing, since)) => return Some(Phase::new(Kind::Writing, "Writing", Some(since))),
        _ => {}
    }
    if let Some((count, since)) = f.background {
        let agents = if count == 1 { "1 subagent".to_owned() } else { format!("{count} subagents") };
        let text = if working.is_some() { format!("Waiting for {agents}") } else { format!("Turn done · {agents} still working") };
        return Some(Phase { count, ..Phase::new(Kind::Background, text, since.or(working)) });
    }
    if let Some(since) = f.autonomous {
        return Some(Phase::new(Kind::Autonomous, "Claude went on by itself", Some(since)));
    }
    let since = lull.map(|(_, since)| since).or(working);
    working.map(|_| Phase::new(Kind::Api, "Waiting for the API", since))
}

/// Now, in Unix seconds (when an event happened, kept as such).
pub(super) fn now() -> i64 {
    crate::state::now() as i64
}

impl Agent {
    /// What it does now; None when idle (see the module's docs).
    pub fn phase(&self) -> Option<Phase> {
        let status = self.status.get();
        let turn = self.turn.get().then(|| self.turn_since.get());
        let autonomous = self.autonomous.get().map(|_| self.autonomous_since.get());
        let running: Vec<i64> = self.subs.borrow().iter().filter(|s| s.ended.get().is_none() && s.state.borrow().as_deref() == Some("running")).map(|s| s.since).collect();
        let workflows = self.workflows.borrow().iter().filter(|w| !w.done()).count();
        let count = running.len() + workflows;
        let tool = turn.or(autonomous).and_then(|from| {
            let (id, title, kind, started) = self.recorded.transcript.borrow().running_tool(from.max(0) as u64 * 1000)?;
            let title = if title.is_empty() { "a tool".to_owned() } else { title };
            let text = if self.checking.borrow().as_deref() == Some(id.as_str()) { format!("Auto mode checks: {title}") } else if kind == "execute" { format!("Running {title}") } else { title };
            Some((text, (started / 1000) as i64))
        });
        let limited = match (self.continue_at.get(), self.held_until.get()) {
            (Some(at), _) => Some(("Usage limit reached · goes on by itself", at)),
            (None, Some(at)) => Some(("Held by the usage brake · goes on by itself", at)),
            _ => None,
        };
        phase_of(Facts {
            starting: status == Status::Starting,
            blocked: status == Status::Blocked || !self.pending.borrow().is_empty(),
            limited,
            retry: self.retry.borrow().clone(),
            compacting: self.compacting.get(),
            tool,
            background: (count > 0).then(|| (count, running.iter().min().copied())),
            turn,
            autonomous,
            owed: self.done_owed.get(),
            lull: Some(self.lull.get()),
            thought: self.thought.get(),
        })
    }

    /// When it last said anything (Unix seconds).
    pub fn heard(&self) -> i64 {
        self.last_heard.get()
    }

    /// Whether `phase` (its phase now) is a stall: see `is_stalled`.
    pub fn stalled(&self, phase: Option<&Phase>) -> bool {
        phase.is_some_and(|p| is_stalled(p.kind.as_str(), p.since, p.until, Some(self.last_heard.get()), now(), stalled_after()))
    }

    /// The stream says it is at `lull` now (from when it changed).
    pub(super) fn set_lull(&self, lull: Lull) {
        if self.lull.get().0 != lull {
            self.lull.set((lull, now()));
            self.thought.set(0);
        }
    }

    /// Its phase changed since it was last told: told (the `agents` item says it).
    pub(super) fn phase_check(self: &Rc<Self>) {
        let phase = self.phase();
        if *self.phase_told.borrow() != phase {
            *self.phase_told.borrow_mut() = phase;
            self.emit(Event::Changed);
        }
    }
}

/// A long quiet in a phase that stalls is a stall after this long: three minutes (a debug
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
        phase_of(f).map(|p| p.kind.as_str())
    }

    #[test]
    fn phases_go_by_precedence() {
        let turn = || Facts { turn: Some(100), lull: Some((Lull::Api, 100)), ..Facts::default() };
        assert_eq!(kind(Facts::default()), None, "idle");
        assert_eq!(kind(Facts { starting: true, ..turn() }), Some("starting"));
        assert_eq!(kind(Facts { blocked: true, retry: Some(("r".into(), 1, None)), ..turn() }), Some("blocked"));
        assert_eq!(kind(Facts { blocked: true, starting: true, ..Facts::default() }), Some("blocked"), "a question first");
        assert_eq!(kind(Facts { limited: Some(("held", 900)), ..Facts::default() }), Some("limited"), "held, though idle");
        let all = || Facts { retry: Some(("API busy".into(), 120, Some(130))), compacting: Some(110), tool: Some(("Running ls".into(), 105)), background: Some((2, Some(101))), ..turn() };
        assert_eq!(kind(all()), Some("retrying"));
        assert_eq!(phase_of(all()).and_then(|p| p.until), Some(130));
        assert_eq!(kind(Facts { retry: None, ..all() }), Some("compacting"));
        assert_eq!(kind(Facts { retry: None, compacting: None, ..all() }), Some("tool"));
        let waiting = phase_of(Facts { retry: None, compacting: None, tool: None, ..all() }).unwrap();
        assert_eq!((waiting.kind, waiting.text.as_str(), waiting.count, waiting.kind.stalls()), (Kind::Background, "Waiting for 2 subagents", 2, false));
        assert_eq!(kind(Facts { lull: Some((Lull::Writing, 140)), background: Some((2, None)), ..turn() }), Some("writing"), "its own words come first");
        assert_eq!(kind(Facts { lull: Some((Lull::Thinking, 140)), ..turn() }), Some("thinking"));
        let thinking = phase_of(Facts { lull: Some((Lull::Thinking, 140)), thought: 310, ..turn() }).unwrap();
        assert_eq!(thinking.text, "Thinking · ~310 tokens");
        let api = phase_of(turn()).unwrap();
        assert_eq!((api.kind, api.since, api.kind.stalls()), (Kind::Api, Some(100), true));
    }

    #[test]
    fn outside_a_turn_only_what_was_left_going_counts() {
        let owed = phase_of(Facts { owed: true, background: Some((1, Some(50))), lull: Some((Lull::Writing, 90)), ..Facts::default() }).unwrap();
        assert_eq!((owed.kind, owed.text.as_str(), owed.since), (Kind::Background, "Turn done · 1 subagent still working", Some(50)));
        assert_eq!(kind(Facts { owed: true, ..Facts::default() }), None, "done owed, nothing left going: idle");
        assert_eq!(kind(Facts { background: Some((1, None)), ..Facts::default() }), None, "not owed: the user's to see in the strip");
        let by_itself = phase_of(Facts { autonomous: Some(70), lull: Some((Lull::Api, 60)), ..Facts::default() }).unwrap();
        assert_eq!((by_itself.kind, by_itself.since), (Kind::Autonomous, Some(70)));
        assert_eq!(kind(Facts { autonomous: Some(70), tool: Some(("Read a".into(), 71)), ..Facts::default() }), Some("tool"));
    }

    #[test]
    fn stalls_are_quiet_where_only_the_model_works_and_waits_overdue() {
        let after = Duration::from_secs(180);
        assert!(is_stalled("api", Some(0), None, Some(100), 280, after));
        assert!(!is_stalled("api", Some(0), None, Some(100), 279, after));
        assert!(!is_stalled("tool", Some(0), None, Some(0), 10_000, after), "a tool runs as long as it runs");
        assert!(!is_stalled("background", Some(0), None, Some(0), 10_000, after));
        assert!(!is_stalled("retrying", Some(0), Some(100), None, 200, after), "the retry is due, give it time");
        assert!(is_stalled("retrying", Some(0), Some(100), None, 280, after), "long past its retry");
        assert!(!is_stalled("compacting", Some(0), None, None, 600, after));
        assert!(is_stalled("compacting", Some(0), None, None, COMPACTING_STUCK, after));
        assert!(!can_stall("tool") && !can_stall("background") && !can_stall("blocked") && can_stall("thinking") && can_stall("retrying"));
    }
}
