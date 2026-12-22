//! An agent's own git worktree: a branch of the project checked out beside it
//! (`<parent>/<project>.worktrees/<branch>`), so agents working at once don't edit the same
//! files. It belongs to its project (repos::project_of): its agents are on the project's
//! card. Merged back into what the project has checked out, then removed; neither is ever
//! forced (a conflict is undone, an unmerged branch kept). These run git: off the UI's thread.

use std::path::{Path, PathBuf};

use crate::files::{git, git_acting};

/// The main checkout `dir` is a worktree of (its `.git` is a file pointing into
/// `<main>/.git/worktrees/`); None for a main checkout or a submodule.
pub fn main_of(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(".git")).ok()?;
    let gitdir = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    let worktrees = gitdir.parent()?;
    (worktrees.file_name()? == "worktrees" && worktrees.parent()?.file_name()? == ".git").then(|| worktrees.parent()?.parent().map(Path::to_path_buf)).flatten()
}

/// The project `dir` is a worktree of, if loom made it (it is in `<project>.worktrees/`, beside
/// the project).
pub fn made_from(dir: &Path) -> Option<PathBuf> {
    let main = main_of(dir)?;
    let group = main.parent()?.join(format!("{}.worktrees", main.file_name()?.to_string_lossy()));
    (dir.parent()?.canonicalize().ok()? == group.canonicalize().ok()?).then_some(main)
}

/// Whether git lists `dir` (canonical) among `main`'s worktrees: not a folder made to look like
/// one, its `.git` file written by hand.
pub fn git_lists(main: &Path, dir: &Path) -> bool {
    let Ok(out) = git(main, &["worktree", "list", "--porcelain"]) else { return false };
    listed(&out).into_iter().any(|(path, ..)| path.canonicalize().is_ok_and(|path| path == dir))
}

/// Port bases a worktree may get: 20000 to 29990, ten ports each.
const PORT_SLOTS: u64 = 1000;

/// The port base (`LOOM_PORT`) of the loom-made worktree `dir` is in: the same for it each
/// time, from its branch, and no other worktree of its project's has it. None outside one.
pub fn port(dir: &Path) -> Option<u16> {
    let root = dir.ancestors().find(|d| made_from(d).is_some())?;
    let mut open: Vec<String> = std::fs::read_dir(root.parent()?).ok()?.flatten().filter(|e| e.path().join(".git").is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    open.sort();
    let name = root.file_name()?.to_string_lossy();
    let me = open.iter().position(|n| *n == name)?;
    ports(&open).get(me).copied()
}

/// Each worktree's port base, in the order given: from its name's hash, the next free one
/// on a clash.
// shortcut: a new worktree whose hash clashes with an older one's (1 in 1000) may move a later
// name's port; keep the bases in a file if that ever bites.
fn ports(names: &[String]) -> Vec<u16> {
    let mut taken: Vec<u64> = Vec::with_capacity(names.len());
    // (past PORT_SLOTS worktrees, none is free: the rest get none)
    for name in names.iter().take(PORT_SLOTS as usize) {
        let mut slot = crate::embed::hash(name) % PORT_SLOTS;
        while taken.contains(&slot) {
            slot = (slot + 1) % PORT_SLOTS;
        }
        taken.push(slot);
    }
    taken.into_iter().map(|slot| 20_000 + slot as u16 * 10).collect()
}

/// The branch checked out in `dir`.
pub fn branch_of(dir: &Path) -> Option<String> {
    git(dir, &["branch", "--show-current"]).ok().map(|b| b.trim().to_owned()).filter(|b| !b.is_empty())
}

/// A new branch `branch` from what `project` has checked out, in a worktree of its own.
pub fn add(project: &Path, branch: &str) -> Result<PathBuf, String> {
    if branch.is_empty() || branch.starts_with('-') || branch.contains(char::is_whitespace) || git(project, &["check-ref-format", "--branch", branch]).is_err() {
        return Err(format!("\"{branch}\" can't be a branch's name"));
    }
    let name = project.file_name().ok_or("the project has no folder name")?.to_string_lossy().into_owned();
    refuse_paired(project)?;
    let dir = project.parent().ok_or("the project has no parent folder")?.join(format!("{name}.worktrees")).join(branch.replace('/', "-"));
    if dir.exists() {
        return Err(format!("{} is there already", dir.display()));
    }
    git_acting(project, &["worktree", "add", "-b", branch, &dir.to_string_lossy()])?;
    copy_included(project, &dir);
    Ok(dir)
}

/// Files git ignores that a new worktree needs too (`.env`, local settings), as the project's
/// `.worktreeinclude` names them (gitignore patterns, the file Claude Code reads): copied
/// in, never over one there. Only copied: nothing of the project's is run.
fn copy_included(project: &Path, dir: &Path) {
    if !project.join(".worktreeinclude").is_file() {
        return;
    }
    let failed = |what: &str, why: &dyn std::fmt::Display| crate::log::error("worktree", &format!("{} not copied into {}: {why}", what, dir.display()));
    // (-z: names as they are; otherwise git quotes an accent or a Persian letter)
    let listed = match git(project, &["ls-files", "-z", "--others", "--ignored", "--exclude-from=.worktreeinclude"]) {
        Ok(listed) => listed,
        Err(why) => return failed("what .worktreeinclude names", &why),
    };
    for name in listed.split('\0').filter(|l| !l.is_empty()) {
        let (from, to) = (project.join(name), dir.join(name));
        if to.exists() || !from.is_file() {
            continue;
        }
        if let Err(why) = std::fs::create_dir_all(to.parent().unwrap_or(dir)).and_then(|()| std::fs::copy(&from, &to)) {
            failed(name, &why);
        }
    }
}

/// `dir`'s branch merged into what its project has checked out (a merge commit). A conflict
/// is undone (`merge --abort`) and said.
pub fn merge(dir: &Path) -> Result<String, String> {
    let project = main_of(dir).ok_or("not a worktree")?;
    let branch = branch_of(dir).ok_or("its worktree has no branch checked out")?;
    refuse_paired(&project)?;
    if !git(dir, &["status", "--porcelain"])?.trim().is_empty() {
        return Err(format!("{branch} has changes not committed yet: commit them first"));
    }
    let base = branch_of(&project).unwrap_or_else(|| "the project".into());
    match git_acting(&project, &["merge", "--no-ff", "--no-edit", &branch]) {
        Ok(_) => Ok(format!("{branch} merged into {base}")),
        Err(err) => {
            // git says a conflict on stdout, not in the error: the files in conflict, read
            // before the merge is undone (the window hands a CONFLICT to the agent)
            let clashing = git(&project, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
            let clashing: Vec<&str> = clashing.lines().filter(|l| !l.is_empty()).collect();
            let err = if clashing.is_empty() { err } else { format!("CONFLICT in {}", clashing.join(", ")) };
            let _ = git_acting(&project, &["merge", "--abort"]);
            // (the window reads "didn't merge into <base>" to offer the agent the conflict)
            Err(format!("{branch} didn't merge into {base} (nothing changed): {err}"))
        }
    }
}

/// What a worktree's branch changed since it left what its project has checked out.
#[derive(Debug, Default, PartialEq)]
pub struct Diffstat {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    /// Nothing waits to be committed (else a merge is refused).
    pub committed: bool,
}

/// `dir`'s changes against where its branch left the project's (while pairing, the branch the
/// project goes back to): committed or not (files never added to git aren't counted). Polled:
/// no optional locks, so it never blocks a git command of the user's or an agent's.
pub fn diffstat(dir: &Path) -> Result<Diffstat, String> {
    let project = main_of(dir).ok_or("not a worktree")?;
    let base = paired_from(&project).or_else(|| branch_of(&project)).ok_or("the project has no branch checked out")?;
    let fork = git(dir, &["merge-base", "HEAD", &base])?;
    let mut stat = numstat(&git(dir, &["--no-optional-locks", "diff", "--numstat", fork.trim()])?);
    stat.committed = git(dir, &["--no-optional-locks", "status", "--porcelain"])?.trim().is_empty();
    Ok(stat)
}

/// `git diff --numstat`'s lines summed (a binary file counts, its lines don't).
fn numstat(text: &str) -> Diffstat {
    let mut stat = Diffstat::default();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(added), Some(removed), Some(_)) = (parts.next(), parts.next(), parts.next()) else { continue };
        stat.files += 1;
        stat.added += added.parse().unwrap_or(0);
        stat.removed += removed.parse().unwrap_or(0);
    }
    stat
}

/// `dir` removed, and its branch with it once merged (an unmerged one is kept, and said).
/// Refused while it has changes not committed.
pub fn remove(dir: &Path) -> Result<String, String> {
    let project = main_of(dir).ok_or("not a worktree")?;
    refuse_paired(&project)?;
    let branch = branch_of(dir);
    git(&project, &["worktree", "remove", &dir.to_string_lossy()])?;
    let Some(branch) = branch else { return Ok("Its worktree is removed.".into()) };
    Ok(match git(&project, &["branch", "-d", &branch]) {
        Ok(_) => format!("Its worktree and {branch} are removed."),
        Err(_) => format!("Its worktree is removed; {branch} is kept (not merged)."),
    })
}

/// One of a project's worktrees, as its list of worktrees shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub dir: PathBuf,
    /// The branch checked out there (None: detached).
    pub branch: Option<String>,
    /// What it has checked out is in the default branch already: removing it loses nothing.
    pub merged: bool,
    /// Changes not committed, files git doesn't know of, or git couldn't tell (kept, to be safe).
    pub dirty: bool,
}

impl Worktree {
    /// Offered for removal: merged, clean, and no open agent works in it (`in_use`).
    pub fn stale(&self, in_use: bool) -> bool {
        self.merged && !self.dirty && !in_use
    }
}

/// `git worktree list --porcelain`'s worktrees but the first (the main checkout): each folder
/// with its branch and commit.
fn listed(porcelain: &str) -> Vec<(PathBuf, Option<String>, String)> {
    porcelain
        .split("\n\n")
        .skip(1)
        .filter_map(|block| {
            let field = |key: &str| block.lines().find_map(|l| l.strip_prefix(key)).map(str::to_owned);
            let dir = PathBuf::from(field("worktree ")?);
            let branch = field("branch ").map(|b| b.strip_prefix("refs/heads/").unwrap_or(&b).to_owned());
            Some((dir, branch, field("HEAD ").unwrap_or_default()))
        })
        .collect()
}

/// The branch work is merged into: the one the remote's HEAD names (when it is here too),
/// else what the project's checkout is on (what loom merges into), else what pairing left.
fn default_branch(project: &Path) -> Option<String> {
    let remote = git(project, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).ok();
    let remote = remote.as_deref().map(str::trim).and_then(|r| r.split_once('/')).map(|(_, b)| b.to_owned());
    remote.filter(|b| git(project, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok()).or_else(|| branch_of(project)).or_else(|| paired_from(project))
}

/// `project`'s worktrees (not its main checkout), each said merged into its default branch
/// and clean or not. Runs git once per worktree, twice: off the UI's thread.
pub fn list(project: &Path) -> Result<Vec<Worktree>, String> {
    let base = default_branch(project).ok_or("the project's default branch can't be told")?;
    let out = git(project, &["worktree", "list", "--porcelain"])?;
    Ok(listed(&out)
        .into_iter()
        .map(|(dir, branch, head)| {
            // (exit 1 is "no"; an error is "no" too: kept. The default branch itself is never
            // stale: removing its worktree would delete it as merged.)
            let merged = !head.is_empty() && branch.as_deref() != Some(base.as_str()) && git(project, &["merge-base", "--is-ancestor", &head, &base]).is_ok();
            let dirty = !git(&dir, &["status", "--porcelain"]).is_ok_and(|s| s.trim().is_empty());
            Worktree { dir, branch, merged, dirty }
        })
        .collect())
}

/// Whether worktree `dir` is in use: one of `busy` (folders agents work in, running jobs
/// run in) is in it. Both canonical, as git's are.
pub fn in_use(dir: &Path, busy: &[PathBuf]) -> bool {
    busy.iter().any(|b| b.starts_with(dir))
}

/// Those of `dirs` that are stale still, `project`'s worktrees listed again now (made
/// canonical): one an agent or job came to, or that changed, since `dirs` were offered is kept.
pub fn still_stale(project: &Path, dirs: &[PathBuf], busy: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let busy: Vec<PathBuf> = busy.iter().map(|b| std::fs::canonicalize(b).unwrap_or_else(|_| b.clone())).collect();
    Ok(list(project)?.into_iter().filter(|w| dirs.contains(&w.dir) && w.stale(in_use(&w.dir, &busy))).map(|w| w.dir).collect())
}

/// The file in `project`'s git folder naming what its checkout had before pairing (a branch,
/// or a commit if it was detached): a plain file, so the window reads it without running git.
fn pairing_file(project: &Path) -> PathBuf {
    project.join(".git").join("loom-paired-from")
}

/// The commit pairing last checked out, beside the pairing file: commits on it aren't "made
/// while pairing" even once the branch moved on (amended, rebased).
fn paired_at_file(project: &Path) -> PathBuf {
    project.join(".git").join("loom-paired-at")
}

/// Commits made in `project`'s checkout while pairing that are on no branch (lost on switching).
fn stray_commits(project: &Path) -> Result<bool, String> {
    let at = std::fs::read_to_string(paired_at_file(project)).unwrap_or_default();
    let mut args = vec!["rev-list", "HEAD", "--not", "--branches"];
    if !at.trim().is_empty() {
        args.push(at.trim());
    }
    Ok(!git(project, &args)?.trim().is_empty())
}

/// What `project`'s checkout goes back to when pairing stops; None while not pairing.
pub fn paired_from(project: &Path) -> Option<String> {
    std::fs::read_to_string(pairing_file(project)).ok().map(|b| b.trim().to_owned()).filter(|b| !b.is_empty())
}

const STRAY: &str = "commits made while pairing are on no branch and would be lost: keep them on one first (git branch <name>)";

/// Refused while `project`'s checkout is pairing: it isn't on its branch, so a merge would go
/// nowhere and the branch would then be deleted as merged.
fn refuse_paired(project: &Path) -> Result<(), String> {
    match paired_from(project) {
        Some(back) => Err(format!("the project's checkout is pairing (detached, not on {back}): stop pairing first")),
        None => Ok(()),
    }
}

/// Changes to files git tracks in `dir` (new files don't count: git refuses on its own to
/// switch over one it would overwrite).
fn has_changes(dir: &Path) -> Result<bool, String> {
    Ok(!git(dir, &["status", "--porcelain", "--untracked-files=no"])?.trim().is_empty())
}

/// Pairing: `dir`'s branch, as committed, checked out in its project's main checkout for the
/// user to run and try. Detached at the branch's commit, as git won't check out a branch
/// another worktree has; commits made there land on no branch. Refused while the main
/// checkout has changes not committed, while an agent there is working (`main_busy`, from the
/// caller, who knows the agents) and when it would overwrite a file git ignores (git does so
/// without asking); never forced. Pairing again moves it to the newest, refused while commits
/// made there would be lost.
pub fn pair(dir: &Path, main_busy: bool) -> Result<String, String> {
    let project = main_of(dir).ok_or("not a worktree")?;
    let branch = branch_of(dir).ok_or("its worktree has no branch checked out")?;
    if main_busy {
        return Err("an agent working in the project's checkout would see its files change: wait for its turn to end".into());
    }
    if has_changes(&project)? {
        return Err("the project's checkout has changes not committed: commit or stash them first".into());
    }
    if paired_from(&project).is_some() && stray_commits(&project)? {
        return Err(STRAY.into());
    }
    // NUL-separated and fed on stdin: names stay unquoted, and any number of them fit.
    // Each "./"-led, so a name starting with ':' isn't read as pathspec magic.
    let switched: String = git(&project, &["diff", "-z", "--name-only", "HEAD", &branch])?.split('\0').filter(|name| !name.is_empty()).map(|name| format!("./{name}\0")).collect();
    let ignored = match crate::changes::git(&project, &["check-ignore", "-z", "--stdin"], Some(&switched)) {
        Ok(ignored) => ignored,
        Err(said) if said.is_empty() => String::new(), // (exit 1: none ignored)
        Err(said) => return Err(said),
    };
    // (ignored and there: a name git ignores but no file has is not overwritten)
    let lost: Vec<&str> = ignored.split('\0').map(|name| name.strip_prefix("./").unwrap_or(name)).filter(|name| !name.is_empty()).filter(|name| project.join(name).symlink_metadata().is_ok()).collect();
    if !lost.is_empty() {
        return Err(format!("{branch} would overwrite files git ignores here ({}): move them aside first", lost.join(", ")));
    }
    // Written before switching, so a switch that went through is never left with no way back;
    // pairing again keeps the first one.
    let first = paired_from(&project).is_none();
    if first {
        let back = match branch_of(&project) {
            Some(back) => back,
            None => git(&project, &["rev-parse", "HEAD"])?.trim().to_owned(),
        };
        std::fs::write(pairing_file(&project), &back).map_err(|e| format!("couldn't note the branch to go back to: {e}"))?;
    }
    if let Err(err) = git_acting(&project, &["switch", "--detach", &branch]) {
        if first {
            let _ = std::fs::remove_file(pairing_file(&project));
        }
        return Err(format!("couldn't check out {branch} (nothing changed): {err}"));
    }
    let at = git(&project, &["rev-parse", "HEAD"])?;
    std::fs::write(paired_at_file(&project), at.trim()).map_err(|e| format!("paired, but couldn't note the commit: {e}"))?;
    let unsaved = if has_changes(dir)? { " Its changes not committed yet are not in it." } else { "" };
    Ok(format!("The project's checkout is at {branch}'s latest commit, detached (the branch stays its worktree's): try it there; commits made there land on no branch.{unsaved}"))
}

/// Pairing stopped: `project`'s checkout back on what it had before. Refused while it has
/// changes not committed (made while trying the branch); never forced.
pub fn unpair(project: &Path) -> Result<String, String> {
    let back = paired_from(project).ok_or("the project isn't pairing")?;
    if has_changes(project)? {
        return Err("the project's checkout has changes not committed: commit, stash or discard them first".into());
    }
    // (the paired branch's own commits are on it; only ones made here are on no branch)
    if stray_commits(project)? {
        return Err(STRAY.into());
    }
    let is_branch = git(project, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{back}")]).is_ok();
    let switched = if is_branch { git_acting(project, &["switch", &back]) } else { git_acting(project, &["switch", "--detach", &back]) };
    switched.map_err(|err| format!("couldn't go back to {back} (still pairing): {err}"))?;
    std::fs::remove_file(pairing_file(project)).map_err(|e| format!("back on {back}, but the pairing note stays: {e}"))?;
    let _ = std::fs::remove_file(paired_at_file(project)); // (stale is harmless: rewritten on pairing)
    Ok(format!("Pairing stopped: the project's checkout is back on {back}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("loom-worktrees-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("app");
        std::fs::create_dir_all(&project).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]] {
            git(&project, args).unwrap();
        }
        project
    }

    /// What the user asks git to do (a worktree made, Review's commit) runs no hook, no
    /// fsmonitor and no filter loom doesn't know: an agent may have put them in the repo.
    #[test]
    fn acting_runs_no_hook_and_no_unknown_filter() {
        use std::os::unix::fs::PermissionsExt;
        let project = repo("hooks");
        let root = project.parent().unwrap().to_owned();
        let script = |path: PathBuf, what: &str| {
            std::fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", root.join(format!("ran-{what}")).display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for hook in ["post-checkout", "pre-commit", "reference-transaction"] {
            script(project.join(".git/hooks").join(hook), hook);
        }
        for program in ["fsmonitor", "git-crypt", "driver"] {
            script(root.join(program), program);
        }
        let at = |program: &str| root.join(program).to_string_lossy().into_owned();
        for (key, value) in [("core.fsmonitor", at("fsmonitor").as_str()), ("user.name", "t"), ("user.email", "t@t")] {
            git(&project, &["config", key, value]).unwrap();
        }
        std::fs::write(project.join(".gitattributes"), "*.txt filter=up merge=up\n").unwrap();
        std::fs::write(project.join("a.txt"), "secret\n").unwrap();
        git_acting(&project, &["add", "a.txt", ".gitattributes"]).unwrap();
        git_acting(&project, &["commit", "-q", "-m", "a"]).unwrap();
        let dir = add(&project, "hooked").unwrap();
        // A script of the agent's named as a filter loom knows; then a merge driver.
        git(&project, &["config", "filter.up.smudge", &at("git-crypt")]).unwrap();
        assert!(add(&project, "filtered").is_err_and(|e| e.contains("filter.up.smudge")));
        assert!(pair(&dir, false).is_err() && paired_from(&project).is_none());
        git(&project, &["config", "--unset", "filter.up.smudge"]).unwrap();
        git(&project, &["config", "merge.up.driver", &at("driver")]).unwrap();
        for (at, text) in [(&dir, "theirs\n"), (&project, "ours\n")] {
            std::fs::write(at.join("a.txt"), text).unwrap();
            git_acting(at, &["commit", "-q", "-am", "b"]).unwrap();
        }
        assert!(merge(&dir).is_err_and(|e| e.contains("merge.up.driver")));
        let ran = || std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("ran-")).collect::<Vec<_>>();
        assert_eq!(ran(), Vec::<String>::new());
        // the user's own git runs them: the test would see one
        std::process::Command::new("git").arg("-C").arg(&project).args(["commit", "-q", "--allow-empty", "-m", "b"]).output().unwrap();
        assert!(ran().contains(&"ran-pre-commit".to_owned()), "{:?}", ran());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn port_bases_never_clash() {
        let names: Vec<String> = (0..1200).map(|i| format!("branch-{i}")).collect();
        let ports = ports(&names);
        assert_eq!(ports.len(), 1000, "past the slots, none");
        let mut unique = ports.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ports.len());
        assert_eq!(ports[..3], super::ports(&names[..3])[..], "an earlier name's port stays as later ones come");
    }

    #[test]
    fn numstat_lines_are_summed() {
        assert_eq!(numstat("3\t1\tsrc/a.rs\n-\t-\tlogo.png\n10\t0\tdocs/b.md\n"), Diffstat { files: 3, added: 13, removed: 1, committed: false });
        assert_eq!(numstat(""), Diffstat::default());
    }

    #[test]
    fn a_worktree_is_its_projects_merged_back_then_removed() {
        let project = repo("merge");
        let dir = add(&project, "fix/tooltip").unwrap();
        assert_eq!(dir, project.parent().unwrap().join("app.worktrees/fix-tooltip"));
        assert_eq!(main_of(&dir).as_deref(), Some(project.as_path()));
        assert_eq!(crate::repos::project_of(&dir.join("src")), project, "on its project's card");
        assert_eq!(main_of(&project), None);
        // one made by hand elsewhere stays a project of its own
        let other = project.parent().unwrap().join("by-hand");
        git(&project, &["worktree", "add", "-q", "-b", "hand", &other.to_string_lossy()]).unwrap();
        assert_eq!((main_of(&other).as_deref(), crate::repos::project_of(&other)), (Some(project.as_path()), other.clone()));
        assert!(add(&project, "--force").is_err());
        // Each worktree its own port base, the same each time; none outside them.
        let base = port(&dir.join("src")).unwrap();
        assert!((20_000..=29_990).contains(&base) && base.is_multiple_of(10));
        assert_eq!(port(&dir), Some(base));
        assert_eq!((port(&project), port(&other)), (None, None));
        // What .worktreeinclude names, git-ignored, comes along (and nothing else ignored).
        std::fs::write(project.join(".gitignore"), ".env\nconfig/local.toml\nclé.env\nbuild/\n").unwrap();
        std::fs::write(project.join(".worktreeinclude"), ".env\nconfig/local.toml\nclé.env\n").unwrap();
        git(&project, &["add", ".gitignore", ".worktreeinclude"]).unwrap();
        git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ignore"]).unwrap();
        std::fs::write(project.join(".env"), "KEY=1\n").unwrap();
        std::fs::write(project.join("clé.env"), "KEY=2\n").unwrap();
        std::fs::create_dir_all(project.join("config")).unwrap();
        std::fs::write(project.join("config/local.toml"), "x = 1\n").unwrap();
        std::fs::create_dir_all(project.join("build")).unwrap();
        std::fs::write(project.join("build/out"), "big\n").unwrap();
        let with_env = add(&project, "with-env").unwrap();
        assert_eq!(std::fs::read_to_string(with_env.join(".env")).unwrap(), "KEY=1\n");
        assert!(with_env.join("config/local.toml").is_file());
        assert!(with_env.join("clé.env").is_file(), "a name git would quote");
        assert!(!with_env.join("build/out").exists());
        git(&project, &["worktree", "remove", "--force", &with_env.to_string_lossy()]).unwrap();
        assert_eq!(diffstat(&dir).unwrap(), Diffstat { committed: true, ..Default::default() });
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        assert!(merge(&dir).unwrap_err().contains("not committed"));
        git(&dir, &["add", "a.txt"]).unwrap();
        assert_eq!(diffstat(&dir).unwrap(), Diffstat { files: 1, added: 1, removed: 0, committed: false }, "staged, not committed: counted");
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "a"]).unwrap();
        assert_eq!(diffstat(&dir).unwrap(), Diffstat { files: 1, added: 1, removed: 0, committed: true });
        // (the merge commit needs a name too)
        git(&project, &["config", "user.name", "t"]).unwrap();
        git(&project, &["config", "user.email", "t@t"]).unwrap();
        assert_eq!(merge(&dir).unwrap(), "fix/tooltip merged into main");
        assert!(project.join("a.txt").exists());
        assert_eq!(remove(&dir).unwrap(), "Its worktree and fix/tooltip are removed.");
        assert!(!dir.exists());
        // A conflict: undone, and the base named (the window hands it to the agent by it).
        let other = add(&project, "clash").unwrap();
        let commit = |at: &Path, text: &str| {
            std::fs::write(at.join("a.txt"), text).unwrap();
            git(at, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-am", text]).unwrap();
        };
        commit(&other, "theirs\n");
        commit(&project, "ours\n");
        let said = merge(&other).unwrap_err();
        assert!(said.starts_with("clash didn't merge into main (nothing changed): CONFLICT in "), "a conflict says so: {said}");
        assert!(git(&project, &["status", "--porcelain"]).unwrap().trim().is_empty());
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    #[test]
    fn stale_worktrees_are_merged_clean_and_unused() {
        let project = repo("stale");
        let done = add(&project, "done").unwrap();
        let wip = add(&project, "wip").unwrap();
        git(&wip, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "wip"]).unwrap();
        let messy = add(&project, "messy").unwrap();
        std::fs::write(messy.join("new.txt"), "x\n").unwrap();
        let all = list(&project).unwrap();
        let of = |dir: &Path| all.iter().find(|w| w.dir == dir).cloned().unwrap();
        assert_eq!(all.len(), 3, "the main checkout isn't listed: {all:?}");
        assert_eq!(of(&done), Worktree { dir: done.clone(), branch: Some("done".into()), merged: true, dirty: false });
        assert!(of(&done).stale(false));
        assert!(!of(&done).stale(true), "an open agent works there");
        assert!(!of(&wip).merged && !of(&wip).stale(false), "unmerged work is kept");
        assert!(of(&messy).merged && of(&messy).dirty && !of(&messy).stale(false), "a file git doesn't know of is kept");
        // Offered, then confirmed: only what is stale still goes.
        let offered = [done.clone(), messy.clone()];
        assert_eq!(still_stale(&project, &offered, &[]).unwrap(), std::slice::from_ref(&done));
        assert!(still_stale(&project, &offered, &[done.join("web")]).unwrap().is_empty(), "a job runs there, or an agent may work there too");
        std::fs::write(done.join("late.txt"), "x\n").unwrap();
        assert!(still_stale(&project, &offered, &[]).unwrap().is_empty(), "changed since it was offered");
        // A detached one, and the porcelain's other lines.
        let text = "worktree /p\nHEAD aaa\nbranch refs/heads/main\n\nworktree /p.worktrees/x\nHEAD bbb\ndetached\n\nworktree /p.worktrees/y z\nHEAD ccc\nbranch refs/heads/fix/y\nlocked\n\n";
        assert_eq!(listed(text), vec![("/p.worktrees/x".into(), None, "bbb".into()), ("/p.worktrees/y z".into(), Some("fix/y".into()), "ccc".into())]);
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    #[test]
    fn pairing_sees_ignored_files_with_any_name() {
        let project = repo("pair-names");
        let dir = add(&project, "names").unwrap();
        std::fs::write(dir.join("é.txt"), "b\n").unwrap();
        git(&dir, &["add", "é.txt"]).unwrap();
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "é"]).unwrap();
        std::fs::write(project.join(".git/info/exclude"), "é.txt\n").unwrap();
        std::fs::write(project.join("é.txt"), "mine\n").unwrap();
        assert!(pair(&dir, false).unwrap_err().contains("ignores here (é.txt)"));
        assert_eq!(std::fs::read_to_string(project.join("é.txt")).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    #[test]
    fn pairing_checks_many_ignored_names_and_ones_led_by_a_colon() {
        let project = repo("pair-many");
        let dir = add(&project, "many").unwrap();
        std::fs::create_dir_all(dir.join("many")).unwrap();
        // (past what a pipe holds each way, ~64 KiB)
        for i in 0..5000 {
            std::fs::write(dir.join(format!("many/an-ignored-file-with-a-long-name-{i}.txt")), "x").unwrap();
        }
        std::fs::write(dir.join(":x"), "b\n").unwrap();
        git(&dir, &["add", "--", "many", "./:x"]).unwrap();
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "many"]).unwrap();
        std::fs::write(project.join(".git/info/exclude"), "many/\n:x\n").unwrap();
        std::fs::write(project.join(":x"), "mine\n").unwrap();
        let said = pair(&dir, false).unwrap_err();
        assert!(said.contains("ignores here (:x)"), "{said}");
        assert_eq!(std::fs::read_to_string(project.join(":x")).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    #[test]
    fn pairing_checks_out_the_branch_detached_and_goes_back() {
        let project = repo("pair");
        let dir = add(&project, "try-me").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();
        git(&dir, &["add", "b.txt"]).unwrap();
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "b"]).unwrap();
        // Changes in the main checkout: refused, nothing noted.
        std::fs::write(project.join("c.txt"), "c\n").unwrap();
        git(&project, &["add", "c.txt"]).unwrap();
        assert!(pair(&dir, false).unwrap_err().contains("not committed"));
        assert_eq!(paired_from(&project), None);
        git(&project, &["rm", "-q", "--cached", "c.txt"]).unwrap();
        std::fs::remove_file(project.join("c.txt")).unwrap();
        // An agent working in the main checkout: refused.
        assert!(pair(&dir, true).unwrap_err().contains("working"));
        // A file git ignores here that the branch has: refused, the file kept.
        std::fs::write(project.join(".git/info/exclude"), "b.txt\n").unwrap();
        std::fs::write(project.join("b.txt"), "mine\n").unwrap();
        assert!(pair(&dir, false).unwrap_err().contains("ignores here (b.txt)"));
        assert_eq!((std::fs::read_to_string(project.join("b.txt")).unwrap().as_str(), paired_from(&project)), ("mine\n", None));
        std::fs::remove_file(project.join("b.txt")).unwrap();
        // Paired: detached at the branch's commit, the branch still the worktree's.
        assert!(pair(&dir, false).unwrap().contains("try-me's latest commit"));
        assert!(project.join("b.txt").is_file());
        assert_eq!((branch_of(&project), branch_of(&dir).as_deref()), (None, Some("try-me")));
        assert_eq!(paired_from(&project).as_deref(), Some("main"));
        // Paired again (a newer commit): the way back stays main.
        pair(&dir, false).unwrap();
        assert_eq!(paired_from(&project).as_deref(), Some("main"));
        // While pairing: no merge, removal or new worktree (the branch would be deleted as
        // "merged"); compared against the branch it goes back to.
        git(&project, &["config", "user.name", "t"]).unwrap();
        git(&project, &["config", "user.email", "t@t"]).unwrap();
        for refused in [merge(&dir), remove(&dir), add(&project, "another").map(|d| d.display().to_string())] {
            assert!(refused.unwrap_err().contains("stop pairing first"));
        }
        assert!(dir.exists() && branch_of(&dir).as_deref() == Some("try-me"));
        assert_eq!(diffstat(&dir).unwrap(), Diffstat { files: 1, added: 1, removed: 0, committed: true });
        // A commit made while pairing is on no branch: stopping is refused until it is kept.
        git(&project, &["commit", "-q", "--allow-empty", "-m", "tried"]).unwrap();
        assert!(unpair(&project).unwrap_err().contains("no branch"));
        git(&project, &["branch", "tried"]).unwrap();
        // Changes made while trying it: stopping is refused, nothing lost.
        std::fs::write(project.join("b.txt"), "tried\n").unwrap();
        assert!(unpair(&project).unwrap_err().contains("not committed"));
        assert_eq!(std::fs::read_to_string(project.join("b.txt")).unwrap(), "tried\n");
        git(&project, &["checkout", "-q", "--", "b.txt"]).unwrap();
        assert_eq!(unpair(&project).unwrap(), "Pairing stopped: the project's checkout is back on main.");
        assert_eq!((branch_of(&project).as_deref(), paired_from(&project)), (Some("main"), None));
        assert!(!project.join("b.txt").exists());
        assert!(unpair(&project).is_err(), "not pairing");
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    #[test]
    fn pairing_again_or_stopping_after_the_branch_moved() {
        let project = repo("repair");
        for (key, value) in [("user.name", "t"), ("user.email", "t@t")] {
            git(&project, &["config", key, value]).unwrap();
        }
        let dir = add(&project, "try-me").unwrap();
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "b"]).unwrap();
        pair(&dir, false).unwrap();
        // The branch amended in its worktree: the paired commit is on no branch now, yet stopping goes.
        git(&dir, &["commit", "-q", "--amend", "--allow-empty", "-m", "b2"]).unwrap();
        assert_eq!(unpair(&project).unwrap(), "Pairing stopped: the project's checkout is back on main.");
        // A commit made while pairing: pairing again is refused, the commit kept.
        pair(&dir, false).unwrap();
        git(&project, &["commit", "-q", "--allow-empty", "-m", "tried"]).unwrap();
        let tried = git(&project, &["rev-parse", "HEAD"]).unwrap();
        assert!(pair(&dir, false).unwrap_err().contains("no branch"));
        assert_eq!(git(&project, &["rev-parse", "HEAD"]).unwrap(), tried);
        git(&project, &["branch", "tried"]).unwrap();
        pair(&dir, false).unwrap();
        assert_eq!(paired_from(&project).as_deref(), Some("main"));
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }
}
