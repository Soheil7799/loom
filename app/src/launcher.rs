//! The launcher: `loom launcher`, bound to a key in the desktop's own keyboard settings (loom
//! can't take a global key on Wayland), opens a small palette over every other window, even
//! while loom's is hidden: capture a note, start an agent, go to one, find code by meaning, or
//! open loom. A Wayland layer-shell surface (top centre, holding the keyboard); where the
//! compositor has none (GNOME, X11), a small window of its own. Esc closes it, the key again
//! too, and (the layer-shell one) another window taking the focus. A note it closes on is kept
//! as a draft, offered the next time. What needs loom's window brings that forward.

use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{App, AppContext as _, Bounds, Context, DismissEvent, Entity, Global, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, size};
use loom_ui::theme::Theme;
use serde_json::json;

use crate::agents::{Agents, TextScale};
use crate::picker::{Item, Picked, Picker};

/// What the picker shown asks for.
enum Step {
    /// The launcher's entries, and the pages they push (projects, agents).
    Menu,
    /// The note's words.
    Note,
    /// The project whose board the note goes on (Notes off).
    Board(String),
    /// Words to find code by.
    Meaning,
}

/// A note the launcher closed on, before it was kept: offered the next time it opens.
#[derive(Default)]
struct Draft(String);

impl Global for Draft {}

/// What closing at `step`, with `typed` in the box, leaves as the draft: the note's words.
fn draft_of(step: &Step, typed: String) -> Option<String> {
    match step {
        Step::Note if !typed.trim().is_empty() => Some(typed),
        Step::Board(note) => Some(note.clone()),
        _ => None,
    }
}

pub struct Launcher {
    main: WindowHandle<Agents>,
    picker: Entity<Picker>,
    step: Step,
    /// In a window of its own (no layer-shell): it paints its background, not the desktop's.
    framed: bool,
}

/// The launcher open now, if one is.
pub fn open(cx: &App) -> Option<WindowHandle<Launcher>> {
    cx.windows().into_iter().find_map(|w| w.downcast::<Launcher>())
}

/// Opens the launcher for loom's window `main`, or closes the one open (its key pressed again:
/// the way out of a surface holding the keyboard).
pub fn toggle(main: WindowHandle<Agents>, cx: &mut App) {
    if let Some(shown) = open(cx) {
        shown.update(cx, |_, window, _| window.remove_window()).ok();
        return;
    }
    // As big as loom's own window draws things.
    let zoom = TextScale::of(cx);
    let size = size(px(580.) * zoom, px(460.) * zoom);
    let build = move |framed: bool| {
        move |window: &mut Window, cx: &mut App| {
            window.set_zoom(zoom, cx);
            cx.new(|cx| Launcher::new(main, framed, window, cx))
        }
    };
    let layer = WindowOptions {
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "loom-launcher".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            exclusive_zone: None,
            exclusive_edge: None,
            margin: Some((px(120.), px(0.), px(0.), px(0.))),
            // Exclusive, not on demand: compositors give an on-demand surface the keys only
            // once it is clicked, and a launcher is for typing at once.
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size })),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    // (X11 has no layer-shell, and GPUI there would open it as a plain window, unpainted)
    let refused = match (cx.compositor_name() == "Wayland").then(|| cx.open_window(layer, build(false))) {
        Some(Ok(_)) => return,
        Some(Err(err)) => Some(err),
        None => None,
    };
    if let Some(err) = refused {
        eprintln!("loom: the launcher opens as a window ({err})");
    }
    let window = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        titlebar: Some(TitlebarOptions { title: Some("loom launcher".into()), ..Default::default() }),
        is_resizable: false,
        ..Default::default()
    };
    if let Err(err) = cx.open_window(window, build(true)) {
        eprintln!("loom: no launcher: {err}");
    }
}

impl Launcher {
    fn new(main: WindowHandle<Agents>, framed: bool, window: &mut Window, cx: &mut Context<Self>) -> Launcher {
        // The layer-shell one: another window taking the focus closes it, as Esc does (once it
        // had the focus: at a cold start loom's window opening takes it first). A window of its
        // own stays, so a note isn't cut short by Alt+Tab.
        if !framed {
            let mut had_focus = false;
            cx.observe_window_activation(window, move |_, window, _| {
                if window.is_window_active() {
                    had_focus = true;
                } else if had_focus {
                    window.remove_window();
                }
            })
            .detach();
        }
        // However it closes, a note not yet kept stays as the draft.
        cx.on_release(|launcher, cx| {
            if let Some(note) = draft_of(&launcher.step, launcher.picker.read(cx).typed(cx)) {
                cx.set_global(Draft(note));
            }
        })
        .detach();
        let draft = cx.try_global::<Draft>().map(|d| d.0.trim()).filter(|d| !d.is_empty()).map(|d| d.lines().next().unwrap_or_default().chars().take(48).collect::<String>());
        let capture = match draft {
            Some(draft) => format!("Finish the note: {draft}…"),
            None => "Capture a note…".to_owned(),
        };
        let items = vec![
            Item::new("capture", capture).keywords("thought inbox board card draft"),
            Item::new("new", "New agent…").keywords("start project"),
            Item::new("go", "Go to an agent…").keywords("switch"),
            Item::new("meaning", "Find code by meaning…").keywords("search"),
            Item::new("open", "Open loom").keywords("show window"),
        ];
        let picker = Self::listen(cx.new(|cx| Picker::new("loom", items, window, cx)), window, cx);
        Launcher { main, picker, step: Step::Menu, framed }
    }

    /// `picker`, its choices coming to `picked` and its Esc closing the launcher.
    fn listen(picker: Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) -> Entity<Picker> {
        cx.subscribe_in(&picker, window, |launcher, picker, Picked(id): &Picked, window, cx| launcher.picked(id.clone(), picker, window, cx)).detach();
        cx.subscribe_in(&picker, window, |_, _, _: &DismissEvent, window, _| window.remove_window()).detach();
        picker
    }

    /// `picker` shown in place of the one before, asking for `step`.
    fn show(&mut self, step: Step, picker: Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = Self::listen(picker, window, cx);
        self.step = step;
        cx.notify();
    }

    fn picked(&mut self, id: String, picker: &Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) {
        let (agents, projects) = self.main.read(cx).map(|a| (a.agents(), a.projects())).unwrap_or_default();
        let projects = || projects.iter().map(|p| (p.path.to_string_lossy().into_owned(), p.name.clone())).collect::<Vec<_>>();
        match std::mem::replace(&mut self.step, Step::Menu) {
            Step::Menu => match id.split_once(':').unwrap_or((&id, "")) {
                ("capture", _) => {
                    // The draft moves into the box: closing again keeps it again (on_release).
                    let draft = if cx.try_global::<Draft>().is_some() { cx.remove_global::<Draft>().0 } else { Default::default() };
                    let ask = cx.new(|cx| {
                        let mut p = Picker::ask("Capture a note", "The thought, then Enter", window, cx);
                        p.set_typed(&draft, cx);
                        p
                    });
                    self.show(Step::Note, ask, window, cx);
                }
                ("meaning", _) => self.show(Step::Meaning, cx.new(|cx| Picker::ask("Find code by meaning", "Describe what you're looking for, then Enter", window, cx)), window, cx),
                ("new", "") => {
                    let items = projects().into_iter().map(|(path, name)| Item::new(format!("new:{path}"), name)).collect();
                    picker.update(cx, |p, cx| p.push("New agent in", items, cx));
                }
                ("go", "") => {
                    let items = agents.iter().map(|a| Item::new(format!("agent:{}", a.id), format!("{} · {}", a.title, a.project_name))).collect();
                    picker.update(cx, |p, cx| p.push("Go to an agent", items, cx));
                }
                ("new", folder) => {
                    let folder = folder.to_owned();
                    self.raise(window, cx, move |agents, window, cx| agents.run_then_focus("new_agent", json!({ "folder": folder }), window, cx));
                }
                ("agent", agent) => {
                    if let Ok(agent) = agent.parse::<u32>() {
                        self.raise(window, cx, move |agents, window, cx| agents.focus(agent, window, cx));
                    }
                }
                _ => self.raise(window, cx, |_, _, _| {}),
            },
            Step::Meaning => self.raise(window, cx, move |agents, window, cx| agents.search_code(id, window, cx)),
            Step::Note => {
                let settings = loom_core::settings::get();
                if settings.notes_enabled && !settings.notes_vault.trim().is_empty() {
                    let vault = settings.notes_vault.clone();
                    return self.capture(id, move |note| loom_core::capture::to_vault(note, &vault), window, cx);
                }
                let items: Vec<Item> = projects().into_iter().map(|(path, name)| Item::new(path, name)).collect();
                if items.is_empty() {
                    let why = format!("The note has nowhere to go: turn Notes on (its vault's Inbox.md) or open a project (its board). The note: {id}");
                    return self.raise(window, cx, move |agents, _, cx| agents.show_error(why, cx));
                }
                let boards = cx.new(|cx| {
                    let mut p = Picker::new("Which project's board?", items, window, cx);
                    p.set_placeholder("The project whose board gets the note", cx);
                    p
                });
                self.show(Step::Board(id), boards, window, cx);
            }
            Step::Board(note) => self.capture(note, move |note| loom_core::capture::capture(note, Some(id)), window, cx),
        }
    }

    /// `note` kept by `keep`, off the window's thread (it may wait on loomd), said in loom's
    /// window. A refusal shows there with the note, so nothing typed is lost.
    fn capture(&mut self, note: String, keep: impl FnOnce(&str) -> Result<String, String> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let main = self.main;
        let kept = cx.background_spawn({
            let note = note.clone();
            async move { keep(&note) }
        });
        cx.spawn(async move |_, cx| {
            let kept = kept.await;
            main.update(cx, |agents, window, cx| match kept {
                Ok(said) => agents.show_toast(said, cx),
                Err(err) => {
                    window.activate_window();
                    agents.show_error(format!("The note wasn't kept ({err}). The note: {note}"), cx);
                }
            })
            .ok();
        })
        .detach();
        window.remove_window();
    }

    /// loom's window brought forward, `then` done there, and the launcher gone.
    fn raise(&self, window: &mut Window, cx: &mut Context<Self>, then: impl FnOnce(&mut Agents, &mut Window, &mut Context<Agents>)) {
        self.main
            .update(cx, |agents, main, cx| {
                main.activate_window();
                then(agents, main, cx);
            })
            .ok();
        window.remove_window();
    }
}

impl Render for Launcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().justify_center().when(self.framed, |d| d.bg(Theme::of(cx).window)).child(self.picker.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_closed_on_stays_as_the_draft() {
        assert_eq!(draft_of(&Step::Note, "call the bank".into()).as_deref(), Some("call the bank"));
        assert_eq!(draft_of(&Step::Note, "  \n".into()), None, "nothing typed: no draft");
        assert_eq!(draft_of(&Step::Board("call the bank".into()), String::new()).as_deref(), Some("call the bank"), "closed while choosing the board");
        assert_eq!(draft_of(&Step::Menu, "go".into()), None);
        assert_eq!(draft_of(&Step::Meaning, "parser".into()), None);
    }
}
