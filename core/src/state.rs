//! What survives a restart: the projects in the sidebar, which agents were open in them and
//! their session ids (the conversations themselves live in Claude Code's own session
//! files), what was focused and pinned, and the agents closed lately (to reopen).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub title: String,
    /// The title was given by hand: the agent's own titles don't replace it.
    pub named: bool,
    /// Typed but not sent.
    pub draft: String,
    /// Folders beyond `cwd` it may work in (additionalDirectories, `--add-dir`).
    pub dirs: Vec<PathBuf>,
    /// When it was last used (opened, written to, a turn ended): Unix seconds, 0 unknown.
    pub used: u64,
    /// Kept awake: never suspended for being idle.
    pub awake: bool,
    /// Its desktop notices muted (the user's per-agent choice; Settings' switches go for all).
    pub quiet: bool,
    /// Its session's settings as last known (configOptions: model, effort…), shown
    /// while it rests.
    pub options: serde_json::Value,
    /// Its own choices among them (option id → value), applied whenever it starts; the
    /// settings' defaults go for the rest.
    pub chosen: serde_json::Value,
    /// Its permission mode as last known ("" unknown): shown while it rests, and given to its
    /// session as it starts again.
    pub mode: String,
    /// The session of the agent that started it (loom_new_agent): drawn under that one while
    /// it is open.
    pub parent: Option<String>,
}

impl Saved {
    pub fn new(cwd: PathBuf) -> Saved {
        Saved { cwd, session_id: None, title: String::new(), named: false, draft: String::new(), dirs: Vec::new(), used: now(), awake: false, quiet: false, options: serde_json::Value::Null, chosen: serde_json::json!({}), mode: String::new(), parent: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub path: PathBuf,
    pub collapsed: bool,
    /// Given by hand (empty: the folder's name).
    pub name: String,
}

/// The open agents, in order, and where to show them.
#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    pub projects: Vec<Project>,
    pub agents: Vec<Saved>,
    pub focused: usize,
    /// The agent shown beside the focused one.
    pub pinned: Option<usize>,
    /// Closed lately, newest first.
    pub closed: Vec<Saved>,
    /// The window: its size (0: never saved) and whether it was maximized.
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
    /// Prompts to send later.
    pub schedules: Vec<crate::schedule::Schedule>,
}

/// How many closed agents are remembered.
pub const CLOSED_KEPT: usize = 12;

/// The app id's suffix past "Loom" names a test instance, which keeps its own files.
pub fn suffix(app_id: &str) -> Option<&str> {
    match app_id.rsplit('.').next() {
        Some("Loom") | None => None,
        Some(suffix) => Some(suffix),
    }
}

fn path(app_id: &str) -> PathBuf {
    dir().join(match suffix(app_id) {
        None => "state.json".to_owned(),
        Some(suffix) => format!("state-{suffix}.json"),
    })
}

/// A path with a leading ~ made absolute.
pub fn expand(path: &std::path::Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => crate::paths::home().join(rest),
        Err(_) => path.to_owned(),
    }
}

/// $XDG_STATE_HOME/loom (~/.local/state/loom).
pub fn dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::paths::home().join(".local/state"))
        .join("loom")
}

pub fn load(app_id: &str) -> Layout {
    let Ok(text) = std::fs::read_to_string(path(app_id)) else { return Layout::default() };
    parse(&text)
}

fn saved(a: &Value) -> Option<Saved> {
    Some(Saved {
        cwd: PathBuf::from(a["cwd"].as_str()?),
        session_id: a["sessionId"].as_str().map(str::to_owned),
        title: a["title"].as_str().unwrap_or("").to_owned(),
        named: a["named"].as_bool().unwrap_or(false),
        draft: a["draft"].as_str().unwrap_or("").to_owned(),
        dirs: a["dirs"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(PathBuf::from)).collect(),
        used: a["used"].as_u64().unwrap_or(0),
        awake: a["awake"].as_bool().unwrap_or(false),
        quiet: a["quiet"].as_bool().unwrap_or(false),
        options: a["options"].clone(),
        chosen: if a["chosen"].is_object() { a["chosen"].clone() } else { json!({}) },
        mode: a["mode"].as_str().unwrap_or_default().to_owned(),
        parent: a["parent"].as_str().map(str::to_owned),
    })
}

/// `bytes` written to `path` for the user alone, whole or not at all: its folder made 0700
/// (if it isn't there), a temporary file 0600 beside it, then renamed over it.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let parent = path.parent().ok_or_else(|| format!("{}: no folder", path.display()))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent).map_err(failed)?;
    let temp = parent.join(format!(".{}.{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), crate::rt::uuid()));
    let written = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
    match written.and_then(|()| std::fs::rename(&temp, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            std::fs::remove_file(&temp).ok();
            Err(failed(e))
        }
    }
}

/// Now, in Unix seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// When a conversation was last written, from Claude Code's own file of it (for agents saved
/// before loom kept the time itself).
pub fn session_written(session: &str) -> Option<u64> {
    let modified = std::fs::metadata(claude_file(session)?).ok()?.modified().ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Claude Code's config folder: $CLAUDE_CONFIG_DIR, or ~/.claude.
pub fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::paths::home().join(".claude"))
}

/// Claude Code's own file of a conversation, under whichever project folder it is.
pub fn claude_file(session: &str) -> Option<PathBuf> {
    let name = format!("{session}.jsonl");
    std::fs::read_dir(claude_dir().join("projects")).ok()?.flatten().map(|dir| dir.path().join(&name)).find(|file| file.is_file())
}

fn saved_json(a: &Saved) -> Value {
    json!({ "cwd": a.cwd.to_string_lossy(), "sessionId": a.session_id, "title": a.title, "named": a.named, "draft": a.draft, "dirs": a.dirs.iter().map(|d| d.to_string_lossy()).collect::<Vec<_>>(), "used": a.used, "awake": a.awake, "quiet": a.quiet, "options": a.options, "chosen": a.chosen, "mode": a.mode, "parent": a.parent })
}

fn parse(text: &str) -> Layout {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Layout::default() };
    let list = |key: &str| value[key].as_array().map(|all| all.iter().filter_map(saved).collect()).unwrap_or_default();
    let projects = value["projects"]
        .as_array()
        .map(|all| {
            all.iter()
                .filter_map(|p| {
                    Some(Project {
                        path: PathBuf::from(p["path"].as_str()?),
                        collapsed: p["collapsed"].as_bool().unwrap_or(false),
                        name: p["name"].as_str().unwrap_or("").to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Layout {
        projects,
        agents: list("agents"),
        focused: value["focused"].as_u64().unwrap_or(0) as usize,
        pinned: value["pinned"].as_u64().map(|p| p as usize),
        closed: list("closed"),
        width: value["window"]["width"].as_i64().unwrap_or(0) as i32,
        height: value["window"]["height"].as_i64().unwrap_or(0) as i32,
        maximized: value["window"]["maximized"].as_bool().unwrap_or(false),
        schedules: value["schedules"].as_array().into_iter().flatten().filter_map(crate::schedule::from_json).collect(),
    }
}

fn render(layout: &Layout) -> String {
    let projects: Vec<Value> =
        layout.projects.iter().map(|p| json!({ "path": p.path.to_string_lossy(), "collapsed": p.collapsed, "name": p.name })).collect();
    serde_json::to_string_pretty(&json!({
        "projects": projects,
        "agents": layout.agents.iter().map(saved_json).collect::<Vec<_>>(),
        "window": { "width": layout.width, "height": layout.height, "maximized": layout.maximized },
        "focused": layout.focused,
        "pinned": layout.pinned,
        "closed": layout.closed.iter().take(CLOSED_KEPT).map(saved_json).collect::<Vec<_>>(),
        "schedules": layout.schedules.iter().map(crate::schedule::to_json).collect::<Vec<_>>(),
    }))
    .unwrap_or_default()
}

pub fn save(app_id: &str, layout: &Layout) {
    let path = path(app_id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written aside and renamed, so a crash mid-write can't lose the list.
    let temporary = path.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&temporary, render(layout)).and_then(|()| std::fs::rename(&temporary, &path)) {
        eprintln!("loom: the window's layout could not be saved to {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_layouts_read_back() {
        let agents = vec![
            Saved { cwd: "/home/x/p".into(), session_id: Some("abc".into()), title: "Fix it".into(), named: true, draft: "and then".into(), dirs: vec!["/home/x/q".into()], used: 1_700_000_000, awake: true, quiet: true, options: json!([{ "id": "model", "currentValue": "opus" }]), chosen: json!({ "model": "opus" }), mode: "plan".into(), parent: Some("def".into()) },
            Saved::new("/tmp".into()),
        ];
        let layout = Layout {
            projects: vec![
                Project { path: "/home/x/p".into(), collapsed: true, name: "Acme".into() },
                Project { path: "/tmp".into(), collapsed: false, name: String::new() },
            ],
            agents: agents.clone(),
            focused: 1,
            pinned: Some(0),
            closed: vec![agents[0].clone()],
            width: 1200,
            height: 800,
            maximized: true,
            schedules: Vec::new(),
        };
        assert_eq!(parse(&render(&layout)), layout);
    }

    #[test]
    fn older_files_read_with_defaults() {
        let layout = parse(r#"{ "agents": [{ "cwd": "/tmp", "title": "t" }], "focused": 0 }"#);
        assert_eq!(layout.pinned, None);
        assert!(layout.projects.is_empty() && layout.closed.is_empty());
        assert!(!layout.agents[0].named);
    }

    #[test]
    fn a_broken_file_reads_as_empty() {
        assert_eq!(parse("{nope"), Layout::default());
    }

    #[test]
    fn test_instances_get_their_own_file() {
        assert!(path("dev.shirvani.Loom").ends_with("loom/state.json"));
        assert!(path("dev.shirvani.LoomTest").ends_with("loom/state-LoomTest.json"));
    }
}
