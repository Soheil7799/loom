//! What a compacted conversation said before its compaction. Claude Code resumes a compacted
//! conversation from the summary, so session/load replays only what came after; the messages
//! before are read here from Claude Code's own file of it, following the chain back across
//! each compaction (what a rewind left behind is not on it).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// Something said before a compaction.
#[derive(Debug, PartialEq)]
pub enum Said {
    User(String),
    Agent(String),
    /// A compaction here (when: the file's ISO time).
    Compacted(String),
}

struct Record {
    parent: Option<String>,
    /// A compaction's link to the conversation it summed up.
    logical: Option<String>,
    boundary: Option<String>,
    said: Vec<Said>,
}

/// The messages before the latest compaction, oldest first, at most `limit` of them (the
/// newest), and how many older ones were left out. Nothing if it was never compacted.
pub fn earlier(session: &str, limit: usize) -> (Vec<Said>, usize) {
    let Some(text) = crate::state::claude_file(session).and_then(|f| std::fs::read_to_string(f).ok()) else { return (Vec::new(), 0) };
    earlier_in(&text, limit)
}

/// How much of the end of a conversation's file `last_reply` reads (a long one is megabytes).
const TAIL: u64 = 256 * 1024;

/// The agent's last reply in the conversation (its last text, Markdown kept), read from the
/// end of Claude Code's own file of it: what a resting agent said last, before its process
/// replays it.
pub fn last_reply(session: &str) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(crate::state::claude_file(session)?).ok()?;
    let length = file.metadata().ok()?.len();
    let from = length.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // (a cut first line is no record)
    let text = if from > 0 { text.split_once('\n').map_or("", |(_, rest)| rest) } else { &text };
    last_reply_in(text)
}

/// Back along the chain from the conversation's last record (what a rewind left behind is not
/// on it): the first text of the agent's, API errors and Claude Code's own stand-ins skipped.
fn last_reply_in(text: &str) -> Option<String> {
    let records: Vec<Value> = text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|v| v["uuid"].is_string() && v["isSidechain"].as_bool() != Some(true)).collect();
    let by_uuid: HashMap<&str, &Value> = records.iter().filter_map(|v| Some((v["uuid"].as_str()?, v))).collect();
    let mut at = records.last();
    let mut seen = HashSet::new();
    while let Some(v) = at {
        if !seen.insert(v["uuid"].as_str()?) {
            return None;
        }
        let stand_in = v["isApiErrorMessage"].as_bool() == Some(true) || v["message"]["model"] == "<synthetic>";
        if !stand_in && let Some(text) = said(v).into_iter().find_map(|s| if let Said::Agent(text) = s { Some(text) } else { None }) {
            return Some(text);
        }
        at = v["parentUuid"].as_str().and_then(|p| by_uuid.get(p).copied());
    }
    None
}

fn earlier_in(text: &str, limit: usize) -> (Vec<Said>, usize) {
    if !text.contains("compact_boundary") {
        return (Vec::new(), 0);
    }
    let mut records: HashMap<String, Record> = HashMap::new();
    let mut last_boundary = None;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(uuid) = v["uuid"].as_str() else { continue };
        if v["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let owned = |k: &str| v[k].as_str().map(str::to_owned);
        let boundary = (v["subtype"].as_str() == Some("compact_boundary")).then(|| owned("timestamp").unwrap_or_default());
        if boundary.is_some() {
            last_boundary = Some(uuid.to_owned());
        }
        records.insert(uuid.to_owned(), Record { parent: owned("parentUuid"), logical: owned("logicalParentUuid"), boundary, said: said(&v) });
    }
    let Some(start) = last_boundary.and_then(|b| records.get(&b)).and_then(|b| b.logical.clone()) else { return (Vec::new(), 0) };
    // Back from the last message before the latest compaction, to the very first.
    let mut back = Vec::new();
    let mut seen = HashSet::new();
    let mut at = Some(start);
    while let Some(uuid) = at.take() {
        if !seen.insert(uuid.clone()) {
            break;
        }
        let Some(record) = records.get_mut(&uuid) else { break };
        if let Some(when) = &record.boundary {
            back.push(Said::Compacted(when.clone()));
            at = record.logical.clone();
            continue;
        }
        // (`back` is reversed below: its parts go in last first)
        back.extend(std::mem::take(&mut record.said).into_iter().rev());
        at = record.parent.clone();
    }
    back.reverse();
    // The agent's texts between two tool calls are one reply.
    let mut all: Vec<Said> = Vec::new();
    for said in back {
        match (all.last_mut(), said) {
            (Some(Said::Agent(text)), Said::Agent(more)) => {
                text.push_str("\n\n");
                text.push_str(&more);
            }
            (_, said) => all.push(said),
        }
    }
    // A compaction first is the summary's own (nothing before it to show).
    while matches!(all.first(), Some(Said::Compacted(_))) {
        all.remove(0);
    }
    let left_out = all.len().saturating_sub(limit);
    (all.split_off(left_out), left_out)
}

/// What a line of the file says to read: the user's own words (not a command's wrapping, a
/// tool's result or the summary), each part a message (another agent's apart, as shown when
/// sent: aware::parts), or the agent's text.
fn said(v: &Value) -> Vec<Said> {
    let blocks: Vec<&str> = match &v["message"]["content"] {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect(),
        _ => Vec::new(),
    };
    match v["type"].as_str() {
        Some("user") if v["isMeta"].as_bool() != Some(true) && v["isCompactSummary"].as_bool() != Some(true) => {
            const WRAPPED: [&str; 7] = ["<command-", "<local-command-", "<system-reminder>", "<task-notification>", "<bash-", "<user-prompt-submit-hook>", "[Request interrupted"];
            let words: Vec<&str> = blocks.into_iter().map(str::trim).filter(|t| !WRAPPED.iter().any(|w| t.starts_with(w))).collect();
            crate::aware::parts(&words).into_iter().map(|(_, text)| Said::User(text.to_owned())).collect()
        }
        Some("assistant") => {
            let text = blocks.join("\n\n");
            let text = text.trim();
            if text.is_empty() { Vec::new() } else { vec![Said::Agent(text.to_owned())] }
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_came_before_a_compaction_is_found() {
        let lines = [
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"content":"first question"}}"#,
            r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use"}]}}"#,
            r#"{"type":"user","uuid":"c","parentUuid":"b","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"assistant","uuid":"d","parentUuid":"c","message":{"content":[{"type":"text","text":"Found it."}]}}"#,
            r#"{"type":"user","uuid":"r","parentUuid":"b","message":{"content":"a rewound branch"}}"#,
            r#"{"type":"user","uuid":"e","parentUuid":"d","isMeta":true,"message":{"content":"<command-name>/compact</command-name>"}}"#,
            r#"{"type":"system","subtype":"compact_boundary","uuid":"f","parentUuid":null,"logicalParentUuid":"e","timestamp":"2026-10-28T11:15:58Z"}"#,
            r#"{"type":"user","uuid":"g","parentUuid":"f","isCompactSummary":true,"message":{"content":"This session is being continued"}}"#,
            r#"{"type":"user","uuid":"h","parentUuid":"g","message":{"content":"after"}}"#,
        ];
        let (said, left_out) = earlier_in(&lines.join("\n"), 10);
        assert_eq!(said, vec![Said::User("first question".into()), Said::Agent("Looking.\n\nFound it.".into())]);
        assert_eq!(left_out, 0);
        let (said, left_out) = earlier_in(&lines.join("\n"), 1);
        assert_eq!((said.len(), left_out), (1, 1));
        assert_eq!(earlier_in(lines[0], 10), (Vec::new(), 0));
    }

    #[test]
    fn another_agents_message_before_a_compaction_is_its_own() {
        let told = crate::aware::told_text("auth", "Keep off src/api.");
        let both = serde_json::json!({ "type": "user", "uuid": "a", "parentUuid": null, "message": { "content": [{ "type": "text", "text": told }, { "type": "text", "text": "and mine" }] } });
        let text = [both.to_string(), r#"{"type":"system","subtype":"compact_boundary","uuid":"f","parentUuid":null,"logicalParentUuid":"a"}"#.to_owned()].join("\n");
        assert_eq!(earlier_in(&text, 10).0, vec![Said::User(told.clone()), Said::User("and mine".into())]);
    }

    #[test]
    fn the_last_reply_is_the_last_text_of_the_agent() {
        let lines = [
            r#"{"type":"assistant","uuid":"b","parentUuid":null,"message":{"content":[{"type":"text","text":"Looking."}]}}"#,
            r#"{"type":"assistant","uuid":"c","parentUuid":"b","message":{"content":[{"type":"text","text":"Found it."},{"type":"tool_use"}]}}"#,
            r#"{"type":"assistant","uuid":"r","parentUuid":"b","message":{"content":[{"type":"text","text":"a rewound branch"}]}}"#,
            r#"{"type":"assistant","uuid":"s","parentUuid":"c","isSidechain":true,"message":{"content":[{"type":"text","text":"a subagent's"}]}}"#,
            r#"{"type":"user","uuid":"d","parentUuid":"c","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"assistant","uuid":"e","parentUuid":"d","isApiErrorMessage":true,"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: 529"}]}}"#,
            "not json",
        ];
        assert_eq!(last_reply_in(&lines.join("\n")).as_deref(), Some("Found it."), "back along the chain, past an API error");
        assert_eq!(last_reply_in(lines[4]), None);
    }
}
