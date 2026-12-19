//! The status line: what an agent does now (its `agents` item's `phase`), how long it has, and
//! whether it went quiet, in the words the composer's line and the sidebar show.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;

thread_local! {
    /// Keep waiting, per agent: the stall it was pressed on (`Line::stall_key`). The window's
    /// thread only; every view of the agent (its chat, the sidebar) honours it.
    static KEPT: RefCell<HashMap<String, String>> = RefCell::default();
}

/// Keep waiting pressed on agent `agent`'s stall `key`: not said again until it changes.
pub fn keep_waiting(agent: &str, key: &str) {
    KEPT.with_borrow_mut(|kept| kept.insert(agent.to_owned(), key.to_owned()));
}

/// Agent `item`'s line at `now`, with the user's Keep waiting (`keep_waiting`).
pub fn line_now(item: &Value, now: i64) -> Option<Line> {
    let kept = KEPT.with_borrow(|kept| item["id"].as_str().and_then(|id| kept.get(id).cloned()));
    line(item, now, kept.as_deref())
}

/// An agent's status line at a moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Shown: the phase and how long it has been quiet ("Waiting for the API · last word
    /// 1 min ago").
    pub text: String,
    /// The phase's time ("2:31"), shown apart in figures of one width, once the phase is
    /// `CLOCK_AFTER` old (a quick one would only flicker past); None in a stall's words.
    pub elapsed: Option<String>,
    /// Read out by a screen reader: the phase alone (no seconds), so it is said once per change.
    pub spoken: String,
    /// Worth saying aloud now: a question, a limit, a retry, a stall, or a phase that has
    /// lasted 5 s (the quick ones in between would only chatter).
    pub announce: bool,
    /// The phase's words alone (the sidebar's line).
    pub phase: String,
    /// A stall (`agent::is_stalled`), unless the user chose to keep waiting through it.
    pub stalled: bool,
    /// What Keep waiting holds on to: the stall stays unsaid while this stays the same.
    pub stall_key: Option<String>,
    /// When the shown text can next change (seconds): 1 under ten minutes, 15 after (a young
    /// phase: when its clock shows); None when it has no time to tick.
    pub tick: Option<u64>,
}

/// A phase's age before its clock shows (seconds).
const CLOCK_AFTER: i64 = 10;

/// "40 s", "2:31", "1 h 04 min". Past ten minutes in steps of 15 s: a time that far along
/// needs no second hand.
pub fn clock(seconds: i64) -> String {
    let s = seconds.max(0);
    let s = if s >= 600 { s - s % 15 } else { s };
    match s {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{}:{:02}", s / 60, s % 60),
        s => format!("{} h {:02} min", s / 3600, (s % 3600) / 60),
    }
}

/// "40 s", "12 min", "1 h 04 min": a quiet's (or a job's) length, in whole minutes past the
/// first.
pub fn minutes(seconds: i64) -> String {
    match seconds.max(0) / 60 {
        0 => format!("{} s", seconds.max(0)),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {:02} min", m / 60, m % 60),
    }
}

/// Agent `item`'s line at `now` (Unix seconds); None when it is idle. `kept`: the user chose
/// to keep waiting through the stall whose `stall_key` this was: not said again until it
/// changes (the agent speaks).
pub fn line(item: &Value, now: i64, kept: Option<&str>) -> Option<Line> {
    let phase = item.get("phase").filter(|p| p.is_object())?;
    let kind = phase["kind"].as_str().unwrap_or_default();
    let words = phase["text"].as_str().unwrap_or_default().to_owned();
    let at = |field: &str| crate::api::seconds(&phase[field]);
    let (since, until, heard) = (at("since"), at("until"), crate::api::seconds(&item["heard"]));
    let mut text = words.clone();
    if let Some(until) = until.filter(|u| *u > now) {
        text.push_str(&format!(" in {}", clock(until - now)));
    }
    let mut elapsed = since.map(|s| now - s).filter(|age| *age >= CLOCK_AFTER).map(clock);
    let after = crate::agent::stalled_after();
    let stall_key = heard.or(since).map(|t| format!("{kind}@{t}"));
    let stalled = crate::agent::is_stalled(kind, since, until, heard, now, after) && kept.is_none_or(|k| stall_key.as_deref() != Some(k));
    let quiet = heard.map(|h| now - h);
    match quiet {
        Some(quiet) if stalled => {
            text = format!("No word from Claude for {} · still connected", minutes(quiet));
            elapsed = None;
        }
        Some(quiet) if quiet >= after.as_secs() as i64 / 3 => text.push_str(&format!(" · last word {} ago", minutes(quiet))),
        _ if stalled => text.push_str(" · longer than it should take"),
        _ => {}
    }
    let spoken = match (stalled, quiet) {
        (true, Some(_)) => "No word from Claude for a while. Still connected.".to_owned(),
        (true, None) => format!("{words}, longer than it should take."),
        // Thinking's token count changes as it goes: said once, as Thinking.
        _ if kind == "thinking" => words.split(" · ").next().unwrap_or(&words).to_owned(),
        _ => words.clone(),
    };
    let announce = stalled || matches!(kind, "blocked" | "limited" | "retrying") || since.is_none_or(|s| now - s >= 5);
    let step = |age: i64| if age < 600 { 1 } else { 15 };
    let since_tick = since.map(|s| now - s).map(|age| if age < CLOCK_AFTER { (CLOCK_AFTER - age) as u64 } else { step(age) });
    let tick = [since_tick, until.map(|u| u - now).filter(|u| *u > 0).map(step), quiet.map(step)].into_iter().flatten().min();
    Some(Line { text, elapsed, spoken, announce, phase: words, stalled, stall_key, tick })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn waiting_tick(item: &dyn Fn(&str, &str, i64, Option<i64>, bool, i64) -> serde_json::Value) -> Option<u64> {
        let now = 1_000_000;
        line(&item("background", "Waiting for 3 subagents", now - 720, None, false, 0), now, None).unwrap().tick
    }

    #[test]
    fn times_read_short() {
        assert_eq!(clock(40), "40 s");
        assert_eq!(clock(151), "2:31");
        assert_eq!(clock(599), "9:59");
        assert_eq!(clock(614), "10:00", "past ten minutes, 15 s steps");
        assert_eq!(clock(3840), "1 h 04 min");
        assert_eq!(clock(-3), "0 s");
    }

    #[test]
    fn the_line_says_the_phase_its_time_and_quiet() {
        let t = |s: i64| crate::api::time(s);
        let item = |kind: &str, text: &str, since: i64, until: Option<i64>, stalls: bool, heard: i64| {
            json!({ "phase": { "kind": kind, "text": text, "since": t(since), "until": until.map(t), "stalls": stalls }, "heard": if stalls { t(heard) } else { serde_json::Value::Null } })
        };
        let now = 1_000_000;
        assert_eq!(line(&json!({ "phase": null }), now, None), None, "idle");
        let tool = line(&item("tool", "Running cargo test", now - 151, None, false, now - 151), now, None).unwrap();
        assert_eq!((tool.text.as_str(), tool.elapsed.as_deref(), tool.spoken.as_str(), tool.stalled), ("Running cargo test", Some("2:31"), "Running cargo test", false), "a tool is never a stall");
        let retry = line(&item("retrying", "Anthropic API busy · retry 3/10", now - 2, Some(now + 8), false, now - 2), now, None).unwrap();
        assert_eq!((retry.text.as_str(), retry.elapsed.as_deref()), ("Anthropic API busy · retry 3/10 in 8 s", None), "2 s old: no clock yet");
        let quiet = line(&item("api", "Waiting for the API", now - 70, None, true, now - 70), now, None).unwrap();
        assert_eq!((quiet.text.as_str(), quiet.elapsed.as_deref()), ("Waiting for the API · last word 1 min ago", Some("1:10")));
        let thinking = line(&item("thinking", "Thinking · ~310 tokens", now - 12, None, true, now - 1), now, None).unwrap();
        assert_eq!((thinking.text.as_str(), thinking.elapsed.as_deref(), thinking.spoken.as_str()), ("Thinking · ~310 tokens", Some("12 s"), "Thinking"), "the count is shown, not said");
        let stalled = item("thinking", "Thinking", now - 200, None, true, now - 200);
        let said = line(&stalled, now, None).unwrap();
        assert_eq!((said.text.as_str(), said.elapsed, said.stalled), ("No word from Claude for 3 min · still connected", None, true));
        let kept = said.stall_key.clone().unwrap();
        // Published again (the same item: times are kept, not worked out again): still kept.
        let again: serde_json::Value = serde_json::from_str(&stalled.to_string()).unwrap();
        assert!(!line(&again, now + 30, Some(&kept)).unwrap().stalled, "kept waiting: not said again until it speaks");
        let spoke = item("thinking", "Thinking", now - 400, None, true, now - 190);
        assert!(line(&spoke, now, Some(&kept)).unwrap().stalled, "it spoke, then went quiet again: said again");
        assert_eq!((said.tick, tool.tick, waiting_tick(&item)), (Some(1), Some(1), Some(15)));
        assert!(line(&item("retrying", "Anthropic API busy", now - 400, Some(now - 200), false, 0), now, None).unwrap().stalled, "a retry long overdue");
        let blocked = line(&json!({ "phase": { "kind": "blocked", "text": "Waiting for your answer", "since": null, "until": null } }), now, None).unwrap();
        assert_eq!((blocked.tick, blocked.announce), (None, true), "nothing ticks; said at once");
        let quick = line(&item("tool", "Read a.rs", now - 2, None, false, 0), now, None).unwrap();
        assert!(!quick.announce, "a quick call: not said");
        assert_eq!((quick.elapsed, quick.tick), (None, Some(8)), "its clock shows at 10 s: nothing to redraw before");
        let waiting = line(&item("background", "Waiting for 3 subagents", now - 720, None, false, now - 700), now, None).unwrap();
        assert_eq!((waiting.text.as_str(), waiting.elapsed.as_deref(), waiting.stalled), ("Waiting for 3 subagents", Some("12:00"), false));
    }
}
