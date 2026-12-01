//! The Notes add-on's vault: a folder Obsidian can open, which loom keeps notes in.
//!
//! Set up the first time it is chosen (`prepare`): what Obsidian needs (`.obsidian/`), loom's
//! own folder (`.loom/`), the default topic files (`Topics/`), and git (each change loom makes
//! is a commit). The user's own files are never touched.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What a chosen folder is, for the settings to say before anything is written there.
#[derive(Debug, PartialEq, Eq)]
pub enum Folder {
    Missing,
    Empty,
    /// An Obsidian vault (it has `.obsidian/`), with this many notes.
    Vault(usize),
    /// Some other folder, with this many Markdown files.
    Other(usize),
}

/// Counting stops here: a number past it says nothing more.
const COUNT_UP_TO: usize = 10_000;

/// Where the topic files live, in the vault (visible: Obsidian edits them too).
pub const TOPICS: &str = "Topics";

/// loom's own folder in the vault (hidden from Obsidian's file list).
pub const OWN: &str = ".loom";

/// Every note of the vault: (path in it, title, last change in Unix seconds), newest first.
/// The note a sync tool's conflict copy is of (its path in the vault), if `path` is one:
/// Syncthing's `Note.sync-conflict-20261031-021500-ABCDEFG.md`; Dropbox's, Nextcloud's,
/// ownCloud's and the like `Note (… conflicted copy …).md`.
pub fn conflict_of(path: &str) -> Option<String> {
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    };
    let (stem, extension) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    // ASCII lowercase: the same byte offsets as the name.
    let lower = stem.to_ascii_lowercase();
    if let Some(i) = lower.find(".sync-conflict-") {
        return Some(format!("{dir}{}{extension}", &stem[..i]));
    }
    if lower.ends_with(')')
        && let Some(i) = lower.rfind(" (")
        && lower[i..].contains("conflicted copy")
        && i > 0
    {
        return Some(format!("{dir}{}{extension}", &stem[..i]));
    }
    None
}

/// Whether a note holds a merge left undone: git's (or a sync tool's) `<<<<<<<` and
/// `>>>>>>>` lines.
pub fn has_conflict_marks(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("<<<<<<< ") || l == "<<<<<<<") && text.lines().any(|l| l.starts_with(">>>>>>> ") || l == ">>>>>>>")
}

/// The vault's conflict copies: (the copy, the note it is of), paths in the vault.
pub fn conflicts(vault: &Path) -> Vec<(String, String)> {
    all_notes(vault).into_iter().filter_map(|(path, _, _)| conflict_of(&path).map(|of| (path, of))).collect()
}

pub fn all_notes(vault: &Path) -> Vec<(String, String, u64)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String, u64)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            // A link is not followed (one to a folder above would never end).
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            // loom's and git's folders, and the topics' own descriptions, are not notes.
            if name.starts_with('.') || (dir == root && name == TOPICS) {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, out);
            } else if name.ends_with(".md") {
                let Ok(relative) = path.strip_prefix(root) else { continue };
                let when = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                let title = name.trim_end_matches(".md").to_owned();
                out.push((relative.to_string_lossy().into_owned(), title, when));
            }
        }
    }
    let mut out = Vec::new();
    walk(vault, vault, &mut out);
    out.sort_by_key(|o| std::cmp::Reverse(o.2));
    out
}

/// "3h ago", "2d ago" from Unix seconds.
pub fn ago(when: u64) -> String {
    crate::paths::ago(crate::state::now().saturating_sub(when))
}

pub fn inspect(path: &Path) -> Folder {
    let Ok(mut entries) = std::fs::read_dir(path) else { return Folder::Missing };
    if entries.next().is_none() {
        return Folder::Empty;
    }
    let notes = notes_in(path).len();
    if path.join(".obsidian").is_dir() { Folder::Vault(notes) } else { Folder::Other(notes) }
}

/// The Markdown files under `path` (hidden folders such as .obsidian, .git, .trash and
/// `.loom` left out), at most `COUNT_UP_TO`.
pub fn notes_in(path: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![path.to_owned()];
    while let Some(dir) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                todo.push(entry.path());
            } else if entry.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
                found.push(entry.path());
                if found.len() >= COUNT_UP_TO {
                    return found;
                }
            }
        }
    }
    found
}

/// The line the settings show under the chosen folder.
pub fn describe(folder: &Folder) -> String {
    let notes = |n: usize| match n {
        1 => "1 note".to_owned(),
        n if n >= COUNT_UP_TO => format!("{COUNT_UP_TO}+ notes"),
        n => format!("{n} notes"),
    };
    match folder {
        Folder::Missing => "This folder doesn't exist (any more).".to_owned(),
        Folder::Empty => "Empty: a new vault is made here.".to_owned(),
        Folder::Vault(n) => format!("An Obsidian vault with {}. loom adds its own files and keeps yours as they are.", notes(*n)),
        Folder::Other(n) => format!("A folder with {}. loom adds what Obsidian needs to open it as a vault.", notes(*n)),
    }
}

/// Where files for notes go (pictures, documents), as a path from the vault's root: the
/// folder Obsidian's "Default location for new attachments" names, else `Attachments`.
/// Obsidian's per-note choices ("same folder as the note", `./sub`) and anything leaving the
/// vault fall back to `Attachments` too: loom saves files without a note to put them by.
pub fn attachments(vault: &Path) -> String {
    let set = std::fs::read_to_string(vault.join(".obsidian/app.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["attachmentFolderPath"].as_str().map(str::to_owned))
        .unwrap_or_default();
    match set.trim() {
        // "Vault folder": the root itself
        "/" => String::new(),
        set if !set.starts_with("./")
            && !set.is_empty()
            && Path::new(set.trim_start_matches('/')).components().all(|c| matches!(c, std::path::Component::Normal(_))) =>
        {
            set.trim_matches('/').to_owned()
        }
        _ => "Attachments".to_owned(),
    }
}

/// The vault, when `cwd` is it (a Notes chat's agent works there).
pub fn of_chat(cwd: &Path) -> Option<PathBuf> {
    let vault = current()?;
    (crate::history::real(&vault) == crate::history::real(cwd)).then_some(vault)
}

/// Where files sent to a Notes chat wait (loom's own, hidden from Obsidian) until a note
/// links one (`adopt_links`); unlinked ones go after `STAGED_DAYS`.
pub const STAGED: &str = ".loom/files";
const STAGED_DAYS: u64 = 30;

/// `bytes` kept as a new file `name` among the waiting ones (never over one): its path from
/// the vault's root, for a note to link.
pub fn stage(vault: &Path, name: &str, bytes: &[u8]) -> std::io::Result<String> {
    let dir = vault.join(STAGED);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(STAGED_DAYS * 86_400);
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < old) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let saved = crate::files::save_new(&dir, name, bytes)?;
    Ok(format!("{STAGED}/{}", saved.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()))
}

/// The file a link target names when it must be brought in: a waiting one (`STAGED`), or one
/// named by an absolute path (`/…`, `~/…`, `file://…`) that exists.
fn to_adopt(vault: &Path, target: &str) -> Option<PathBuf> {
    let path = if target.starts_with(STAGED) {
        vault.join(target)
    } else if let Some(rest) = target.strip_prefix("file://") {
        PathBuf::from(rest)
    } else if target.starts_with('/') || target.starts_with("~/") {
        crate::state::expand(Path::new(target))
    } else {
        return None;
    };
    // Nothing from a hidden folder (~/.ssh, ~/.config…): a vault may sync where others read.
    let hidden = !target.starts_with(STAGED) && path.strip_prefix(vault).unwrap_or(&path).components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    (path.is_file() && !hidden).then_some(path)
}

/// Whether a link target names a file by an absolute path that cannot be brought in.
pub fn absolute_target(vault: &Path, target: &str) -> bool {
    let b = target.as_bytes();
    let absolute = target.starts_with('/') || target.starts_with('~') || target.starts_with("file:") || target.starts_with('\\') || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'));
    absolute && to_adopt(vault, target).is_none()
}

/// The link targets of `text`: `[[…]]`, `![[…]]` and `[…](…)`.
pub fn link_targets(text: &str) -> Vec<String> {
    let markdown = text.split("](").skip(1).filter_map(|rest| rest.split(')').next()).map(|t| t.trim().trim_start_matches('<').trim_end_matches('>').to_owned());
    crate::notes::wikilinks(text).into_iter().chain(markdown).collect()
}

/// `text` (a note's) with each link to a file outside the notes brought into the vault's
/// attachments folder (`attachments`) and linked from the vault's root: a waiting file is
/// moved there, a file elsewhere on the device copied (the user's own stays). A file already
/// in the vault is only linked from the root. Links that need nothing stay as they are.
/// shortcut: the files brought in are not committed with the note, add them once a vault's
/// history should hold attachments too.
pub fn adopt_links(vault: &Path, text: &str) -> String {
    let root = crate::history::real(vault);
    let mut text = text.to_owned();
    let mut seen = std::collections::HashSet::new();
    for target in link_targets(&text.clone()) {
        if !seen.insert(target.clone()) {
            continue;
        }
        let Some(source) = to_adopt(vault, &target) else { continue };
        let real = crate::history::real(&source);
        let staged = real.starts_with(root.join(STAGED));
        let new = match real.strip_prefix(&root) {
            Ok(inside) if !staged => inside.to_string_lossy().into_owned(),
            _ => {
                let folder = attachments(vault);
                let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let Ok(bytes) = std::fs::read(&source) else { continue };
                let Ok(saved) = crate::files::save_new(&vault.join(&folder), &name, &bytes) else { continue };
                if staged {
                    let _ = std::fs::remove_file(&source);
                }
                let name = saved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if folder.is_empty() { name } else { format!("{folder}/{name}") }
            }
        };
        let wrapped = if new.contains(' ') { format!("<{new}>") } else { new.clone() };
        text = text.replace(&format!("[[{target}"), &format!("[[{new}")).replace(&format!("](<{target}>"), &format!("]({wrapped}")).replace(&format!("]({target}"), &format!("]({wrapped}"));
    }
    text
}

/// The vault of the settings, when Notes is on and one is chosen.
pub fn current() -> Option<PathBuf> {
    let s = crate::settings::get();
    (s.notes_enabled && !s.notes_vault.trim().is_empty()).then(|| crate::state::expand(Path::new(s.notes_vault.trim())))
}

/// Sets the vault up where something is missing: `.obsidian/`, `.loom/`, the default topics
/// (once: topics the user deleted stay deleted), and git. Never over the user's files.
pub fn prepare(path: &Path) -> Result<(), String> {
    if let Some(why) = unsuitable(path) {
        return Err(why);
    }
    let fail = |what: &str, err: std::io::Error| format!("{what}: {err}");
    std::fs::create_dir_all(path).map_err(|e| fail("the vault folder", e))?;
    let obsidian = path.join(".obsidian");
    if !obsidian.exists() {
        std::fs::create_dir_all(&obsidian).map_err(|e| fail(".obsidian", e))?;
        std::fs::write(obsidian.join("app.json"), "{}\n").map_err(|e| fail(".obsidian/app.json", e))?;
    }
    let own = path.join(OWN);
    if !own.exists() {
        std::fs::create_dir_all(&own).map_err(|e| fail(OWN, e))?;
        crate::topics::write_defaults(path).map_err(|e| fail("the topics", e))?;
        std::fs::write(own.join("vault.json"), "{ \"version\": 2 }\n").map_err(|e| fail(".loom/vault.json", e))?;
    }
    forget_old_model_lines(path);
    // Every change loom makes becomes a commit; a vault in no repository gets one. A vault
    // inside another one (a notes folder synced with the rest of a repository) uses it: a
    // repository nested in it would stop it syncing, and loom's commits name only the notes
    // it wrote. Only loom's own files go in: the user's notes are theirs to add (or not).
    if !in_repository(path) {
        let ignore = path.join(".gitignore");
        if !ignore.exists() {
            // What Obsidian rewrites as the window changes: not worth a commit each time.
            let _ = std::fs::write(&ignore, ".obsidian/workspace*.json\n.trash/\n");
        }
        let git = |args: &[&str]| Command::new("git").arg("-C").arg(path).args(args).output().is_ok_and(|o| o.status.success());
        if git(&["init", "-q"]) {
            // Without a git identity the commit fails; the vault still works, uncommitted.
            let own: Vec<&str> = [".gitignore", TOPICS, ".obsidian/app.json"].into_iter().filter(|f| path.join(f).exists()).collect();
            let _ = git(&[&["add", "--"][..], &own].concat()) && git(&[&["commit", "-q", "-m", "loom: the vault is set up", "--"][..], &own].concat());
        }
    }
    Ok(())
}

/// Whether `path` is in a git repository (its top, or somewhere inside one).
fn in_repository(path: &Path) -> bool {
    Command::new("git").arg("-C").arg(path).args(["rev-parse", "--is-inside-work-tree"]).output().is_ok_and(|o| o.status.success())
}

/// Topics made before 0.3.0 said `model: haiku` (the default then): taken out once, so the
/// model chosen in Settings applies. A topic set to another model keeps it.
fn forget_old_model_lines(path: &Path) {
    let marker = path.join(OWN).join("vault.json");
    if std::fs::read_to_string(&marker).is_ok_and(|t| t.contains("\"version\": 2")) {
        return;
    }
    for entry in std::fs::read_dir(path.join(TOPICS)).into_iter().flatten().flatten() {
        let file = entry.path();
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        if text.lines().any(|l| l.trim() == "model: haiku") {
            let kept: Vec<&str> = text.split_inclusive('\n').filter(|l| l.trim() != "model: haiku").collect();
            let _ = std::fs::write(&file, kept.concat());
        }
    }
    let _ = std::fs::write(&marker, "{ \"version\": 2 }\n");
}

/// Why `path` can't be a vault (None: it can): the home folder itself, or a system folder.
pub fn unsuitable(path: &Path) -> Option<String> {
    let home = crate::paths::home();
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if path == home || path == Path::new("/") || home.starts_with(&path) {
        return Some("Your home folder can't be the vault: choose or make a folder inside it.".to_owned());
    }
    if !path.starts_with(&home) && ["/usr", "/etc", "/bin", "/sbin", "/lib", "/boot", "/proc", "/sys", "/dev", "/var", "/opt"].iter().any(|s| path.starts_with(s)) {
        return Some("A system folder can't be the vault.".to_owned());
    }
    None
}

/// A note's frontmatter (`key: value`, `key: [a, b]`, or `key:` with `- item` lines), and the
/// text after it. Enough for loom's own keys and Obsidian's properties; not a YAML parser.
pub fn frontmatter(text: &str) -> (Vec<(String, Value)>, &str) {
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else { return (Vec::new(), text) };
    let Some(end) = rest.find("\n---").map(|i| i + 1) else { return (Vec::new(), text) };
    let (front, after) = rest.split_at(end);
    let body = after.trim_start_matches('-').trim_start_matches(['\r', '\n']);
    let mut keys: Vec<(String, Value)> = Vec::new();
    for line in front.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some((_, Value::List(items))) = keys.last_mut() {
                items.push(unquote(item));
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let value = value.trim();
        let parsed = if value.is_empty() {
            Value::List(Vec::new())
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            Value::List(inner.split(',').map(unquote).filter(|i| !i.is_empty()).collect())
        } else {
            Value::Text(unquote(value))
        };
        keys.push((key.trim().to_owned(), parsed));
    }
    (keys, body)
}

/// `text` with its frontmatter's lines changed by `edit` (a frontmatter made when there is
/// none). Windows line ends and an empty frontmatter ("---\n---\n") are kept as they are.
pub fn edit_frontmatter(text: &str, edit: impl FnOnce(&mut Vec<String>)) -> String {
    let crlf = text.contains("\r\n");
    let text = text.replace("\r\n", "\n");
    let split = text.strip_prefix("---\n").and_then(|rest| {
        if rest.starts_with("---\n") || rest == "---" {
            Some(("", rest))
        } else {
            rest.find("\n---").map(|end| (&rest[..end], &rest[end + 1..]))
        }
    });
    let (mut lines, after) = match split {
        Some((front, after)) => (front.lines().map(str::to_owned).collect::<Vec<_>>(), after.to_owned()),
        None => (Vec::new(), format!("---\n{text}")),
    };
    edit(&mut lines);
    let front = if lines.is_empty() { String::new() } else { format!("{}\n", lines.join("\n")) };
    let out = format!("---\n{front}{after}");
    if crlf { out.replace('\n', "\r\n") } else { out }
}

fn unquote(text: &str) -> String {
    text.trim().trim_matches(|c| c == '"' || c == '\'').to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    List(Vec<String>),
}

impl Value {
    pub fn text(&self) -> String {
        match self {
            Value::Text(text) => text.clone(),
            Value::List(items) => items.join(", "),
        }
    }

    pub fn items(&self) -> Vec<String> {
        match self {
            Value::Text(text) => text.split(',').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect(),
            Value::List(items) => items.clone(),
        }
    }
}

/// The value of `key` in parsed frontmatter.
pub fn get<'a>(keys: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    keys.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("loom-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn folders_are_told_apart() {
        let root = scratch("kinds");
        assert_eq!(inspect(&root), Folder::Missing);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(inspect(&root), Folder::Empty);
        std::fs::create_dir_all(root.join("Work/.hidden")).unwrap();
        std::fs::write(root.join("Work/a.md"), "").unwrap();
        std::fs::write(root.join("Work/.hidden/b.md"), "").unwrap();
        std::fs::write(root.join("c.txt"), "").unwrap();
        assert_eq!(inspect(&root), Folder::Other(1));
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        assert_eq!(inspect(&root), Folder::Vault(1));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_vault_inside_another_repository_uses_it() {
        let root = scratch("nested");
        let vault = root.join("Notes");
        std::fs::create_dir_all(&root).unwrap();
        assert!(Command::new("git").arg("-C").arg(&root).args(["init", "-q"]).status().unwrap().success());
        prepare(&vault).unwrap();
        assert!(!vault.join(".git").exists());
        // A vault in no repository gets one.
        let alone = scratch("alone");
        prepare(&alone).unwrap();
        assert!(alone.join(".git").exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&alone);
    }

    #[test]
    fn old_default_model_lines_go_once() {
        let vault = scratch("models");
        std::fs::create_dir_all(vault.join(TOPICS)).unwrap();
        std::fs::create_dir_all(vault.join(OWN)).unwrap();
        std::fs::write(vault.join(OWN).join("vault.json"), "{ \"version\": 1 }\n").unwrap();
        std::fs::write(vault.join(TOPICS).join("Work.md"), "---\napply: auto\nmodel: haiku\nenabled: true\n---\nBody\n").unwrap();
        std::fs::write(vault.join(TOPICS).join("Code.md"), "---\nmodel: sonnet\n---\n").unwrap();
        forget_old_model_lines(&vault);
        assert_eq!(std::fs::read_to_string(vault.join(TOPICS).join("Work.md")).unwrap(), "---\napply: auto\nenabled: true\n---\nBody\n");
        assert!(std::fs::read_to_string(vault.join(TOPICS).join("Code.md")).unwrap().contains("model: sonnet"));
        // Once: a haiku chosen afterwards stays.
        std::fs::write(vault.join(TOPICS).join("Work.md"), "---\nmodel: haiku\n---\n").unwrap();
        forget_old_model_lines(&vault);
        assert!(std::fs::read_to_string(vault.join(TOPICS).join("Work.md")).unwrap().contains("model: haiku"));
        let _ = std::fs::remove_dir_all(&vault);
    }

    #[test]
    fn conflict_copies_are_told() {
        assert_eq!(conflict_of("Work/Plan.sync-conflict-20261031-021500-ABCDEFG.md").as_deref(), Some("Work/Plan.md"));
        assert_eq!(conflict_of("Plan (Alex's conflicted copy 2026-10-31).md").as_deref(), Some("Plan.md"));
        assert_eq!(conflict_of("Finances/2026-10 (conflicted copy 2026-10-31 021500).md").as_deref(), Some("Finances/2026-10.md"));
        assert_eq!(conflict_of("Life/Trip (Conflicted copy laptop 202610310215).md").as_deref(), Some("Life/Trip.md"));
        assert_eq!(conflict_of("Work/Plan (draft).md"), None);
        assert_eq!(conflict_of("Work/Team (conflict resolution).md"), None);
        assert_eq!(conflict_of("Work/Conflicts at work.md"), None);
        assert_eq!(conflict_of("Work/Plan.md"), None);
        assert!(has_conflict_marks("a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> phone\n"));
        assert!(!has_conflict_marks("a\n<<<<<<< only an opening\n"));
    }

    #[test]
    fn frontmatter_is_read() {
        let (keys, body) = frontmatter("---\ntopic: Finances\nlistens-for: [salary, \"rent\"]\ntags:\n  - money\n  - home\nsync: false\n---\nThe body.\n");
        assert_eq!(get(&keys, "topic"), Some(&Value::Text("Finances".into())));
        assert_eq!(get(&keys, "listens-for").unwrap().items(), vec!["salary", "rent"]);
        assert_eq!(get(&keys, "tags").unwrap().items(), vec!["money", "home"]);
        assert_eq!(get(&keys, "sync").unwrap().text(), "false");
        assert_eq!(body, "The body.\n");
        let (keys, body) = frontmatter("No frontmatter here.");
        assert!(keys.is_empty());
        assert_eq!(body, "No frontmatter here.");
    }

    #[test]
    fn frontmatter_is_edited_in_place() {
        let set = |text: &str| edit_frontmatter(text, |lines| lines.push("k: v".to_owned()));
        assert_eq!(set("---\ndate: 1\n---\nbody\n"), "---\ndate: 1\nk: v\n---\nbody\n");
        assert_eq!(set("---\n---\nbody\n"), "---\nk: v\n---\nbody\n");
        assert_eq!(set("body\n"), "---\nk: v\n---\nbody\n");
        assert_eq!(set("---\r\ndate: 1\r\n---\r\nbody\r\n"), "---\r\ndate: 1\r\nk: v\r\n---\r\nbody\r\n");
    }

    #[test]
    fn unsafe_folders_are_refused() {
        let home = crate::paths::home();
        assert!(unsuitable(&home).is_some());
        assert!(unsuitable(Path::new("/")).is_some());
        assert!(unsuitable(Path::new("/etc/loom")).is_some());
        assert!(unsuitable(&home.join("Notes")).is_none());
    }

    #[test]
    fn a_new_vault_is_set_up_once() {
        let root = scratch("prepare");
        prepare(&root).unwrap();
        assert!(root.join(".obsidian/app.json").exists());
        assert!(root.join(".loom/vault.json").exists());
        let topics = crate::topics::list(&root);
        assert!(topics.len() >= 6, "{topics:?}");
        // A topic the user deleted is not brought back.
        std::fs::remove_file(&topics[0].path).unwrap();
        prepare(&root).unwrap();
        assert_eq!(crate::topics::list(&root).len(), topics.len() - 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn attachments_follow_obsidian_or_default() {
        let root = scratch("attach");
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        let set = |v: &str| std::fs::write(root.join(".obsidian/app.json"), format!(r#"{{"attachmentFolderPath":{v:?}}}"#)).unwrap();
        assert_eq!(attachments(&root), "Attachments", "no app.json");
        for (value, folder) in [("Files/Pics", "Files/Pics"), ("/Media/", "Media"), ("/", ""), ("./", "Attachments"), ("./assets", "Attachments"), ("../out", "Attachments"), ("", "Attachments")] {
            set(value);
            assert_eq!(attachments(&root), folder, "{value}");
        }
        // Files wait unlinked; a note's link brings them in, from the vault's root.
        set("Files/Pics");
        let staged = stage(&root, "shot.png", b"png").unwrap();
        assert_eq!(staged, ".loom/files/shot.png");
        let outside = root.with_extension("outside.pdf");
        std::fs::write(&outside, b"pdf").unwrap();
        let note = format!("![[{staged}]] and [scan]({}) and [[Plan]] and ![[{staged}]]", outside.display());
        let adopted = adopt_links(&root, &note);
        assert_eq!(adopted, "![[Files/Pics/shot.png]] and [scan](Files/Pics/Bad name.pdf) and [[Plan]] and ![[Files/Pics/shot.png]]".replace("Bad name", &outside.file_stem().unwrap().to_string_lossy()));
        assert!(!root.join(&staged).exists() && root.join("Files/Pics/shot.png").is_file(), "moved");
        assert!(outside.is_file(), "the user's own file stays");
        assert_eq!(adopt_links(&root, &adopted), adopted, "nothing more to do");
        let secret = root.join(".hidden/key");
        std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
        std::fs::write(&secret, b"k").unwrap();
        assert_eq!(adopt_links(&root, &format!("[[{}]]", secret.display())), format!("[[{}]]", secret.display()), "never from a hidden folder");
        assert!(absolute_target(&root, "/nowhere/x.png") && !absolute_target(&root, &outside.to_string_lossy()) && !absolute_target(&root, "Files/x.png"));
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }
}
