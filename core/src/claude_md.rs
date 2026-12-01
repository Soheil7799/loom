//! Claude's memory files: the CLAUDE.md files and rules Claude Code reads for an agent's
//! folder, so the window can list them and open one to edit.

use std::path::{Path, PathBuf};

/// The memory files there are for `dir`, nearest first: in `dir` and each folder above it up
/// to `/` (as Claude Code reads them), CLAUDE.md, CLAUDE.local.md, .claude/CLAUDE.md and
/// .claude/rules/**/*.md; then `home`'s .claude/CLAUDE.md and rules.
pub fn files(dir: &Path, home: &Path) -> Vec<PathBuf> {
    // Where a linked rules/ folder may lead: the user's ~/.claude, or `dir`'s repository.
    let within: Vec<PathBuf> = [Some(home.join(".claude")), crate::repos::repo_of(dir)].into_iter().flatten().filter_map(|d| d.canonicalize().ok()).collect();
    let mut found = Vec::new();
    for folder in dir.ancestors() {
        for name in ["CLAUDE.md", "CLAUDE.local.md", ".claude/CLAUDE.md"] {
            found.push(folder.join(name));
        }
        rules(&folder.join(".claude/rules"), &within, &mut found);
    }
    found.push(home.join(".claude/CLAUDE.md"));
    // (the user's own rules, wherever their link leads: dotfiles often link them)
    rules(&home.join(".claude/rules"), &[PathBuf::from("/")], &mut found);
    let mut seen = std::collections::HashSet::new();
    found.retain(|f| f.is_file() && seen.insert(f.clone()));
    found
}

/// How deep rules/ folders are looked into.
const RULES_DEPTH: usize = 8;

/// Entries one rules/ walk looks at, at most (folders and files together).
const MAX_ENTRIES: usize = 200;

/// The .md files in `dir` and its folders (RULES_DEPTH levels down), by name. `dir` may be a
/// link leading inside one of `within`; a folder in it that is a link is not followed (it
/// could loop).
fn rules(dir: &Path, within: &[PathBuf], found: &mut Vec<PathBuf>) {
    let linked = dir.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink());
    if !dir.is_dir() || linked && !dir.canonicalize().is_ok_and(|to| within.iter().any(|w| to.starts_with(w))) {
        return;
    }
    let mut left = MAX_ENTRIES;
    walk(dir, RULES_DEPTH, found, &mut left);
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, left: &mut usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    // (read no further than the cap; those read, sorted)
    let mut paths: Vec<(PathBuf, bool)> = entries.flatten().take(*left).map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir()))).collect();
    paths.sort();
    *left -= paths.len();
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
        // a rules/ folder that is itself a link is (one's dotfiles), but not the loop in it
        std::fs::create_dir_all(deep.join(".claude")).unwrap();
        std::os::unix::fs::symlink(repo.join(".claude/rules"), deep.join(".claude/rules")).unwrap();
        // one leading out of the repository and ~/.claude is not
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        std::fs::write(root.join("elsewhere/x.md"), "").unwrap();
        std::fs::create_dir_all(repo.join("src/.claude")).unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), repo.join("src/.claude/rules")).unwrap();
        let rel: Vec<String> = files(&deep, &home).iter().map(|f| f.strip_prefix(&root).unwrap().display().to_string()).collect();
        assert_eq!(
            rel,
            [
                "above/repo/src/ui/CLAUDE.md",
                "above/repo/src/ui/.claude/rules/a/c.md",
                "above/repo/src/ui/.claude/rules/b.md",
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
        let many = files(&above, &home);
        assert!(many.len() <= MAX_ENTRIES + 3);
        assert!(many.len() > MAX_ENTRIES - 10, "{}", many.len());
        let _ = std::fs::remove_dir_all(&root);
    }
}
