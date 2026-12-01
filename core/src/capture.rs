//! `loom capture "text"`: a thought kept from a terminal without opening loom. With Notes on,
//! it goes to the vault's Inbox.md; else (or with `--project`) it is a new card on the board
//! of the project given or of the one the current folder is in. Through the running loom.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::api::cli::{Connection, default_socket, new_id};

const USAGE: &str = "usage: loom capture [--project <folder>] <text>…  (no text: read from stdin)";

/// `loom capture <args>`: the exit code.
pub fn run(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let mut project = None;
    if let Some(at) = args.iter().position(|a| a == "--project") {
        let Some(folder) = args.get(at + 1).cloned() else { return usage() };
        project = Some(folder);
        args.drain(at..at + 2);
    }
    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let mut text = args.join(" ");
    if text.trim().is_empty() && !std::io::stdin().is_terminal() {
        let _ = std::io::stdin().read_to_string(&mut text);
    }
    let text = text.trim();
    if text.is_empty() {
        return usage();
    }
    match capture(text, project) {
        Ok(said) => {
            println!("{said}");
            0
        }
        Err(err) => {
            eprintln!("loom capture: {err}");
            1
        }
    }
}

/// `text` kept as `loom capture` keeps it (the window's launcher too): what was done with it.
/// Blocks on loomd's socket.
pub fn capture(text: &str, project: Option<String>) -> Result<String, String> {
    let mut loom = Connection::open(&default_socket()).map_err(|e| e.to_string())?;
    if project.is_none() {
        let settings = loom.get("settings").map_err(|e| e.to_string())?;
        let settings = settings.first().cloned().unwrap_or_default();
        let vault = settings["notes_vault"].as_str().unwrap_or_default().trim();
        if settings["notes_enabled"] == true && !vault.is_empty() {
            let inbox = to_inbox(&crate::state::expand(Path::new(vault)), text, &crate::board::now()).map_err(|e| format!("the vault's Inbox.md: {e}"))?;
            return Ok(format!("Kept in {}", inbox.display()));
        }
    }
    let folder = match project {
        Some(folder) => PathBuf::from(folder),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let folder = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    let projects: Vec<PathBuf> = loom.get("projects").map_err(|e| e.to_string())?.iter().filter_map(|p| p["id"].as_str().map(PathBuf::from)).collect();
    let project = project_of(&folder, &projects).ok_or_else(|| format!("{} is in none of loom's projects: give one with --project", folder.display()))?;
    let (title, body) = text.split_once('\n').unwrap_or((text, ""));
    let answer = loom.command(&new_id(), "board_add", json!({ "project": project.to_string_lossy(), "title": title, "body": body })).map_err(|e| e.to_string())?;
    Ok(format!("Card c{} on {}'s board", answer["card"], project.display()))
}

/// The project `folder` is in (the innermost, for one inside another).
fn project_of(folder: &Path, projects: &[PathBuf]) -> Option<PathBuf> {
    projects.iter().filter(|p| p.canonicalize().is_ok_and(|real| folder.starts_with(real))).max_by_key(|p| p.components().count()).cloned()
}

/// `text` added to `vault`'s Inbox.md as a list item stamped `now`; the file's path.
fn to_inbox(vault: &Path, text: &str, now: &str) -> std::io::Result<PathBuf> {
    let inbox = vault.join("Inbox.md");
    let before = std::fs::read(&inbox).unwrap_or_default();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&inbox)?;
    let gap = if before.is_empty() || before.ends_with(b"\n") { "" } else { "\n" };
    let item = text.lines().collect::<Vec<_>>().join("\n  ");
    writeln!(file, "{gap}- {item} ({now})")?;
    Ok(inbox)
}

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_finds_its_project_and_lands_in_the_inbox() {
        let root = std::env::temp_dir().join(format!("loom-capture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (outer, inner) = (root.join("work"), root.join("work/app"));
        std::fs::create_dir_all(inner.join("src")).unwrap();
        let projects = [outer.clone(), inner.clone()];
        assert_eq!(project_of(&inner.join("src").canonicalize().unwrap(), &projects), Some(inner.clone()), "the innermost");
        assert_eq!(project_of(&outer.canonicalize().unwrap(), &projects), Some(outer.clone()));
        assert_eq!(project_of(&root.canonicalize().unwrap(), &projects), None);
        std::fs::write(root.join("Inbox.md"), "# Inbox").unwrap();
        to_inbox(&root, "call the bank\nabout the card", "2026-12-01 09:00").unwrap();
        to_inbox(&root, "buy milk", "2026-12-01 09:05").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("Inbox.md")).unwrap(), "# Inbox\n- call the bank\n  about the card (2026-12-01 09:00)\n- buy milk (2026-12-01 09:05)\n");
        let _ = std::fs::remove_dir_all(&root);
    }
}
