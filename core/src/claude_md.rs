//! Claude's memory files: the CLAUDE.md files and rules Claude Code reads for an agent's
//! folder, so the window can list them and open one to edit.

use std::path::{Path, PathBuf};

/// The memory files there are for `dir`, nearest first: in `dir` and each folder above it up
/// to its repository's top (only `dir` outside one), CLAUDE.md, CLAUDE.local.md,
/// .claude/CLAUDE.md and .claude/rules/**/*.md; then `home`'s .claude/CLAUDE.md and rules.
pub fn files(dir: &Path, home: &Path) -> Vec<PathBuf> {
    let top = dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(dir);
    let mut found = Vec::new();
    for folder in dir.ancestors() {
        for name in ["CLAUDE.md", "CLAUDE.local.md", ".claude/CLAUDE.md"] {
            found.push(folder.join(name));
        }
        rules(&folder.join(".claude/rules"), &mut found);
        if folder == top {
            break;
        }
    }
    found.push(home.join(".claude/CLAUDE.md"));
    rules(&home.join(".claude/rules"), &mut found);
    let mut seen = std::collections::HashSet::new();
    found.retain(|f| f.is_file() && seen.insert(f.clone()));
    found
}

/// The .md files in `dir` and its folders, by name.
fn rules(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            rules(&path, found);
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_first_up_to_the_repository_then_the_users() {
        let root = std::env::temp_dir().join(format!("loom-claude-md-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, above, repo) = (root.join("home"), root.join("above"), root.join("above/repo"));
        let deep = repo.join("src/ui");
        for (path, text) in [
            (above.join("CLAUDE.md"), "outside the repository"),
            (repo.join("CLAUDE.md"), ""),
            (repo.join("CLAUDE.local.md"), ""),
            (repo.join(".claude/rules/b.md"), ""),
            (repo.join(".claude/rules/a/c.md"), ""),
            (repo.join(".claude/rules/notes.txt"), "not a rule"),
            (deep.join("CLAUDE.md"), ""),
            (home.join(".claude/CLAUDE.md"), ""),
            (home.join(".claude/rules/mine.md"), ""),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let rel: Vec<String> = files(&deep, &home).iter().map(|f| f.strip_prefix(&root).unwrap().display().to_string()).collect();
        assert_eq!(
            rel,
            [
                "above/repo/src/ui/CLAUDE.md",
                "above/repo/CLAUDE.md",
                "above/repo/CLAUDE.local.md",
                "above/repo/.claude/rules/a/c.md",
                "above/repo/.claude/rules/b.md",
                "home/.claude/CLAUDE.md",
                "home/.claude/rules/mine.md",
            ]
        );
        // Outside a repository: the folder itself only, then the user's.
        assert_eq!(files(&above, &home).len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
