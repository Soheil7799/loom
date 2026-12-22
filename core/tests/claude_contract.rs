//! A contract test against the real `claude`: the control requests loom sends
//! (core/src/provider/claude) get the answers loom reads. Several of them are not in Claude
//! Code's documentation, and loom's other tests run a fake claude, so a change in the real one
//! shows only here.
//!
//! It runs three short turns, a compaction and a side question on Haiku with the user's own
//! login, so it is opt-in:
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
    /// Started as loom starts it (provider/claude/mod.rs, `start`), in `cwd`, with an agent's
    /// session settings (agent/session.rs) as loom passes them.
    fn start(cwd: &std::path::Path, session: &str) -> Self {
        let settings = loom_core::provider::claude_settings(&json!({ "idleCompaction": false })).expect("settings");
        assert!(settings.contains(r#""crossSessionInbound":"refuse""#), "{settings}");
        let mut child = Command::new(loom_core::provider::program().expect("claude is installed"))
            .args(["--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--permission-prompt-tool", "stdio", "--include-partial-messages"])
            .args(["--session-id", session, "--model", "haiku", "--permission-mode", "default", "--settings", &settings])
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

    /// A user message as loom writes it (`write_user`), marked as `from` wrote it; its id.
    fn say(&mut self, session: &str, text: &str, from: Option<&str>) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut message = json!({ "type": "user", "uuid": id, "parent_tool_use_id": null, "session_id": session });
        let content = loom_core::provider::mark_sender(&mut message, vec![json!({ "type": "text", "text": text })], from);
        message["message"] = json!({ "role": "user", "content": content });
        self.write(&message);
        id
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

impl Drop for Claude {
    /// Never left running, a failed assertion's unwinding too.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The test's folder and what Claude Code kept of its conversation, removed however the test
/// ends (a failed assertion's unwinding too).
struct Cleanup {
    dir: std::path::PathBuf,
    session: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        forget(&self.session);
    }
}

/// Claude Code's file of the conversation (as it is now), its lines parsed.
fn transcript(session: &str) -> Vec<Value> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| loom_core::paths::home().join(".claude"));
    let file = std::fs::read_dir(config.join("projects")).into_iter().flatten().flatten().map(|p| p.path().join(format!("{session}.jsonl"))).find(|f| f.is_file());
    let text = file.and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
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
    // (made before claude: dropped after it, once it is stopped)
    let _cleanup = Cleanup { dir: dir.clone(), session: session.clone() };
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

    // One turn, its message under loom's own id (what rewind_files goes by), a person's.
    let message = claude.say(&session, "Reply with the single word ok.", Some("person"));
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

    // An agent's message (loom_tell, a recipe's step) holding a /command: only text, so
    // Claude answers it and the command does not run (/cost would print the session's cost
    // with no turn of Claude's, /compact would compact the conversation).
    let compacted = |m: &Value| m["type"] == "system" && m["subtype"] == "compact_boundary";
    for command in ["/cost", "/compact"] {
        claude.seen.clear();
        let told = claude.say(&session, command, Some("agent"));
        let result = claude.result();
        let turn = std::mem::take(&mut claude.seen);
        eprintln!("an agent's {command}: {result}");
        assert_eq!(result["subtype"], "success", "the agent's turn: {result}");
        assert!(turn.iter().any(|m| m["type"] == "assistant"), "Claude answered the agent's {command} as words: {turn:?}");
        let ran = |m: &Value| m.to_string().contains("local-command-stdout") || compacted(m);
        assert!(!turn.iter().any(ran) && !ran(&result), "the agent's {command} did not run as a command: {result}");
        let line = transcript(&session).into_iter().find(|l| l["uuid"] == told.as_str()).expect("the agent's message is in the conversation's file");
        eprintln!("its line in the conversation's file: {line}");
        // (Claude Code 2.1.353 keeps it as meta, marked as no user's, slash commands skipped)
        let text = line["message"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(line["isMeta"] == true && text.starts_with("[MESSAGE FROM NON-USER SOURCE") && text.ends_with(command), "kept as no person's: {line}");
        assert_eq!(line["queueSkipSlashCommands"], true, "kept as no command: {line}");
    }

    // The user's own /compact (the message box, or the palette's Claude's commands): still a
    // command, the conversation compacted (loom shows it from `compact_boundary`).
    claude.seen.clear();
    claude.say(&session, "/compact", Some("person"));
    let result = claude.result();
    let turn = std::mem::take(&mut claude.seen);
    eprintln!("the user's /compact: {result}");
    assert_eq!(result["subtype"], "success", "the user's /compact: {result}");
    assert!(turn.iter().any(compacted), "the user's /compact compacted: {turn:?}");

    // A side question: answered beside the conversation (side.rs reads `response`).
    let side = claude.control(json!({ "subtype": "side_question", "question": "Which word did you reply with first?", "history": [] })).expect("side_question");
    assert!(side["response"].is_string(), "side_question: response: {side}");
    let _ = claude.control(json!({ "subtype": "interrupt" }));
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
