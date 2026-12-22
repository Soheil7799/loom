//! loom: a light, keyboard-first home for coding agents. Its window (GPUI) is a client of
//! loomd; `loom mcp`, `loom api`, `loom capture`, `loom sandbox` and `loom bridge` run without
//! one. `loom launcher` (a key bound to it in the desktop's settings) opens the window's
//! launcher, starting the window first when none runs.

mod agents;
mod board;
mod branches;
mod browser;
mod calm;
mod chat;
mod diffview;
mod digest;
mod editor;
mod field;
mod frame;
mod cheatsheet;
mod devhooks;
mod files;
mod gallery;
mod icons;
mod instance;
mod jobs;
mod launcher;
mod notes;
mod overview;
mod part;
mod peek;
mod pill;
mod picker;
mod review;
mod scribe;
mod subagent;
mod settings;
mod terminal;
mod themes;
mod tips;
mod widgets;
mod usage;

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};
use loom_core::api::{remote::Remote, socket};
use loom_core::window::conn;

actions!(loom, [Quit]);

/// `loom <mode> …` run without a window: its exit code; None for the window itself.
fn windowless(args: &[String]) -> Option<i32> {
    let rest = || args[1..].to_vec();
    // Only a mode loomd knows is not the window (its trust list) runs as one.
    let mode = args.first().map(String::as_str).filter(|m| socket::NOT_THE_WINDOW.contains(m))?;
    Some(match mode {
        // The MCP server an agent runs to reach loom.
        "mcp" => loom_core::mcp::run(),
        // An agent's program held to the strict sandbox.
        "sandbox" => loom_core::sandbox::run(&rest()),
        // The core API's command-line client.
        "api" => loom_core::api::cli::run(&rest()),
        // A thought kept from a terminal: the Notes inbox, or a project's board.
        "capture" => loom_core::capture::run(&rest()),
        // A bridge, started by loomd (core/src/bridges).
        "bridge" => bridge(args.get(1).map(String::as_str)),
        // How well the note agent does on a test set of your own, a case a line (with that
        // vault's topics, else the defaults).
        "scribe-eval" => match args.get(1) {
            Some(cases) => loom_core::scribe::eval(std::path::Path::new(cases), args.get(2).map(std::path::Path::new)),
            None => {
                eprintln!("usage: loom scribe-eval <cases.jsonl> [vault]");
                2
            }
        },
        _ => return None,
    })
}

/// `loom bridge <name>`: that bridge, on a tokio loop of its own (as loomd's core runs) if it
/// runs in loom (the remote one is a program of its own, iroh and its runtime staying out).
fn bridge(name: Option<&str>) -> i32 {
    let Some(bridge) = name.and_then(loom_core::bridges::find) else {
        eprintln!("loom bridge: no such bridge");
        return 2;
    };
    if !bridge.runs_in_loom() {
        return bridge.run(Box::new(|| {}));
    }
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("loom bridge {}: no async runtime: {err}", bridge.name());
            return 1;
        }
    };
    let local = tokio::task::LocalSet::new();
    // Entered, so the core's spawns (as the bridge starts) land in this set; its loop runs them.
    let _local = local.enter();
    loom_core::rt::set_host(
        |future| {
            tokio::task::spawn_local(future);
        },
        |after, f| {
            tokio::task::spawn_local(async move {
                tokio::time::sleep(after).await;
                f();
            });
        },
    );
    bridge.run(Box::new(|| local.block_on(&runtime, std::future::pending::<()>())))
}

/// Set once loomd was stopped on purpose (a restart into a newer loom): quitting leaves it.
pub static LOOMD_STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set by the quit question's "Leave them working": this quit leaves loomd and its work
/// running, as Settings' keep_working does every time.
static LEAVE_WORKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether quitting stops loomd (this window started it, and neither Settings nor the quit
/// question keep agents working).
fn stops_loomd() -> bool {
    conn::started_loomd() && !loom_core::settings::get().keep_working && !LEAVE_WORKING.load(std::sync::atomic::Ordering::Relaxed)
}

/// The quit question's text and its Quit button's words: one cause a line, what runs named
/// ("2 agents: slow, ask"), the button saying what quitting does ("Quit and stop 2 jobs").
fn quit_question(agents: &[String], jobs: &[String], unsaved: bool) -> (String, String) {
    let plural = |n: usize, one: &str| if n == 1 { format!("{n} {one}") } else { format!("{n} {one}s") };
    // (a few names, then how many more: a line, not a paragraph)
    let named = |one: &str, names: &[String]| {
        let more = match names.len().saturating_sub(3) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        (!names.is_empty()).then(|| format!("{}: {}{more}", plural(names.len(), one), names.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ")))
    };
    let mut lines: Vec<String> = [named("agent", agents), named("job", jobs)].into_iter().flatten().collect();
    if !lines.is_empty() {
        lines.push("Quitting stops that work; conversations are kept and go on next time.".to_owned());
    }
    if unsaved {
        lines.push("The file open to edit has unsaved changes, lost if you quit.".to_owned());
    }
    let quit = match (agents.len(), jobs.len()) {
        (0, 0) if unsaved => "Quit without saving".to_owned(),
        (0, 0) => "Quit".to_owned(),
        (n, 0) => format!("Quit and stop {}", plural(n, "agent")),
        (0, n) => format!("Quit and stop {}", plural(n, "job")),
        _ => "Quit and stop them".to_owned(),
    };
    (lines.join("\n"), quit)
}

/// Closing or Ctrl+Q: true to go now. With agents working that quitting would stop (and
/// Settings asking first), a question instead; Quit there quits.
fn may_quit(window: &mut gpui::Window, cx: &mut App) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static ASKED: AtomicBool = AtomicBool::new(false);
    // One question at a time: closing again while it is up waits for its answer.
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKED.load(Relaxed) {
        return true;
    }
    if ASKING.load(Relaxed) {
        return false;
    }
    let Some(agents) = window.root::<agents::Agents>().flatten() else { return true };
    // Unsaved changes always ask; work only when quitting stops it and Settings ask first.
    let unsaved = agents.read(cx).unsaved(cx);
    let (working, jobs) = if stops_loomd() && loom_core::settings::get().confirm_quit { agents.read(cx).busy(cx) } else { Default::default() };
    let busy = !working.is_empty() || !jobs.is_empty();
    if !unsaved && !busy {
        return true;
    }
    let (text, quit) = quit_question(&working, &jobs, unsaved);
    ASKING.store(true, Relaxed);
    // loom's own dialog, not GPUI's fallback prompt (Linux has no native one).
    let dialog = cx.new(|cx| {
        let dialog = loom_ui::dialog::Dialog::new("Quit loom?", text, cx).destructive().button("Cancel", |_, _| {}, cx);
        // Work loomd does can go on without the window: quit it alone.
        let dialog = if busy {
            dialog.button(
                "Leave them working",
                |_, cx| {
                    LEAVE_WORKING.store(true, Relaxed);
                    ASKED.store(true, Relaxed);
                    cx.quit();
                },
                cx,
            )
        } else {
            dialog
        };
        dialog.button(
            quit,
            |_, cx| {
                ASKED.store(true, Relaxed);
                cx.quit();
            },
            cx,
        )
    });
    cx.subscribe(&dialog, |_, _: &gpui::DismissEvent, _| ASKING.store(false, Relaxed)).detach();
    agents.update(cx, |a, cx| a.show_dialog(dialog, window, cx));
    false
}

/// loom quitting: a loomd it started stops with it (its agents too), unless Settings keep
/// agents working; else loomd is told at once that nobody looks. Both blocking: a command
/// sent the usual way could still wait to go when the process ends.
fn closing(app_id: &str) {
    // When the window was left, for the digest the next start shows.
    digest::save_left(app_id);
    // A restart into a newer loom has stopped it already.
    if LOOMD_STOPPED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let path = socket::socket_path(app_id);
    if let Err(err) = keep_drafts(&path) {
        loom_core::log::write("loomd", &err);
        eprintln!("loom: a draft was not kept: {err}");
    }
    let done = if stops_loomd() {
        stop_loomd(&path)
    } else {
        connect(&path).and_then(|mut c| c.command(&loom_core::rt::uuid(), "set_looking", serde_json::json!({ "active": false, "agents": [] })).map(|_| ()).map_err(|e| e.message))
    };
    if let Err(err) = done {
        loom_core::log::write("loomd", &err);
        eprintln!("loom: {err}");
    }
}

/// The messages half written that loomd at `socket` doesn't have yet, given to it.
fn keep_drafts(socket: &std::path::Path) -> Result<(), String> {
    let drafts = chat::unkept_drafts();
    if drafts.is_empty() {
        return Ok(());
    }
    let mut connection = connect(socket)?;
    drafts.into_iter().map(|draft| connection.command(&loom_core::rt::uuid(), "set_draft", draft).map(|_| ()).map_err(|e| e.message)).fold(Ok(()), Result::and)
}

/// loomd at `socket` stopped: asked, or (one too old to be asked) sent SIGTERM.
fn stop_loomd(socket: &std::path::Path) -> Result<(), String> {
    let mut connection = connect(socket)?;
    let asks = connection.hello["capabilities"]["commands"].as_array().is_some_and(|c| c.iter().any(|c| c == "loomd_stop"));
    if asks {
        return connection.command(&loom_core::rt::uuid(), "loomd_stop", serde_json::json!({})).map(|_| ()).map_err(|e| e.message);
    }
    let pid = socket::server_pid(socket).ok_or("loomd's process not found")?;
    conn::stop_old_loomd(pid)
}

/// A connection to loomd at `socket` whose reads and writes give up after 2 s: quitting never
/// hangs on a loomd that doesn't answer.
fn connect(socket: &std::path::Path) -> Result<loom_core::api::cli::Connection, String> {
    let stream = std::os::unix::net::UnixStream::connect(socket).map_err(|e| format!("loomd is not reachable ({e})"))?;
    let limit = Some(std::time::Duration::from_secs(2));
    stream.set_read_timeout(limit).and_then(|()| stream.set_write_timeout(limit)).map_err(|e| e.to_string())?;
    loom_core::api::cli::Connection::over(stream, "loom window").map_err(|e| e.message)
}

/// SIGTERM, SIGINT and SIGHUP blocked on this thread and every one started after it (so
/// before GPUI's), and waited for on a thread of their own: the first one comes out of the
/// channel. Programs loom starts get the default mask back (std resets it on spawn).
fn quit_signals() -> Option<async_channel::Receiver<()>> {
    // SAFETY: plain libc calls on a set this function owns, before other threads exist.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        if libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
            return None;
        }
        set
    };
    let (sent, received) = async_channel::bounded(1);
    std::thread::spawn(move || {
        // The first quits properly; a second (quitting stuck) ends the process at once.
        let mut first = true;
        loop {
            let mut signal = 0;
            // SAFETY: waits on the set blocked above.
            if unsafe { libc::sigwait(&set, &mut signal) } != 0 {
                return;
            }
            if !first {
                std::process::exit(128 + signal);
            }
            first = false;
            let _ = sent.try_send(());
        }
    });
    Some(received)
}

/// The app id when `LOOM_APP_ID` is unset.
const APP_ID: &str = "dev.shirvani.Loom";

fn main() {
    // The modes with no window: each is in loom_core::api::socket::NOT_THE_WINDOW too (loomd
    // gives the window's rights to `loom` run as anything else).
    if let Some(code) = windowless(&std::env::args().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    // LOOM_APP_ID: a separate instance (tests), with its own loomd, agents and settings.
    let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| APP_ID.to_owned());
    // --gallery (debug builds): loom-ui's widgets, with no loomd.
    let gallery = cfg!(debug_assertions) && std::env::args().any(|a| a == "--gallery");
    // A window already runs for this app id: it gets the folders to open and comes forward,
    // or (`loom launcher`) opens its launcher.
    let window_socket = instance::socket_path(&app_id);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_default();
    let message = instance::message(&args, &cwd);
    if !gallery && instance::hand_over(&window_socket, &message) {
        eprintln!("loom: handed over to the window already running");
        return;
    }
    // kill, Ctrl+C in a terminal, the session ending: quit properly (`closing`), not die.
    let signals = quit_signals();
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        // Less motion when the desktop asks for it (GNOME's enable-animations): loom's small motions stop.
        loom_ui::motion::follow_desktop(cx);
        // The core's futures and timers run on this thread, in GPUI's loop.
        let (foreground, background) = (cx.foreground_executor().clone(), cx.background_executor().clone());
        let later = foreground.clone();
        loom_core::rt::set_host(
            move |future| foreground.spawn(future).detach(),
            move |after, f| {
                let timer = background.timer(after);
                later
                    .spawn(async move {
                        timer.await;
                        f();
                    })
                    .detach();
            },
        );
        // loomd runs the agents; none runs: started now (and stopped with the last window,
        // unless Settings keep agents working: `closing`).
        let path = socket::socket_path(&app_id);
        if !gallery
            && socket::running(&path).is_none()
            && let Err(err) = conn::start_loomd(&path, &app_id)
        {
            eprintln!("loom: {err}");
            std::process::exit(1);
        }
        if !gallery {
            conn::use_remote(Remote::connect(path, "loom window"));
        }
        loom_core::settings::init(&app_id);
        // The debug log (Settings → Advanced), this app id's own; panics go in it too.
        loom_core::log::name_for(&app_id);
        loom_core::log::install();
        loom_core::log::set(loom_core::settings::get().debug_log);
        // loom's Claude folder for this app id (Settings → Claude): a test instance keeps its own.
        loom_core::plugin::init(&app_id);

        loom_ui::fonts::load(cx);
        let settings = loom_core::settings::get();
        // "System" from the desktop's scheme from the first frame (the window follows it after).
        let dark = settings.theme_mode.is_empty().then(|| loom_ui::theme::desktop_dark(cx)).flatten();
        cx.set_global(themes::SystemDark(dark.unwrap_or_else(|| matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark))));
        cx.set_global(themes::theme(&settings.theme, themes::is_dark(&settings.theme_mode, cx)));

        // libnevis's keys first (its text box's): of two bindings matching as deep, the later
        // wins, so loom's "Picker > Input", "Find > Input" and "Completing > Input" keys
        // (Enter takes the item, not a submit) must come after.
        editor::bind_keys(cx);
        loom_ui::bind_keys(cx);
        chat::bind_keys(cx);
        agents::bind_keys(cx);
        gallery::bind_keys(cx);
        jobs::bind_keys(cx);
        picker::bind_keys(cx);
        cheatsheet::bind_keys(cx);
        subagent::bind_keys(cx);
        browser::bind_keys(cx);
        usage::bind_keys(cx);
        settings::bind_keys(cx);
        board::bind_keys(cx);
        widgets::bind_keys(cx);
        notes::bind_keys(cx);
        files::bind_keys(cx);
        review::bind_keys(cx);
        terminal::bind_keys(cx);
        peek::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        // Ctrl+Q asks first as closing the window does (agents working would stop).
        // (deferred: an action runs while its window is out of reach)
        cx.on_action(|_: &Quit, cx| {
            cx.defer(|cx| {
                let window = cx.active_window().or_else(|| cx.windows().first().copied());
                match window {
                    Some(window) => window.update(cx, |_, window, cx| if may_quit(window, cx) { cx.quit() }).unwrap_or_else(|_| cx.quit()),
                    None => cx.quit(),
                }
            });
        });
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // However it quits (the window closed, Ctrl+Q, the palette, a signal): loomd is told.
        if !gallery {
            let closing_id = app_id.clone();
            cx.on_app_quit(move |_| {
                closing(&closing_id);
                async {}
            })
            .detach();
        }
        // A signal (blocked on every thread, waited for on its own): quit as Ctrl+Q does,
        // without asking.
        if let Some(signals) = signals {
            cx.spawn(async move |cx| {
                if signals.recv().await.is_ok() {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        }
        let bounds = Bounds::centered(None, size(px(1260.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("loom".into()), ..Default::default() }),
            app_id: Some(app_id),
            ..Default::default()
        };
        // A window driven by tests is often unfocused (headless gamescope): keep its full frame
        // rate there, or timings measure GPUI's 30 fps cap for inactive windows.
        let options = if cfg!(debug_assertions) && std::env::var_os("LOOM_CONTROL").is_some() {
            WindowOptions { inactive_frame_interval: None, low_power_frame_interval: None, ..options }
        } else {
            options
        };
        if gallery {
            match cx.open_window(options, |window, cx| cx.new(|cx| gallery::Gallery::new(window, cx))) {
                Ok(window) => devhooks::start(window.into(), cx),
                Err(err) => {
                    eprintln!("loom: no window: {err}");
                    cx.quit();
                }
            }
            return;
        }
        match cx.open_window(options, |window, cx| {
            window.on_window_should_close(cx, may_quit);
            cx.new(|cx| agents::Agents::new(window, cx))
        }) {
            Ok(window) => {
                devhooks::start(window.into(), cx);
                pill::follow(window, cx);
                follow_launches(window, &window_socket, message, cx);
            }
            Err(err) => {
                eprintln!("loom: no window: {err}");
                cx.quit();
            }
        }
    });
}

/// Opens this launch's `folders`, then each later launch's, bringing the window forward; a
/// `loom launcher` launch opens (or closes) the launcher instead, the window left where it is.
fn follow_launches(window: gpui::WindowHandle<agents::Agents>, socket: &std::path::Path, folders: Vec<String>, cx: &mut App) {
    let launches = match instance::listen(socket) {
        Ok(launches) => {
            // The socket goes with the window (a later launch would replace it, but tidier).
            let socket = socket.to_owned();
            cx.on_app_quit(move |_| {
                let _ = std::fs::remove_file(&socket);
                async {}
            })
            .detach();
            Some(launches)
        }
        Err(err) => {
            eprintln!("loom: a second launch can't reach this window: {err}");
            None
        }
    };
    cx.spawn(async move |cx| {
        let mut next = Some(folders);
        while let Some(folders) = next.take() {
            if folders == [instance::LAUNCHER] {
                cx.update(|cx| launcher::toggle(window, cx));
            } else {
                let _ = window.update(cx, |agents, window, cx| {
                    window.activate_window();
                    for folder in &folders {
                        agents.open_folder(std::path::Path::new(folder), window, cx);
                    }
                });
            }
            next = match &launches {
                Some(launches) => launches.recv().await.ok(),
                None => None,
            };
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::quit_question;

    #[test]
    fn the_quit_question_names_what_runs_one_cause_a_line() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let (text, quit) = quit_question(&names(&["slow", "ask"]), &[], false);
        assert_eq!((text.lines().next(), quit.as_str()), (Some("2 agents: slow, ask"), "Quit and stop 2 agents"));
        let (text, quit) = quit_question(&[], &names(&["build"]), true);
        assert_eq!(text.lines().collect::<Vec<_>>(), ["1 job: build", "Quitting stops that work; conversations are kept and go on next time.", "The file open to edit has unsaved changes, lost if you quit."]);
        assert_eq!(quit, "Quit and stop 1 job");
        let (text, quit) = quit_question(&names(&["a"]), &names(&["b", "c", "d", "e", "f"]), false);
        assert_eq!((text.lines().nth(1), quit.as_str()), (Some("5 jobs: b, c, d and 2 more"), "Quit and stop them"));
        assert_eq!(quit_question(&[], &[], true), ("The file open to edit has unsaved changes, lost if you quit.".to_owned(), "Quit without saving".to_owned()));
    }
}
