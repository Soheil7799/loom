//! A side question (Claude Code's /btw, its `side_question` control request): asked of the
//! running session beside its conversation and never added to it, answered while a turn goes
//! on too. Claude Code answers from the conversation alone, with no tools.

use serde_json::{Value, json};

use super::{Link, error};
use crate::provider::Reply;

impl Link {
    /// `_session/side_question`: `question`, after this side chat's earlier `history`
    /// ([{question, response}]); answers `{answer, synthetic}` (synthetic: Claude Code had none
    /// and says so).
    pub(super) fn side_question(&self, params: &Value, reply: Reply) {
        let Some(question) = params["question"].as_str().filter(|q| !q.trim().is_empty()) else {
            return reply(Err(error("no question")));
        };
        // (written to no process, it would wait for an answer that never comes)
        if self.process.borrow().is_none() {
            return reply(Err(error("the agent is not running: send it a message first")));
        }
        let history = params["history"].as_array().cloned().unwrap_or_default();
        let request = json!({ "subtype": "side_question", "question": question, "history": history });
        self.control(request, move |result| reply(result.map(|r| json!({ "answer": r["response"], "synthetic": r["synthetic"] }))));
    }
}
