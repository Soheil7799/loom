//! A side question: asked about the work beside the conversation, never added to it (Claude
//! Code's /btw), while the agent works too.

use std::rc::Rc;

use serde_json::{Value, json};

use super::{Agent, message};

impl Agent {
    /// `question` asked beside the conversation, after this side chat's earlier `history`
    /// ([{question, response}]): `answered` gets the answer, or why there is none.
    pub fn side_question(self: &Rc<Self>, question: &str, history: Value, answered: impl FnOnce(Result<String, String>) + 'static) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else {
            return answered(Err("Nothing to ask about yet: send it a message first.".to_owned()));
        };
        conn.request("_session/side_question", json!({ "sessionId": session, "question": question, "history": history }), move |result| {
            answered(match result {
                Ok(r) => r["answer"].as_str().map(str::to_owned).ok_or_else(|| "No answer came.".to_owned()),
                Err(err) => Err(message(&err)),
            });
        });
    }
}
