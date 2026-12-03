//! The composer's completions: card, note and todo mentions offered at the caret.

use super::*;

/// What the composer's word at the caret could become.
pub(super) struct Completion {
    /// The word's bytes in the composer.
    pub(super) range: std::ops::Range<usize>,
    /// What is offered: its text, and what it is about.
    pub(super) items: Vec<(String, String)>,
    pub(super) chosen: usize,
}

/// What `@<query>` mentions besides a file: `card`, `note` or `todo`, alone or narrowed by
/// `:words` (`@card:login`), with those words. Any other word (`@cardinal.rs`) is a file's.
pub(super) fn mention_kind(query: &str) -> Option<(&'static str, &str)> {
    ["card", "note", "todo"].into_iter().find_map(|kind| {
        let rest = query.strip_prefix(kind)?;
        if rest.is_empty() { Some((kind, "")) } else { rest.strip_prefix(':').map(|filter| (kind, filter)) }
    })
}

/// Whether `text` holds `filter`, case aside (an empty one: everything).
pub(super) fn mentions_match(text: &str, filter: &str) -> bool {
    text.to_lowercase().contains(&filter.to_lowercase())
}

/// The board's cards (loomd's `board` answer) whose title or id holds `filter`, as mentions
/// the agent can look up with loom_board: `card c12 "title"`, with its lane.
pub(super) fn card_mentions(board: &Value, filter: &str) -> Vec<(String, String)> {
    let lanes = board["lanes"].as_array().map(Vec::as_slice).unwrap_or_default();
    lanes
        .iter()
        .flat_map(|lane| lane["cards"].as_array().into_iter().flatten().map(move |card| (lane, card)))
        .filter_map(|(lane, card)| {
            let (id, title) = (card["id"].as_u64()?, card["title"].as_str()?);
            (mentions_match(title, filter) || mentions_match(&format!("c{id}"), filter)).then(|| (format!("card c{id} \"{title}\""), lane["title"].as_str().unwrap_or_default().to_owned()))
        })
        .take(8)
        .collect()
}

/// The vault's notes (path, name, when changed; the newest first) whose path holds `filter`,
/// as mentions the agent reads with loom_note_read: `note "Work/Plans.md"`.
pub(super) fn note_mentions(notes: &[(String, String, u64)], filter: &str) -> Vec<(String, String)> {
    notes.iter().filter(|(path, ..)| mentions_match(path, filter)).take(8).map(|(path, name, _)| (format!("note \"{path}\""), name.clone())).collect()
}

/// The other agents of `me`'s project (loomd's `agents` items) whose title holds `filter`, as
/// mentions of their todo, read with loom_todo: `todo of "title"`.
/// shortcut: every other agent is offered, a todo or none (loom_todo says "No todo."); read
/// each one's `todo/<agent>` to offer only those with one if that turns out to matter.
pub(super) fn todo_mentions(agents: &[Value], me: &Value, filter: &str) -> Vec<(String, String)> {
    agents
        .iter()
        .filter(|a| a["project_id"] == me["project_id"] && a["id"] != me["id"])
        .filter_map(|a| a["title"].as_str().filter(|t| !t.is_empty() && mentions_match(t, filter)))
        .take(8)
        .map(|title| (format!("todo of \"{title}\""), "its todo".to_owned()))
        .collect()
}

#[cfg(test)]
mod mention_tests {
    use serde_json::json;

    #[test]
    fn card_note_and_todo_are_mentions_and_other_words_files() {
        assert_eq!(super::mention_kind("card"), Some(("card", "")));
        assert_eq!(super::mention_kind("note:plans"), Some(("note", "plans")));
        assert_eq!(super::mention_kind("todo:"), Some(("todo", "")));
        assert_eq!(super::mention_kind("cardinal.rs"), None);
        assert_eq!(super::mention_kind("src/main.rs"), None);
    }

    #[test]
    fn mentions_name_what_the_agent_looks_up() {
        let board = json!({ "lanes": [{ "title": "Doing", "cards": [{ "id": 12, "title": "Fix login" }, { "id": 3, "title": "Docs" }] }] });
        assert_eq!(super::card_mentions(&board, "LOGIN"), [("card c12 \"Fix login\"".to_owned(), "Doing".to_owned())]);
        assert_eq!(super::card_mentions(&board, "c3").len(), 1);
        assert_eq!(super::card_mentions(&board, "").len(), 2);
        assert!(super::card_mentions(&json!(null), "").is_empty());
        let notes = [("Work/Plans.md".to_owned(), "Plans".to_owned(), 2), ("Home.md".to_owned(), "Home".to_owned(), 1)];
        assert_eq!(super::note_mentions(&notes, "work"), [("note \"Work/Plans.md\"".to_owned(), "Plans".to_owned())]);
        let agents = [json!({ "id": "1", "title": "Me", "project_id": "/p" }), json!({ "id": "2", "title": "Tests", "project_id": "/p" }), json!({ "id": "3", "title": "Elsewhere", "project_id": "/q" })];
        let todos: Vec<String> = super::todo_mentions(&agents, &agents[0], "").into_iter().map(|(text, _)| text).collect();
        assert_eq!(todos, ["todo of \"Tests\""]);
    }
}
