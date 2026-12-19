//! A contract test against the real `claude`: the control requests loom sends
//! (core/src/provider/claude) get the answers loom reads. Several of them are not in Claude
//! Code's documentation, and loom's other tests run a fake claude, so a change in the real one
//! shows only here.
//!
//! It runs one short turn on Haiku with the user's own login, so it is opt-in:
//! `LOOM_REAL_CLAUDE=1 cargo test -p loom-core --test claude_contract -- --ignored --nocapture`

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Claude Code's first answer waits on its MCP servers starting; a turn on Haiku is quick.
const WAIT: Duration = Duration::from_secs(120);

struct Claude {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
    next: u32,
    /// Messages other than control responses, in order (the turn's).
    seen: Vec<Value>,
}

impl Claude {
    /// Started as loom starts it (provider/claude/mod.rs, `start`), in `cwd`.
    fn start(cwd: &std::path::Path, session: &str) -> Self {
        let mut child = Command::new(loom_core::provider::program())
            .args(["--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--permission-prompt-tool", "stdio", "--include-partial-messages"])
            .args(["--session-id", session, "--model", "haiku", "--permission-mode", "default"])
            .current_dir(cwd)
            .env_remove("CLAUDECODE")
            .env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true")
            .env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("claude starts");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(value) => {
                        if send.send(value).is_err() {
                            break;
                        }
                    }
                    Err(_) => eprintln!("not JSON: {line}"),
                }
            }
        });
        Claude { child, stdin, lines, next: 0, seen: Vec::new() }
    }

    fn write(&mut self, value: &Value) {
        writeln!(self.stdin, "{value}").expect("claude reads");
        self.stdin.flush().unwrap();
    }

    /// The next message; Claude Code's own requests are answered on the way, as loom does.
    fn read(&mut self, deadline: Instant) -> Value {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.lines.recv_timeout(left).expect("claude answers in time");
            if message["type"] != "control_request" {
                return message;
            }
            let request = &message["request"];
            let response = match request["subtype"].as_str() {
                // (loom's hooks: no decision is a valid answer to each)
                Some("hook_callback") => json!({}),
                Some("can_use_tool") => json!({ "behavior": "deny", "message": "contract test", "toolUseID": request["tool_use_id"] }),
                other => panic!("claude asked something loom does not handle: {other:?}"),
            };
            let answer = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": message["request_id"], "response": response } });
            self.write(&answer);
        }
    }

    /// A control request, as `Link::control` sends it; its answer as `Link::handle` takes it.
    fn control(&mut self, request: Value) -> Result<Value, Value> {
        self.next += 1;
        let id = format!("loom-{}", self.next);
        let subtype = request["subtype"].clone();
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }));
        let deadline = Instant::now() + WAIT;
        loop {
            let message = self.read(deadline);
            if message["type"] == "control_response" && message["response"]["request_id"] == id.as_str() {
                let response = &message["response"];
                eprintln!("{subtype}: {} {}", response["subtype"], response["error"]);
                return match response["subtype"].as_str() {
                    Some("success") => Ok(response["response"].clone()),
                    _ => Err(response["error"].clone()),
                };
            }
            self.seen.push(message);
        }
    }

    /// Reads up to the turn's `result`.
    fn result(&mut self) -> Value {
        let deadline = Instant::now() + WAIT;
        if let Some(result) = self.seen.iter().find(|m| m["type"] == "result") {
            return result.clone();
        }
        loop {
            let message = self.read(deadline);
            if message["type"] == "result" {
                return message;
            }
            self.seen.push(message);
        }
    }
}

#[test]
#[ignore = "runs the real claude on the user's plan: LOOM_REAL_CLAUDE=1"]
fn control_requests_get_the_answers_loom_reads() {
    if std::env::var_os("LOOM_REAL_CLAUDE").is_none() {
        eprintln!("skipped: set LOOM_REAL_CLAUDE=1 to run it against the real claude");
        return;
    }
    let dir = std::env::temp_dir().join(format!("loom-contract-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let session = uuid::Uuid::new_v4().to_string();
    let mut claude = Claude::start(&dir, &session);

    // initialize: hooks by callback id (loom's PreToolUse and UserPromptSubmit ones), and what
    // loom reads back: the login, the version, the mode, fast mode and the slash commands.
    let hooks = json!({
        "PreToolUse": [{ "matcher": "Bash", "hookCallbackIds": ["loom-tray"] }],
        "PostToolUse": [{ "matcher": "^(Bash)$", "hookCallbackIds": ["loom-page"] }],
        "UserPromptSubmit": [{ "hookCallbackIds": ["loom-aware"] }],
    });
    let init = claude
        .control(json!({ "subtype": "initialize", "hooks": hooks, "promptSuggestions": false, "perTaskStopAffordance": true, "agentProgressSummaries": true }))
        .expect("initialize");
    assert!(init["account"].is_object(), "initialize: no account");
    let version = init["claude_code_version"].as_str().expect("initialize: claude_code_version");
    eprintln!("Claude Code {version}");
    assert!(init["current_permission_mode"].is_string(), "initialize: current_permission_mode");
    assert!(init["fast_mode_state"].is_null() || init["fast_mode_state"].is_string(), "initialize: fast_mode_state");
    assert!(init["commands"].as_array().is_some_and(|c| c.iter().all(|c| c["name"].is_string())), "initialize: commands");

    let context = claude.control(json!({ "subtype": "get_context_usage" })).expect("get_context_usage");
    assert!(context["totalTokens"].is_u64() && context["maxTokens"].is_u64(), "get_context_usage: totals");
    assert!(context["categories"].as_array().is_some_and(|c| c.iter().all(|c| c["name"].is_string() && c["kind"].is_string())), "get_context_usage: categories");

    // The settings loom changes in a running session (`set_config_option`, `_session/*`).
    claude.control(json!({ "subtype": "set_model", "model": "haiku" })).expect("set_model");
    claude.control(json!({ "subtype": "set_permission_mode", "mode": "acceptEdits" })).expect("set_permission_mode");
    claude.control(json!({ "subtype": "set_permission_mode", "mode": "default" })).expect("set_permission_mode back");
    claude.control(json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": null } })).expect("apply_flag_settings effortLevel");
    claude.control(json!({ "subtype": "apply_flag_settings", "settings": { "promptSuggestionEnabled": false } })).expect("apply_flag_settings promptSuggestionEnabled");
    let mcp = claude.control(json!({ "subtype": "mcp_status" })).expect("mcp_status");
    assert!(mcp["mcpServers"].is_array(), "mcp_status: mcpServers");

    // One turn, its message under loom's own id (what rewind_files goes by).
    let message = uuid::Uuid::new_v4().to_string();
    claude.write(&json!({ "type": "user", "uuid": message, "message": { "role": "user", "content": [{ "type": "text", "text": "Reply with the single word ok." }] }, "parent_tool_use_id": null, "session_id": session }));
    let title = claude.control(json!({ "subtype": "generate_session_title", "description": "Reply with the single word ok.", "persist": true })).expect("generate_session_title");
    assert!(title["title"].is_string(), "generate_session_title: title");
    let result = claude.result();
    assert_eq!(result["subtype"], "success", "the turn: {result}");
    assert!(result["modelUsage"].as_object().is_some_and(|m| m.values().all(|u| u["contextWindow"].is_u64())), "result: modelUsage.contextWindow");

    let rewind = claude.control(json!({ "subtype": "rewind_files", "user_message_id": message, "dry_run": true })).expect("rewind_files dry run");
    assert!(rewind["canRewind"].is_boolean(), "rewind_files: canRewind");
    if rewind["canRewind"] == true {
        assert!(rewind["filesChanged"].is_array(), "rewind_files: filesChanged");
    }
    let take_back = claude.control(json!({ "subtype": "cancel_async_message", "message_uuid": uuid::Uuid::new_v4().to_string() })).expect("cancel_async_message");
    assert!(take_back["cancelled"].is_boolean(), "cancel_async_message: cancelled");
    claude.control(json!({ "subtype": "rename_session", "title": "loom contract test" })).expect("rename_session");
    claude.control(json!({ "subtype": "reload_plugins" })).expect("reload_plugins");
    claude.control(json!({ "subtype": "reload_skills" })).expect("reload_skills");
    // loom ignores these answers (or only passes them on); each must come, though, or loom
    // would wait on it.
    let _ = claude.control(json!({ "subtype": "background_tasks" }));
    let _ = claude.control(json!({ "subtype": "stop_task", "task_id": "none" }));
    let _ = claude.control(json!({ "subtype": "mcp_reconnect", "serverName": "none" }));
    let _ = claude.control(json!({ "subtype": "interrupt" }));

    drop(claude.stdin);
    let _ = claude.child.wait();
    let _ = std::fs::remove_dir_all(&dir);
    forget(&session);
}

/// What Claude Code kept of the test's conversation, gone: only paths named by its fresh id.
fn forget(session: &str) {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| loom_core::paths::home().join(".claude"));
    for project in std::fs::read_dir(config.join("projects")).into_iter().flatten().flatten() {
        if std::fs::remove_file(project.path().join(format!("{session}.jsonl"))).is_ok() {
            let _ = std::fs::remove_dir_all(project.path().join(session));
            // (only if nothing else is in them: the test's own temporary folder's)
            let _ = std::fs::remove_dir(project.path().join("memory"));
            let _ = std::fs::remove_dir(project.path());
        }
    }
    for kept in ["file-history", "session-env"] {
        let _ = std::fs::remove_dir_all(config.join(kept).join(session));
    }
}
