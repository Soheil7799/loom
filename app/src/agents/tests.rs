//! Tests of the window's helpers: calm mode, the hint bar, the inbox, reviews, merges and widths.

use super::chrome::{Mark, Pane, hints, open_count, pane_of};
use super::create::{conflict_base, likelihood, review_brief};
use super::inbox::{INBOX_ALL, activity, drop_marked, inbox_items, inbox_tabs, keep_snoozed, with_asks};
use super::views::saved_widths;

#[test]
fn a_quick_second_calm_press_flips_it_back() {
    let before = loom_core::settings::get().calm;
    assert_eq!((super::flip_calm(), super::flip_calm()), (!before, before), "each press flips this window's copy at once");
    assert_eq!(loom_core::settings::get().calm, before);
}

#[test]
fn the_hint_bar_follows_the_innermost_pane() {
    let stack = |names: &[&str]| names.iter().map(|n| gpui::KeyContext::parse(n).unwrap()).collect::<Vec<_>>();
    assert_eq!(pane_of(&stack(&["Window", "Agents", "Chat", "Input"])), Some(Pane::Chat));
    assert_eq!(pane_of(&stack(&["Agents Window", "Files", "FileTree"])), Some(Pane::Files));
    assert_eq!(pane_of(&stack(&["Agents Window", "SideList"])), Some(Pane::Sidebar));
    assert_eq!(pane_of(&stack(&["Agents Window", "Chat", "Review"])), Some(Pane::Review));
    assert_eq!(pane_of(&stack(&["Agents Window"])), None);
    assert_eq!(pane_of(&stack(&["Agents Window", "DeckWidget"])), Some(Pane::Home));
    assert!(hints(Some(Pane::Chat), true).len() <= 5 && hints(None, false).len() <= 5);
    let said = |busy| hints(Some(Pane::Chat), busy).into_iter().map(|(what, _)| what).collect::<Vec<_>>();
    assert!(said(true).contains(&"stop"), "a turn under way stops");
    assert!(!said(false).contains(&"stop") && !said(false).contains(&"send into the turn"), "idle: nothing to stop");
}

#[test]
fn the_open_count_says_how_many_work() {
    use loom_core::{agent::Status, window::feed::SideAgent};
    let agent = |status| SideAgent { id: 0, title: String::new(), project: Default::default(), project_name: String::new(), status, unseen: false, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new(), questions: 0, overlaps: Vec::new(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None };
    let (done, working, waiting, resting) = (agent(Status::Idle), agent(Status::Working), agent(Status::Blocked), agent(Status::Suspended));
    assert_eq!(open_count(&[&done, &resting]), "2");
    assert_eq!(open_count(&[&done, &working, &waiting]), "3 · 1 working · 1 waiting", "waiting on the user isn't working");
    assert_eq!(open_count(&[]), "0");
}

#[test]
fn each_state_has_its_own_mark_and_name() {
    use loom_core::{agent::Status, window::feed::SideAgent};
    let agent = |status, unseen, questions| SideAgent { id: 0, title: String::new(), project: Default::default(), project_name: String::new(), status, unseen, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new(), questions, overlaps: Vec::new(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None };
    let cases = [
        (agent(Status::Working, false, 0), Mark::Working),
        (agent(Status::Idle, false, 0), Mark::Idle),
        (agent(Status::Idle, true, 0), Mark::Done),
        (agent(Status::Suspended, false, 0), Mark::Resting),
        (agent(Status::Starting, false, 0), Mark::Starting),
        (agent(Status::Blocked, false, 1), Mark::Blocked),
        (agent(Status::Idle, true, 2), Mark::Asked),
        (agent(Status::Failed, true, 1), Mark::Failed),
    ];
    for (a, mark) in &cases {
        assert_eq!(Mark::of(a), *mark);
    }
    let icons: std::collections::HashSet<_> = cases.iter().map(|(_, m)| m.icon()).collect();
    let names: std::collections::HashSet<_> = cases.iter().map(|(_, m)| m.name()).collect();
    assert_eq!((icons.len(), names.len()), (8, 8), "a shape and a name of its own each");
    assert_eq!(Mark::of(&agent(Status::Suspended, true, 0)), Mark::Done, "a reply not seen outranks resting");
    let asked = agent(Status::Idle, false, 1);
    assert_eq!(open_count(&[&asked]), "1 · 1 waiting");
}

#[test]
fn a_review_brief_names_the_agent_and_its_files() {
    let brief = review_brief("Fix login", &["/p/a.rs".to_owned(), "/p/b.rs".to_owned()]);
    assert!(brief.contains("\"Fix login\"") && brief.contains("/p/a.rs, /p/b.rs") && brief.contains("git diff"));
    assert!(review_brief("x", &[]).contains("go by git"));
}

#[test]
fn the_inbox_lists_who_needs_you_asking_first() {
    let agents = serde_json::json!([
        { "id": "1", "title": "done", "project": "p", "status": "idle", "unseen": true },
        { "id": "2", "title": "broke", "project": "p", "status": "failed" },
        { "id": "3", "title": "asks", "project": "p", "status": "blocked", "questions": 2 },
        { "id": "4", "title": "busy", "project": "p", "status": "working", "unseen": true },
        { "id": "5", "title": "quiet", "project": "p", "status": "idle" },
    ]);
    let none = std::collections::HashMap::new();
    let ids = |tab| inbox_items(agents.as_array().unwrap(), &none, tab).0.into_iter().map(|i| i.id).collect::<Vec<_>>();
    assert_eq!(ids(INBOX_ALL), ["go:3", "go:2", "go:1", "all-seen"]);
    assert_eq!(ids(0), ["go:3", "go:2"], "Needs you: asking and failed");
    assert_eq!(ids(1), ["go:1", "all-seen"], "Finished: done, not seen");
    let (items, counts) = inbox_items(agents.as_array().unwrap(), &none, INBOX_ALL);
    assert_eq!(counts, [2, 1, 3]);
    let keys: Vec<Option<&str>> = items.iter().map(|i| i.key.as_deref()).collect();
    assert_eq!(keys, [Some("1"), Some("2"), Some("3"), None], "the rows keyed 1–9, not Mark every agent seen");
    assert!(inbox_items(&[], &none, 0).0.is_empty());
    assert_eq!(inbox_tabs(counts), ["Needs you 2", "Finished 1", "All 3"]);
}

#[test]
fn a_snoozed_agent_comes_back_with_news() {
    let agent = |status: &str, questions: u64, turns: u64| serde_json::json!({ "id": "3", "title": "asks", "project": "p", "status": status, "questions": questions, "busy": true, "last_turn": { "turns": turns }, "failed": { "times": 0 } });
    let done = serde_json::json!({ "id": "1", "title": "done", "project": "p", "status": "idle", "unseen": true });
    let before = [agent("blocked", 1, 4), done.clone()];
    let mut snoozed = std::collections::HashMap::from([("3".to_owned(), activity(&before[0]))]);
    let (items, counts) = inbox_items(&before, &snoozed, INBOX_ALL);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["go:1", "all-seen", "unsnooze"], "snoozed: out of the list, a row to show it");
    assert_eq!(counts, [0, 1, 1], "nor counted");
    let finished = inbox_items(&before, &snoozed, 1).0;
    assert_eq!(finished.last().map(|i| (i.id.as_str(), i.label.as_str())), Some(("unsnooze", "1 snoozed: show it")), "the snoozed row on every tab, counting all");
    let alone = inbox_items(&before[..1], &snoozed, 1);
    assert_eq!((alone.1[INBOX_ALL], alone.0.len()), (0, 1), "nothing else anywhere: the inbox stays open for its row");
    keep_snoozed(&mut snoozed, &before);
    assert!(snoozed.contains_key("3"), "no news: it holds");
    let news = |now: serde_json::Value| {
        let mut kept = snoozed.clone();
        keep_snoozed(&mut kept, &[now]);
        kept.is_empty()
    };
    assert!(news(agent("blocked", 2, 4)), "a second question");
    assert_eq!(inbox_items(&[agent("blocked", 2, 4)], &snoozed, 0).0[0].id, "go:3", "a new question is never hidden, even before the snooze is dropped");
    assert!(news(agent("working", 0, 4)), "the question answered: dropped then, so the next one (the same count again) shows");
    assert!(news(agent("blocked", 1, 5)), "a turn ended");
    let asking = |entries: serde_json::Value| with_asks(vec![agent("blocked", 1, 4)], &[serde_json::json!({ "id": "3", "questions": entries })]).remove(0);
    let mut by_entry = std::collections::HashMap::from([("3".to_owned(), activity(&asking(serde_json::json!([{ "entry": "e5" }]))))]);
    keep_snoozed(&mut by_entry, &[asking(serde_json::json!([{ "entry": "e9" }]))]);
    assert!(by_entry.is_empty(), "one answered and another asked in one go: the same count, still news");
    assert!(news(done), "the agent gone: its snooze too");
}

#[test]
fn an_agent_marked_seen_comes_back_with_news() {
    let agent = |questions: u64| serde_json::json!({ "id": "1", "status": "idle", "unseen": true, "questions": questions });
    let marked = std::collections::HashMap::from([("1".to_owned(), activity(&agent(0)))]);
    let mut agents = vec![agent(0)];
    drop_marked(&mut agents, &marked);
    assert!(agents.is_empty(), "no news: it stays out until loomd says it is seen");
    let mut agents = vec![agent(1)];
    drop_marked(&mut agents, &marked);
    assert_eq!(agents.len(), 1, "a question since: back in the list");
}

#[test]
fn a_conflicting_merge_names_its_base() {
    assert_eq!(conflict_base("fix didn't merge into main (nothing changed): CONFLICT (content): Merge conflict in a.rs"), Some("main"));
    assert_eq!(conflict_base("fix didn't merge into main (nothing changed): error: Your local changes would be overwritten"), None);
    assert_eq!(conflict_base("fix has changes not committed yet: commit them first"), None);
}

#[test]
fn the_new_agents_project_is_the_one_in_front_then_the_last_used() {
    use loom_core::window::feed::SideAgent;
    use std::path::{Path, PathBuf};
    let agent = |project: &str, used: u64| SideAgent { id: 0, title: String::new(), project: PathBuf::from(project), project_name: String::new(), status: loom_core::agent::Status::Idle, unseen: false, used, place: String::new(), edited: 0, awake: false, failed: String::new(), questions: 0, overlaps: Vec::new(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None };
    let agents = [agent("/a", 10), agent("/b", 50), agent("/c", 30)];
    let mut projects = ["/a", "/b", "/c", "/d"].map(Path::new);
    projects.sort_by_key(|p| likelihood(p, None, &agents));
    assert_eq!(projects, ["/b", "/c", "/a", "/d"].map(Path::new));
    projects.sort_by_key(|p| likelihood(p, Some(Path::new("/a")), &agents));
    assert_eq!(projects[0], Path::new("/a"));
}

#[test]
fn saved_widths_stay_in_bounds() {
    let (s, p, n) = saved_widths(&serde_json::json!({ "sidebar": 9000, "workshop_panel": 10, "notes_panel": "wide" }));
    assert_eq!((s, p, n), (480., 300., crate::files::PANEL_WIDTH));
    assert_eq!(saved_widths(&serde_json::json!({})).0, super::SIDEBAR_WIDTH);
}

#[test]
fn an_overlap_names_the_other_agents_and_counts_files_once() {
    use super::chrome::{overlap_files, overlap_words};
    use loom_core::window::feed::SideAgent;
    let agent = |id: u32, title: &str, overlaps: &[(u32, &str)]| SideAgent { id, title: title.into(), project: Default::default(), project_name: String::new(), status: loom_core::agent::Status::Idle, unseen: false, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new(), questions: 0, overlaps: overlaps.iter().map(|(o, f)| (*o, (*f).to_owned())).collect(), doing: None, stalled: false, can_stall: false, browsing: false, parent: None };
    let agents = [agent(1, "auth", &[(2, "src/api.rs"), (3, "src/api.rs"), (2, "README.md")]), agent(2, "docs", &[]), agent(3, "tests", &[])];
    assert_eq!(overlap_words(&agents[0], &agents).as_deref(), Some("docs also edited src/api.rs, README.md; tests also edited src/api.rs"));
    assert_eq!(overlap_files(&agents[0]), 2, "a file two agents also edited counts once");
    assert_eq!(overlap_words(&agents[1], &agents), None);
    assert_eq!(overlap_words(&agent(4, "x", &[(9, "a")]), &agents).as_deref(), Some("agent 9 also edited a"), "one not listed yet");
}

#[test]
fn helpers_nest_under_the_agent_that_started_them() {
    use super::sidebar::nested;
    // 1 started 3 and 4; 3 started 5 (one level in, under 3); 2 stands alone.
    let rows = [(1, None), (2, None), (3, Some(1)), (5, Some(3)), (4, Some(1))];
    assert_eq!(nested(&rows), vec![(1, false), (3, true), (5, true), (4, true), (2, false)]);
    // The one that started it closed (not listed): at the top level, in its place.
    assert_eq!(nested(&[(2, None), (3, Some(9)), (4, None)]), vec![(2, false), (3, false), (4, false)]);
    // A loop of parents (or its own) still draws every row once.
    let drawn = nested(&[(1, Some(2)), (2, Some(1)), (3, Some(3))]);
    assert_eq!(drawn.len(), 3);
    assert_eq!(drawn[0], (3, false));
    assert!(drawn.contains(&(1, false)) && drawn.contains(&(2, true)));
}

#[test]
fn go_to_an_agent_tells_two_of_one_name_apart() {
    let labels = super::overlays::go_to_labels([("New agent", "a"), ("New agent", "a"), ("New agent", "b"), ("New agent", "a")].into_iter());
    assert_eq!(labels, ["New agent · a", "New agent (2) · a", "New agent · b", "New agent (3) · a"]);
}
