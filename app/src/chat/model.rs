//! A conversation's items (loomd's `conversation/<agent>`) as messages ready to draw.

use loom_proto::blocks::{self, Block};
use loom_proto::markdown::{self, Segment};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    User,
    Agent,
    /// One quiet line: a tool call, a notice, anything else.
    Tool,
}

/// A message: who it is from and its blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

/// What a message is drawn from: an item changes its message only when one of these does.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: String,
    pub kind: String,
    pub text: String,
}

/// Whether the chat draws `item` (not thinking or turn marks).
pub fn drawn(item: &Value) -> bool {
    !matches!(item["kind"].as_str(), Some("thought" | "turn")) && item["id"].is_string()
}

/// A drawn item's id, kind and text, borrowed.
fn parts(item: &Value) -> (&str, &str, &str) {
    let kind = item["kind"].as_str().unwrap_or_default();
    let text = match kind {
        "tool" => item["title"].as_str().or(item["text"].as_str()),
        _ => item["text"].as_str().or(item["title"].as_str()),
    };
    (item["id"].as_str().unwrap_or_default(), kind, text.unwrap_or_default())
}

impl Source {
    /// A drawn item's source (see `drawn`).
    pub fn of(item: &Value) -> Source {
        let (id, kind, text) = parts(item);
        Source { id: id.to_owned(), kind: kind.to_owned(), text: text.to_owned() }
    }

    /// Whether `item` would make this source (compared in place: a long chat's every item is
    /// compared on each streamed delta, so nothing is copied).
    pub fn is(&self, item: &Value) -> bool {
        parts(item) == (self.id.as_str(), self.kind.as_str(), self.text.as_str())
    }

    /// Its message: the user's text keeps its lines, the agent's is markdown, the rest one line.
    /// `fg` colours code the highlighter leaves plain.
    pub fn message(&self, fg: [u8; 3]) -> Message {
        message(&self.kind, &self.text, fg)
    }
}

/// A message of `kind` ("user", "agent", anything else: one line) saying `text`.
pub fn message(kind: &str, text: &str, fg: [u8; 3]) -> Message {
    let (role, segments) = match kind {
        "user" => (Role::User, markdown::typed_segments(text.trim())),
        "agent" | "assistant" => (Role::Agent, markdown::segments(text)),
        _ => (Role::Tool, vec![Segment::Text(escape(text.lines().next().unwrap_or_default()))]),
    };
    Message { role, blocks: blocks::from_segments(&segments, fg) }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn items_become_messages_by_kind() {
        let item = json!({"id": "e1", "kind": "user", "text": "hi\nthere"});
        let user = Source::of(&item);
        assert_eq!(user.message([255; 3]).role, Role::User);
        assert!(user.is(&item));
        assert!(!user.is(&json!({"id": "e1", "kind": "user", "text": "hi"})));
        let tool = Source::of(&json!({"id": "e2", "kind": "tool", "title": "Read <a.rs>", "text": "…"}));
        assert_eq!(tool.text, "Read <a.rs>");
        let m = tool.message([255; 3]);
        assert_eq!(m.role, Role::Tool);
        let Block::Text(lines) = &m.blocks[0] else { panic!("{m:?}") };
        assert_eq!(lines[0].spans[0].text, "Read <a.rs>", "markup escaped, then read back as text");
        assert!(!drawn(&json!({"id": "e3", "kind": "thought", "text": "hmm"})));
    }
}
