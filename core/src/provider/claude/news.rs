//! The first time Claude Code sends a kind of message loom has not met (a message type, a
//! system subtype, a stream event, a content block), it is noted once in agents.log, so what a
//! new Claude Code adds is seen. Release builds note its kind only, never what it says.

use serde_json::Value;
use std::collections::HashSet;
use std::io::Write;
use std::sync::Mutex;

/// The kinds loom has met: read, or left out on purpose.
const MET: &[&str] = &[
    "control_response",
    "control_request/can_use_tool",
    "control_request/hook_callback",
    "control_request/elicitation",
    "rate_limit_event",
    "prompt_suggestion",
    "result",
    "system/init",
    "system/status",
    "system/compact_boundary",
    "system/session_title_changed",
    "system/commands_changed",
    "system/background_tasks_changed",
    "system/api_retry",
    "system/task_started",
    "system/task_progress",
    "system/task_updated",
    "system/task_notification",
    "system/thinking_tokens",
    "system/hook_started",
    "system/hook_progress",
    "system/hook_response",
    // Auto mode checking a call: said in the phase while it lasts.
    "system/permission_check_status",
    // A running tool's heartbeat: its phase is timed from its start already.
    "tool_progress",
    // A message's way through Claude Code's queue: steering's answer and take-back tell loom.
    "command_lifecycle",
    "stream_event/ping",
    "stream_event/message_start",
    "stream_event/message_delta",
    "stream_event/message_stop",
    "stream_event/content_block_stop",
    "stream_event/content_block_start/text",
    "stream_event/content_block_start/thinking",
    "stream_event/content_block_start/redacted_thinking",
    "stream_event/content_block_start/tool_use",
    "stream_event/content_block_delta/text_delta",
    "stream_event/content_block_delta/thinking_delta",
    "stream_event/content_block_delta/signature_delta",
    "stream_event/content_block_delta/input_json_delta",
    "assistant/text",
    "assistant/thinking",
    "assistant/redacted_thinking",
    "assistant/tool_use",
    "user/text",
    "user/image",
    "user/tool_result",
];

/// The kinds `message` is of: its own and its content blocks'.
fn kinds(message: &Value) -> Vec<String> {
    let s = |v: &Value| v.as_str().unwrap_or("?").to_owned();
    let kind = s(&message["type"]);
    match kind.as_str() {
        "system" => vec![format!("system/{}", s(&message["subtype"]))],
        "control_request" => vec![format!("control_request/{}", s(&message["request"]["subtype"]))],
        "stream_event" => {
            let event = &message["event"];
            let name = s(&event["type"]);
            vec![match name.as_str() {
                "content_block_start" => format!("stream_event/{name}/{}", s(&event["content_block"]["type"])),
                "content_block_delta" => format!("stream_event/{name}/{}", s(&event["delta"]["type"])),
                _ => format!("stream_event/{name}"),
            }]
        }
        "assistant" | "user" => match message["message"]["content"].as_array() {
            Some(blocks) => blocks.iter().map(|b| format!("{kind}/{}", s(&b["type"]))).collect(),
            None => vec![format!("{kind}/text")],
        },
        _ => vec![kind],
    }
}

/// Notes the kinds of `message` loom has not met, each once per run.
pub fn note(message: &Value) {
    // (a test's messages never reach the user's log)
    if cfg!(test) {
        return;
    }
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashSet::new);
    for kind in kinds(message) {
        if !MET.contains(&kind.as_str()) && seen.insert(kind.clone()) {
            let sample: String = if cfg!(debug_assertions) { format!(" · {}", message.to_string().chars().take(400).collect::<String>()) } else { String::new() };
            use std::os::unix::fs::OpenOptionsExt;
            let log = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(crate::provider::process::log_path());
            let _ = log.and_then(|mut f| writeln!(f, "loom: new from Claude Code: {kind}{sample}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn each_kind_is_named_down_to_its_blocks() {
        let new = |m| super::kinds(&m).into_iter().filter(|k| !super::MET.contains(&k.as_str())).collect::<Vec<_>>();
        assert!(new(json!({ "type": "system", "subtype": "thinking_tokens" })).is_empty());
        assert!(new(json!({ "type": "tool_progress", "elapsed_time_seconds": 30 })).is_empty());
        assert!(new(json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "signature_delta" } } })).is_empty());
        assert_eq!(new(json!({ "type": "system", "subtype": "brand_new" })), ["system/brand_new"]);
        assert_eq!(new(json!({ "type": "assistant", "message": { "content": [{ "type": "text" }, { "type": "server_tool_use" }] } })), ["assistant/server_tool_use"]);
        assert_eq!(new(json!({ "type": "keep_alive" })), ["keep_alive"]);
    }
}
