//! The agents' provider: everything that knows how Claude Code is spoken to lives under here.
//! The rest of loom speaks one language to it, loom's own (requests such as `session/new` and
//! `session/prompt`, updates such as `tool_call`), through [`Conn`]; `claude` turns that into
//! Claude Code's stream-json protocol and back.

mod claude;
pub use claude::{clean_flag_files, user_mcp_servers};
/// Whether a user-turn text is Claude Code's own (a notice, a command's wrapping), not the user's.
pub(crate) use claude::transcripts::not_said;
/// Whether a tool call drives the project's browser.
pub(crate) use claude::uses_browser;
/// The environment that turns Claude Code's reports home off.
pub(crate) use claude::TELEMETRY_OFF;
mod process;

/// `--settings`' value as loom starts an agent's claude with its session's `settings` (with
/// no env block: the JSON itself). The contract test starts the real claude so.
pub fn claude_settings(settings: &Value) -> std::io::Result<String> {
    claude::settings_arg(None, settings)
}

/// A user message going to Claude Code marked as `from` wrote it (`agent::wire`'s), its
/// `content` as then sent. The contract test sends one so.
pub fn mark_sender(message: &mut Value, content: Vec<Value>, from: Option<&str>) -> Vec<Value> {
    claude::sender_marks(message, content, from)
}

use std::path::Path;
use std::rc::Rc;

use serde_json::Value;


/// What the agent sends on its own: a notification, or a request (when `id` is set) that
/// must get an answer.
pub enum Incoming {
    Call { id: Option<Value>, method: String, params: Value },
    /// The process ended (or closed its output).
    Exited,
}

pub type Reply = Box<dyn FnOnce(Result<Value, Value>)>;

pub struct Conn {
    link: Rc<claude::Link>,
}

/// Conversation `session` read back from Claude Code's own file as session updates (what
/// `session/load` replays), with no process started. None: no such conversation.
pub fn read_back(session: &str, cwd: &Path) -> Option<Vec<Value>> {
    claude::read_back(session, cwd)
}

/// Conversations `sessions` as `session/list` gives them (sessionId, cwd, title, updatedAt),
/// newest first, from Claude Code's files. Off the UI's thread.
pub fn list_of(sessions: &[String]) -> Vec<Value> {
    claude::list_of(sessions)
}

/// The conversations of `sessions` (in their order, `limit` at most) with a message that
/// holds every word of `query`, each with a snippet of it. Reads Claude Code's files: off the
/// UI's thread. None once `superseded` says so (checked before each file: a newer search came).
pub fn search(sessions: &[String], query: &str, limit: usize, superseded: &dyn Fn() -> bool) -> Option<Vec<(String, String)>> {
    claude::search(sessions, query, limit, superseded)
}

/// Claude Code's own sessions, its background ones and those in a terminal (`claude agents
/// --json`; loom's agents are not among them), read only: each `{id, name, state, kind, cwd,
/// session, started}` (`started` in Unix seconds). None when this Claude Code has no such
/// command, or it fails. Blocking: off the UI's thread.
pub fn outside_sessions() -> Option<Vec<serde_json::Value>> {
    let mut command = std::process::Command::new(claude::program()?);
    command.args(["agents", "--json"]);
    outside(&crate::command_widgets::bounded(command, 1024 * 1024).ok()?)
}

/// `claude agents --json`'s answer read (None: not a list of sessions).
fn outside(said: &str) -> Option<Vec<serde_json::Value>> {
    let all: Vec<serde_json::Value> = serde_json::from_str(said.trim()).ok()?;
    Some(
        all.iter()
            .filter_map(|s| {
                let id = s["id"].as_str()?;
                let text = |key: &str| s[key].as_str().unwrap_or_default();
                Some(serde_json::json!({ "id": id, "name": text("name"), "state": text("state"), "kind": text("kind"), "cwd": text("cwd"), "session": text("sessionId"), "started": s["startedAt"].as_i64().map(|ms| ms / 1000) }))
            })
            .collect(),
    )
}

/// What runs an agent (None: not installed, or not where loom looks).
pub fn program() -> Option<std::path::PathBuf> {
    claude::program()
}

/// Said when there is no `program`, with what to do.
pub const NOT_INSTALLED: &str = "Claude Code isn't installed, or loom can't find it. Install it (in a terminal: curl -fsSL https://claude.ai/install.sh | bash), then try again.";

/// What runs the agents, for people: "Claude Code 2.1.312".
pub fn describe() -> String {
    // Never waits for `claude --version` (this is shown on the main loop).
    match claude::known_version() {
        Some(version) => format!("Claude Code {version}"),
        None => "Claude Code".to_owned(),
    }
}

impl Conn {
    /// A connection for an agent working in `cwd`. Claude Code starts with the session (on
    /// `session/new`, `session/load`, `session/resume`).
    /// `agent`: the agent it is for (its processes go in that agent's scope).
    pub fn spawn(cwd: &Path, agent: Option<u32>, on_incoming: impl Fn(Incoming) + 'static) -> std::io::Result<Rc<Conn>> {
        let on_incoming: Rc<dyn Fn(Incoming)> = Rc::new(on_incoming);
        Ok(Rc::new(Conn { link: claude::Link::new(cwd, agent, on_incoming)? }))
    }

    pub fn request(&self, method: &str, params: Value, reply: impl FnOnce(Result<Value, Value>) + 'static) {
        self.link.request(method, params, Box::new(reply))
    }

    /// The process id (0 while Claude Code is not started yet).
    pub fn pid(&self) -> u32 {
        self.link.pid()
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.link.notify(method, params)
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.link.respond(id, result)
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        self.link.respond_error(id, code, message)
    }

    /// Stops the agent and everything it started.
    pub fn stop(&self) {
        self.link.stop()
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.stop();
    }
}


#[cfg(test)]
mod tests {
    #[test]
    fn claude_code_own_sessions_are_read_and_anything_else_is_none() {
        // As Claude Code 2.1.353 answers `claude agents --json`.
        let said = r#"[{"id":"ce25e98a","cwd":"/tmp/p","kind":"background","startedAt":1784911843759,"sessionId":"ce25e98a-b476","name":"Fix search","state":"blocked"},{"cwd":"/no/id"}]"#;
        let found = super::outside(said).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0]["name"].as_str(), found[0]["state"].as_str(), found[0]["session"].as_str(), found[0]["started"].as_i64()), (Some("Fix search"), Some("blocked"), Some("ce25e98a-b476"), Some(1_784_911_843)));
        assert_eq!(super::outside("[]"), Some(Vec::new()));
        assert_eq!(super::outside("error: unknown option '--json'"), None, "an older Claude Code");
    }
}
