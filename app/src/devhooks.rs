//! Driving a test instance from outside, as the GTK window's devhooks do (same file protocol,
//! same command names). Debug builds only: a release build ignores LOOM_CONTROL.
//!
//! `LOOM_CONTROL=/path/cmds`: every 300 ms, if that file exists, its lines are run in order and
//! the file is deleted. Lines:
//!
//! - `quit`: close the window (loomd keeps running, as the window leaves it)
//! - `agent:<n>`: focus the agent at place n in the list (from 1)
//! - `prompt:<text>`: send text to the focused agent (`\n`: a line break)
//! - `snap:<file.png>`: a picture of the window. Needs headless gamescope (run under
//!   `gamescope --backend headless --expose-wayland -- loom-gpui`): GPUI can't render a window
//!   offscreen on Linux, and a window on an unseen workspace can't be captured.
//!   shortcut: gamescope only; implement GPUI's `render_to_image` for Linux to snap anywhere.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AsyncApp, WindowHandle};
use loom_core::window::conn;

use crate::agents::Agents;

/// Starts following `LOOM_CONTROL`, if set (debug builds only).
pub fn start(window: WindowHandle<Agents>, cx: &mut App) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(path) = std::env::var_os("LOOM_CONTROL").map(PathBuf::from) else { return };
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let _ = std::fs::remove_file(&path);
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if let Err(err) = run(line, window, cx) {
                    eprintln!("loom control: {line}: {err}");
                }
            }
        }
    })
    .detach();
}

fn run(line: &str, window: WindowHandle<Agents>, cx: &mut AsyncApp) -> Result<(), String> {
    let (command, argument) = line.split_once(':').unwrap_or((line, ""));
    match command {
        "quit" => window.update(cx, |_, window, _| window.remove_window()).map_err(|e| e.to_string()),
        "agent" => {
            let n: usize = argument.parse().map_err(|_| "agent:<n>")?;
            window
                .update(cx, |agents, _, cx| agents.focus_nth(n.saturating_sub(1), cx))
                .map_err(|e| e.to_string())?
        }
        "prompt" => {
            let agent = window.update(cx, |agents, _, _| agents.focused()).map_err(|e| e.to_string())?.ok_or("no agent")?;
            let text = argument.replace("\\n", "\n");
            conn::command("loom control", "send", serde_json::json!({ "agent": agent.to_string(), "text": text }));
            Ok(())
        }
        "snap" => snap(Path::new(argument)),
        _ => Err("unknown command".to_owned()),
    }
}

/// The window's picture, from the headless gamescope it runs in.
fn snap(path: &Path) -> Result<(), String> {
    let display = std::env::var("GAMESCOPE_WAYLAND_DISPLAY")
        .ok()
        .or_else(|| std::env::var("WAYLAND_DISPLAY").ok().filter(|d| d.starts_with("gamescope")))
        .ok_or("snap needs headless gamescope (see devhooks.rs)")?;
    let status = std::process::Command::new("gamescopectl")
        .arg("screenshot")
        .arg(path)
        .env("GAMESCOPE_WAYLAND_DISPLAY", display)
        .status()
        .map_err(|e| format!("gamescopectl: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("gamescopectl: {status}")) }
}
