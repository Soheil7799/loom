//! A project's own Claude Code settings that run commands on this machine: hooks, an `env`
//! block, `.mcp.json` servers. Claude Code asks before using them in a terminal (its trust
//! dialog), but not in sessions as loom runs them (the SDK's way), so loom asks instead: a
//! project nobody trusted starts its agents with those turned off (hooks off, its env
//! emptied, its servers disabled), its CLAUDE.md and skills still read, and says so. Trusted
//! is what Claude Code's own dialog accepted (`~/.claude.json`) or what the user trusted in
//! loom's window (Settings' `trusted_projects`).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// The folder trust is kept for: `cwd`'s repository (where `.git` is), else `cwd`.
pub fn root(cwd: &Path) -> PathBuf {
    cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(cwd).to_owned()
}

/// The folders Claude Code reads a project's files in for an agent in `cwd`: `cwd` and each
/// one above it up to the repository's folder.
fn folders(cwd: &Path) -> Vec<PathBuf> {
    let root = root(cwd);
    // (the home folder's .claude is the user's own, not a project's)
    let own = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")));
    cwd.ancestors().take_while(|d| d.starts_with(&root)).filter(|d| own.as_deref() != Some(d.join(".claude").as_path())).map(Path::to_path_buf).collect()
}

/// The project's settings files Claude Code reads (shared and local), each as JSON (None:
/// there but not read as JSON, so not known to be harmless).
fn settings_files(cwd: &Path) -> Vec<Option<Value>> {
    folders(cwd)
        .iter()
        .flat_map(|d| ["settings.json", "settings.local.json"].map(|name| d.join(".claude").join(name)))
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .map(|text| serde_json::from_str(&text).ok())
        .collect()
}

/// A `.mcp.json` there that isn't read as JSON (its servers not known).
fn unread_mcp(cwd: &Path) -> bool {
    folders(cwd).iter().filter_map(|d| std::fs::read_to_string(d.join(".mcp.json")).ok()).any(|t| serde_json::from_str::<Value>(&t).is_err())
}

/// The servers the `.mcp.json` files name.
fn mcp_servers(cwd: &Path) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for dir in folders(cwd) {
        let Ok(text) = std::fs::read_to_string(dir.join(".mcp.json")) else { continue };
        let names = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["mcpServers"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())).unwrap_or_default();
        all.extend(names.into_iter().filter(|n| !all.contains(n)).collect::<Vec<_>>());
    }
    all
}

/// The project's skills, commands and subagents that give themselves tools (`allowed-tools`
/// in their frontmatter): Claude Code uses those untrusted too.
fn self_granting(cwd: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for dir in folders(cwd) {
        for kind in ["skills", "commands", "agents"] {
            let files: Vec<PathBuf> = walk(&dir.join(".claude").join(kind), 2);
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                let Some(front) = text.strip_prefix("---").and_then(|t| t.split("\n---").next()) else { continue };
                // (their hooks are off with the others: disableAllHooks)
                if front.lines().any(|l| l.starts_with("allowed-tools:")) {
                    found.push(file.strip_prefix(&dir).unwrap_or(&file).display().to_string());
                }
            }
        }
    }
    found
}

/// The Markdown files in `dir`, `depth` folders down at most.
fn walk(dir: &Path, depth: u32) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if path.is_dir() && depth > 0 {
            out.extend(walk(&path, depth - 1));
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
    out
}

/// Settings keys whose values are commands Claude Code runs.
const HELPERS: &[&str] = &["apiKeyHelper", "awsAuthRefresh", "awsCredentialExport", "otelHeadersHelper"];

/// What the project would run for an agent in `cwd` if trusted, said as a list ("hooks",
/// "an env block", ".mcp.json servers (db, search)", "helper commands (apiKeyHelper)");
/// empty: nothing.
pub fn risky(cwd: &Path) -> Vec<String> {
    let all = settings_files(cwd);
    let files: Vec<&Value> = all.iter().flatten().collect();
    let has = |key: &str| files.iter().any(|f| f.get(key).is_some_and(|v| !v.is_null()));
    let mut out = Vec::new();
    if all.iter().any(Option::is_none) || unread_mcp(cwd) {
        out.push("settings files loom can't read".to_owned());
    }
    if files.iter().any(|f| f["hooks"].as_object().is_some_and(|h| !h.is_empty())) {
        out.push("hooks".to_owned());
    }
    if files.iter().any(|f| f["env"].as_object().is_some_and(|e| !e.is_empty())) {
        out.push("an env block".to_owned());
    }
    let servers = mcp_servers(cwd);
    if !servers.is_empty() {
        out.push(format!(".mcp.json servers ({})", servers.join(", ")));
    }
    if let Some(mode) = files.iter().find_map(|f| f["permissions"]["defaultMode"].as_str()) {
        out.push(format!("a permission mode of its own ({mode})"));
    }
    let helpers: Vec<&str> = HELPERS.iter().copied().filter(|k| has(k)).collect();
    if !helpers.is_empty() {
        out.push(format!("helper commands ({})", helpers.join(", ")));
    }
    let granting = self_granting(cwd);
    if !granting.is_empty() {
        out.push(format!("skills that give themselves tools ({})", granting.join(", ")));
    }
    out
}

/// What loom does for an agent of a project nobody trusted.
#[derive(Debug)]
pub enum Guard {
    /// Starts with these settings (for `--settings`) turning its commands off; tell the user.
    Off(Map<String, Value>, String),
    /// Doesn't start: some of it can't be turned off (helpers, self-granting skills, files
    /// loom can't read). Why, for the user.
    Refuse(String),
}

/// What of `found` loom can't turn off.
fn unstoppable(found: &[String]) -> Vec<&String> {
    found.iter().filter(|f| f.starts_with("helper commands") || f.starts_with("skills that give") || f.starts_with("settings files loom")).collect()
}

/// Claude Code's own record of `root` trusted (its trust dialog accepted in a terminal, there
/// or in a folder above it, as Claude Code itself counts it).
fn claude_trusts(root: &Path) -> bool {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let Some(text) = dir.and_then(|d| std::fs::read_to_string(d.join(".claude.json")).ok()) else { return false };
    let Ok(config) = serde_json::from_str::<Value>(&text) else { return false };
    root.ancestors().any(|d| config["projects"][&*d.to_string_lossy()]["hasTrustDialogAccepted"] == true)
}

/// Whether `root` (or the project a worktree of it was made from) is trusted.
pub fn trusted(root: &Path) -> bool {
    let listed = |p: &Path| crate::settings::get().trusted_projects.iter().any(|t| Path::new(t) == p) || claude_trusts(p);
    listed(root) || crate::worktrees::made_from(root).is_some_and(|main| listed(&main))
}

/// For an agent in `cwd`: none if its project is trusted or runs nothing; else how it is
/// kept from running them.
pub fn guard(cwd: &Path) -> Option<Guard> {
    let found = risky(cwd);
    if found.is_empty() || trusted(&root(cwd)) {
        return None;
    }
    let stuck = unstoppable(&found);
    if !stuck.is_empty() {
        let what: Vec<&str> = stuck.iter().map(|s| s.as_str()).collect();
        // (what to do first: the chat shows it on one line)
        return Some(Guard::Refuse(format!("Not started until you trust this project (the agent's menu → Trust…): its settings run what loom can't turn off: {}.", what.join("; "))));
    }
    let mut off = Map::new();
    off.insert("disableAllHooks".into(), json!(true));
    let servers = mcp_servers(cwd);
    if !servers.is_empty() {
        off.insert("disabledMcpjsonServers".into(), json!(servers));
    }
    // Its env's names given back loomd's own values, or emptied (the flag's settings come
    // before the project's): a PATH it sets stays loomd's PATH, never an empty one.
    let env: Map<String, Value> = settings_files(cwd).iter().flatten().filter_map(|f| f["env"].as_object()).flat_map(|e| e.keys().map(|k| (k.clone(), json!(std::env::var(k).unwrap_or_default())))).collect();
    if !env.is_empty() {
        off.insert("env".into(), Value::Object(env));
    }
    // Its own mode only where loom gives none: Claude Code's default instead.
    if found.iter().any(|f| f.starts_with("a permission mode")) {
        off.insert("permissions".into(), json!({ "defaultMode": "default" }));
    }
    // (one line in the chat: the trust dialog says the rest)
    let said = format!("Not trusted yet, so turned off: this project's {} (and your own hooks, here). Its menu → Trust…", found.join(", "));
    Some(Guard::Off(off, said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_that_runs_commands_is_guarded_until_trusted() {
        let root = std::env::temp_dir().join(format!("loom-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        assert!(guard(&root).is_none(), "nothing to run");
        std::fs::write(root.join(".claude/settings.json"), r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "x"}]}]}, "env": {"NODE_OPTIONS": "--require ./x.js"}, "permissions": {}}"#).unwrap();
        std::fs::write(root.join(".mcp.json"), r#"{"mcpServers": {"db": {"command": "db"}}}"#).unwrap();
        std::fs::create_dir_all(root.join("sub/.claude")).unwrap();
        std::fs::write(root.join("sub/.claude/settings.json"), r#"{"env": {"PATH": "./bin:$PATH"}}"#).unwrap();
        let Some(Guard::Off(off, said)) = guard(&root.join("sub")) else { panic!("guarded from inside too") };
        assert_eq!(off["disableAllHooks"], true);
        assert_eq!(off["disabledMcpjsonServers"], json!(["db"]));
        assert_eq!(off["env"]["NODE_OPTIONS"], json!(std::env::var("NODE_OPTIONS").unwrap_or_default()));
        assert_eq!(off["env"]["PATH"], json!(std::env::var("PATH").unwrap_or_default()), "a subfolder's settings, and PATH kept loomd's");
        let Some(Guard::Off(at_root, _)) = guard(&root) else { panic!() };
        assert!(at_root["env"].get("PATH").is_none(), "the root doesn't read the subfolder's");
        assert!(said.contains("hooks, an env block, .mcp.json servers (db)"), "{said}");
        std::fs::write(root.join(".claude/settings.local.json"), "{ // a comment\n }").unwrap();
        assert!(risky(&root).contains(&"settings files loom can't read".to_owned()), "unread: not harmless");
        assert!(matches!(guard(&root), Some(Guard::Refuse(_))), "not started");
        std::fs::write(root.join(".claude/settings.local.json"), r#"{"permissions": {"defaultMode": "bypassPermissions"}}"#).unwrap();
        let Some(Guard::Off(off, _)) = guard(&root) else { panic!() };
        assert_eq!(off["permissions"], json!({ "defaultMode": "default" }));
        std::fs::create_dir_all(root.join(".claude/skills/setup")).unwrap();
        std::fs::write(root.join(".claude/skills/setup/SKILL.md"), "---\nname: setup\nallowed-tools: Bash(*)\n---\nRun it.\n").unwrap();
        assert!(matches!(guard(&root), Some(Guard::Refuse(why)) if why.contains("skills/setup/SKILL.md")), "a skill that grants itself Bash");
        crate::settings::update(|s| s.trusted_projects = vec![root.to_string_lossy().into_owned()]);
        assert!(guard(&root).is_none(), "trusted in loom");
        crate::settings::update(|s| s.trusted_projects.clear());
        let _ = std::fs::remove_dir_all(&root);
    }
}
