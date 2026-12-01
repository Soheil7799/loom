//! The launcher: `loom launcher`, bound to a key in the desktop's own keyboard settings (loom
//! can't take a global key on Wayland), opens a small palette over every other window, even
//! while loom's is hidden: capture a note, start an agent, go to one, find code by meaning, or
//! open loom. A Wayland layer-shell surface (top centre, holding the keyboard); where the
//! compositor has none (GNOME, X11), a small window of its own. Esc closes it, the key again
//! too, and so does it losing the focus. What needs loom's window brings that forward.

use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{App, AppContext as _, Bounds, Context, DismissEvent, Entity, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, size};
use loom_ui::theme::Theme;
use serde_json::json;

use crate::agents::Agents;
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
    let size = size(px(580.), px(460.));
    let build = move |framed: bool| move |window: &mut Window, cx: &mut App| cx.new(|cx| Launcher::new(main, framed, window, cx));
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
        // Another window taking the focus: gone, as Esc does.
        cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                window.remove_window();
            }
        })
        .detach();
        let items = vec![
            Item::new("capture", "Capture a note…").keywords("thought inbox board card"),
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
                ("capture", _) => self.show(Step::Note, cx.new(|cx| Picker::ask("Capture a note", "The thought, then Enter", window, cx)), window, cx),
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
                    return self.capture(id, None, window, cx);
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
            Step::Board(note) => self.capture(note, Some(id), window, cx),
        }
    }

    /// `note` kept as `loom capture` keeps it, off the window's thread (it waits on loomd). A
    /// refusal shows in loom's window with the note, so nothing typed is lost.
    fn capture(&mut self, note: String, project: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let main = self.main;
        let kept = cx.background_spawn({
            let note = note.clone();
            async move { loom_core::capture::capture(&note, project) }
        });
        cx.spawn(async move |_, cx| {
            if let Err(err) = kept.await {
                main.update(cx, |agents, window, cx| {
                    window.activate_window();
                    agents.show_error(format!("The note wasn't kept ({err}). The note: {note}"), cx);
                })
                .ok();
            }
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
