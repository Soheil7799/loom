//! Decisions: the lasting ones an agent settled with the user (`loom_decision(what, why)`).
//! Kept per project in loom's state folder (`decisions.json`; a test instance's apart),
//! published as `decisions` (people's: newest first) for the window to list beside the todo
//! and on the project's page, and written to the conversation's journal so Scribe keeps them
//! with the project's notes, as a decision said in the chat is.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};

/// Decisions kept per project (the oldest go first).
const KEPT: usize = 100;

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// The file for `app_id`, set once at start, and its decisions published.
pub fn init(app_id: &str) {
    let name = crate::state::suffix(app_id).map_or("decisions.json".to_owned(), |s| format!("decisions-{s}.json"));
    let _ = FILE.set(crate::state::dir().join(name));
    publish(&load());
}

fn load() -> Vec<Value> {
    FILE.get().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Every project's decisions (oldest first, as kept), newest first in `decisions`.
fn publish(all: &[Value]) {
    crate::api::hub().store("decisions").set(all.iter().rev().cloned().collect());
}

/// A decision for `project`, by agent `title` in conversation `session`: kept and published.
pub fn add(project: &Path, title: &str, session: Option<&str>, params: &Value) -> Result<Value, String> {
    let what = params["what"].as_str().map(crate::todo::clip).filter(|w| !w.is_empty()).ok_or("what: the decision, in one line")?;
    let why = params["why"].as_str().map(crate::todo::clip).unwrap_or_default();
    let project = project.to_string_lossy().into_owned();
    let item = json!({ "id": crate::rt::uuid(), "project": project, "agent": title, "session": session, "what": what, "why": why, "at": crate::api::time(jiff::Timestamp::now().as_second()) });
    let mut all = load();
    all.push(item.clone());
    // The project's oldest beyond KEPT go.
    let over = all.iter().filter(|d| d["project"] == project.as_str()).count().saturating_sub(KEPT);
    let mut dropped = 0;
    all.retain(|d| {
        let drop = dropped < over && d["project"] == project.as_str();
        dropped += usize::from(drop);
        !drop
    });
    let file = FILE.get().ok_or("loom keeps no decisions here")?;
    std::fs::create_dir_all(file.parent().expect("in loom's state folder")).map_err(|e| e.to_string())?;
    std::fs::write(file, serde_json::to_string_pretty(&all).expect("json")).map_err(|e| format!("{}: {e}", file.display()))?;
    publish(&all);
    Ok(item)
}

/// A decision as a line of the conversation for Scribe (the journal).
pub fn said(project_name: &str, decision: &Value) -> String {
    let (what, why) = (decision["what"].as_str().unwrap_or_default(), decision["why"].as_str().unwrap_or_default());
    if why.is_empty() { format!("Decision settled with the user for {project_name}: {what}.") } else { format!("Decision settled with the user for {project_name}: {what}, because {why}.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_are_kept_per_project_newest_first() {
        crate::rt::set_host(|_| {}, |_, _| {});
        init("dev.shirvani.LoomDecisionsTest");
        let _ = std::fs::remove_file(FILE.get().unwrap());
        let (a, b) = (Path::new("/p/a"), Path::new("/p/b"));
        add(a, "auth", Some("s1"), &json!({ "what": "Keep JWTs", "why": "the phone app needs them" })).unwrap();
        add(b, "docs", None, &json!({ "what": "mdBook" })).unwrap();
        assert!(add(a, "auth", None, &json!({ "why": "no what" })).is_err());
        let shown = crate::api::hub().store("decisions").items();
        assert_eq!(shown.iter().map(|d| d["what"].clone()).collect::<Vec<_>>(), [json!("mdBook"), json!("Keep JWTs")]);
        assert_eq!(shown[1]["session"], "s1");
        assert_eq!(load().len(), 2, "on disk");
        assert_eq!(said("loom", &shown[1]), "Decision settled with the user for loom: Keep JWTs, because the phone app needs them.");
        let _ = std::fs::remove_file(FILE.get().unwrap());
    }
}
