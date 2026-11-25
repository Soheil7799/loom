//! Driving a test instance from outside, as the GTK window's devhooks do (same file protocol,
//! same command names). Debug builds only: a release build ignores LOOM_CONTROL.
//!
//! `LOOM_CONTROL=/path/cmds`: every 300 ms, if that file exists, its lines are run in order and
//! the file is deleted. Lines:
//!
//! - `quit`: close the window (loomd keeps running, as the window leaves it)
//! - `agent:<n>`: focus the agent at place n in the list (from 1)
//! - `prompt:<text>`: send text to the focused agent (`\n`: a line break)
//! - `fixture:<chat.json>`: show a fixed conversation instead (`[{"role", "text"}]`, roles
//!   user, assistant, tool: the toolkit bench's chat fixtures)
//! - `select:<a>,<b>`: select messages a through b (from 0); prints `SELECTED <text>`, what
//!   Ctrl+C would copy
//! - `scrolltest`: scroll the shown chat from its end to its top, 50 px a frame, then print
//!   `SCROLL frames=… p50=…ms over25=…%` (the perf gate: under 1 % of frames over 25 ms)
//! - `snap:<file.png>`: a picture of the window. Needs headless gamescope (run under
//!   `gamescope --backend headless --expose-wayland -- loom-gpui`): GPUI can't render a window
//!   offscreen on Linux, and a window on an unseen workspace can't be captured.
//!   shortcut: gamescope only; implement GPUI's `render_to_image` for Linux to snap anywhere.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, ListState, Window, WindowHandle, point, px};
use loom_core::window::conn;

use crate::agents::Agents;
use crate::chat::{Chat, model};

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
        "fixture" => {
            let messages = fixture(Path::new(argument))?;
            window.update(cx, |agents, _, cx| agents.show_chat(Chat::fixed(messages), cx)).map_err(|e| e.to_string())
        }
        "select" => {
            let (a, b) = argument.split_once(',').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))).ok_or("select:<a>,<b>")?;
            window
                .update(cx, |agents, _, cx| {
                    let chat = agents.chat().ok_or("no chat")?;
                    let text = chat.update(cx, |chat, cx| {
                        chat.select_messages(a, b, cx);
                        chat.selected_text()
                    });
                    println!("SELECTED {}", text.unwrap_or_default());
                    Ok(())
                })
                .map_err(|e| e.to_string())?
        }
        "scrolltest" => window
            .update(cx, |agents, window, cx| {
                let list = agents.chat().ok_or("no chat")?.read(cx).list();
                let frames = Vec::new();
                window.on_next_frame(move |window, _| scroll_frame(list, frames, None, window));
                Ok(())
            })
            .map_err(|e| e.to_string())?,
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

/// A chat fixture as messages: `[{"role", "text"}]`.
fn fixture(path: &Path) -> Result<Vec<model::Message>, String> {
    #[derive(serde::Deserialize)]
    struct Entry {
        role: String,
        text: String,
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let entries: Vec<Entry> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(entries.iter().map(|e| model::message(&e.role, &e.text, [0xe1, 0xea, 0xf7])).collect())
}

/// One frame of the scroll test: note the time since the last frame, scroll 50 px up, stop at
/// the top (or after 20 s, as the toolkit bench did) and print the frame times.
fn scroll_frame(list: ListState, mut frames: Vec<f64>, last: Option<Instant>, window: &mut Window) {
    let now = Instant::now();
    if let Some(last) = last {
        frames.push(now.duration_since(last).as_secs_f64() * 1000.0);
    }
    // Pixels above the viewport's top (unmeasured rows count 0 until the list measures them).
    let above = -list.scroll_px_offset_for_scrollbar().y;
    let top = above <= px(0.) && list.logical_scroll_top().item_ix == 0;
    let total: f64 = frames.iter().sum();
    if top || total > 20_000.0 {
        frames.sort_by(f64::total_cmp);
        let over = frames.iter().filter(|&&f| f > 25.0).count();
        let p50 = frames.get(frames.len() / 2).copied().unwrap_or_default();
        println!("SCROLL frames={} p50={p50:.2}ms over25={:.2}%", frames.len(), 100.0 * over as f64 / frames.len().max(1) as f64);
        return;
    }
    // Not ListState::scroll_by: from a bottom-aligned list's "at the end" anchor it doesn't move.
    list.set_offset_from_scrollbar(point(px(0.), -(above - px(50.)).max(px(0.))));
    window.refresh();
    window.on_next_frame(move |window, _| scroll_frame(list, frames, Some(now), window));
}
