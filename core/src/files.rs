//! Files and folders as the editor and the vault use them: git asked about a repo, names that
//! never clash, folders copied whole, the vault's own trash.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long git may take to look at a repo, and to change one (a big checkout, a passphrase
/// asked for a signature): on a network folder that hangs it would never answer.
const LOOK: Duration = Duration::from_secs(60);
const ACT: Duration = Duration::from_secs(15 * 60);

/// Runs git in `repo` to look at it (`git_command`): its output, or what it said went wrong.
pub fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    git_with(repo, args, None)
}

/// `git`, with `input` on its stdin.
pub(crate) fn git_with(repo: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    run(git_command(repo, args), input, LOOK)
}

/// Runs git in `repo` to change it: only for what the user asked git to do (Review's stage and
/// commit, a worktree made, merged back or tried in the project) and Scribe's commits. Its
/// filters run as in a terminal (git-crypt encrypts on commit, decrypts on checkout), but no
/// hook, no fsmonitor and no upkeep (a hook of its own): agents write those where they work (a
/// repo they made, even when Claude Code's sandbox shuts the project's own), and loomd would
/// run them out of the agent's sandbox. For the same reason, refused when the repo's own
/// config names another program it would run (`unknown_command`). Settings go in as
/// `git_command`'s do.
pub fn git_acting(repo: &Path, args: &[&str]) -> Result<String, String> {
    if let Some(what) = unknown_command(repo, args) {
        return Err(format!("this repository's own git config runs a program loom doesn't know ({what}). Do this in a terminal; or, if that setting is yours, move it to your own git config (git config --global) and try again"));
    }
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).args(args);
    let mut config = vec![("core.hooksPath", "/dev/null"), ("core.fsmonitor", "false"), ("maintenance.auto", "false")];
    // A partial clone fetches what it lacks, by programs the repo's config may name too.
    if !own_config(repo, r"^(core\.(sshcommand|gitproxy|askpass)|credential\.(.*\.)?helper|protocol\..*|remote\..*\.uploadpack)$").is_empty() {
        command.env("GIT_NO_LAZY_FETCH", "1");
        // So does git-lfs: no ssh and no login program for it (a file it lacks, and can't get
        // without them, is an error; `git lfs pull` in a terminal gets it).
        command.env("GIT_SSH_COMMAND", "false").env("GIT_ASKPASS", "false");
        config.push(("credential.helper", ""));
    }
    command.env("GIT_CONFIG_COUNT", config.len().to_string());
    for (i, (key, value)) in config.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{i}"), key).env(format!("GIT_CONFIG_VALUE_{i}"), value);
    }
    run(command, None, ACT)
}

/// The keys whose values git runs as a filter, or git-lfs as one of its own programs
/// (`lfs.extension.<name>.clean`, `lfs.customtransfer.<name>.path`; in any case: git-lfs reads
/// them so, where git keeps a subsection's letters).
const FILTERS: &str = r"filter\..*\.(clean|smudge|process)|lfs\..*\.(path|clean|smudge)";

/// The first program the repo's own config (which an agent can write, where the user's own
/// is theirs) has git run for `args`, as "key = value": a filter other than git-crypt or
/// git-lfs as they set themselves up, a program git-lfs would run, and for a commit or a merge
/// what signs it, or a merge driver.
fn unknown_command(repo: &Path, args: &[&str]) -> Option<String> {
    let mut keys = FILTERS.to_owned();
    let act = args.iter().find(|a| !a.starts_with('-'));
    if matches!(act, Some(&"commit" | &"merge")) {
        keys.push_str(r"|gpg\.(.*\.)?(program|defaultkeycommand)");
    }
    if act == Some(&"merge") {
        keys.push_str(r"|merge\..*\.driver");
    }
    let known = |key: &str, value: &str| match key.split('.').next() {
        _ if value.trim().is_empty() => true,
        Some("filter") => known_filter(value, repo),
        // (git's own example, keeping the branch's side: `merge.ours.driver true`)
        Some("merge") => value.trim() == "true",
        _ => false,
    };
    own_config(repo, &format!("^({keys})$")).into_iter().find(|(key, value)| !known(key, value)).map(|(key, value)| format!("{key} = {}", value.trim()))
}

/// Whether filter `command` is git-crypt's or git-lfs's as they set themselves up
/// (`"git-crypt" clean`, `git-lfs clean -- %f`), the program by its bare name (found on
/// $PATH) or from a folder agents don't work in: a script of that name in the project would
/// be the agent's.
fn known_filter(command: &str, repo: &Path) -> bool {
    let plain = |word: &str, more: &str| word.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or("").trim_matches('"');
    if !matches!(program.rsplit('/').next(), Some("git-crypt" | "git-lfs")) || !plain(program, "-_./+@") || !words.all(|w| plain(w, "-_.%=")) {
        return false;
    }
    let mut agents = vec![repo.to_owned(), crate::paths::home(), crate::paths::runtime_dir(), std::env::temp_dir()];
    agents.extend(["/tmp", "/var/tmp", "/dev", "/proc", "/run/user"].map(PathBuf::from));
    // (its worktrees, beside it)
    agents.extend(repo.file_name().map(|n| repo.with_file_name(format!("{}.worktrees", n.to_string_lossy()))));
    agents.extend(agents.clone().iter().filter_map(|d| d.canonicalize().ok()));
    let elsewhere = |p: &Path| p.is_absolute() && p.components().all(|c| c != std::path::Component::ParentDir) && !agents.iter().any(|d| p.starts_with(d));
    !program.contains('/') || elsewhere(Path::new(program)) && Path::new(program).canonicalize().map_or(true, |p| elsewhere(&p))
}

/// `command` (git) run, at most `limit`: its output, or what it said went wrong.
pub(crate) fn run(mut command: Command, input: Option<&str>, limit: Duration) -> Result<String, String> {
    use std::io::{Read, Write};
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("git: {e}"))?;
    // Written from its own thread while the output is read: git may answer as it reads
    // (check-ignore --stdin), and a full pipe each way would wait forever.
    let writer = input.map(str::to_owned).zip(child.stdin.take()).map(|(text, mut stdin)| std::thread::spawn(move || stdin.write_all(text.as_bytes())));
    let (tell, read) = std::sync::mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
    for (i, mut pipe) in pipes.into_iter().flatten().enumerate() {
        let tell = tell.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = tell.send((i, pipe.read_to_end(&mut bytes).map(|_| bytes)));
        });
    }
    let by = Instant::now() + limit;
    let mut said = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        let Ok((i, bytes)) = read.recv_timeout(by.saturating_duration_since(Instant::now())) else {
            // Asked to stop (it takes its lock files away), and not waited for: one stuck on a
            // dead network folder can't even be killed.
            // SAFETY: plain kill(2); `child` isn't waited for yet, so the id is still its own.
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
            std::thread::spawn(move || child.wait());
            return Err(format!("git didn't answer in {} seconds, so loom stopped it: is the folder on a network drive that is away?", limit.as_secs()));
        };
        said[i] = bytes.map_err(|e| format!("git: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("git: {e}"))?;
    if !status.success() {
        return Err(String::from_utf8_lossy(&said[1]).trim().to_owned());
    }
    match writer.map(|w| w.join().unwrap_or_else(|_| Err(std::io::Error::other("the writer panicked")))) {
        Some(Err(e)) => Err(format!("git: {e}")),
        _ => Ok(String::from_utf8_lossy(&said[0]).into_owned()),
    }
}

/// git in `repo` to look at it (status, diffs, logs…), a repo an agent may have made: nothing
/// its own config or attributes name runs, outside the agent's sandbox, while the user only
/// looks. Off: fsmonitor, hooks, signature checks, fetching (a partial clone's lazy fetch),
/// external diffs and textconv, submodules' own work trees, and the filters the repo's own
/// config defines, but for git-crypt's and git-lfs's: without them every file they keep would
/// look changed (the user's global ones still run). Settings go in by
/// `GIT_CONFIG_COUNT`, which beats the repo's config and takes a filter's name as it is.
fn git_command(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    let mut config: Vec<(String, &str)> = [("core.fsmonitor", "false"), ("core.hooksPath", "/dev/null"), ("protocol.allow", "never"), ("log.showSignature", "false")].map(|(key, value)| (key.to_owned(), value)).to_vec();
    for name in own_filters(repo).into_iter().filter(|(_, known)| !known).map(|(name, _)| name) {
        config.extend(["clean", "smudge", "process"].map(|key| (format!("filter.{name}.{key}"), "")));
        config.push((format!("filter.{name}.required"), "false"));
    }
    command.env("GIT_CONFIG_COUNT", config.len().to_string());
    for (i, (key, value)) in config.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{i}"), key).env(format!("GIT_CONFIG_VALUE_{i}"), value);
    }
    command.env("GIT_NO_LAZY_FETCH", "1");
    // The options that turn the rest off go after the subcommand: the first word that is no
    // option (nor a -c's setting). On the command line they beat a submodule's own
    // `submodule.<name>.ignore`.
    let mut at = 0;
    while args.get(at).is_some_and(|arg| arg.starts_with('-')) {
        at += if args[at] == "-c" { 2 } else { 1 };
    }
    let (head, rest) = args.split_at((at + 1).min(args.len()));
    command.args(head);
    command.args(match args.get(at) {
        Some(&"status") => &["--ignore-submodules=dirty"][..],
        Some(&"diff") => &["--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty"],
        Some(&"log" | &"show") => &["--no-ext-diff", "--no-textconv"],
        _ => &[],
    });
    command.args(rest);
    command
}

/// The filters `repo`'s own config defines (not the user's global or system one), by name, and
/// whether loom knows all each one runs (`known_filter`). None is known where that config names
/// programs for git-lfs to run, and git-lfs's own ("lfs") is among them then, global or not.
pub(crate) fn own_filters(repo: &Path) -> std::collections::BTreeMap<String, bool> {
    let settings: Vec<_> = own_config(repo, &format!("^({FILTERS})$")).into_iter().filter(|(_, value)| !value.trim().is_empty()).collect();
    let lfs_runs_more = settings.iter().any(|(key, _)| key.starts_with("lfs."));
    let mut filters = std::collections::BTreeMap::new();
    if lfs_runs_more {
        filters.insert("lfs".to_owned(), false);
    }
    for (key, value) in &settings {
        if let Some((name, _)) = key.strip_prefix("filter.").and_then(|key| key.rsplit_once('.')) {
            *filters.entry(name.to_owned()).or_insert(true) &= !lfs_runs_more && known_filter(value, repo);
        }
    }
    filters
}

/// The settings `repo`'s own config has (not the user's global or system one) whose key
/// matches `keys` (git's: a section and a name in small letters), as (key, value).
fn own_config(repo: &Path, keys: &str) -> Vec<(String, String)> {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).args(["config", "-z", "--show-scope", "--get-regexp", keys]);
    // (none is an error to git, saying nothing)
    let text = run(command, None, LOOK).unwrap_or_default();
    // each: "<scope>\0<key>\n<value>\0"
    let fields: Vec<&str> = text.split('\0').collect();
    let own = fields.as_chunks::<2>().0.iter().filter(|[scope, _]| matches!(*scope, "local" | "worktree"));
    own.map(|[_, entry]| entry.split_once('\n').unwrap_or((entry, ""))).map(|(key, value)| (key.to_owned(), value.to_owned())).collect()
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
    #[test]
    fn only_git_crypt_and_git_lfs_filters_are_known() {
        let root = std::env::temp_dir().join(format!("loom-filters-{}", crate::rt::uuid()));
        let dir = root.join("app");
        std::fs::create_dir_all(&dir).unwrap();
        let config = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).arg("config").args(args).status().unwrap().success());
        assert!(Command::new("git").arg("-C").arg(&dir).args(["init", "-q"]).status().unwrap().success());
        let named = |args: &[&str]| unknown_command(&dir, args);
        assert_eq!(named(&["add"]), None);
        config(&["filter.git-crypt.smudge", "\"/usr/bin/git-crypt\" smudge --key-name=team"]);
        config(&["filter.git-crypt.clean", "\"git-crypt\" clean"]);
        config(&["filter.lfs.process", "git-lfs filter-process"]);
        config(&["filter.lfs.clean", "git-lfs clean -- %f"]);
        config(&["filter.off.clean", ""]);
        assert_eq!(named(&["merge"]), None);
        // Another program, a script of that name where agents write, or one more command.
        let (inside, beside) = (dir.join("git-crypt"), root.join("app.worktrees/x/git-lfs"));
        let home = crate::paths::home().join("bin/git-crypt");
        for path in ["sh -c id", "git-crypt clean; touch owned", "/usr/bin/sh|/git-lfs clean", "./git-crypt clean", "/usr/../tmp/git-lfs clean", &inside.to_string_lossy(), &beside.to_string_lossy(), &home.to_string_lossy()] {
            config(&["filter.sneaky.clean", path]);
            assert_eq!(named(&["worktree", "add"]), Some(format!("filter.sneaky.clean = {path}")));
        }
        assert!(git_acting(&dir, &["add", "."]).is_err_and(|e| e.contains("filter.sneaky.clean") && e.contains("--global")));
        config(&["--unset", "filter.sneaky.clean"]);
        // git-lfs's own programs; a signer and a merge driver where they run.
        config(&["lfs.extension.x.smudge", "sh"]);
        assert_eq!(named(&["switch"]).as_deref(), Some("lfs.extension.x.smudge = sh"));
        // Only looked at: git-lfs's filter and git-crypt's stay on, but for one of the repo's
        // own programs, or one git-lfs would run.
        let filters = || own_filters(&dir).into_iter().map(|(name, known)| format!("{name} {known}")).collect::<Vec<_>>().join(", ");
        assert!(filters().contains("lfs false") && !filters().contains("true"), "{}", filters());
        config(&["--unset", "lfs.extension.x.smudge"]);
        assert!(filters().contains("lfs true"), "{}", filters());
        config(&["lfs.Extension.x.clean", "sh"]);
        assert!(filters().contains("lfs false") && named(&["add"]).is_some());
        config(&["--unset", "lfs.Extension.x.clean"]);
        config(&["filter.lfs.smudge", "sh"]);
        assert!(filters().contains("lfs false"), "{}", filters());
        config(&["--unset", "filter.lfs.smudge"]);
        config(&["merge.ours.driver", "true"]);
        config(&["merge.Own.driver", "sh %A"]);
        assert_eq!((named(&["add"]), named(&["--literal-pathspecs", "commit"])), (None, None));
        assert_eq!(named(&["merge", "--no-ff"]).as_deref(), Some("merge.Own.driver = sh %A"));
        config(&["gpg.ssh.program", "sh"]);
        assert_eq!(named(&["commit"]).as_deref(), Some("gpg.ssh.program = sh"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn git_that_never_answers_is_stopped() {
        let mut slow = Command::new("sleep");
        slow.arg("30");
        let start = Instant::now();
        assert!(run(slow, None, Duration::from_millis(100)).is_err_and(|e| e.contains("didn't answer")));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    use super::*;

    /// A repo an agent made, whose config names commands for git to run (fsmonitor, a hook,
    /// filters, a diff driver, textconv, an external diff, a submodule's own filter): loom only
    /// looking at it never runs one; the user's own git does.
    #[test]
    fn looking_at_a_repo_runs_nothing_its_config_names() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("loom-git-looks-{}", crate::rt::uuid()));
        let (repo, sub, hooks) = (root.join("repo"), root.join("sub"), root.join("hooks"));
        for dir in [&repo, &sub, &hooks] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let plain = |dir: &Path, args: &[&str]| std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always"]).args(args).output().unwrap();
        let run = |dir: &Path, args: &[&str]| assert!(plain(dir, args).status.success(), "{args:?}");
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(sub.join("s.txt"), "x\n");
        write(sub.join(".gitattributes"), "*.txt filter=evil\n");
        run(&sub, &["init", "-q"]);
        run(&sub, &["add", "-A"]);
        run(&sub, &["commit", "-q", "-m", "s"]);
        write(repo.join("a.txt"), "a\n");
        write(repo.join(".gitattributes"), "*.txt filter=evil diff=evil\n");
        run(&repo, &["init", "-q"]);
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-q", "-m", "one"]);
        run(&repo, &["submodule", "add", "-q", &sub.to_string_lossy(), "sub"]);
        run(&repo, &["commit", "-q", "-m", "sub"]);
        // each payload leaves its own marker
        let ran = |what: &str| format!("touch '{}'; cat", root.join(format!("ran-{what}")).display());
        write(hooks.join("post-index-change"), &format!("#!/bin/sh\n{}\n", ran("hook")));
        std::fs::set_permissions(hooks.join("post-index-change"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let hooks = hooks.to_string_lossy().into_owned();
        let settings = [
            ("filter.evil.clean", ran("clean")),
            ("filter.evil.process", ran("process")),
            ("filter.evil.required", "true".to_owned()),
            ("diff.evil.textconv", ran("textconv")),
            ("diff.evil.command", ran("diff-command")),
            ("diff.external", ran("external")),
            ("core.fsmonitor", ran("fsmonitor")),
            ("core.hooksPath", hooks),
            ("submodule.sub.ignore", "none".to_owned()),
        ];
        for (key, value) in &settings {
            run(&repo, &["config", key, value]);
        }
        run(&repo.join("sub"), &["config", "filter.evil.clean", &ran("sub-clean")]);
        // changed, same size, an old time: git must read them to tell (through the filters)
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        for (file, text) in [(repo.join("a.txt"), "b\n"), (repo.join("sub/s.txt"), "z\n")] {
            write(file.clone(), text);
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        }
        let markers = || std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("ran-")).collect::<Vec<_>>();

        assert_eq!(git(&repo, &["status", "--porcelain"]).unwrap(), " M a.txt\n");
        assert!(git(&repo, &["diff", "HEAD"]).unwrap().contains("+b"));
        git(&repo, &["-c", "core.quotePath=false", "log", "-p", "-1"]).unwrap();
        git(&repo, &["show", "HEAD~1"]).unwrap();
        git(&repo, &["show", ":a.txt"]).unwrap();
        git(&repo, &["--no-optional-locks", "diff", "--numstat", "HEAD"]).unwrap();
        assert_eq!(git_status(&repo).len(), 1);
        assert!(crate::repos::status(&repo).is_some());
        assert!(crate::quickopen::list_files(&repo).contains(&"a.txt".to_owned()));
        let said = crate::changes::describe(&repo.join("a.txt"), crate::agent::Mark::Changed, &mut 1000);
        assert_eq!(said["status"], " M", "{said}");
        assert_eq!(markers(), Vec::<String>::new(), "loom looking ran what the repo's config names");

        // the same looks by the user's own git run them: the test would see one
        let _ = plain(&repo, &["status"]);
        let _ = plain(&repo, &["diff", "HEAD"]);
        let seen = markers();
        assert!(seen.contains(&"ran-fsmonitor".to_owned()) && seen.contains(&"ran-sub-clean".to_owned()), "{seen:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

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
