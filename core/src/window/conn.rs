//! The window's way to loom's core API: loomd's, over its socket (the window is its client).
//! The rest of the window follows resources and does commands through here.

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::api::remote::{Remote, RemoteSub};
use serde_json::Value;

thread_local! {
    /// loomd's connection (set at start, before anything follows a resource).
    static REMOTE: RefCell<Option<Remote>> = const { RefCell::new(None) };
}

/// From now on, the API is loomd's over `remote` (before anything follows a resource).
pub fn use_remote(remote: Remote) {
    REMOTE.with_borrow_mut(|r| *r = Some(remote));
}

/// loomd's connection.
pub fn loomd() -> Option<Remote> {
    REMOTE.with_borrow(Clone::clone)
}

/// A resource followed.
pub type Sub = RemoteSub;

/// Follows `resource` as the window; `ready` is called when something waits (loomd's answer
/// comes later: a `gone`, if it has no such resource). None: not connected to loomd yet.
pub fn subscribe(resource: &str, ready: impl Fn() + 'static) -> Option<Sub> {
    loomd().map(|remote| remote.subscribe(resource, ready))
}

/// Shows a text; true: an error, kept until dismissed.
type Tell = Box<dyn Fn(&str, bool)>;

thread_local! {
    /// Where a refusal nobody else handles is shown (the window's toast), set at start.
    static REFUSED: RefCell<Option<Tell>> = const { RefCell::new(None) };
}

/// `text` shown to the user for a few seconds (the window's toast): something they did can't
/// be done that way.
pub fn tell(text: &str) {
    REFUSED.with_borrow(|show| show.as_ref().map(|show| show(text, false)));
}

/// `text` shown to the user until they dismiss it: something failed.
pub fn tell_error(text: &str) {
    REFUSED.with_borrow(|show| show.as_ref().map(|show| show(text, true)));
}

/// Refusals of `command` and `command_then` are shown through `show` from now on (with
/// whether each is an error).
pub fn on_refused(show: impl Fn(&str, bool) + 'static) {
    REFUSED.with_borrow_mut(|r| *r = Some(Box::new(show)));
}

/// Does command `method` as the window; a refusal is logged under `who` and shown.
pub fn command(who: &str, method: &str, params: Value) {
    command_then(who, method, params, |_| {});
}

/// Does command `method` as the window, then `then` with what it answered (a refusal is
/// logged under `who` and shown too).
pub fn command_then(who: &str, method: &str, params: Value, then: impl FnOnce(Option<Value>) + 'static) {
    command_result(who, method, params, move |result| {
        if let Err(err) = &result {
            tell_error(&format!("That didn't work: {err}"));
        }
        then(result.ok());
    });
}

/// Does command `method` as the window, then `then` with its answer or why it was refused
/// (logged under `who` too).
pub fn command_result(who: &str, method: &str, params: Value, then: impl FnOnce(Result<Value, crate::api::Error>) + 'static) {
    let (who, said) = (who.to_owned(), method.to_owned());
    let reply = move |result: Result<Value, crate::api::Error>| {
        if let Err(err) = &result {
            crate::log::debug!(who, "{said} refused: {err}");
        }
        then(result);
    };
    match loomd() {
        Some(remote) => remote.command_later(&crate::rt::uuid(), method, params, reply),
        None => reply(Err(crate::api::Error::NotFound("loomd".into()))),
    }
}

/// Whether this window started the loomd it speaks to (so closing it may stop it).
pub fn started_loomd() -> bool {
    STARTED.load(std::sync::atomic::Ordering::Relaxed)
}

static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// loomd started for this window (none answers at `socket` for `app_id`): the one installed
/// beside this loom, on its own (it outlives the window: its agents go on when the window
/// closes), its output in `<state>/loom/loomd[-<suffix>].log`. Under systemd where there is
/// one (started again if it crashes, as loomd.service would), else a plain process. Waits
/// until it answers.
pub fn start_loomd(socket: &Path, app_id: &str) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("loomd");
    if !program.is_file() {
        return Err(format!("{} is not installed", program.display()));
    }
    let log = crate::state::dir().join(match crate::state::suffix(app_id) {
        Some(suffix) => format!("loomd-{suffix}.log"),
        None => "loomd.log".to_owned(),
    });
    crate::state::make_dir()?;
    if !under_systemd(&program, &log, app_id) {
        spawn_loomd(&program, &log)?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::api::socket::running(socket).as_deref() != Some("daemon") {
        if Instant::now() > deadline {
            return Err(format!("loom's background service didn't start (its output: {})", log.display()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// loomd as a transient systemd user service (`loomd-<app id>`), with this window's
/// environment (PATH finds the agents' programs): restarted if it fails, as loomd.service
/// is. False if there's no systemd to ask (or it refused).
fn under_systemd(program: &Path, log: &Path, app_id: &str) -> bool {
    let mut run = std::process::Command::new("systemd-run");
    run.args(["--user", "--quiet", "--collect", "--unit"]).arg(format!("loomd-{app_id}"));
    // as data/loomd.service: given up after 5 failures in 2 minutes; 3 (another core runs) isn't one
    for property in ["Restart=on-failure", "RestartSec=5", "RestartPreventExitStatus=3", "StartLimitIntervalSec=120", "StartLimitBurst=5"] {
        run.arg("-p").arg(property);
    }
    run.arg("-p").arg(format!("StandardOutput=append:{}", log.display()));
    run.arg("-p").arg(format!("StandardError=append:{}", log.display()));
    // (vars() would panic on a name or value that isn't UTF-8: those are left out)
    for (name, value) in std::env::vars_os().filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?))) {
        // The window's own switch is not loomd's; systemd refuses control characters.
        if name == "LOOM_CONTROL" || value.chars().any(char::is_control) {
            continue;
        }
        // By name only: systemd-run copies the value from its own environment, so none (a
        // token, a key) shows on its command line to other users.
        run.arg(format!("--setenv={name}"));
    }
    run.arg(program).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    run.status().is_ok_and(|status| status.success())
}

/// loomd as a plain process of its own (no systemd): not started again if it fails.
fn spawn_loomd(program: &Path, log: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let mut child = std::process::Command::new(program)
        // The window's own switch is not loomd's.
        .env_remove("LOOM_CONTROL")
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone().map_err(|e| e.to_string())?)
        .stderr(out)
        // Its own process group: a Ctrl+C meant for the window's terminal isn't loomd's.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    // Waited for, off this thread (no zombie while the window runs).
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// loomd process `pid` (one older than `loomd_stop`) told to stop, as SIGTERM does: only if
/// it is a loomd (the socket's other end could be loom's own window, which isn't stopped so).
pub fn stop_old_loomd(pid: u32) -> Result<(), String> {
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).map_err(|e| format!("loomd's process: {e}"))?;
    if !exe.file_name().is_some_and(|n| n.to_string_lossy().starts_with("loomd")) {
        return Err(format!("{} answers there, not loomd: close it first", exe.display()));
    }
    // SAFETY: a signal to a process of this user's, checked above to be loomd.
    if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
        return Err(format!("loomd ({pid}) couldn't be stopped: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// A newer loom installed over the one running (the program's file replaced since it started:
/// the kernel shows its path "(deleted)").
pub fn update_installed() -> bool {
    std::fs::read_link("/proc/self/exe").is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
}

/// This program's file (its /proc exe `link`) was replaced since it started by an install
/// of loomd: the kernel shows its path "(deleted)" and a new file is there. An uninstalled one
/// (nothing there now) isn't an older build.
pub fn exe_replaced(link: &Path) -> bool {
    let link = link.to_string_lossy();
    let Some(path) = link.strip_suffix(" (deleted)").map(Path::new) else { return false };
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("loomd")) && path.exists()
}

/// loomd's `hello` against this window (version `mine`): None if they match; else how many of
/// the commands this window uses loomd lacks (0: only the version differs).
pub fn loomd_differs(hello: &Value, mine: &str) -> Option<usize> {
    let has: Vec<&str> = hello["capabilities"]["commands"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let missing = crate::api::spec::COMMANDS.iter().filter(|c| !has.contains(&c.name)).count();
    (hello["server"]["version"].as_str() != Some(mine) || missing > 0).then_some(missing)
}

/// loomd at `socket` (already asked to stop with `loomd_stop` when `asked`; else, one older
/// than that command, sent SIGTERM) waited out, then started again as this window's version.
/// Blocks: call off the UI thread.
pub fn restart_loomd(socket: &Path, app_id: &str, asked: bool) -> Result<(), String> {
    if !asked
        && let Some(pid) = crate::api::socket::server_pid(socket)
    {
        stop_old_loomd(pid)?;
    }
    // The old one gone first (it saves the workspace as it goes).
    let deadline = Instant::now() + Duration::from_secs(20);
    while crate::api::socket::running(socket).is_some() {
        if Instant::now() > deadline {
            return Err("the old background service didn't stop".to_owned());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    start_loomd(socket, app_id)
}

/// What loomd is to a window of version `mine`: connected as the same version, older or newer
/// (its version, or commands the window uses that it lacks), refusing it, or not reachable;
/// as (state, words, the whole story). None before the window has a connection at all.
pub fn loomd_state(mine: &str) -> Option<(&'static str, String, String)> {
    let remote = loomd()?;
    let hello = remote.hello();
    if hello.is_null() {
        return Some(match remote.refused() {
            Some(why) => ("failed", "Background service: refused".to_owned(), format!("loom's background service refused this window ({why}). Stop it and open loom again: this window starts its own version.")),
            None => ("suspended", "Reconnecting…".to_owned(), "loom's background service isn't reachable now; the window tries again every second. Click to start it if it stopped. Your agents run in it.".to_owned()),
        });
    }
    let version = hello["server"]["version"].as_str().unwrap_or("?");
    if let Some(missing) = loomd_differs(&hello, mine) {
        let lacks = if missing > 0 { format!(", and lacks {missing} of the commands this window uses") } else { String::new() };
        return Some(("blocked", format!("loomd {version}"), format!("loom's background service is {version}, this window {mine}{lacks}. Click to restart it as this window's version.")));
    }
    if update_installed() {
        return Some(("blocked", "Restart to update".to_owned(), "A newer loom is installed than the one running. Click to restart into it.".to_owned()));
    }
    let closing = if crate::settings::get().keep_working {
        "Closing this window leaves them working."
    } else if !started_loomd() {
        "It ran before this window (a service, or another window): closing this one leaves it running."
    } else {
        "Closing this window stops it (Settings → General: keep agents working)."
    };
    Some(("done", "loomd".to_owned(), format!("loom's background service {version} runs your agents, jobs and bridges. {closing}")))
}

#[cfg(test)]
mod loomd_tests {
    use super::*;
    use std::path::PathBuf;
    use serde_json::json;

    #[test]
    fn a_replaced_loomd_is_told_from_an_uninstalled_one() {
        let dir = std::env::temp_dir().join(format!("loom-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let installed = dir.join("loomd");
        std::fs::write(&installed, "").unwrap();
        let deleted = |p: &Path| PathBuf::from(format!("{} (deleted)", p.display()));
        assert!(exe_replaced(&deleted(&installed)), "a new file where it ran from");
        assert!(!exe_replaced(&installed), "the same file still");
        assert!(!exe_replaced(&deleted(&dir.join("loomd-gone"))), "uninstalled");
        assert!(!exe_replaced(&deleted(&dir.join("loom"))), "not loomd");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_older_or_newer_loomd_is_told_apart() {
        let all: Vec<&str> = crate::api::spec::COMMANDS.iter().map(|c| c.name).collect();
        let hello = |version: &str, commands: &[&str]| json!({ "server": { "version": version }, "capabilities": { "commands": commands } });
        assert_eq!(loomd_differs(&hello("0.5.0", &all), "0.5.0"), None);
        assert_eq!(loomd_differs(&hello("0.4.0", &all), "0.5.0"), Some(0), "another version");
        assert_eq!(loomd_differs(&hello("0.5.0", &all[1..]), "0.5.0"), Some(1), "the same version, a command short");
    }
}
