//! The status line: what an agent does now (its `agents` item's `phase`), how long it has, and
//! whether it went quiet, in the words the composer's line and the sidebar show.

use serde_json::Value;

/// An agent's status line at a moment.
#[derive(Debug, PartialEq)]
pub struct Line {
    /// Shown: the phase, its time, how long it has been quiet ("Running cargo test · 2:31").
    pub text: String,
    /// Read out by a screen reader: the phase alone (no seconds), so it is said once per change.
    pub spoken: String,
    /// The phase's words alone (the sidebar's line).
    pub phase: String,
    /// Quiet past `agent::stalled_after` where nothing accounts for it.
    pub stalled: bool,
    /// It waits for subagents (the strip shows them).
    pub background: bool,
}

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

/// "40 s", "12 min", "1 h 04 min": a quiet's length, in whole minutes past the first.
fn minutes(seconds: i64) -> String {
    match seconds.max(0) / 60 {
        0 => format!("{} s", seconds.max(0)),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {:02} min", m / 60, m % 60),
    }
}

/// Agent `item`'s line at `now` (Unix seconds); None when it is idle. `kept`: the user chose
/// to keep waiting while it was quiet since `kept` (its `heard` then): no stall is said again
/// until it speaks.
pub fn line(item: &Value, now: i64, kept: Option<&str>) -> Option<Line> {
    let phase = item.get("phase").filter(|p| p.is_object())?;
    let words = phase["text"].as_str().unwrap_or_default().to_owned();
    let at = |field: &str| crate::api::seconds(&phase[field]);
    let mut text = words.clone();
    if let Some(until) = at("until").filter(|u| *u > now) {
        text.push_str(&format!(" in {}", clock(until - now)));
    }
    if let Some(since) = at("since") {
        text.push_str(&format!(" · {}", clock(now - since)));
    }
    let stall_after = crate::agent::stalled_after().as_secs() as i64;
    let heard = crate::api::seconds(&item["heard"]);
    let quiet = heard.map_or(0, |h| now - h);
    let stalls = phase["stalls"] == true;
    let kept = kept.is_some_and(|k| item["heard"].as_str() == Some(k));
    let stalled = stalls && quiet >= stall_after && !kept;
    if stalled {
        text = format!("No word from Claude for {} · still connected", minutes(quiet));
    } else if stalls && quiet >= stall_after / 3 {
        text.push_str(&format!(" · last word {} ago", minutes(quiet)));
    }
    let spoken = if stalled { "No word from Claude for a while. Still connected.".to_owned() } else { words.clone() };
    Some(Line { text, spoken, phase: words, stalled, background: phase["kind"] == "background" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
            json!({ "phase": { "kind": kind, "text": text, "since": t(since), "until": until.map(t), "stalls": stalls }, "heard": t(heard) })
        };
        let now = 1_000_000;
        assert_eq!(line(&json!({ "phase": null }), now, None), None, "idle");
        let tool = line(&item("tool", "Running cargo test", now - 151, None, false, now - 151), now, None).unwrap();
        assert_eq!((tool.text.as_str(), tool.spoken.as_str(), tool.stalled), ("Running cargo test · 2:31", "Running cargo test", false), "a tool is never a stall");
        let retry = line(&item("retrying", "Anthropic API busy · retry 3/10", now - 2, Some(now + 8), false, now - 2), now, None).unwrap();
        assert_eq!(retry.text, "Anthropic API busy · retry 3/10 in 8 s · 2 s");
        let quiet = line(&item("api", "Waiting for the API", now - 70, None, true, now - 70), now, None).unwrap();
        assert_eq!(quiet.text, "Waiting for the API · 1:10 · last word 1 min ago");
        let stalled = item("thinking", "Thinking", now - 200, None, true, now - 200);
        let said = line(&stalled, now, None).unwrap();
        assert_eq!((said.text.as_str(), said.stalled), ("No word from Claude for 3 min · still connected", true));
        let heard = stalled["heard"].as_str().unwrap().to_owned();
        assert!(!line(&stalled, now, Some(&heard)).unwrap().stalled, "kept waiting: not said again until it speaks");
        let waiting = line(&item("background", "Waiting for 3 subagents", now - 720, None, false, now - 700), now, None).unwrap();
        assert_eq!((waiting.text.as_str(), waiting.background, waiting.stalled), ("Waiting for 3 subagents · 12:00", true, false));
    }
}
