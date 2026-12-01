//! Claude's memory files: the CLAUDE.md files and rules Claude Code reads for an agent's
//! folder, so the window can list them and open one to edit.

use std::path::{Path, PathBuf};

/// The memory files there are for `dir`, nearest first: in `dir` and each folder above it up
/// to `/` (as Claude Code reads them), CLAUDE.md, CLAUDE.local.md, .claude/CLAUDE.md and
/// .claude/rules/**/*.md; then `home`'s .claude/CLAUDE.md and rules.
pub fn files(dir: &Path, home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in dir.ancestors() {
        for name in ["CLAUDE.md", "CLAUDE.local.md", ".claude/CLAUDE.md"] {
            found.push(folder.join(name));
        }
        rules(&folder.join(".claude/rules"), RULES_DEPTH, &mut found);
    }
    found.push(home.join(".claude/CLAUDE.md"));
    rules(&home.join(".claude/rules"), RULES_DEPTH, &mut found);
    let mut seen = std::collections::HashSet::new();
    found.retain(|f| f.is_file() && seen.insert(f.clone()));
    found
}

/// How deep rules/ folders are looked into.
const RULES_DEPTH: usize = 8;

/// Entries one rules/ walk looks at, at most (folders and files together).
const MAX_ENTRIES: usize = 200;

/// The .md files in `dir` and its folders (`depth` levels down), by name; a folder that is a
/// link is not followed (it could loop, or lead anywhere), `dir` itself included.
fn rules(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let mut left = MAX_ENTRIES;
    walk(dir, depth, found, &mut left);
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, left: &mut usize) {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<(PathBuf, bool)> = entries.flatten().take(*left).map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir()))).collect();
    *left -= paths.len();
    paths.sort();
    for (path, is_dir) in paths {
        if is_dir {
            if depth > 0 && *left > 0 {
                walk(&path, depth - 1, found, left);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_first_up_to_the_root_then_the_users() {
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
        // a linked folder in rules/ is not followed (this one loops)
        std::os::unix::fs::symlink(repo.join(".claude/rules"), repo.join(".claude/rules/a/loop")).unwrap();
        // nor a rules/ folder that is itself a link (to anywhere)
        std::fs::create_dir_all(deep.join(".claude")).unwrap();
        std::os::unix::fs::symlink(repo.join(".claude/rules"), deep.join(".claude/rules")).unwrap();
        let rel: Vec<String> = files(&deep, &home).iter().map(|f| f.strip_prefix(&root).unwrap().display().to_string()).collect();
        assert_eq!(
            rel,
            [
                "above/repo/src/ui/CLAUDE.md",
                "above/repo/CLAUDE.md",
                "above/repo/CLAUDE.local.md",
                "above/repo/.claude/rules/a/c.md",
                "above/repo/.claude/rules/b.md",
                "above/CLAUDE.md",
                "home/.claude/CLAUDE.md",
                "home/.claude/rules/mine.md",
            ]
        );
        // Outside a repository: the same.
        assert_eq!(files(&above, &home).len(), 3);
        // A huge rules/ folder: looked into only so far.
        for n in 0..MAX_ENTRIES + 50 {
            std::fs::write(home.join(format!(".claude/rules/r{n:04}.md")), "").unwrap();
        }
        assert!(files(&above, &home).len() <= MAX_ENTRIES + 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
