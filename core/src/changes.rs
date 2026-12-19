//! An agent's changes for the core API: the files it created or changed, each with git's
//! word on it and its diff against the last commit (`changes`), and going back on one, a
//! whole file or one hunk of its diff (`revert`), and a hunk's revert undone (`unrevert`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::agent::Mark;

/// git in `repo`, as `repos::status` runs it (no optional locks, names as they are, nothing
/// the repo's config names run: `files::git_command`).
pub(crate) fn git(repo: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    run(crate::files::git_command(repo, &[&["--no-optional-locks", "-c", "core.quotePath=false"], args].concat()), input)
}

/// Refuses `file` when the repo's own config filters it (git-crypt…): going back on it would
/// either run that config's commands (a repo an agent made can name any) or, with them off,
/// write the file as git stores it (encrypted).
fn own_filter_free(repo: &Path, file: &str) -> Result<(), String> {
    let attr = git(repo, &["check-attr", "filter", "--", file], None)?;
    let driver = attr.trim_end().rsplit(": ").next().unwrap_or("");
    if crate::files::own_filters(repo).iter().any(|name| name == driver) {
        return Err("this repository runs it through its own git filter: go back on it with git yourself".into());
    }
    Ok(())
}

fn run(mut command: std::process::Command, input: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    command.stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
    command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("git: {e}"))?;
    let stdin = child.stdin.take();
    // Written from its own thread while the output is read: git may answer as it reads
    // (check-ignore --stdin), and a full pipe each way would wait forever.
    let (out, wrote) = std::thread::scope(|scope| {
        let writer = input.zip(stdin).map(|(text, mut stdin)| scope.spawn(move || stdin.write_all(text.as_bytes())));
        let out = child.wait_with_output();
        (out, writer.map(|w| w.join().unwrap_or_else(|_| Err(std::io::Error::other("the writer panicked")))))
    });
    let out = out.map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        if let Some(Err(e)) = wrote {
            return Err(format!("git: {e}"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// How much of a new file is shown as its diff.
const NEW_FILE_BYTES: u64 = 1 << 20;
/// How much new files' text one `changes` answer holds, all together (the rest: a note).
pub const NEW_FILES_BYTES: usize = 4 << 20;

/// One file of the agent's: `{path, mark, repo, status, diff}`. `status`: git's two letters
/// (`??` new, ` M` changed…; empty: as committed); `diff`: against the last commit, or for a
/// file git doesn't know (new, or created outside a repository) every line of its text added
/// (none for a binary file, a file git ignores, or a file changed outside a repository).
/// New files' text counts against `budget` (bytes left of NEW_FILES_BYTES): past it, none, and
/// `note` says why.
pub fn describe(path: &Path, mark: Mark, budget: &mut usize) -> Value {
    let created = mark == Mark::Created;
    let mark = if created { "created" } else { "changed" };
    let Some(repo) = crate::repos::repo_of(path) else {
        let (diff, note) = if created { added_within(path, budget) } else { (None, None) };
        return json!({ "path": path, "mark": mark, "repo": null, "status": null, "diff": diff, "note": note });
    };
    let file = path.strip_prefix(&repo).unwrap_or(path).to_string_lossy().into_owned();
    let status = git(&repo, &["status", "--porcelain=v1", "--", &file], None).ok().and_then(|s| s.lines().next().map(|l| l[..2.min(l.len())].to_owned())).unwrap_or_default();
    let mut diff = git(&repo, &["diff", "HEAD", "--", &file], None).ok().filter(|d| !d.is_empty());
    let mut note = None;
    // git diffs only what it knows: a new file is all added (one git ignores, a build's output
    // or a secret, isn't shown: status lists it as nothing)
    if diff.is_none() && status == "??" {
        (diff, note) = added_within(path, budget);
    }
    json!({ "path": path, "mark": mark, "repo": repo, "status": status, "diff": diff, "note": note })
}

/// A new file's diff (`added`) if `budget` still holds it (taken from it); else a note (only
/// that file left out: smaller ones after it still fit). A longer file's start, noted; one
/// that can't be read, noted as such.
fn added_within(path: &Path, budget: &mut usize) -> (Option<String>, Option<String>) {
    use std::os::unix::fs::OpenOptionsExt;
    let left_out = || Some(format!("Not shown: its text is more than is left of the {} MiB of new files' text shown at once.", NEW_FILES_BYTES >> 20));
    // (past what is left: not read at all; its diff is longer than the bytes it reads)
    let Ok(meta) = std::fs::symlink_metadata(path) else { return (None, None) };
    // (opened as read_text does: never through a link, never waiting on a FIFO)
    if meta.is_file() && std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).is_err() {
        return (None, Some("Not shown: it can't be read.".to_owned()));
    }
    if meta.is_file() && meta.len().min(NEW_FILE_BYTES) > *budget as u64 {
        return (None, left_out());
    }
    match added(path) {
        Some(diff) if diff.len() > *budget => (None, left_out()),
        diff => {
            *budget -= diff.as_ref().map_or(0, String::len);
            let long = diff.is_some() && meta.len() > NEW_FILE_BYTES;
            (diff, long.then(|| format!("Shown: its first {} MiB only.", NEW_FILE_BYTES >> 20)))
        }
    }
}

/// A new text file's diff: every line added (none: unreadable, binary or empty).
pub fn added(path: &Path) -> Option<String> {
    read_text(path).map(|text| new_file_diff(&text)).filter(|diff| !diff.is_empty())
}

/// A text file's first NEW_FILE_BYTES (none: unreadable, or binary: not UTF-8, or a NUL in
/// it). A regular file only: never what a link points at (an agent's link to ~/.ssh/… stays
/// unread), nor a FIFO or a device (never opened; opened without blocking and checked once
/// open, should it be swapped in between).
fn read_text(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut file).take(NEW_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    // (cut at the cap inside a character: up to it)
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()?
        }
        Err(_) => return None,
    };
    (!text.contains('\0')).then_some(text)
}

/// A new file's diff: every line of `text` added (empty: no lines, no hunk).
fn new_file_diff(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut diff = format!("@@ -0,0 +1,{} @@\n", text.lines().count());
    for line in text.lines() {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

/// A unified diff's hunks: each its `@@` line and its lines (with their `+`, `-` or ` `).
/// git's remarks ("\\ No newline at end of file") are left out.
pub fn hunks(diff: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            out.push((line.to_owned(), Vec::new()));
        } else if let Some((_, lines)) = out.last_mut()
            && (line.starts_with(' ') || line.starts_with('+') || line.starts_with('-'))
        {
            lines.push(line.to_owned());
        }
    }
    out
}

/// A whole repository's diff cut into its files: (path, that file's diff), in order.
pub fn by_file(diff: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in diff.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            out.push((String::new(), String::new()));
        }
        let Some((path, text)) = out.last_mut() else { continue };
        // The new name, or the old one for a file deleted (+++ /dev/null); git ends a name
        // with spaces in it with a tab. A change with no text lines (a binary file, a rename,
        // a mode) has only its "diff --git a/… b/…" line: the name after " b/".
        let name = line.strip_prefix("+++ b/").or_else(|| line.strip_prefix("--- a/").filter(|_| path.is_empty()));
        if let Some(name) = name.filter(|_| !text.contains("\n@@")) {
            *path = name.trim_end_matches(['\n', '\t']).to_owned();
        } else if let Some(names) = line.strip_prefix("diff --git a/").filter(|_| path.is_empty())
            && let Some((_, b)) = names.trim_end().rsplit_once(" b/")
        {
            *path = b.to_owned();
        }
        text.push_str(line);
    }
    out.retain(|(path, _)| !path.is_empty());
    out
}

/// Each line of a hunk (as `hunks` gives them) with its number in the file: the new file's
/// for a line kept or added, the old one's for a line taken out ("12", "was 12").
pub fn numbers(head: &str, lines: &[String]) -> Vec<String> {
    // "@@ -old,count +new,count @@"
    let start = |sign: char| {
        head.split_whitespace().find_map(|w| w.strip_prefix(sign)).and_then(|w| w.split(',').next()?.parse::<usize>().ok()).unwrap_or(1)
    };
    let (mut old, mut new) = (start('-'), start('+'));
    lines
        .iter()
        .map(|line| match line.chars().next() {
            Some('-') => {
                old += 1;
                format!("was {}", old - 1)
            }
            Some('+') => {
                new += 1;
                (new - 1).to_string()
            }
            _ => {
                old += 1;
                new += 1;
                (new - 1).to_string()
            }
        })
        .collect()
}

/// Hunk `n` (from 0) of `diff` as a patch of its own: the file's header, then that hunk.
fn hunk_patch(diff: &str, n: usize) -> Option<String> {
    let lines: Vec<&str> = diff.split_inclusive('\n').collect();
    let first = lines.iter().position(|l| l.starts_with("@@"))?;
    let starts: Vec<usize> = (first..lines.len()).filter(|&i| lines[i].starts_with("@@")).collect();
    let start = *starts.get(n)?;
    let end = starts.get(n + 1).copied().unwrap_or(lines.len());
    Some(lines[..first].concat() + &lines[start..end].concat())
}

/// A hunk's revert, kept for its Undo: the file, the patch taken out (as git made it, so its
/// header names that file only), and whether it came out of the index too.
struct Reverted {
    id: u64,
    path: PathBuf,
    repo: PathBuf,
    patch: String,
    staged: bool,
}

/// The latest hunk reverts, newest last (each offers Undo for a few seconds: a few are plenty).
static REVERTED: Mutex<Vec<Reverted>> = Mutex::new(Vec::new());
const REVERTS_KEPT: usize = 20;
/// A bigger hunk is reverted with no Undo (kept in memory until loomd restarts otherwise).
const UNDO_MAX: usize = 1 << 20;
static NEXT_REVERT: AtomicU64 = AtomicU64::new(1);

fn reverted() -> std::sync::MutexGuard<'static, Vec<Reverted>> {
    REVERTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Goes back on `path`'s changes since the last commit: all of them, or hunk `(n, shown)` of
/// its diff: the `n`th (from 0), only if it still reads `shown` (from its `@@` line, as
/// `describe` gave it: the file may have changed since). A file git doesn't know (new) is not
/// reverted here. A hunk's revert answers its number, for `unrevert`.
pub fn revert(path: &Path, hunk: Option<(usize, &str)>) -> Result<Option<u64>, String> {
    let repo = crate::repos::repo_of(path).ok_or("it isn't in a git repository")?;
    let file = path.strip_prefix(&repo).unwrap_or(path).to_string_lossy().into_owned();
    if git(&repo, &["ls-files", "--error-unmatch", "--", &file], None).is_err() {
        return Err("git doesn't know it yet (a new file): delete it instead".into());
    }
    own_filter_free(&repo, &file)?;
    match hunk {
        None => git(&repo, &["restore", "--staged", "--worktree", "--source=HEAD", "--", &file], None).map(|_| None),
        Some((n, shown)) => {
            // HEAD to the work tree, as `describe` showed it: undone in the work tree only
            let diff = git(&repo, &["diff", "HEAD", "--", &file], None)?;
            let patch = hunk_patch(&diff, n).ok_or("no such change (the file changed since?)")?;
            let now = &patch[patch.find("\n@@").map_or(0, |i| i + 1)..];
            // "\ No newline at end of file" is git's remark, not a line: a page may leave it out
            let lines = |t: &str| t.lines().filter(|l| !l.starts_with('\\')).map(str::to_owned).collect::<Vec<_>>();
            if lines(now) != lines(shown) {
                return Err("the file changed since it was shown: refresh, then undo again".into());
            }
            git(&repo, &["apply", "-R", "-"], Some(&patch))?;
            // staged too: out of the index as well, or the next commit would still have it
            // (not staged: the index never had it, and this does nothing)
            let staged = git(&repo, &["apply", "-R", "--cached", "-"], Some(&patch)).is_ok();
            if patch.len() > UNDO_MAX {
                return Ok(None);
            }
            let id = NEXT_REVERT.fetch_add(1, Ordering::Relaxed);
            let mut kept = reverted();
            kept.push(Reverted { id, path: path.to_owned(), repo, patch, staged });
            let over = kept.len().saturating_sub(REVERTS_KEPT);
            kept.drain(..over);
            Ok(Some(id))
        }
    }
}

/// Hunk revert `id` of `path` undone: the lines it took out put back, all of them or none
/// (git apply writes nothing unless every line around them still reads as it did; moved up
/// or down is fine). Into the index too if they came out of it. Once only.
pub fn unrevert(path: &Path, id: u64) -> Result<(), String> {
    // Taken out first (once only), and the lock not held while git runs.
    let undo = {
        let mut kept = reverted();
        let at = kept.iter().position(|r| r.id == id && r.path == path).ok_or("nothing to undo: undone already, or loomd restarted since")?;
        kept.remove(at)
    };
    // The patch's names are from the repo the revert ran in: in another (its .git moved
    // since), they would name other files.
    if crate::repos::repo_of(path).as_deref() != Some(undo.repo.as_path()) {
        return Err("its git repository isn't the same as when it was reverted".into());
    }
    if git(&undo.repo, &["apply", "-"], Some(&undo.patch)).is_err() {
        reverted().push(undo);
        return Err("the lines around it changed since".to_owned());
    }
    // (staged before: back in the index as well; one changed there since keeps it as it is)
    if undo.staged {
        let _ = git(&undo.repo, &["apply", "--cached", "-"], Some(&undo.patch));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_repository_diff_cuts_into_files_with_their_line_numbers() {
        let diff = "diff --git a/a.rs b/a.rs\nindex 1..2 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -3,3 +3,3 @@ fn x\n keep\n-old\n+new\n keep\ndiff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let files = by_file(diff);
        assert_eq!(files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["a.rs", "gone.rs"]);
        assert!(files[0].1.ends_with(" keep\n") && !files[0].1.contains("gone"));
        let (head, lines) = hunks(&files[0].1).remove(0);
        assert_eq!(numbers(&head, &lines), ["3", "was 4", "4", "5"]);
        // a name with a space (git ends it with a tab); a binary file, no text lines
        let diff = "diff --git a/my notes.md b/my notes.md\n--- a/my notes.md\t\n+++ b/my notes.md\t\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n";
        let files = by_file(diff);
        assert_eq!(files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["my notes.md", "logo.png"]);
    }

    #[test]
    fn a_reverted_hunk_comes_back_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("loom-unrevert-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success(), "{args:?}");
        run(&["init", "-q"]);
        let file = dir.join("a.txt");
        let before: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&file, &before).unwrap();
        run(&["add", "a.txt"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "1"]);
        let edited = before.replace("line 2\n", "two\n").replace("line 28\n", "twenty-eight\n");
        std::fs::write(&file, &edited).unwrap();
        let hunk = |n: usize| {
            let mut budget = NEW_FILES_BYTES;
            let parts = hunks(describe(&file, Mark::Changed, &mut budget)["diff"].as_str().unwrap());
            std::iter::once(parts[n].0.clone()).chain(parts[n].1.clone()).collect::<Vec<_>>().join("\n")
        };
        // back as it was, lines added above it since or not; once only (not the first hunk:
        // git holds one from line 1 to the file's start)
        let id = revert(&file, Some((1, &hunk(1)))).unwrap().unwrap();
        std::fs::write(&file, format!("new top\n{}", std::fs::read_to_string(&file).unwrap())).unwrap();
        unrevert(&file, id).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("new top\n{edited}"));
        assert!(unrevert(&file, id).is_err(), "undone already");
        // the lines around it changed since: refused, and the file left exactly as it is
        let id = revert(&file, Some((1, &hunk(1)))).unwrap().unwrap();
        let changed = std::fs::read_to_string(&file).unwrap().replace("line 27\n", "mine\n");
        std::fs::write(&file, &changed).unwrap();
        let why = unrevert(&file, id).unwrap_err();
        assert!(why.contains("changed since"), "{why}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), changed, "nothing written");
        assert!(unrevert(&dir.join("other.txt"), id).is_err(), "only the file it was reverted in");
        // a whole file's revert has no undo
        assert_eq!(revert(&file, None).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_the_repo_filters_itself_is_not_gone_back_on() {
        let dir = std::env::temp_dir().join(format!("loom-changes-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success(), "{args:?}");
        run(&["init", "-q"]);
        std::fs::write(dir.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        run(&["add", "."]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "1"]);
        // set after the commit: only what loom runs could trip it
        let ran = dir.join("ran");
        let payload = format!("touch {}; cat", ran.display());
        run(&["config", "filter.x.clean", &payload]);
        run(&["config", "filter.x.smudge", &payload]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let file = dir.join("a.txt");
        assert!(revert(&file, None).unwrap_err().contains("its own git filter"));
        assert!(revert(&file, Some((0, "@@ -1 +1 @@\n-one\n+two"))).is_err());
        assert!(!ran.exists(), "the repo's filter ran");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hunk_goes_back_alone_and_a_whole_file_too() {
        let dir = std::env::temp_dir().join(format!("loom-changes-{}", crate::rt::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success(), "{args:?}");
        run(&["init", "-q"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "0"]);
        let file = dir.join("a.txt");
        let before: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&file, &before).unwrap();
        run(&["add", "a.txt"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "1"]);
        // two changes far apart: two hunks
        std::fs::write(&file, before.replace("line 2\n", "two\n").replace("line 28\n", "twenty-eight\n")).unwrap();
        let mut budget = NEW_FILES_BYTES;
        let described = describe(&file, Mark::Changed, &mut budget);
        assert_eq!(described["status"], " M");
        assert_eq!(described["diff"].as_str().unwrap().matches("\n@@").count(), 2);
        let second = &described["diff"].as_str().unwrap()[described["diff"].as_str().unwrap().rfind("\n@@").unwrap() + 1..];
        // the hunks as a window shows them: the second one's text is what revert checks
        let parts = hunks(described["diff"].as_str().unwrap());
        assert_eq!(parts.len(), 2);
        assert_eq!(std::iter::once(parts[1].0.clone()).chain(parts[1].1.clone()).collect::<Vec<_>>().join("\n"), second.trim_end());
        assert!(revert(&file, Some((0, second))).is_err(), "not the hunk shown there");
        revert(&file, Some((1, second))).unwrap();
        let now = std::fs::read_to_string(&file).unwrap();
        assert!(now.contains("two\n") && now.contains("line 28\n"), "{now}");
        // a staged change undone goes from the index too
        run(&["add", "a.txt"]);
        let staged = describe(&file, Mark::Changed, &mut budget);
        let first = &staged["diff"].as_str().unwrap()[staged["diff"].as_str().unwrap().find("\n@@").unwrap() + 1..];
        revert(&file, Some((0, first))).unwrap();
        let index = Command::new("git").arg("-C").arg(&dir).args(["show", ":a.txt"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&index.stdout), before, "nothing of it left staged");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        std::fs::write(&file, before.replace("line 2\n", "two\n")).unwrap();
        revert(&file, None).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert!(revert(&file, Some((0, second))).is_err(), "nothing left to revert");
        std::fs::write(dir.join("new.txt"), "x").unwrap();
        assert!(revert(&dir.join("new.txt"), None).is_err(), "a new file isn't reverted");
        // a new file's text is its diff, every line added; a binary one has none
        std::fs::write(dir.join("new.txt"), "x\ny\n").unwrap();
        let new = describe(&dir.join("new.txt"), Mark::Created, &mut budget);
        assert_eq!((new["status"].as_str(), new["diff"].as_str()), (Some("??"), Some("@@ -0,0 +1,2 @@\n+x\n+y\n")));
        assert_eq!(loom_proto::diff::counts(&loom_proto::diff::parse_unified(new["diff"].as_str().unwrap())), (2, 0));
        std::fs::write(dir.join("logo.bin"), b"a\0b").unwrap();
        assert!(describe(&dir.join("logo.bin"), Mark::Created, &mut budget)["diff"].is_null());
        std::fs::write(dir.join("empty.txt"), "").unwrap();
        assert!(describe(&dir.join("empty.txt"), Mark::Created, &mut budget)["diff"].is_null());
        // one git ignores: not shown
        std::fs::write(dir.join(".gitignore"), "secret.env\n").unwrap();
        std::fs::write(dir.join("secret.env"), "KEY=1\n").unwrap();
        assert!(describe(&dir.join("secret.env"), Mark::Created, &mut budget)["diff"].is_null());
        // past the answer's budget: that file not shown, and a note; a smaller one still is
        let mut small = 30;
        std::fs::write(dir.join("big.txt"), "x".repeat(30)).unwrap();
        let cut = describe(&dir.join("big.txt"), Mark::Created, &mut small);
        assert!(cut["diff"].is_null() && cut["note"].as_str().unwrap().contains("is left of"), "{cut}");
        assert_eq!(small, 30, "the budget kept for the files after it");
        // budget used up: left out unread; one that can't be read says so instead
        std::fs::write(dir.join("locked.txt"), "x").unwrap();
        std::fs::set_permissions(dir.join("locked.txt"), std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        let mut none = 0;
        assert!(describe(&dir.join("new.txt"), Mark::Created, &mut none)["note"].as_str().unwrap().contains("is left of"));
        // (root reads it all the same: GitHub's build runs the tests as root)
        if std::fs::File::open(dir.join("locked.txt")).is_err() {
            for mut left in [0, NEW_FILES_BYTES] {
                assert_eq!(describe(&dir.join("locked.txt"), Mark::Created, &mut left)["note"], "Not shown: it can't be read.");
            }
        }
        assert!(describe(&dir.join("new.txt"), Mark::Created, &mut small)["diff"].is_string());
        assert_eq!(small, 30 - "@@ -0,0 +1,2 @@\n+x\n+y\n".len());
        // a link (to a secret elsewhere) or a FIFO: never read
        let secret = std::env::temp_dir().join(format!("loom-changes-secret-{}", std::process::id()));
        std::fs::write(&secret, "KEY=1\n").unwrap();
        std::os::unix::fs::symlink(&secret, dir.join("link.txt")).unwrap();
        assert!(describe(&dir.join("link.txt"), Mark::Created, &mut budget)["diff"].is_null());
        assert_eq!(added(&dir.join("link.txt")), None);
        let fifo = std::ffi::CString::new(dir.join("pipe").to_string_lossy().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(added(&dir.join("pipe")), None, "not waited on");
        let _ = std::fs::remove_file(&secret);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
