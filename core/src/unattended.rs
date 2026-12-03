//! Unattended runs: a schedule's prompt or a recipe's steps, with what was settled up front
//! for an agent left alone: how its work is checked (a command whose exit code says pass or
//! fail), what stops it (a turn cap), and whether a run with nothing to report stays quiet.
//! A recipe says so in lines at its top (recipes.rs); the schedule dialog has fields for it.
//!
//! No cap in dollars: on a subscription plan Claude Code reports no cost per turn, so such a
//! cap would stop nothing there.

use std::path::PathBuf;

use serde_json::{Value, json};

/// Turns a cap may allow at most (more is a typo, not a plan).
pub const MOST_TURNS: u64 = 1000;
/// Minutes a time cap may allow at most (a day).
pub const MOST_MINUTES: u64 = 24 * 60;

/// What a run settles up front. All unset: an ordinary run, told as ever.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bounds {
    /// Run in the agent's folder as a job in the tray once the run's last turn ends: exit 0 passes.
    pub verify: Option<String>,
    /// The run stops after this many turns: no more steps sent, no turn Claude starts by itself.
    pub max_turns: Option<u32>,
    /// The run stops after this many minutes: no more steps sent, its turn under way stopped.
    pub max_minutes: Option<u32>,
    /// A run that changed no files and passed its check is not announced (seen, no notice).
    pub quiet: bool,
}

impl Bounds {
    /// Anything settled at all.
    pub fn is_set(&self) -> bool {
        *self != Bounds::default()
    }

    /// From the API's `{verify?, max_turns?, quiet?}`; Err says what is wrong.
    pub fn from_params(v: &Value) -> Result<Bounds, String> {
        let verify = match &v["verify"] {
            Value::Null => None,
            Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
            _ => return Err("verify: a command, as text".into()),
        };
        let max_turns = match &v["max_turns"] {
            Value::Null => None,
            n => Some(n.as_u64().filter(|n| (1..=MOST_TURNS).contains(n)).ok_or(format!("max_turns: a number of turns, 1 to {MOST_TURNS}"))? as u32),
        };
        let max_minutes = match &v["max_minutes"] {
            Value::Null => None,
            n => Some(n.as_u64().filter(|n| (1..=MOST_MINUTES).contains(n)).ok_or(format!("max_minutes: a number of minutes, 1 to {MOST_MINUTES}"))? as u32),
        };
        Ok(Bounds { verify, max_turns, max_minutes, quiet: v["quiet"].as_bool() == Some(true) })
    }

    /// As `from_params` reads it.
    pub fn to_params(&self) -> Value {
        json!({ "verify": self.verify, "max_turns": self.max_turns, "max_minutes": self.max_minutes, "quiet": self.quiet })
    }

    /// "checks `cargo test` · at most 6 turns · at most 30 minutes · quiet if nothing to
    /// report", or nothing.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(command) = &self.verify {
            parts.push(format!("checks `{command}`"));
        }
        if let Some(n) = self.max_turns {
            parts.push(format!("at most {n} turns"));
        }
        if let Some(n) = self.max_minutes {
            parts.push(format!("at most {n} minutes"));
        }
        if self.quiet {
            parts.push("quiet if nothing to report".to_owned());
        }
        parts.join(" · ")
    }
}

/// Why unattended work waits: a plan window used to its brake or more, and when it resets.
#[derive(Debug, PartialEq)]
pub struct Brake {
    /// "5-hour" or "weekly".
    pub window: &'static str,
    /// Percent used, and the brake's percent.
    pub used: u64,
    pub at: u64,
    /// Unix seconds.
    pub resets: i64,
}

impl Brake {
    /// "the 5-hour window is 83% used (brake 80%)".
    pub fn describe(&self) -> String {
        format!("the {} window is {}% used (brake {}%)", self.window, self.used, self.at)
    }
}

/// The window of `limits` (the account's: `{windows: [{kind, utilization, resetsAt}]}`, a
/// share, 0.8 = 80%) at or over its brake (`five_hour`, `weekly`: percent, 0 none) at `now`;
/// of two, the one that resets last (the work waits for both).
pub fn brake(limits: &Value, five_hour: u64, weekly: u64, now: i64) -> Option<Brake> {
    limits["windows"]
        .as_array()?
        .iter()
        .filter_map(|w| {
            let (window, at) = match w["kind"].as_str()? {
                "five_hour" => ("5-hour", five_hour),
                "seven_day" => ("weekly", weekly),
                _ => return None,
            };
            let used = percent(w["utilization"].as_f64()?);
            // shortcut: a window with no reset time ahead never brakes (nothing to resume on), fine while Claude Code always sends one.
            let resets = w["resetsAt"].as_i64().filter(|r| *r > now)?;
            (at > 0 && used >= at as f64).then_some(Brake { window, used: used.round() as u64, at, resets })
        })
        .max_by_key(|b| b.resets)
}

/// The brake holding unattended work now, as Settings and the account's limits say.
pub fn brake_now() -> Option<Brake> {
    let settings = crate::settings::get();
    brake(&crate::agent::transcript::account_limits(), settings.brake_five_hour, settings.brake_weekly, crate::state::now() as i64)
}

/// A plan window's utilization as a percent: Claude Code gives a share (0.87, and over 1 once
/// past the limit: 1.05 is 105%); a value over 2 can only be a percent already (87.0).
pub fn percent(utilization: f64) -> f64 {
    if utilization <= 2.0 { utilization * 100.0 } else { utilization }
}

/// A run under way on an agent: its bounds and what it has done so far.
pub struct Run {
    pub bounds: Bounds,
    pub turns: u32,
    /// Its cap was reached: what would have come next was dropped.
    pub capped: bool,
    /// When its first step was sent (Unix seconds; None: not yet), and whether its time cap
    /// stopped it. Its clock stands still while the usage brake holds it (`paused`: since).
    pub started: Option<i64>,
    pub paused: Option<i64>,
    pub timed_out: bool,
    /// Every file its turns created or changed, each once.
    pub files: Vec<PathBuf>,
    /// Its check is running (the run is over, its outcome waits for the check).
    pub checking: Option<crate::rt::Timer>,
}

impl Run {
    pub fn new(bounds: Bounds) -> Run {
        Run { bounds, turns: 0, capped: false, started: None, paused: None, timed_out: false, files: Vec::new(), checking: None }
    }

    /// At `now` (Unix seconds) it is past its time cap, for the first time: it stops.
    pub fn time_up(&mut self, now: i64) -> bool {
        let up = !self.timed_out
            && !self.capped
            && self.paused.is_none()
            && self.checking.is_none()
            && self.started.zip(self.bounds.max_minutes).is_some_and(|(started, m)| now - started >= i64::from(m) * 60);
        self.timed_out |= up;
        up
    }

    /// Its first step went at `now`: its clock starts (once).
    pub fn sent(&mut self, now: i64) {
        self.started.get_or_insert(now);
    }

    /// The usage brake holds it (`on`) or lets it go at `now`: its clock stops meanwhile.
    pub fn hold(&mut self, on: bool, now: i64) {
        match (on, self.paused) {
            (true, None) => self.paused = Some(now),
            (false, Some(since)) => {
                self.paused = None;
                if let Some(started) = &mut self.started {
                    *started += now - since;
                }
            }
            _ => {}
        }
    }

    /// Files a turn changed, added to the run's (each once).
    pub fn saw(&mut self, files: &[PathBuf]) {
        for file in files {
            if !self.files.contains(file) {
                self.files.push(file.clone());
            }
        }
    }

    /// A turn ended: counted. True if that reached the cap just now.
    pub fn turn_ended(&mut self) -> bool {
        self.turns += 1;
        let reached = !self.capped && !self.timed_out && self.bounds.max_turns.is_some_and(|cap| self.turns >= cap);
        self.capped |= reached;
        reached
    }

    /// How it ended, said once in the chat and on its board card; `checked`: its check's
    /// result (None: it has none). And whether the user's attention is due (else: quiet).
    pub fn outcome(&self, checked: Option<&Result<(), String>>) -> Outcome {
        let failed = matches!(checked, Some(Err(_)));
        let mut parts = Vec::new();
        match (checked, &self.bounds.verify) {
            (Some(Ok(())), Some(command)) => parts.push(format!("`{command}` passed")),
            (Some(Err(why)), Some(command)) => parts.push(format!("`{command}` failed ({why})")),
            _ => {}
        }
        parts.push(match (self.timed_out, self.capped, self.turns) {
            (true, _, _) => format!("stopped at its time cap ({} minutes)", self.bounds.max_minutes.unwrap_or_default()),
            (_, true, n) => format!("stopped at its turn cap ({n})"),
            (_, _, 1) => "1 turn".to_owned(),
            (_, _, n) => format!("{n} turns"),
        });
        parts.push(match self.files.len() {
            0 => "no files changed".to_owned(),
            1 => "1 file changed".to_owned(),
            n => format!("{n} files changed"),
        });
        let head = if failed { "Unattended run failed" } else { "Unattended run done" };
        Outcome { text: format!("{head}: {}", parts.join(" · ")), failed, quiet: self.bounds.quiet && !failed && !self.capped && !self.timed_out && self.files.is_empty() }
    }
}

/// How a run ended: what to say, whether its check failed, and whether it stays quiet.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub failed: bool,
    pub quiet: bool,
}

/// A check's job ended with `code` (None: killed, or the job is gone): passed or why not.
pub fn checked(code: Option<i64>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(code) => Err(format!("exit {code}")),
        None => Err("stopped before it ended".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_read_back_and_refuse_nonsense() {
        let b = Bounds { verify: Some("cargo test".into()), max_turns: Some(6), max_minutes: Some(30), quiet: true };
        assert_eq!(Bounds::from_params(&b.to_params()), Ok(b.clone()));
        assert_eq!(Bounds::from_params(&json!({})), Ok(Bounds::default()));
        assert_eq!(Bounds::from_params(&json!({ "verify": "  " })), Ok(Bounds::default()), "an empty command is none");
        assert!(Bounds::from_params(&json!({ "max_turns": 0 })).is_err());
        assert!(Bounds::from_params(&json!({ "max_turns": "six" })).is_err());
        assert!(Bounds::from_params(&json!({ "verify": 3 })).is_err());
        assert!(Bounds::from_params(&json!({ "max_minutes": 0 })).is_err());
        assert!(Bounds::from_params(&json!({ "max_minutes": MOST_MINUTES + 1 })).is_err());
        assert!(!Bounds::default().is_set() && b.is_set());
        assert_eq!(b.describe(), "checks `cargo test` · at most 6 turns · at most 30 minutes · quiet if nothing to report");
    }

    #[test]
    fn a_window_over_its_brake_holds_work_until_it_resets() {
        let limits = |five: f64, week: f64| json!({ "windows": [{ "kind": "five_hour", "utilization": five, "resetsAt": 1000 }, { "kind": "seven_day", "utilization": week, "resetsAt": 9000 }] });
        assert_eq!(brake(&limits(0.79, 0.89), 80, 90, 0), None, "under both");
        assert_eq!(brake(&limits(0.8, 0.5), 80, 90, 0), Some(Brake { window: "5-hour", used: 80, at: 80, resets: 1000 }), "at the brake holds");
        assert_eq!(brake(&limits(0.95, 0.91), 80, 90, 0).map(|b| (b.window, b.resets)), Some(("weekly", 9000)), "both: until the later reset");
        assert_eq!(brake(&limits(0.99, 0.99), 0, 0, 0), None, "turned off");
        assert_eq!(brake(&limits(0.99, 0.5), 80, 90, 1000), None, "a window already reset");
        assert_eq!(brake(&Value::Null, 80, 90, 0), None, "no limits heard yet");
        assert_eq!(brake(&limits(0.834, 0.0), 80, 90, 0).unwrap().describe(), "the 5-hour window is 83% used (brake 80%)");
        assert_eq!(brake(&limits(87.0, 0.0), 80, 90, 0).map(|b| b.used), Some(87), "a percent given as such");
        assert_eq!(brake(&limits(1.0, 0.0), 80, 90, 0).map(|b| b.used), Some(100), "a share of 1 is all of it");
        assert_eq!((percent(0.5), percent(87.0)), (50.0, 87.0));
        assert_eq!(percent(1.05).round(), 105.0, "past the limit: a share over 1");
    }

    #[test]
    fn the_cap_is_reached_once() {
        let mut run = Run::new(Bounds { max_turns: Some(2), ..Bounds::default() });
        assert!(!run.turn_ended());
        assert!(run.turn_ended(), "the second turn reaches it");
        assert!(!run.turn_ended() && run.capped, "said once, stays capped");
        let mut free = Run::new(Bounds::default());
        assert!(!free.turn_ended() && !free.capped);
    }

    #[test]
    fn the_time_cap_stops_a_run_once_past_it() {
        let mut run = Run::new(Bounds { max_turns: Some(1), max_minutes: Some(30), quiet: true, ..Bounds::default() });
        let start = 1_000_000;
        assert!(!run.time_up(start + 1_000_000), "its clock starts with its first step");
        run.sent(start);
        run.sent(start + 99);
        assert!(!run.time_up(start + 30 * 60 - 1), "not before");
        run.hold(true, start + 60);
        assert!(!run.time_up(start + 5000), "held: its clock stands still");
        run.hold(false, start + 660);
        assert!(!run.time_up(start + 30 * 60 + 599), "the ten minutes held don't count");
        assert!(run.time_up(start + 30 * 60 + 600), "at the cap");
        assert!(!run.time_up(start + 40 * 60) && run.timed_out, "said once, stays stopped");
        let stopped = run.outcome(None);
        assert!(!stopped.quiet && stopped.text.contains("stopped at its time cap (30 minutes)"), "{}", stopped.text);
        assert!(!run.turn_ended(), "the turn it stopped reaches no turn cap after it");
        let mut free = Run::new(Bounds::default());
        free.sent(start);
        assert!(!free.time_up(start + 1_000_000), "no cap, no stop");
        let mut capped = Run::new(Bounds { max_turns: Some(1), max_minutes: Some(1), ..Bounds::default() });
        capped.sent(start);
        capped.turn_ended();
        assert!(!capped.time_up(start + 600), "stopped at its turn cap: no time cap after it");
    }

    #[test]
    fn only_runs_with_nothing_to_report_stay_quiet() {
        let mut run = Run::new(Bounds { verify: Some("make check".into()), quiet: true, ..Bounds::default() });
        run.turn_ended();
        let passed = run.outcome(Some(&Ok(())));
        assert_eq!(passed, Outcome { text: "Unattended run done: `make check` passed · 1 turn · no files changed".into(), failed: false, quiet: true });
        assert!(!run.outcome(Some(&checked(Some(2)))).quiet, "a failed check is told");
        assert!(run.outcome(Some(&checked(None))).text.contains("failed (stopped before it ended)"));
        run.saw(&["a.rs".into(), "a.rs".into()]);
        let changed = run.outcome(Some(&Ok(())));
        assert!(!changed.quiet && changed.text.ends_with("1 file changed"), "changes are told: {}", changed.text);
        let mut capped = Run::new(Bounds { max_turns: Some(1), quiet: true, ..Bounds::default() });
        capped.turn_ended();
        let stopped = capped.outcome(None);
        assert!(!stopped.quiet && stopped.text.contains("stopped at its turn cap (1)"));
        let mut loud = Run::new(Bounds { verify: Some("true".into()), ..Bounds::default() });
        loud.turn_ended();
        assert!(!loud.outcome(Some(&Ok(()))).quiet, "quiet only when asked for");
    }
}
