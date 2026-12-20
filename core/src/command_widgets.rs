//! The user's own widgets on Home: commands set in Settings (`commandWidgets`), each run by
//! loomd with `sh -c` in the home folder, at most every so many minutes, with a time limit and
//! its output cut short. The first line is the card's big value, the next few its lines; a
//! command that fails says so on its card. Published in `widgets` with no agent (`agent`
//! empty, `yours` true). Only the settings define them, and only loom's window changes that
//! setting (settings.rs, WINDOW_ONLY): an agent can't add a command through the API. It can
//! write the file loomd reads at start, so they run in the strict sandbox when it is on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::api::{Error, Principal};
use crate::settings::CommandWidget;

/// A command stopped after this long (with everything it started).
const TIMEOUT: Duration = Duration::from_secs(20);
/// The most output read of a run.
const MAX_OUTPUT: u64 = 16 * 1024;
/// The lines under the value.
const LINES: usize = 4;
/// How often what is due is looked for.
const TICK: Duration = Duration::from_secs(30);

thread_local! {
    /// Each widget's last run (by title and command): when it started, and whether it still runs.
    static RAN: RefCell<HashMap<String, (i64, bool)>> = RefCell::default();
}

/// The widgets' cards kept current: run now, again when the settings change, as they are due,
/// and when the user asks (`run_widget`, a failed card's Retry).
pub fn serve() {
    crate::api::hub().handle("run_widget", |who, params| {
        if !matches!(who, Principal::Window | Principal::Cli) {
            return Err(Error::Forbidden("the user's widgets are the user's to run".into()));
        }
        let title = params["title"].as_str().ok_or_else(|| Error::Invalid("which widget? its title".into()))?;
        let widget = crate::settings::get().command_widgets.into_iter().find(|w| w.title == title).ok_or_else(|| Error::NotFound(format!("widget {title}")))?;
        if RAN.with_borrow_mut(|ran| again(ran, &key(&widget))) {
            crate::api::hub().store("widgets").upsert(card(&widget, None));
            tick();
        }
        Ok(json!({}))
    });
    tick();
    crate::settings::on_change(|_| tick());
    std::mem::forget(crate::rt::every(TICK, || {
        tick();
        true
    }));
}

fn id(widget: &CommandWidget) -> String {
    format!("yours-{}", widget.title)
}

fn key(widget: &CommandWidget) -> String {
    format!("{}\n{}", widget.title, widget.command)
}

/// Whether a widget last run at `last` (and whether it still runs) is due at `now`.
fn due(last: Option<(i64, bool)>, every_minutes: u64, now: i64) -> bool {
    last.is_none_or(|(at, running)| !running && now - at >= every_minutes.max(1) as i64 * 60)
}

/// Widget `key` made due now, unless it still runs (never twice at once): true when it was.
fn again(ran: &mut HashMap<String, (i64, bool)>, key: &str) -> bool {
    if ran.get(key).is_some_and(|(_, running)| *running) {
        return false;
    }
    ran.remove(key);
    true
}

fn tick() {
    let widgets = crate::settings::get().command_widgets;
    let store = crate::api::hub().store("widgets");
    // Taken out of Settings: their cards go.
    for item in store.items().iter().filter(|i| i["yours"] == true) {
        let id_ = item["id"].as_str().unwrap_or_default();
        if !widgets.iter().any(|w| id(w) == id_) {
            store.remove(id_);
        }
    }
    RAN.with_borrow_mut(|ran| ran.retain(|k, _| widgets.iter().any(|w| key(w) == *k)));
    let now = jiff::Timestamp::now().as_second();
    for widget in widgets {
        if !RAN.with_borrow(|ran| due(ran.get(&key(&widget)).copied(), widget.every_minutes, now)) {
            continue;
        }
        RAN.with_borrow_mut(|ran| ran.insert(key(&widget), (now, true)));
        if store.get(&id(&widget)).is_none() {
            store.upsert(card(&widget, None));
        }
        let store = store.clone();
        crate::rt::spawn_local(async move {
            let command = widget.command.clone();
            let said = crate::rt::spawn_blocking(move || run(&command)).await.unwrap_or_else(|_| Err("it stopped unexpectedly".into()));
            RAN.with_borrow_mut(|ran| {
                if let Some(last) = ran.get_mut(&key(&widget)) {
                    last.1 = false;
                }
            });
            // (taken out or changed meanwhile: its card is the new one's)
            if crate::settings::get().command_widgets.contains(&widget) {
                store.upsert(card(&widget, Some(said)));
            }
        });
    }
}

/// `widget`'s card: running for the first time (`said` none), its output, or why it failed.
fn card(widget: &CommandWidget, said: Option<Result<String, String>>) -> Value {
    let (value, lines, failed): (Option<String>, Vec<String>, bool) = match said {
        None => (None, vec!["Running its command…".to_owned()], false),
        Some(Ok(out)) => {
            let mut said = out.lines().map(crate::todo::clip).filter(|l| !l.is_empty());
            match said.next() {
                Some(value) => (Some(value), said.take(LINES).collect(), false),
                None => (None, vec!["Its command printed nothing".to_owned()], false),
            }
        }
        Some(Err(why)) => (Some("Failed".to_owned()), why.lines().map(crate::todo::clip).filter(|l| !l.is_empty()).take(LINES).collect(), true),
    };
    json!({ "id": id(widget), "agent": "", "yours": true, "title": widget.title, "value": value, "lines": lines, "progress": null, "failed": failed, "at": crate::api::time(jiff::Timestamp::now().as_second()) })
}

/// `command` run with `sh -c` (`bounded`), in the strict sandbox when it is on, as agents'
/// jobs are: the settings file that holds it is one an agent can write.
fn run(command: &str) -> Result<String, String> {
    let program = crate::sandbox::wrap(&["sh".to_owned(), "-c".to_owned(), command.to_owned()]);
    let mut sh = std::process::Command::new(&program[0]);
    sh.args(&program[1..]);
    bounded(sh, MAX_OUTPUT)
}

/// `command` run in the home folder, with no input: what it printed (stdout and stderr, the
/// first `max` bytes), or why it failed (its exit code and its last words, or the time limit,
/// `TIMEOUT`). Blocking: off the core's thread.
pub fn bounded(mut command: std::process::Command, max: u64) -> Result<String, String> {
    use std::io::Read;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let (mut out, writer) = std::io::pipe().map_err(|e| format!("no pipe: {e}"))?;
    let errors = writer.try_clone().map_err(|e| format!("no pipe: {e}"))?;
    command.current_dir(crate::paths::home()).stdin(std::process::Stdio::null()).stdout(writer).stderr(errors).process_group(0);
    let spawned = command.spawn();
    // (its copies of the pipe's writing end closed: the pipe ends when the command's do)
    drop(command);
    let mut child = spawned.map_err(|e| format!("it didn't start: {e}"))?;
    // Its whole process group stopped at the time limit, whatever it started.
    let (done, ended) = std::sync::mpsc::channel::<()>();
    let group = child.id() as i32;
    std::thread::spawn(move || {
        if ended.recv_timeout(TIMEOUT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            // SAFETY: kill(2) on the command's own process group, which it leads.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    });
    let mut bytes = Vec::new();
    let read = (&mut out).take(max).read_to_end(&mut bytes);
    // More than that: it is told so (SIGPIPE) rather than read on.
    drop(out);
    let status = child.wait();
    let _ = done.send(());
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let status = status.map_err(|e| format!("couldn't wait for it: {e}"))?;
    read.map_err(|e| format!("couldn't read it: {e}"))?;
    // (cut short: however it ended on the closed pipe, what it said is kept)
    let cut = bytes.len() as u64 >= max;
    match (status.code(), status.signal()) {
        (_, Some(libc::SIGKILL)) => Err(format!("Stopped after {} s", TIMEOUT.as_secs())),
        (Some(0), _) => Ok(text),
        _ if cut => Ok(text),
        (code, signal) => {
            let how = code.map_or_else(|| format!("Killed by signal {}", signal.unwrap_or(0)), |c| format!("Exit {c}"));
            let said: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let last = &said[said.len().saturating_sub(LINES - 1)..];
            Err(std::iter::once(how.as_str()).chain(last.iter().copied()).collect::<Vec<_>>().join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget(command: &str) -> CommandWidget {
        CommandWidget { title: "Disk".into(), command: command.into(), every_minutes: 5 }
    }

    #[test]
    fn a_command_is_due_once_its_minutes_are_past_and_not_while_it_runs() {
        assert!(due(None, 5, 1000));
        assert!(!due(Some((1000, false)), 5, 1299));
        assert!(due(Some((1000, false)), 5, 1300));
        assert!(!due(Some((1000, true)), 5, 9999), "never twice at once");
        assert!(due(Some((1000, false)), 0, 1060), "a minute at least");
        assert!(!due(Some((1000, false)), 0, 1059));
        let mut ran = HashMap::from([("a".to_owned(), (1000, false)), ("b".to_owned(), (1000, true))]);
        assert!(again(&mut ran, "a") && due(ran.get("a").copied(), 5, 1001), "Retry: due at once");
        assert!(!again(&mut ran, "b") && ran.contains_key("b"), "not while it runs");
        assert!(again(&mut ran, "never run"));
    }

    #[test]
    fn its_first_line_is_the_value_the_next_its_lines_and_a_failure_says_why() {
        let ok = card(&widget("df"), Some(run("printf '\\n42%% used\\n120G free\\n\\non /\\n'")));
        assert_eq!((ok["value"].as_str(), ok["lines"].clone(), ok["failed"].as_bool()), (Some("42% used"), json!(["120G free", "on /"]), Some(false)));
        assert_eq!((ok["agent"].as_str(), ok["yours"].as_bool(), ok["id"].as_str()), (Some(""), Some(true), Some("yours-Disk")));
        let failed = card(&widget("x"), Some(run("echo working; echo no drive >&2; exit 3")));
        assert_eq!((failed["value"].as_str(), failed["failed"].as_bool()), (Some("Failed"), Some(true)));
        assert_eq!(failed["lines"], json!(["Exit 3", "working", "no drive"]));
        let quiet = card(&widget("true"), Some(run("true")));
        assert_eq!((quiet["value"].is_null(), quiet["lines"][0].as_str()), (true, Some("Its command printed nothing")));
        assert_eq!(card(&widget("x"), None)["lines"][0], "Running its command…");
    }

    #[test]
    fn a_command_runs_at_home_and_endless_output_is_cut_short() {
        assert_eq!(run("pwd").map(|p| p.trim().to_owned()), Ok(crate::paths::home().to_string_lossy().into_owned()));
        let endless = run("yes").unwrap();
        assert_eq!(endless.len() as u64, MAX_OUTPUT);
    }
}
