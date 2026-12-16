//! Driving a test instance from outside. Debug builds only: a release build ignores LOOM_CONTROL.
//!
//! `LOOM_CONTROL=/path/cmds`: every 300 ms, if that file exists, its lines are run in order and
//! the file is deleted. Lines:
//!
//! - `quit`: close the window (loomd keeps running, as the window leaves it)
//! - `agent:<n>`: focus the agent at place n in the list (from 1)
//! - `key:<keys>`: keys pressed as typed, GPUI's names (`ctrl-w`, `f2`, `alt-shift-up`), several
//!   separated by spaces; `type:<text>` types text into what has focus (the launcher's, while it
//!   is open)
//! - `prompt:<text>`: send text to the focused agent (`\n`: a line break)
//! - `fixture:<chat.json>`: show a fixed conversation instead (`[{"role", "text"}]`, roles
//!   user, assistant, tool: the toolkit bench's chat fixtures; or items as loomd sends them)
//! - `select:<a>,<b>`: select messages a through b (from 0); prints `SELECTED <text>`, what
//!   Ctrl+C would copy
//! - `clip`: prints `CLIP <text>`, what the clipboard holds, and `FOCUS <contexts>`, the key
//!   contexts from the window down to what has the keyboard (where Ctrl+C goes)
//! - `fakestream:<file.md>`: that text streams in as a new agent reply, 24 characters a frame
//!   (about 1,400 a second), through the same path as loomd's appends; then prints
//!   `STREAM frames=… p50=…ms over25=…%` (the gate: p50 ≤ 16.8 ms, under 1 % over 25 ms)
//! - `switchtest:<a.json>,<b.json>`: both chats loaded once, then shown in turn 10 times,
//!   600 ms apart; prints `SWITCH laps=… p50=…ms max=…ms`, each lap from the switch to the next
//!   frame presented (the gate: p50 ≤ 40 ms)
//! - `coldswitch:<a.json>,<b.json>`: as `switchtest`, but each lap builds the chat shown anew
//!   from its items (an agent's chat opened the first time); prints `COLDSWITCH …`
//! - `resizetest:<w1>,<w2>`: the window's width set to w1 and w2 in turn, one each frame, 120
//!   frames drawn at a new width, then back to its width; prints `RESIZE frames=… p50=…ms p95=…ms over25=…%`
//! - `scrolltest`: scroll the shown chat from its end to its top, 50 px a frame, then print
//!   `SCROLL frames=… p50=…ms over25=…%` (the perf gate: under 1 % of frames over 25 ms)
//! - `resize:<width>x<height>`: the window resized (narrow windows' layout)
//! - `findcode:<words>`: meaning search in the focused agent's project, as the palette's
//! - `click:<x>,<y>`: a left click there (window pixels); `dclick:` a double click; `rclick:<x>,<y>`: a right click
//! - `drag:<x1>,<y1>,<x2>,<y2>`: the mouse pressed at one point (window pixels), moved to the
//!   other in steps, and released there (a card dragged to another lane)
//! - `hover:<x>,<y>`: the pointer moved there, no button held
//! - `press:<x>,<y>`, `move:<x>,<y>`, `release:<x>,<y>`: one drag over several commands, the
//!   left button held between them (what runs while it is held: a selection's autoscroll)
//! - `wheel:<x>,<y>,<lines>`: the wheel turned there, lines up (positive) or down (negative)
//! - `treedrop:<folder>:<path>,<path>…`: files dropped on that folder of the files panel's tree
//!   (as from a file manager; synthetic platform drop events don't reach GPUI's on_drop)
//! - `drop:<path>,<path>…`: files dropped on the shown chat (as from a file manager)
//! - `fakechanges:<files.json>`: the files panel lists those files (as loomd's `changes` gives
//!   them) as the agent's changes
//! - `awayfor:<seconds>`: away mode on for that long
//! - `loomdrestart`: loomd restarted as this window's version (the footer's click, unasked)
//! - `snap:<file.png>`: a picture of the window. Needs headless gamescope (run under
//!   `gamescope --backend headless --expose-wayland -- loom`): GPUI can't render a window
//!   offscreen on Linux, and a window on an unseen workspace can't be captured.
//!   shortcut: gamescope only; implement GPUI's `render_to_image` for Linux to snap anywhere.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, AppContext, AsyncApp, Entity, ListState, Pixels, Size, Window, WindowHandle, point, px};
use loom_core::window::conn;

use crate::agents::Agents;
use crate::chat::Chat;

/// Starts following `LOOM_CONTROL`, if set (debug builds only).
pub fn start(window: AnyWindowHandle, cx: &mut App) {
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

fn run(line: &str, any: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    let (command, argument) = line.split_once(':').unwrap_or((line, ""));
    // Keys and typing go to the launcher while it is open, as a keyboard's would.
    let keys_to = cx.update(|cx| crate::launcher::open(cx)).map_or(any, Into::into);
    match command {
        "quit" => cx.update_window(any, |_, window, _| window.remove_window()).map_err(|e| e.to_string()),
        "snap" => snap(Path::new(argument)),
        "click" | "rclick" | "mclick" | "dclick" => {
            let n: Vec<f32> = argument.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [x, y] = n[..] else { return Err(format!("{command}:<x>,<y>")) };
            let button = match command {
                "rclick" => gpui::MouseButton::Right,
                "mclick" => gpui::MouseButton::Middle,
                _ => gpui::MouseButton::Left,
            };
            // a double click: the second press counted as one
            let count = if command == "dclick" { 2 } else { 1 };
            cx.update_window(any, |_, window, cx| {
                use gpui::{PlatformInput, point, px};
                let position = point(px(x), px(y));
                window.dispatch_event(PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: None, modifiers: Default::default() }), cx);
                for click_count in 1..=count {
                    window.dispatch_event(PlatformInput::MouseDown(gpui::MouseDownEvent { button, position, modifiers: Default::default(), click_count, first_mouse: false }), cx);
                    window.dispatch_event(PlatformInput::MouseUp(gpui::MouseUpEvent { button, position, modifiers: Default::default(), click_count }), cx);
                }
            })
            .map_err(|e| e.to_string())
        }
        "drag" => {
            let n: Vec<f32> = argument.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            // A fifth number: the press's click count (2 drags by words, 3 by lines).
            let (x1, y1, x2, y2, clicks) = match n[..] {
                [x1, y1, x2, y2] => (x1, y1, x2, y2, 1),
                [x1, y1, x2, y2, c] => (x1, y1, x2, y2, c as usize),
                _ => return Err("drag:<x1>,<y1>,<x2>,<y2>[,<clicks>]".into()),
            };
            cx.update_window(any, |_, window, cx| {
                use gpui::{MouseButton, PlatformInput, point, px};
                let at = |x: f32, y: f32| point(px(x), px(y));
                window.dispatch_event(PlatformInput::MouseDown(gpui::MouseDownEvent { button: MouseButton::Left, position: at(x1, y1), modifiers: Default::default(), click_count: clicks, first_mouse: false }), cx);
                for step in 1..=10 {
                    let t = step as f32 / 10.0;
                    let position = at(x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
                    window.dispatch_event(PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Default::default() }), cx);
                }
                window.dispatch_event(PlatformInput::MouseUp(gpui::MouseUpEvent { button: MouseButton::Left, position: at(x2, y2), modifiers: Default::default(), click_count: 1 }), cx);
            })
            .map_err(|e| e.to_string())
        }
        "hover" => {
            // The pointer moved there, no button held (a tooltip's rest).
            let n: Vec<f32> = argument.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [x, y] = n[..] else { return Err("hover:<x>,<y>".into()) };
            cx.update_window(any, |_, window, cx| {
                let position = gpui::point(gpui::px(x), gpui::px(y));
                window.dispatch_event(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: None, modifiers: Default::default() }), cx);
            })
            .map_err(|e| e.to_string())
        }
        "press" | "move" | "release" => {
            // A drag held across commands (press, any moves with pauses, release), so what runs
            // while a button is held (autoscroll) can be watched.
            let n: Vec<f32> = argument.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [x, y] = n[..] else { return Err(format!("{command}:<x>,<y>")) };
            cx.update_window(any, |_, window, cx| {
                use gpui::{MouseButton, PlatformInput, point, px};
                let position = point(px(x), px(y));
                let (button, modifiers) = (MouseButton::Left, Default::default());
                let event = match command {
                    "press" => PlatformInput::MouseDown(gpui::MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false }),
                    "move" => PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: Some(button), modifiers }),
                    _ => PlatformInput::MouseUp(gpui::MouseUpEvent { button, position, modifiers, click_count: 1 }),
                };
                window.dispatch_event(event, cx);
            })
            .map_err(|e| e.to_string())
        }
        "wheel" => {
            // Lines up (positive) or down (negative) at a point.
            let n: Vec<f32> = argument.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [x, y, lines] = n[..] else { return Err("wheel:<x>,<y>,<lines>".into()) };
            cx.update_window(any, |_, window, cx| {
                use gpui::{PlatformInput, ScrollDelta, TouchPhase, point, px};
                let position = point(px(x), px(y));
                window.dispatch_event(PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: None, modifiers: Default::default() }), cx);
                window.dispatch_event(PlatformInput::Scroll(gpui::ScrollEvent { position, delta: ScrollDelta::Lines(point(0., lines)), modifiers: Default::default(), touch_phase: TouchPhase::Moved, source: Default::default() }), cx);
            })
            .map_err(|e| e.to_string())
        }
        "resize" => {
            let (w, h) = argument.split_once('x').and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))).ok_or("resize:<width>x<height>")?;
            cx.update_window(any, |_, window, _| window.resize(gpui::size(gpui::px(w), gpui::px(h)))).map_err(|e| e.to_string())
        }
        "key" => cx
            // The window, not its root view: an action the key runs updates that view.
            .update_window(keys_to, |_, window, cx| {
                for key in argument.split_whitespace() {
                    // Keystroke::parse wants 'static text: a test command's few bytes are leaked.
                    let key: &'static str = Box::leak(key.to_owned().into_boxed_str());
                    let keystroke = gpui::Keystroke::parse(key).map_err(|e| format!("{key}: {e}"))?;
                    window.dispatch_keystroke(keystroke.clone(), cx);
                    // Released too, as a keyboard does: GPUI clicks a focused element on Enter's
                    // or Space's release.
                    window.dispatch_event(gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?,
        "type" => cx
            // The window, not its root view: an action the key runs updates that view.
            .update_window(keys_to, |_, window, cx| {
                for c in argument.replace("\\n", "\n").chars() {
                    let keystroke = if c == '\n' {
                        gpui::Keystroke::parse("shift-enter").map_err(|e| e.to_string())?
                    } else {
                        gpui::Keystroke { modifiers: Default::default(), key: c.to_string(), key_char: Some(c.to_string()) }
                    };
                    window.dispatch_keystroke(keystroke, cx);
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?,
        _ => run_agents(command, argument, any.downcast::<Agents>().ok_or("not the agents window")?, cx),
    }
}

/// The commands of the agents window.
fn run_agents(command: &str, argument: &str, window: WindowHandle<Agents>, cx: &mut AsyncApp) -> Result<(), String> {
    match command {
        "board" => window.update(cx, |agents, window, cx| agents.open_board(PathBuf::from(argument), window, cx)).map_err(|e| e.to_string()),
        "notes" => window
            .update(cx, |_, window, cx| window.dispatch_action(Box::new(crate::agents::ToggleNotes), cx))
            .map_err(|e| e.to_string()),
        "browser" => {
            let port: u16 = argument.parse().map_err(|_| "browser:<port>")?;
            window.update(cx, |agents, window, cx| agents.show_browser(port, window, cx)).map_err(|e| e.to_string())
        }
        "overview" => window.update(cx, |agents, window, cx| agents.open_overview(window, cx)).map_err(|e| e.to_string()),
        "about" => window.update(cx, |agents, window, cx| agents.about(window, cx)).map_err(|e| e.to_string()),
        "awayfor" => {
            let seconds: u64 = argument.parse().map_err(|_| "awayfor:<seconds>")?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            loom_core::window::conn::command("loom window", "set_settings", serde_json::json!({ "changes": { "away_until": now + seconds } }));
            Ok(())
        }
        "treedrop" => {
            let (folder, files) = argument.split_once(':').ok_or("treedrop:<folder>:<paths>")?;
            let paths: Vec<PathBuf> = files.split(',').map(PathBuf::from).collect();
            let folder = PathBuf::from(folder);
            window.update(cx, |agents, _, cx| agents.drop_on_tree(folder, paths, cx)).map_err(|e| e.to_string())
        }
        "drop" => window
            .update(cx, |agents, window, cx| {
                let paths: Vec<PathBuf> = argument.split(',').map(PathBuf::from).collect();
                agents.drop_on_chat(&paths, window, cx);
            })
            .map_err(|e| e.to_string()),
        "fakechanges" => {
            let text = std::fs::read_to_string(argument).map_err(|e| format!("{argument}: {e}"))?;
            let files: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| format!("{argument}: {e}"))?;
            window.update(cx, |_, _, cx| crate::files::fake_changes(files, cx)).map_err(|e| e.to_string())
        }
        "findcode" => window.update(cx, |agents, window, cx| agents.search_code(argument.to_owned(), window, cx)).map_err(|e| e.to_string()),
        "loomdrestart" => window.update(cx, |agents, _, cx| agents.restart_loomd(cx)).map_err(|e| e.to_string()),
        "toast" => window.update(cx, |agents, _, cx| agents.show_toast(argument.to_owned(), cx)).map_err(|e| e.to_string()),
        "agent" => {
            let n: usize = argument.parse().map_err(|_| "agent:<n>")?;
            window
                .update(cx, |agents, window, cx| agents.focus_nth(n.saturating_sub(1), window, cx))
                .map_err(|e| e.to_string())?
        }
        "prompt" => {
            let agent = window.update(cx, |agents, _, _| agents.focused()).map_err(|e| e.to_string())?.ok_or("no agent")?;
            let text = argument.replace("\\n", "\n");
            conn::command("loom control", "send", serde_json::json!({ "agent": agent.to_string(), "text": text }));
            Ok(())
        }
        "fixture" => {
            let sources = fixture(Path::new(argument))?;
            window.update(cx, |agents, window, cx| agents.show_chat(sources, window, cx)).map_err(|e| e.to_string())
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
        "clip" => window
            .update(cx, |_, window, cx| {
                let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                println!("CLIP {}", text.replace('\n', "\\n"));
                let contexts: Vec<String> = window.context_stack().iter().map(|c| format!("{c:?}")).collect();
                println!("FOCUS {}", contexts.join(" > "));
                Ok::<(), String>(())
            })
            .map_err(|e| e.to_string())?,
        "fakestream" => {
            let text = std::fs::read_to_string(argument).map_err(|e| format!("{argument}: {e}"))?;
            window
                .update(cx, |agents, window, _| {
                    let chat = agents.chat().ok_or("no chat")?;
                    window.on_next_frame(move |window, cx| stream_frame(chat, text, 0, (Vec::new(), Vec::new()), None, window, cx));
                    Ok(())
                })
                .map_err(|e| e.to_string())?
        }
        "switchtest" | "coldswitch" => {
            let (a, b) = argument.split_once(',').ok_or_else(|| format!("{command}:<a.json>,<b.json>"))?;
            let (a, b) = (fixture(Path::new(a))?, fixture(Path::new(b))?);
            let cold = (command == "coldswitch").then(|| Rc::new([a.clone(), b.clone()]));
            window
                .update(cx, |agents, window, cx| {
                    let chats = [cx.new(|cx| Chat::fixed(a, cx)), cx.new(|cx| Chat::fixed(b, cx))];
                    agents.show(chats[0].clone(), cx);
                    switch_lap(cx.entity(), chats, cold, 0, Vec::new(), window, cx);
                })
                .map_err(|e| e.to_string())
        }
        "resizetest" => {
            let width = |w: &str| w.trim().parse::<f32>().ok().filter(|w| *w > 0.0).map(px);
            let widths = argument.split_once(',').and_then(|(a, b)| Some([width(a)?, width(b)?]));
            let widths = widths.ok_or("resizetest:<w1>,<w2> (widths above 0)")?;
            window
                .update(cx, |_, window, _| {
                    let start = window.viewport_size();
                    window.on_next_frame(move |window, _| resize_frame(widths, start, Vec::new(), None, 0, window));
                })
                .map_err(|e| e.to_string())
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

/// A chat fixture as conversation items, as loomd sends them: `[{"role", "text"}]` (the
/// toolkit bench's), or items as they are (`{"kind", …}`: tool calls with their content).
fn fixture(path: &Path) -> Result<Vec<serde_json::Value>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let entries: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(entries
        .into_iter()
        .enumerate()
        .map(|(i, mut e)| {
            if e.get("kind").is_none() {
                e = serde_json::json!({ "kind": e["role"], "text": e["text"] });
            }
            if e.get("id").is_none() {
                e["id"] = format!("f{i}").into();
            }
            e
        })
        .collect())
}

/// Characters a frame of a fake stream: about 1,400 a second at 60 Hz (a fast stream).
const STREAM_CHARS: usize = 24;

/// One frame of a fake stream: the reply grows by STREAM_CHARS, the frame times are noted, and
/// once the whole text has been shown for a frame they are printed.
fn stream_frame(chat: Entity<Chat>, text: String, shown: usize, mut frames: (Vec<f64>, Vec<f64>), last: Option<Instant>, window: &mut Window, cx: &mut App) {
    let now = Instant::now();
    if let Some(last) = last {
        frames.0.push(now.duration_since(last).as_secs_f64() * 1000.0);
    }
    if shown == text.len() {
        report("STREAM", frames.0);
        report("STREAM-UPDATE", frames.1);
        return;
    }
    let mut end = (shown + STREAM_CHARS).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    let started = Instant::now();
    chat.update(cx, |chat, cx| chat.stream_fake(&text[..end], end == text.len(), cx));
    frames.1.push(started.elapsed().as_secs_f64() * 1000.0);
    window.refresh();
    window.on_next_frame(move |window, cx| stream_frame(chat, text, end, frames, Some(now), window, cx));
}

/// Prints `<what> frames=… p50=…ms over25=…%` for frame times in ms.
fn report(what: &str, mut frames: Vec<f64>) {
    frames.sort_by(f64::total_cmp);
    let over = frames.iter().filter(|&&f| f > 25.0).count();
    let at = |q: usize| frames.get(frames.len() * q / 100).copied().unwrap_or_default();
    println!("{what} frames={} p50={:.2}ms p95={:.2}ms over25={:.2}%", frames.len(), at(50), at(95), 100.0 * over as f64 / frames.len().max(1) as f64);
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
        report("SCROLL", frames);
        return;
    }
    // Not ListState::scroll_by: from a bottom-aligned list's "at the end" anchor it doesn't move.
    list.set_offset_from_scrollbar(point(px(0.), -(above - px(50.)).max(px(0.))));
    window.refresh();
    window.on_next_frame(move |window, _| scroll_frame(list, frames, Some(now), window));
}

/// One frame of the resize test: note the time since the last frame, set the other width.
/// Only frames drawn at a new width count (a resize the platform hasn't applied yet draws the
/// old one); after 120 of them, or 600 frames in all, the window gets its width back.
fn resize_frame(widths: [Pixels; 2], start: Size<Pixels>, mut frames: Vec<f64>, last: Option<(Instant, Pixels)>, drawn: usize, window: &mut Window) {
    let (now, size) = (Instant::now(), window.viewport_size());
    if let Some((last, width)) = last
        && size.width != width
    {
        frames.push(now.duration_since(last).as_secs_f64() * 1000.0);
    }
    if frames.len() == 120 || drawn == 600 {
        report("RESIZE", frames);
        window.resize(start);
        return;
    }
    let next = if size.width == widths[0] { widths[1] } else { widths[0] };
    window.resize(gpui::size(next, size.height));
    window.refresh();
    window.on_next_frame(move |window, _| resize_frame(widths, start, frames, Some((now, size.width)), drawn + 1, window));
}

/// One lap of the switch test: after 600 ms, show the other chat and time it to the next frame.
/// Cold: the other chat built anew from its items first, inside the time.
fn switch_lap(agents: Entity<Agents>, mut chats: [Entity<Chat>; 2], cold: Option<Rc<[Vec<serde_json::Value>; 2]>>, n: usize, mut laps: Vec<f64>, window: &mut Window, cx: &App) {
    if n == 10 {
        laps.sort_by(f64::total_cmp);
        let what = if cold.is_some() { "COLDSWITCH" } else { "SWITCH" };
        println!("{what} laps={} p50={:.2}ms max={:.2}ms", laps.len(), laps[laps.len() / 2], laps[laps.len() - 1]);
        return;
    }
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            let _ = cx.update(|window, cx| {
                let next = (n + 1) % 2;
                let items = cold.as_ref().map(|items| items[next].clone());
                let started = Instant::now();
                if let Some(items) = items {
                    chats[next] = cx.new(|cx| Chat::fixed(items, cx));
                }
                agents.update(cx, |a, cx| a.show(chats[next].clone(), cx));
                // Next-frame callbacks run before that frame draws: the second one comes once the
                // frame showing the other chat has been presented (as the toolkit bench timed it).
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |window, cx| {
                        laps.push(started.elapsed().as_secs_f64() * 1000.0);
                        switch_lap(agents, chats, cold, n + 1, laps, window, cx);
                    });
                });
            });
        })
        .detach();
}
