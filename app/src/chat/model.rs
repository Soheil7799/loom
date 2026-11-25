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

impl Source {
    /// The item's source, or nothing for an item the chat doesn't draw (thinking, turn marks).
    pub fn of(item: &Value) -> Option<Source> {
        let kind = item["kind"].as_str().unwrap_or_default();
        if matches!(kind, "thought" | "turn") {
            return None;
        }
        let text = match kind {
            "tool" => item["title"].as_str().or(item["text"].as_str()),
            _ => item["text"].as_str().or(item["title"].as_str()),
        };
        Some(Source { id: item["id"].as_str()?.to_owned(), kind: kind.to_owned(), text: text.unwrap_or_default().to_owned() })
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
        let user = Source::of(&json!({"id": "e1", "kind": "user", "text": "hi\nthere"})).unwrap();
        assert_eq!(user.message([255; 3]).role, Role::User);
        let tool = Source::of(&json!({"id": "e2", "kind": "tool", "title": "Read <a.rs>", "text": "…"})).unwrap();
        assert_eq!(tool.text, "Read <a.rs>");
        let m = tool.message([255; 3]);
        assert_eq!(m.role, Role::Tool);
        let Block::Text(lines) = &m.blocks[0] else { panic!("{m:?}") };
        assert_eq!(lines[0].spans[0].text, "Read <a.rs>", "markup escaped, then read back as text");
        assert!(Source::of(&json!({"id": "e3", "kind": "thought", "text": "hmm"})).is_none());
    }
}
