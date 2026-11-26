//! Files and folders as the editor and the vault use them: git asked about a repo, names that
//! never clash, folders copied whole, the vault's own trash.

use std::path::{Path, PathBuf};

/// Runs git in `repo`: its output, or what it said went wrong.
pub fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git").arg("-C").arg(repo).args(args).output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// `wanted`, or "name (2).ext", "name (3).ext"… if it is taken.
pub fn free_name(wanted: &Path) -> PathBuf {
    if !wanted.exists() {
        return wanted.to_owned();
    }
    let stem = wanted.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = wanted.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..1000).map(|n| wanted.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or_else(|| wanted.to_owned())
}

/// Writes `bytes` to a new file in `dir` (made if missing) named `name`, or "name (2).ext"…
/// if taken: never over a file, never through a link left in the folder (O_EXCL), and not
/// into a folder that is itself a link. Its path.
pub fn save_new(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the folder is a link"));
    }
    let wanted = dir.join(name);
    let stem = wanted.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = wanted.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 1..1000 {
        let path = if n == 1 { wanted.clone() } else { dir.join(format!("{stem} ({n}){ext}")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            // A write that fails (a full disk) leaves no half file behind.
            Ok(mut file) => {
                return file.write_all(bytes).map(|()| path.clone()).inspect_err(|_| {
                    let _ = std::fs::remove_file(&path);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "999 files of that name already"))
}

/// A file, or a folder with all it holds. A symlink is copied as a link, never followed: a
/// link back up the tree (`loop -> ..`) or to the home folder must not copy without end.
pub fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// The files and folders git ignores in `project` (none if it is no repository).
pub fn ignored_in(project: &Path) -> std::collections::HashSet<PathBuf> {
    let Ok(out) = std::process::Command::new("git").arg("-C").arg(project).args(["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]).output() else {
        return Default::default();
    };
    if !out.status.success() {
        return Default::default();
    }
    String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).map(|p| project.join(p.trim_end_matches('/'))).collect()
}

/// A commit's refs as badges: (name, kind) with kind head / branch / remote / tag.
pub fn ref_badges(refs: &str, remotes: &[String]) -> Vec<(String, &'static str)> {
    let mut badges = Vec::new();
    for part in refs.split(", ").map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(branch) = part.strip_prefix("HEAD -> ") {
            badges.push(("HEAD".to_owned(), "head"));
            badges.push((branch.to_owned(), "branch"));
        } else if part == "HEAD" {
            badges.push(("HEAD (detached)".to_owned(), "head"));
        } else if let Some(tag) = part.strip_prefix("tag: ") {
            badges.push((tag.to_owned(), "tag"));
        } else if remotes.iter().any(|r| part.starts_with(&format!("{r}/"))) {
            badges.push((part.to_owned(), "remote"));
        } else {
            badges.push((part.to_owned(), "branch"));
        }
    }
    badges
}

/// Moves a file of the vault into its `.trash/` (where Obsidian puts what it deletes), under a
/// name not taken there.
pub fn to_trash(vault: &Path, file: &Path) -> std::io::Result<PathBuf> {
    let trash = vault.join(".trash");
    std::fs::create_dir_all(&trash)?;
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let extension = file.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let place = (1..).map(|i| trash.join(if i == 1 { format!("{stem}{extension}") } else { format!("{stem} ({i}){extension}") })).find(|p| !p.exists()).unwrap_or_default();
    std::fs::rename(file, &place)?;
    Ok(place)
}

/// `file` (or a folder) moved to the desktop's trash in `trash` (`<data>/Trash`, the
/// freedesktop.org layout file managers restore from): its files under a name not taken,
/// and a .trashinfo saying where it was and when. Only on the same disk (a rename).
pub fn to_desktop_trash(trash: &Path, file: &Path) -> std::io::Result<PathBuf> {
    let (files, info) = (trash.join("files"), trash.join("info"));
    std::fs::create_dir_all(&files)?;
    std::fs::create_dir_all(&info)?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| std::io::Error::other("no name"))?;
    let free = (1..).map(|i| if i == 1 { name.clone() } else { format!("{name}.{i}") }).find(|n| !files.join(n).exists() && !info.join(format!("{n}.trashinfo")).exists()).unwrap_or(name);
    let absolute = std::path::absolute(file)?;
    // Path= is percent-encoded but for unreserved characters and '/'.
    let encoded: String = absolute.to_string_lossy().bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let now = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
    std::fs::write(info.join(format!("{free}.trashinfo")), format!("[Trash Info]\nPath={encoded}\nDeletionDate={now}\n"))?;
    if let Err(err) = std::fs::rename(file, files.join(&free)) {
        let _ = std::fs::remove_file(info.join(format!("{free}.trashinfo")));
        return Err(err);
    }
    Ok(files.join(free))
}

/// Each changed file's git status in `repo` (absolute path to its first status letter:
/// 'M' changed, 'A' added or new, 'D' deleted, 'R' renamed, 'U' in conflict).
pub fn git_status(repo: &Path) -> std::collections::HashMap<PathBuf, char> {
    let Ok(out) = git(repo, &["status", "--porcelain", "-z", "--untracked-files=all"]) else { return Default::default() };
    let root = git(repo, &["rev-parse", "--show-toplevel"]).map(|r| PathBuf::from(r.trim())).unwrap_or_else(|_| repo.to_owned());
    let mut out_map = std::collections::HashMap::new();
    let mut parts = out.split('\0');
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (code, path) = (&entry[..2], &entry[3..]);
        let letter = match code {
            "??" => 'A',
            c if c.contains('U') => 'U',
            c => c.chars().find(|ch| *ch != ' ').unwrap_or('M'),
        };
        if code.starts_with('R') {
            parts.next(); // the old name follows a rename
        }
        out_map.insert(root.join(path), letter);
    }
    out_map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_goes_to_the_desktop_trash_with_where_it_was() {
        let base = std::env::temp_dir().join(format!("loom-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("proj")).unwrap();
        std::fs::write(base.join("proj/a b.txt"), "x").unwrap();
        let trash = base.join("Trash");
        let put = to_desktop_trash(&trash, &base.join("proj/a b.txt")).unwrap();
        assert!(!base.join("proj/a b.txt").exists());
        assert_eq!(std::fs::read_to_string(&put).unwrap(), "x");
        let info = std::fs::read_to_string(trash.join("info/a b.txt.trashinfo")).unwrap();
        assert!(info.contains("/proj/a%20b.txt") && info.contains("DeletionDate="), "{info}");
        // A second one of that name is kept beside the first.
        std::fs::write(base.join("proj/a b.txt"), "y").unwrap();
        assert_eq!(to_desktop_trash(&trash, &base.join("proj/a b.txt")).unwrap(), trash.join("files/a b.txt.2"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn git_status_names_each_changed_file() {
        let base = std::env::temp_dir().join(format!("loom-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let run = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&base).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        run(&["init", "-q"]);
        std::fs::write(base.join("kept.txt"), "1").unwrap();
        std::fs::write(base.join("gone.txt"), "1").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "first"]);
        std::fs::write(base.join("kept.txt"), "2").unwrap();
        std::fs::remove_file(base.join("gone.txt")).unwrap();
        std::fs::write(base.join("new.txt"), "1").unwrap();
        let status = git_status(&base);
        let root = std::fs::canonicalize(&base).unwrap();
        let of = |n: &str| status.get(&root.join(n)).or(status.get(&base.join(n))).copied();
        assert_eq!((of("kept.txt"), of("gone.txt"), of("new.txt")), (Some('M'), Some('D'), Some('A')));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refs_read_as_badges() {
        let remotes = vec!["origin".to_owned()];
        assert_eq!(
            ref_badges("HEAD -> main, origin/main, tag: v1.0, feature/x", &remotes),
            vec![
                ("HEAD".to_owned(), "head"),
                ("main".to_owned(), "branch"),
                ("origin/main".to_owned(), "remote"),
                ("v1.0".to_owned(), "tag"),
                ("feature/x".to_owned(), "branch"),
            ]
        );
    }

    #[test]
    fn a_dropped_folder_is_copied_whole_and_names_never_clash() {
        let base = std::env::temp_dir().join(format!("loom-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("src/inner")).unwrap();
        std::fs::write(base.join("src/a.txt"), "a").unwrap();
        std::fs::write(base.join("src/inner/b.txt"), "b").unwrap();
        std::fs::create_dir_all(base.join("into")).unwrap();
        copy_all(&base.join("src"), &free_name(&base.join("into/src"))).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("into/src/inner/b.txt")).unwrap(), "b");
        // Again: a second copy beside the first, not over it.
        let second = free_name(&base.join("into/src"));
        assert_eq!(second, base.join("into/src (2)"));
        std::fs::write(base.join("into/note.md"), "x").unwrap();
        assert_eq!(free_name(&base.join("into/note.md")), base.join("into/note (2).md"));
        // A link back up the tree is copied as a link, not followed.
        std::os::unix::fs::symlink("..", base.join("src/loop")).unwrap();
        let third = free_name(&base.join("into/src"));
        copy_all(&base.join("src"), &third).unwrap();
        assert_eq!(std::fs::read_link(third.join("loop")).unwrap(), Path::new(".."));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_saved_file_never_follows_a_link_or_overwrites() {
        let base = std::env::temp_dir().join(format!("loom-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let outside = base.join("outside.txt");
        std::os::unix::fs::symlink(&outside, base.join("photo.jpg")).unwrap();
        let saved = save_new(&base, "photo.jpg", b"new").unwrap();
        assert_eq!(saved, base.join("photo (2).jpg"));
        assert!(!outside.exists());
        assert_eq!(save_new(&base, "photo.jpg", b"again").unwrap(), base.join("photo (3).jpg"));
        assert_eq!(std::fs::read(&saved).unwrap(), b"new");
        // Nor into a folder that is a link.
        std::os::unix::fs::symlink(&base, base.join("linked")).unwrap();
        assert!(save_new(&base.join("linked"), "x", b"x").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
