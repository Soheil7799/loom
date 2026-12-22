//! Decisions: the lasting ones an agent and the user settled (`loom_decision(what, why)`).
//! The agent only proposes one; the user confirms it (`decision_confirm`) or drops it
//! (`decision_remove`, which takes a confirmed one away too). Kept per project in loom's state
//! folder (`decisions.json`, the user's alone; a test instance's apart), published as
//! `decisions` (people's: newest first) for the window to list beside the todo and on the
//! project's page. A confirmed one is written to its conversation's journal, so Scribe keeps
//! it with the project's notes, as a decision said in the chat is.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};

use crate::api::{Error, Principal};

/// Decisions kept per project (the oldest go first).
const KEPT: usize = 100;

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// The file for `app_id`, set once at start; its decisions published, and `decision_confirm`
/// and `decision_remove` served.
pub fn init(app_id: &str) {
    let name = crate::state::suffix(app_id).map_or("decisions.json".to_owned(), |s| format!("decisions-{s}.json"));
    let _ = FILE.set(crate::state::dir().join(name));
    match load() {
        Ok(all) => publish(&all),
        Err(err) => {
            crate::log::error("decisions", &err);
            publish(&[]);
        }
    }
    let hub = crate::api::hub();
    hub.handle("decision_confirm", |who, params| act(who, params, true));
    hub.handle("decision_remove", |who, params| act(who, params, false));
}

/// The decisions kept, oldest first. A file that can't be read is an error, never taken as
/// empty (the next write would lose them): it is kept as `.bak` for the user to mend.
fn load() -> Result<Vec<Value>, String> {
    let file = FILE.get().ok_or("loom keeps no decisions here")?;
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    serde_json::from_str(&text).map_err(|e| {
        let bak = file.with_extension("json.bak");
        if !bak.exists() {
            let _ = std::fs::copy(file, &bak);
        }
        format!("{} can't be read ({e}); a copy is in {}", file.display(), bak.display())
    })
}

fn save(all: &[Value]) -> Result<(), String> {
    let file = FILE.get().ok_or("loom keeps no decisions here")?;
    crate::state::write_private(file, serde_json::to_string_pretty(all).expect("json").as_bytes())?;
    publish(all);
    Ok(())
}

/// Every project's decisions (oldest first, as kept), newest first in `decisions`.
fn publish(all: &[Value]) {
    crate::api::hub().store("decisions").set(all.iter().rev().cloned().collect());
}

/// A decision proposed for `project` (named `project_name`) by agent `title`, in its
/// conversation `session` at `cwd`: kept, for the user to confirm.
pub fn propose(project: &Path, project_name: &str, title: &str, session: Option<&str>, cwd: &Path, params: &Value) -> Result<Value, String> {
    let what = params["what"].as_str().map(crate::todo::clip).filter(|w| !w.is_empty()).ok_or("what: the decision, in one line")?;
    let why = params["why"].as_str().map(crate::todo::clip).unwrap_or_default();
    let project = project.to_string_lossy().into_owned();
    let item = json!({ "id": crate::rt::uuid(), "project": project, "project_name": project_name, "agent": title, "session": session, "cwd": cwd.to_string_lossy(), "what": what, "why": why, "state": "proposed", "at": crate::api::time(jiff::Timestamp::now().as_second()) });
    let mut all = load()?;
    all.push(item.clone());
    // The project's oldest beyond KEPT go.
    let over = all.iter().filter(|d| d["project"] == project.as_str()).count().saturating_sub(KEPT);
    let mut dropped = 0;
    all.retain(|d| {
        let drop = dropped < over && d["project"] == project.as_str();
        dropped += usize::from(drop);
        !drop
    });
    save(&all)?;
    Ok(item)
}

/// The user confirms (`confirm`) or removes decision `params.id`; a confirmed one goes to its
/// conversation's journal, for Scribe.
fn act(who: &Principal, params: &Value, confirm: bool) -> Result<Value, Error> {
    // Not the CLI's: that is whatever loom can't place under an agent (a test instance's is).
    if *who != Principal::Window && !(*who == Principal::Cli && crate::api::test_instance()) {
        return Err(Error::Forbidden("decisions, but in loom's window".into()));
    }
    let id = params["id"].as_str().ok_or_else(|| Error::Invalid("which decision? its id".into()))?;
    let mut all = load().map_err(Error::Failed)?;
    let at = all.iter().position(|d| d["id"] == id).ok_or_else(|| Error::NotFound(format!("decision {id}")))?;
    if !confirm {
        all.remove(at);
        save(&all).map_err(Error::Failed)?;
        return Ok(json!({}));
    }
    if all[at]["state"] == "confirmed" {
        return Ok(json!({}));
    }
    all[at]["state"] = json!("confirmed");
    save(&all).map_err(Error::Failed)?;
    let d = &all[at];
    let said = |field: &str| d[field].as_str().unwrap_or_default();
    if let Some(session) = d["session"].as_str() {
        crate::journal::append(session, "assistant", &line(d), said("agent"), Path::new(said("cwd")));
    }
    Ok(json!({}))
}

/// A decision as a line of the conversation for Scribe (the journal).
pub fn line(decision: &Value) -> String {
    let said = |field: &str| decision[field].as_str().unwrap_or_default();
    let (project, what, why) = (said("project_name"), said("what"), said("why"));
    if why.is_empty() { format!("Decision settled with the user for {project}: {what}.") } else { format!("Decision settled with the user for {project}: {what}, because {why}.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_are_proposed_confirmed_by_the_user_and_kept_per_project() {
        crate::rt::set_host(|_| {}, |_, _| {});
        init("dev.shirvani.LoomDecisionsTest");
        let file = FILE.get().unwrap().clone();
        let _ = std::fs::remove_file(&file);
        let (a, b) = (Path::new("/p/a"), Path::new("/p/b"));
        let jwt = propose(a, "a", "auth", Some("s1"), a, &json!({ "what": "Keep JWTs", "why": "the phone app needs them" })).unwrap();
        propose(b, "b", "docs", None, b, &json!({ "what": "mdBook" })).unwrap();
        assert!(propose(a, "a", "auth", None, a, &json!({ "why": "no what" })).is_err());
        let shown = crate::api::hub().store("decisions").items();
        assert_eq!(shown.iter().map(|d| d["what"].clone()).collect::<Vec<_>>(), [json!("mdBook"), json!("Keep JWTs")]);
        assert_eq!((shown[1]["session"].as_str(), shown[1]["state"].as_str()), (Some("s1"), Some("proposed")));
        // The user's to settle: an agent or a bridge can't.
        let id = json!({ "id": jwt["id"] });
        assert!(crate::api::hub().connect(Principal::Agent("1".into())).command("c0", "decision_confirm", id.clone()).is_err());
        assert!(crate::api::hub().connect(Principal::Cli).command("c0", "decision_confirm", id.clone()).is_err(), "nor the CLI, which a loose agent passes for");
        let window = crate::api::hub().connect(Principal::Window);
        window.command("c1", "decision_confirm", id.clone()).unwrap();
        assert_eq!(load().unwrap().iter().find(|d| d["id"] == jwt["id"]).unwrap()["state"], "confirmed");
        assert_eq!(line(&jwt), "Decision settled with the user for a: Keep JWTs, because the phone app needs them.");
        window.command("c2", "decision_remove", id).unwrap();
        assert_eq!(load().unwrap().len(), 1, "removed, on disk");
        // A file that can't be read: refused, never written over; a copy kept.
        std::fs::write(&file, "{ broken").unwrap();
        assert!(propose(a, "a", "auth", None, a, &json!({ "what": "x" })).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
        assert!(file.with_extension("json.bak").is_file());
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(file.with_extension("json.bak"));
    }
}
