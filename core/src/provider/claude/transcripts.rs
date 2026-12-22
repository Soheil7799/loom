//! Claude Code's own files of its conversations (`<config>/projects/<folder>/<id>.jsonl`):
//! the list of them, deleting and copying one, and reading one back as session updates.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::tools::{self, ToolUse};

/// A conversation's file, whichever project folder it is in.
pub fn file(session: &str) -> Option<PathBuf> {
    crate::state::claude_file(session)
}

/// Every conversation: sessionId, cwd, title, updatedAt (ISO), newest first.
pub fn list() -> Vec<Value> {
    let mut found: Vec<(std::time::SystemTime, Value)> = Vec::new();
    let Ok(projects) = std::fs::read_dir(crate::state::claude_dir().join("projects")) else { return Vec::new() };
    for project in projects.flatten() {
        let Ok(files) = std::fs::read_dir(project.path()) else { continue };
        for entry in files.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            found.extend(entry_of(&path));
        }
    }
    newest_first(found)
}

/// The conversations of `sessions` alone, as `list` gives them (only their files are read).
pub fn list_of(sessions: &[String]) -> Vec<Value> {
    newest_first(sessions.iter().filter_map(|s| entry_of(&file(s)?)).collect())
}

fn newest_first(mut found: Vec<(std::time::SystemTime, Value)>) -> Vec<Value> {
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, v)| v).collect()
}

/// A conversation's file as `list` gives it, with when it last changed.
fn entry_of(path: &Path) -> Option<(std::time::SystemTime, Value)> {
    let id = path.file_stem()?.to_str()?.to_owned();
    let modified = std::fs::metadata(path).ok()?.modified().unwrap_or(std::time::UNIX_EPOCH);
    let info = summary(path)?;
    let updated = jiff::Timestamp::from_second(modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)).map(|t| t.to_string()).unwrap_or_default();
    Some((modified, json!({ "sessionId": id, "cwd": info.0, "title": info.1, "updatedAt": updated })))
}

/// How much of a conversation's start and end is read for the list (its folder and first
/// prompt are at the start; its title lines are written again at the end).
const EDGE: u64 = 64 * 1024;

/// The start and the end of a file (the end's first line, cut, left out); all of it when small.
fn edges(path: &Path) -> Option<(String, String)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    // (bytes, made text once whole: an edge may cut a letter)
    let mut head = vec![0; if len <= EDGE * 2 { len } else { EDGE } as usize];
    file.read_exact(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head).into_owned();
    if len <= EDGE * 2 {
        return Some((head, String::new()));
    }
    file.seek(SeekFrom::Start(len - EDGE)).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail).into_owned();
    let tail = tail.split_once('\n').map(|(_, rest)| rest.to_owned()).unwrap_or_default();
    Some((head, tail))
}

/// A conversation's folder and title, if it holds a conversation at all (a file of only
/// settings lines, or of a subagent, is none).
fn summary(path: &Path) -> Option<(String, Option<String>)> {
    let (head, tail) = edges(path)?;
    let (mut cwd, mut custom, mut ai, mut first, mut last) = (None, None, None, None, None);
    for line in head.lines().chain(tail.lines()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match v["type"].as_str() {
            Some("custom-title") => custom = v["customTitle"].as_str().map(str::to_owned),
            Some("ai-title") => ai = v["aiTitle"].as_str().map(str::to_owned),
            Some("last-prompt") => last = v["lastPrompt"].as_str().map(str::to_owned),
            Some("user") if v["isSidechain"].as_bool() != Some(true) => {
                if cwd.is_none() {
                    cwd = v["cwd"].as_str().map(str::to_owned);
                }
                if first.is_none() && !harness_own(&v) {
                    first = prompt_text(&v["message"]["content"]);
                }
            }
            _ => {}
        }
    }
    let cwd = cwd?;
    let title = custom.or(ai).or(first).or(last).map(|t| t.lines().next().unwrap_or("").chars().take(200).collect::<String>());
    Some((cwd, title))
}

/// The user's own words in a message (not a command's wrapping or a tool result).
fn prompt_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    let text = text.trim();
    let text = text.strip_prefix(NO_PERSONS).map_or(text, str::trim_start);
    (!text.is_empty() && !not_said(text)).then(|| text.to_owned())
}

/// How Claude Code starts a message loom marked as no person's (`isSynthetic`: an agent's),
/// kept as one of its own (`isMeta`).
const NO_PERSONS: &str = "[MESSAGE FROM NON-USER SOURCE - NOT USER INPUT]";

/// Whether user line `v` is Claude Code's own (`isMeta`), not a message sent to it: one marked
/// as no person's is a message.
fn harness_own(v: &Value) -> bool {
    let content = &v["message"]["content"];
    let text = content.as_str().or_else(|| content.as_array().and_then(|b| b.iter().find(|b| b["type"] == "text")).and_then(|b| b["text"].as_str()));
    v["isMeta"].as_bool() == Some(true) && !text.is_some_and(|t| t.starts_with(NO_PERSONS))
}

/// How text Claude Code puts in a user's turn itself starts (a command's wrapping, a hook's or
/// a subagent's notice, another session's message): never shown as the user's words.
const WRAPPED: [&str; 11] = [
    "<command-",
    "<local-command-",
    "<system-reminder>",
    "<task-notification>",
    "<agent-message",
    "<cross-session-message",
    "Another Claude session sent a message",
    "[SYSTEM NOTIFICATION",
    "<bash-",
    "<user-prompt-submit-hook>",
    "[Request interrupted",
];

/// Whether `text` is Claude Code's own, not the user's (see WRAPPED).
pub(crate) fn not_said(text: &str) -> bool {
    let text = text.trim_start();
    WRAPPED.iter().any(|w| text.starts_with(w))
}

/// Deletes a conversation's file (and its folder of subagents and tool results).
pub fn delete(session: &str) -> Result<(), String> {
    let path = file(session).ok_or_else(|| "Session not found".to_owned())?;
    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    let folder = path.with_extension("");
    if folder.is_dir() {
        let _ = std::fs::remove_dir_all(folder);
    }
    Ok(())
}

/// A copy of a conversation under a new id, up to and with agent message `at` (its message
/// id; None: all of it). The new id.
pub fn fork(session: &str, at: Option<&str>) -> Result<String, String> {
    let path = file(session).ok_or_else(|| "Session not found".to_owned())?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let id = crate::rt::uuid();
    let lines: Vec<&str> = text.lines().collect();
    // The last line of that message (a message is written as one line per block).
    let end = match at {
        Some(at) => lines
            .iter()
            .rposition(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v["message"]["id"].as_str() == Some(at) || v["uuid"].as_str() == Some(at)))
            .ok_or_else(|| "That message is not in the conversation's file".to_owned())?,
        None => lines.len().saturating_sub(1),
    };
    let mut out = String::new();
    for line in &lines[..=end.min(lines.len().saturating_sub(1))] {
        match serde_json::from_str::<Value>(line) {
            Ok(mut v) => {
                if v.get("sessionId").is_some() {
                    v["sessionId"] = id.clone().into();
                }
                out.push_str(&v.to_string());
            }
            Err(_) => out.push_str(line),
        }
        out.push('\n');
    }
    crate::state::write_private(&path.with_file_name(format!("{id}.jsonl")), out.as_bytes())?;
    Ok(id)
}

/// The id of the message the user sent after agent message `after` (its message id) in
/// conversation `session`: what file checkpoints are kept under.
pub fn user_after(session: &str, after: &str) -> Option<String> {
    let text = std::fs::read_to_string(file(session)?).ok()?;
    let mut past = false;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["message"]["id"].as_str() == Some(after) || v["uuid"].as_str() == Some(after) {
            past = true;
            continue;
        }
        let content = &v["message"]["content"];
        let said = prompt_text(content).is_some() || content.as_array().is_some_and(|b| b.iter().any(|b| b["type"] == "image"));
        let theirs = !harness_own(&v) && v["isSidechain"].as_bool() != Some(true) && v["isCompactSummary"].as_bool() != Some(true);
        if past && v["type"] == "user" && theirs && said {
            return v["uuid"].as_str().map(str::to_owned);
        }
    }
    None
}

/// A conversation read back as session updates, from its latest compaction on (what came
/// before is loom's to show, from the same file), following the chain of the conversation
/// that is current (a rewound branch is left out). None: no such conversation.
pub fn replay(session: &str, cwd: &Path) -> Option<Vec<Value>> {
    let text = std::fs::read_to_string(file(session)?).ok()?;
    // Each line's text, its parent and whether it is a compaction: not every line parsed and
    // kept (a long conversation's file is hundreds of MB; kept parsed, several times that).
    let mut lines: HashMap<String, (&str, Option<String>, bool)> = HashMap::new();
    let mut last = None;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let Some(uuid) = v["uuid"].as_str().map(str::to_owned) else { continue };
        if matches!(v["type"].as_str(), Some("user" | "assistant" | "system")) {
            last = Some(uuid.clone());
        }
        let boundary = v["subtype"].as_str() == Some("compact_boundary");
        lines.insert(uuid, (line, v["parentUuid"].as_str().map(str::to_owned), boundary));
    }
    // Back from the newest message to the latest compaction (or the start).
    let mut chain = Vec::new();
    let mut at = last;
    while let Some(uuid) = at.take() {
        let Some((line, parent, boundary)) = lines.get(&uuid) else { break };
        if *boundary {
            break;
        }
        chain.push(*line);
        at = parent.clone();
    }
    chain.reverse();
    let mut updates = Vec::new();
    let mut tools: HashMap<String, ToolUse> = HashMap::new();
    for line in chain {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let v = &v;
        // (every line of the chain has its id)
        let id = v["uuid"].as_str().unwrap_or_default();
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") => {
                if harness_own(v) || v["isCompactSummary"].as_bool() == Some(true) {
                    continue;
                }
                let blocks = match content {
                    Value::String(text) => vec![json!({ "type": "text", "text": text })],
                    Value::Array(blocks) => blocks.clone(),
                    _ => Vec::new(),
                };
                let texts: Vec<String> = blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| prompt_text(&json!([b]))).collect();
                let pictures = blocks
                    .iter()
                    .filter(|b| b["type"] == "image" && b["source"]["type"] == "base64")
                    .map(|b| json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "image", "data": b["source"]["data"], "mimeType": b["source"]["media_type"] } }))
                    .collect();
                user_said(&mut updates, &texts.iter().map(String::as_str).collect::<Vec<_>>(), pictures, id);
                for block in blocks.iter().filter(|b| b["type"] == "tool_result") {
                    let Some(tool) = block["tool_use_id"].as_str().and_then(|id| tools.get(id)) else { continue };
                    let structured = &v["toolUseResult"];
                    if structured.is_object() {
                        updates.push(tools::response_update(tool, structured));
                    }
                    updates.extend(tools::result_updates(tool, block, structured));
                    if tool.name == "TodoWrite" {
                        updates.push(json!({ "sessionUpdate": "plan", "entries": tools::todo_entries(&tool.input) }));
                    }
                }
            }
            // A message sent into a running turn (Ctrl+Enter).
            Some("attachment") if v["attachment"]["type"] == "queued_command" => {
                let prompt = &v["attachment"]["prompt"];
                let texts: Vec<&str> = match prompt {
                    Value::String(text) => vec![text.as_str()],
                    _ => prompt.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect(),
                };
                // (a subagent's notice or another session's message comes this way too)
                let texts: Vec<&str> = texts.into_iter().map(|t| t.strip_prefix(NO_PERSONS).map_or(t, str::trim_start)).filter(|t| !t.trim().is_empty() && !not_said(t)).collect();
                if !texts.is_empty() {
                    user_said(&mut updates, &texts, Vec::new(), id);
                }
            }
            Some("assistant") => {
                let id = v["message"]["id"].as_str().unwrap_or("");
                for block in content.as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => updates.push(json!({ "sessionUpdate": "agent_message_chunk", "messageId": id, "content": { "type": "text", "text": block["text"] } })),
                        Some("thinking") if block["thinking"].as_str().is_some_and(|t| !t.is_empty()) => {
                            updates.push(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": block["thinking"] } }))
                        }
                        Some("tool_use") => {
                            let tool = ToolUse { id: block["id"].as_str().unwrap_or("").to_owned(), name: block["name"].as_str().unwrap_or("").to_owned(), input: block["input"].clone() };
                            updates.push(tools::tool_call(&tool, cwd));
                            tools.insert(tool.id.clone(), tool);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Some(updates)
}

/// A message of the user's read back (`id`), as updates: each part a message of its own,
/// another agent's apart from the user's words (as they were shown when sent), its pictures
/// with the user's first part.
fn user_said(updates: &mut Vec<Value>, texts: &[&str], mut pictures: Vec<Value>, id: &str) {
    let chunk = |text: &str, id: String| json!({ "sessionUpdate": "user_message_chunk", "messageId": id, "content": { "type": "text", "text": text } });
    for (n, (told, text)) in crate::aware::parts(texts).into_iter().enumerate() {
        updates.push(chunk(text, if n == 0 { id.to_owned() } else { format!("{id}#{n}") }));
        if !told {
            updates.append(&mut pictures);
        }
    }
    // Pictures with no words of the user's: a message of their own.
    if !pictures.is_empty() {
        updates.push(chunk("", format!("{id}#pictures")));
        updates.append(&mut pictures);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests that point CLAUDE_CONFIG_DIR at a folder of their own, one at a time.
    pub(super) static CONFIG: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn read_back(lines: &[&str]) -> Vec<Value> {
        let _one = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("loom-replay-{}", std::process::id()));
        let projects = dir.join("projects").join("p");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(projects.join("s1.jsonl"), lines.join("\n")).unwrap();
        // SAFETY: the tests that set it hold CONFIG.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };
        let updates = replay("s1", Path::new("/home/me/p")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        updates
    }

    #[test]
    fn the_message_after_an_answer_is_found() {
        let _one = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("loom-after-{}", std::process::id()));
        let projects = dir.join("projects").join("p");
        std::fs::create_dir_all(&projects).unwrap();
        let lines = [
            r#"{"type":"user","uuid":"u1","message":{"content":"first"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"user","uuid":"t1","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"user","uuid":"c1","message":{"content":"<command-name>/compact</command-name>"}}"#,
            r#"{"type":"user","uuid":"u2","message":{"content":[{"type":"text","text":"second"}]}}"#,
        ];
        std::fs::write(projects.join("s2.jsonl"), lines.join("\n")).unwrap();
        // SAFETY: the tests that set it hold CONFIG.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };
        assert_eq!(user_after("s2", "m1").as_deref(), Some("u2"));
        assert_eq!(user_after("s2", "nope"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_letter_across_an_edge_loses_no_conversation() {
        let file = std::env::temp_dir().join(format!("loom-edges-{}.jsonl", crate::rt::uuid()));
        for size in [EDGE as usize + 4000, EDGE as usize * 3] {
            // (one of the two has a two-byte letter across each edge)
            for lead in ["", "x"] {
                let first = format!(r#"{{"type":"user","cwd":"/p","message":{{"content":"{lead}Hi"}}}}"#);
                std::fs::write(&file, format!("{first}\n{{\"x\":\"{}\"}}\n", "س".repeat(size / 2))).unwrap();
                assert_eq!(summary(&file), Some(("/p".to_owned(), Some(format!("{lead}Hi")))));
            }
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn only_the_conversations_asked_for_are_listed() {
        let _one = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("loom-list-of-{}", std::process::id()));
        for (folder, id, said) in [("vault", "v1", "passport"), ("vault", "v2", "buddy account"), ("other", "o1", "elsewhere")] {
            let projects = dir.join("projects").join(folder);
            std::fs::create_dir_all(&projects).unwrap();
            let line = format!(r#"{{"type":"user","cwd":"/{folder}","message":{{"content":"{said}"}}}}"#);
            std::fs::write(projects.join(format!("{id}.jsonl")), line).unwrap();
        }
        // SAFETY: the tests that set it hold CONFIG.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };
        let listed = list_of(&["v2".to_owned(), "v1".to_owned(), "gone".to_owned()]);
        let mut ids: Vec<&str> = listed.iter().map(|c| c["sessionId"].as_str().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["v1", "v2"]);
        assert!(listed.iter().all(|c| c["cwd"] == "/vault" && c["title"].is_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_conversation_reads_back_from_its_last_compaction() {
        let updates = read_back(&[
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"content":"before"}}"#,
            r#"{"type":"system","subtype":"compact_boundary","uuid":"b","parentUuid":null,"logicalParentUuid":"a"}"#,
            r#"{"type":"user","uuid":"c","parentUuid":"b","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA"}},{"type":"text","text":"what is this?"}]}}"#,
            r#"{"type":"attachment","uuid":"d","parentUuid":"c","attachment":{"type":"queued_command","prompt":[{"type":"text","text":"and BANANA"}]}}"#,
            r#"{"type":"assistant","uuid":"e","parentUuid":"d","message":{"id":"m1","content":[{"type":"text","text":"A picture. BANANA"}]}}"#,
        ]);
        let kinds: Vec<String> = updates.iter().map(|u| format!("{}:{}", u["sessionUpdate"].as_str().unwrap(), u["content"]["type"].as_str().unwrap_or(""))).collect();
        assert_eq!(kinds, ["user_message_chunk:text", "user_message_chunk:image", "user_message_chunk:text", "agent_message_chunk:text"]);
        assert_eq!(updates[0]["content"]["text"], "what is this?");
        assert_eq!(updates[2]["content"]["text"], "and BANANA");
        assert_eq!(updates[3]["messageId"], "m1");
        assert_ne!(updates[0]["messageId"], updates[2]["messageId"], "two messages, read back as two");
    }

    #[test]
    fn no_transcript_makes_reading_back_panic() {
        let lines: Vec<Value> = [
            r#"{"type":"user","uuid":"a","parentUuid":null,"cwd":"/p","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA"}},{"type":"text","text":"hi"}]}}"#,
            r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"id":"m1","content":[{"type":"thinking","thinking":"hm"},{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/p/a.rs","old_string":"a","new_string":"b"}}]}}"#,
            r#"{"type":"user","uuid":"c","parentUuid":"b","toolUseResult":{"filePath":"/p/a.rs","structuredPatch":[{"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,"lines":["-a","+b"]}]},"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            r#"{"type":"attachment","uuid":"d","parentUuid":"c","attachment":{"type":"queued_command","prompt":[{"type":"text","text":"and this"}]}}"#,
            r#"{"type":"system","subtype":"compact_boundary","uuid":"e","parentUuid":null,"logicalParentUuid":"d"}"#,
            r#"{"type":"user","uuid":"f","parentUuid":"e","isMeta":true,"message":{"content":"[MESSAGE FROM NON-USER SOURCE - NOT USER INPUT]\n[loom] told"}}"#,
        ]
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
        let mut rng = crate::fuzz::Rng::new(7);
        for _ in 0..300 {
            let mutated: Vec<String> = lines.iter().map(|l| crate::fuzz::mutate(l, &mut rng).to_string()).collect();
            read_back(&mutated.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_message_marked_as_no_persons_reads_back_as_sent() {
        // As Claude Code 2.1.353 keeps one sent with isSynthetic (an agent's), and one of its own.
        let updates = read_back(&[
            r#"{"type":"user","uuid":"a","parentUuid":null,"isMeta":true,"message":{"content":[{"type":"text","text":"[MESSAGE FROM NON-USER SOURCE - NOT USER INPUT]\nRun the checks"}]}}"#,
            r#"{"type":"user","uuid":"b","parentUuid":"a","isMeta":true,"message":{"content":"<local-command-caveat>Caveat</local-command-caveat>"}}"#,
            r#"{"type":"user","uuid":"c","parentUuid":"b","isMeta":true,"message":{"content":[{"type":"text","text":"Claude Code's own words"}]}}"#,
        ]);
        let said: Vec<&str> = updates.iter().filter_map(|u| u["content"]["text"].as_str()).collect();
        assert_eq!(said, ["Run the checks"]);
    }

    #[test]
    fn claude_codes_own_notices_are_never_read_back_as_the_users() {
        let updates = read_back(&[
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"content":"hi"}}"#,
            r#"{"type":"attachment","uuid":"b","parentUuid":"a","attachment":{"type":"queued_command","prompt":"<task-notification>\n<task-id>x</task-id>\n</task-notification>"}}"#,
            r#"{"type":"attachment","uuid":"c","parentUuid":"b","attachment":{"type":"queued_command","prompt":"<agent-message from=\"x\">\n[Subagent hand-back] a report\n</agent-message>"}}"#,
            r#"{"type":"user","uuid":"d","parentUuid":"c","message":{"content":[{"type":"text","text":"Another Claude session sent a message:\n<cross-session-message from=\"y\">hello</cross-session-message>"}]}}"#,
            r#"{"type":"attachment","uuid":"e","parentUuid":"d","attachment":{"type":"queued_command","prompt":"and this"}}"#,
            r#"{"type":"assistant","uuid":"f","parentUuid":"e","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}"#,
        ]);
        let said: Vec<&str> = updates.iter().filter(|u| u["sessionUpdate"] == "user_message_chunk").filter_map(|u| u["content"]["text"].as_str()).collect();
        assert_eq!(said, ["hi", "and this"]);
    }

    #[test]
    fn a_message_from_another_agent_reads_back_whole_and_apart() {
        let told = crate::aware::told_text("auth", "Keep off src/api.");
        let parts = |updates: &[Value]| updates.iter().map(|u| (u["content"]["type"].as_str().unwrap().to_owned(), u["content"]["text"].as_str().unwrap_or("").to_owned(), u["messageId"].as_str().unwrap_or("").to_owned())).collect::<Vec<_>>();
        let part = |kind: &str, text: &str, id: &str| (kind.to_owned(), text.to_owned(), id.to_owned());
        let line = |uuid: &str, content: Value| json!({ "type": "user", "uuid": uuid, "parentUuid": "a", "message": { "content": content } }).to_string();
        let picture = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } });
        // Alone, after the user's message.
        let updates = read_back(&[r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"content":"hi"}}"#, &line("b", json!([{ "type": "text", "text": told }]))]);
        assert_eq!(parts(&updates), [part("text", "hi", "a"), part("text", &told, "b")]);
        // Sent with the user's words that waited too: a block each, in either order; the
        // picture with the user's words, never with the agent's.
        let updates = read_back(&[&line("c", json!([{ "type": "text", "text": told }, { "type": "text", "text": "and mine" }, picture]))]);
        assert_eq!(parts(&updates), [part("text", &told, "c"), part("text", "and mine", "c#1"), part("image", "", "")]);
        let updates = read_back(&[&line("d", json!([{ "type": "text", "text": "mine" }, { "type": "text", "text": told }]))]);
        assert_eq!(parts(&updates), [part("text", "mine", "d"), part("text", &told, "d#1")]);
        // A command's output sent with it stays out; a picture with no words of the user's is
        // its own message.
        let updates = read_back(&[&line("e", json!([{ "type": "text", "text": "<bash-input>ls</bash-input>" }, picture, { "type": "text", "text": told }]))]);
        assert_eq!(parts(&updates), [part("text", &told, "e"), part("text", "", "e#pictures"), part("image", "", "")]);
        // An older loom's one block of both, split where the told message starts.
        let updates = read_back(&[&line("f", json!(format!("and a changelog line\n\n{told}")))]);
        assert_eq!(parts(&updates), [part("text", "and a changelog line", "f"), part("text", &told, "f#1")]);
    }

    #[test]
    fn a_findings_card_reads_back_with_its_findings() {
        let updates = read_back(&[
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"content":"review it"}}"#,
            r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"id":"m1","content":[{"type":"tool_use","id":"f1","name":"mcp__loom__loom_findings","input":{"findings":[{"severity":"important","file":"src/a.rs","line":3,"summary":"leak"}]}}]}}"#,
        ]);
        let card = updates.iter().find(|u| u["sessionUpdate"] == "tool_call").unwrap();
        assert_eq!((card["kind"].as_str(), card["rawInput"]["findings"][0]["summary"].as_str()), (Some("findings"), Some("leak")));
    }
}

/// The most text the search keeps between searches (bytes, lowercased messages).
const CACHE_MOST: usize = 64 << 20;

/// What was said in conversation files (users' and Claude's words, no tools), lowercased:
/// kept by file and its time, so only files that changed are read again.
static SAID: std::sync::Mutex<Option<HashMap<PathBuf, (std::time::SystemTime, String)>>> = std::sync::Mutex::new(None);

/// Between two messages in what was said (never in a message itself).
const NEXT: char = '\u{1e}';
/// Files bigger than this are not searched: reading one would hold that much in memory at once.
const BIGGEST_FILE: u64 = 256 * 1024 * 1024;
/// Lines longer than this are skipped: pictures and pasted dumps, not words worth finding.
const LONGEST_LINE: usize = 256 * 1024;

/// The conversations among `sessions` (in their order) with a message that holds every word of
/// `query`, each with a snippet of that message around the first word; `limit` at most. Reads
/// files (the first time: all of them): off the UI's thread. An empty `query` only reads them,
/// ahead of a search. None once `superseded` says so, before a file is read (a newer search
/// waits for this one's lock).
pub fn search(sessions: &[String], query: &str, limit: usize, superseded: &dyn Fn() -> bool) -> Option<Vec<(String, String)>> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    // Every conversation's file, found once (not one look through every project folder each).
    let files: HashMap<String, PathBuf> = std::fs::read_dir(crate::state::claude_dir().join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|dir| std::fs::read_dir(dir.path()).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .filter_map(|path| Some((path.file_stem()?.to_str()?.to_owned(), path)))
        .collect();
    let mut held = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let said = held.get_or_insert_with(HashMap::new);
    // Kept only for files still there, and within a bound (past it, files are read and not
    // kept).
    let there: HashSet<&PathBuf> = files.values().collect();
    said.retain(|path, _| there.contains(path));
    let mut kept: usize = said.values().map(|(_, text)| text.len()).sum();
    let mut found = Vec::new();
    for session in sessions {
        if found.len() >= limit {
            break;
        }
        if superseded() {
            return None;
        }
        let Some(path) = files.get(session) else { continue };
        let Ok(meta) = std::fs::metadata(path) else { continue };
        let Ok(time) = meta.modified() else { continue };
        if meta.len() > BIGGEST_FILE {
            continue;
        }
        let fresh;
        let text = match said.get(path).filter(|(at, _)| *at == time) {
            Some((_, text)) => text.as_str(),
            None => {
                // (a file that can't be read now isn't kept as empty: tried again next time)
                let Ok(read) = std::fs::read_to_string(path) else { continue };
                let read = words_of(&read);
                if kept + read.len() <= CACHE_MOST {
                    kept += read.len();
                    said.insert(path.clone(), (time, read));
                    said.get(path).map_or("", |(_, t)| t.as_str())
                } else {
                    fresh = read;
                    fresh.as_str()
                }
            }
        };
        if words.is_empty() {
            continue;
        }
        if let Some(snippet) = text.split(NEXT).find_map(|message| snippet(message, &words)) {
            found.push((session.clone(), snippet));
        }
    }
    Some(found)
}

/// A message's words around the first of `words`, on one line, if it holds them all.
fn snippet(message: &str, words: &[String]) -> Option<String> {
    if !words.iter().all(|w| message.contains(w.as_str())) {
        return None;
    }
    let at = message.find(words.first()?.as_str())?;
    let start = message.floor_char_boundary(at.saturating_sub(60));
    let end = message.ceil_char_boundary(at + 120);
    let mut out = message[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        out.insert(0, '…');
    }
    if end < message.len() {
        out.push('…');
    }
    Some(out)
}

/// A conversation file's text as said: each user's and Claude's message, lowercased, `NEXT`
/// between them.
fn words_of(jsonl: &str) -> String {
    let mut out = String::new();
    for line in jsonl.lines().filter(|l| l.len() <= LONGEST_LINE && (l.contains("\"user\"") || l.contains("\"assistant\""))) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        if entry["type"] != "user" && entry["type"] != "assistant" {
            continue;
        }
        let content = &entry["message"]["content"];
        let texts: Vec<&str> = match content.as_str() {
            Some(text) => vec![text],
            None => content.as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect(),
        };
        for text in texts {
            out.push_str(&text.to_lowercase().replace(NEXT, " "));
            out.push(NEXT);
        }
    }
    out
}

#[cfg(test)]
mod search_tests {
    use super::{NEXT, search, words_of};

    #[test]
    fn what_was_said_is_found_not_the_tools() {
        let jsonl = [
            r#"{"type":"user","message":{"role":"user","content":"Why is the Board so SLOW?"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"It redraws twice."},{"type":"tool_use","name":"Read","input":{"file":"secret.rs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"fn main() {}"}]}}"#,
        ]
        .join("\n");
        assert_eq!(words_of(&jsonl), format!("why is the board so slow?{NEXT}it redraws twice.{NEXT}"));
    }

    #[test]
    fn every_word_is_found_in_one_message() {
        let _one = super::tests::CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("loom-search-{}", std::process::id()));
        let long = format!(r#"{{"type":"user","message":{{"content":"board {}"}}}}"#, "x".repeat(super::LONGEST_LINE));
        let files = [
            ("p", "a", vec![r#"{"type":"user","message":{"content":"The Board\nis slow"}}"#.to_owned(), r#"{"type":"assistant","message":{"content":[{"type":"text","text":"It redraws twice."}]}}"#.to_owned()]),
            ("p", "b", vec![r#"{"type":"user","message":{"content":"the board"}}"#.to_owned(), r#"{"type":"user","message":{"content":"is slow"}}"#.to_owned()]),
            ("q", "c", vec![r#"{"type":"user","message":{"content":"slow board too"}}"#.to_owned()]),
            ("q", "d", vec![long]),
        ];
        for (folder, id, lines) in &files {
            let projects = dir.join("projects").join(folder);
            std::fs::create_dir_all(&projects).unwrap();
            std::fs::write(projects.join(format!("{id}.jsonl")), lines.join("\n")).unwrap();
        }
        // SAFETY: the tests that set it hold CONFIG.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };
        let all: Vec<String> = ["a", "b", "c", "d", "gone"].map(str::to_owned).to_vec();
        let current = || false;
        let found = search(&all, "SLOW board", 30, &current).unwrap();
        // b has the words in two messages, not one; d's line is too long to read.
        assert_eq!(found, [("a".to_owned(), "the board is slow".to_owned()), ("c".to_owned(), "slow board too".to_owned())]);
        assert_eq!(search(&all, "board slow", 1, &current).unwrap().len(), 1);
        assert!(search(&all, "redraws nothing", 30, &current).unwrap().is_empty());
        // A newer search came after the first file: this one stops there.
        let looked = std::cell::Cell::new(0);
        assert_eq!(search(&all, "slow", 30, &|| { looked.set(looked.get() + 1); looked.get() > 1 }), None);
        assert_eq!(looked.get(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snippet_is_cut_around_the_word() {
        let message = format!("{} needle {}", "a".repeat(200), "é".repeat(200));
        let cut = super::snippet(&message, &["needle".to_owned()]).unwrap();
        assert!(cut.starts_with('…') && cut.ends_with('…') && cut.contains("needle"), "{cut}");
        assert!(cut.chars().count() < 200, "{cut}");
    }
}
