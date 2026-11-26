//! The Notes view (Ctrl+Shift+M, while Notes is on): the Notes chats (each an agent working in
//! the vault, drawn with the agents' chat), the past ones to open again, and the vault's notes
//! to read, with Scribe and the topics on the right (Ctrl+E hides or shows them). Ctrl+N starts
//! a new chat here; Alt+↑/↓ step through the chats.

use gpui::{
    App, Context, Entity, FontWeight, KeyBinding, Role, SharedString, Task, Window, actions, div,
    prelude::*, px,
};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use crate::chat::Chat;

actions!(notes, [NewChat, PreviousChat, NextChat, ToggleScribe]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewChat, Some("Notes")),
        KeyBinding::new("alt-up", PreviousChat, Some("Notes")),
        KeyBinding::new("alt-down", NextChat, Some("Notes")),
        // Here, ahead of the shell's files panel.
        KeyBinding::new("ctrl-e", ToggleScribe, Some("Notes")),
    ]);
}

pub struct Notes {
    chats: Option<Feed>,
    vault: Option<Feed>,
    /// The Notes chat open (its agent), or a note being read (its path and conversation-like
    /// view of its text).
    chat: Option<(u32, Entity<Chat>)>,
    note: Option<(String, Entity<Chat>)>,
    /// Scribe and the topics, on the right while shown.
    scribe: Entity<crate::scribe::ScribePanel>,
    scribe_shown: bool,
    /// Scribe's full history, shown in place of the chat while open.
    history: Option<Entity<crate::scribe::HistoryPage>>,
    /// The vault's folders opened in the list, each followed (`vault/<folder>`).
    folders: std::collections::HashMap<String, Feed>,
    /// Wakes the view when a followed feed changes.
    wake: async_channel::Sender<()>,
    _follow: Task<()>,
}

impl Notes {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Notes {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let (chats, vault) = (feed("notes_chats"), feed("vault/"));
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let alive = this.update(cx, |n, cx| {
                    for f in [&n.chats, &n.vault].into_iter().flatten().chain(n.folders.values()) {
                        f.update();
                    }
                    // A folder gone from the list (deleted, or its parent closed) is followed no more.
                    let listed: Vec<String> = n.vault_rows().iter().filter_map(|(_, e)| e["path"].as_str().map(str::to_owned)).collect();
                    n.folders.retain(|path, _| listed.contains(path));
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let scribe = cx.new(crate::scribe::ScribePanel::new);
        cx.subscribe_in(&scribe, window, |n, _, crate::scribe::ChatAbout(topic): &crate::scribe::ChatAbout, window, cx| n.open_with(json!({ "topic": topic }), window, cx)).detach();
        cx.subscribe_in(&scribe, window, |n, _, _: &crate::scribe::ShowHistory, window, cx| {
            let page = cx.new(|cx| crate::scribe::HistoryPage::new(window, cx));
            cx.subscribe(&page, |n, _, _: &crate::scribe::CloseHistory, cx| {
                n.history = None;
                cx.notify();
            })
            .detach();
            n.history = Some(page);
            cx.notify();
        })
        .detach();
        let notes = Notes { chats, vault, chat: None, note: None, scribe, scribe_shown: true, history: None, folders: std::collections::HashMap::new(), wake, _follow: follow };
        // The chat open in loomd (the current one), else a new one.
        let current = notes.past().into_iter().find(|c| c["current"].as_bool().unwrap_or(false)).and_then(|c| c["id"].as_str().map(str::to_owned));
        notes.open(current, window, cx);
        notes
    }

    fn past(&self) -> Vec<Value> {
        self.chats.as_ref().map(|f| f.items().clone()).unwrap_or_default()
    }

    /// Opens the Notes chat of `session` (none: a new one) and shows it.
    fn open(&self, session: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let params = match session {
            Some(session) => json!({ "session": session }),
            None => json!({}),
        };
        self.open_with(params, window, cx);
    }

    /// `notes_open` with `params` (a past chat's session, a topic to talk about, or neither:
    /// a new chat), and the chat it opens shown.
    pub fn open_with(&self, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Option<u32>>(1);
        conn::command_then("loom window", "notes_open", params, move |result| {
            let _ = done.try_send(result.and_then(|r| r["agent"].as_str().and_then(|a| a.parse().ok())));
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(agent)) = answer.recv().await {
                this.update_in(cx, |n, window, cx| {
                    let chat = cx.new(|cx| Chat::follow(agent, window, cx));
                    n.chat = Some((agent, chat));
                    n.note = None;
                    n.history = None;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Alt+↑/↓: the chat before or after the one open, among the past ones.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let past = self.past();
        if past.is_empty() {
            return;
        }
        let at = past.iter().position(|c| c["current"].as_bool().unwrap_or(false)).map_or(0, |i| i as isize);
        let next = (at + by).clamp(0, past.len() as isize - 1) as usize;
        let session = past[next]["id"].as_str().map(str::to_owned);
        self.open(session, window, cx);
    }

    /// A vault folder opened in the list (followed), or closed.
    fn toggle_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        if self.folders.remove(&folder).is_none() {
            let wake = self.wake.clone();
            if let Some(feed) = Feed::new(&format!("vault/{folder}"), move || {
                let _ = wake.try_send(());
            }) {
                self.folders.insert(folder, feed);
            }
        }
        cx.notify();
    }

    /// The vault's entries as the list shows them: the top level, and inside each opened
    /// folder its own, indented (depth, entry).
    fn vault_rows(&self) -> Vec<(usize, Value)> {
        fn add(rows: &mut Vec<(usize, Value)>, entries: &[Value], depth: usize, folders: &std::collections::HashMap<String, Feed>) {
            for e in entries {
                rows.push((depth, e.clone()));
                if e["kind"] == "folder"
                    && let Some(feed) = e["path"].as_str().and_then(|p| folders.get(p))
                    && depth < 8
                {
                    add(rows, &feed.items().clone(), depth + 1, folders);
                }
            }
        }
        let mut rows = Vec::new();
        let top = self.vault.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        add(&mut rows, &top, 0, &self.folders);
        rows
    }

    /// A note read: its text drawn as a reply would be (markdown), following the file.
    fn read(&mut self, path: String, cx: &mut Context<Self>) {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let Some(feed) = Feed::new(&format!("note/{path}"), move || {
            let _ = wake.try_send(());
        }) else {
            return;
        };
        let shown = path.clone();
        let view = cx.new(|cx| Chat::fixed(Vec::new(), cx));
        let (target, keep) = (view.clone(), path.clone());
        cx.spawn(async move |this, cx| {
            loop {
                let text = feed.items().iter().find(|i| i["id"] == "note").and_then(|i| i["text"].as_str().map(str::to_owned));
                if let Some(text) = text {
                    target.update(cx, |chat, cx| chat.show_text(&text, cx));
                }
                if woken.recv().await.is_err() || this.update(cx, |n, _| n.note.as_ref().is_some_and(|(p, _)| *p == keep)).ok() != Some(true) {
                    break;
                }
                feed.update();
            }
        })
        .detach();
        self.note = Some((shown, view));
        self.history = None;
        cx.notify();
    }
}

impl Render for Notes {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let heading = |text: String| div().px(px(10.)).pt(px(10.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(text);
        let row = |id: SharedString, label: String, selected: bool| {
            div()
                .id(id)
                .role(Role::ListItem)
                .aria_label(label.clone())
                .aria_selected(selected)
                .tab_index(0)
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .truncate()
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.bubble))
                .hover(|d| d.bg(theme.pane))
                .focus_visible(|d| d.bg(theme.pane))
                .child(label)
        };
        let past = self.past();
        let vault = self.vault_rows();
        let reading = self.note.as_ref().map(|(p, _)| p.clone());
        let side = div()
            .id("notes-side")
            .w(px(260.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p(px(6.))
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.line)
            .child(row("new-chat".into(), "+ New chat (Ctrl+N)".into(), false).on_click(cx.listener(|n, _, window, cx| n.open(None, window, cx))))
            .child(heading(format!("Chats · {}", past.len())))
            .children(past.iter().take(60).enumerate().map(|(i, c)| {
                let session = c["id"].as_str().map(str::to_owned);
                let title = c["title"].as_str().unwrap_or("A Notes chat").to_owned();
                row(SharedString::from(format!("notes-chat-{i}")), title, c["current"].as_bool().unwrap_or(false))
                    .on_click(cx.listener(move |n, _, window, cx| n.open(session.clone(), window, cx)))
            }))
            .child(heading(format!("Vault · {}", self.vault.as_ref().map_or(0, |f| f.items().len()))))
            .children(vault.iter().take(400).enumerate().map(|(i, (depth, e))| {
                let path = e["path"].as_str().unwrap_or_default().to_owned();
                let (is_note, is_folder) = (e["kind"] == "note", e["kind"] == "folder");
                let opened = self.folders.contains_key(&path);
                let label = if is_folder {
                    format!("{} {}", if opened { "▾" } else { "▸" }, e["name"].as_str().unwrap_or_default())
                } else {
                    e["title"].as_str().or(e["name"].as_str()).unwrap_or_default().to_owned()
                };
                let open = path.clone();
                row(SharedString::from(format!("vault-{i}")), label, reading.as_deref() == Some(path.as_str()))
                    .pl(px(10. + 14. * *depth as f32))
                    .when(is_folder, |d| d.aria_expanded(opened).on_click(cx.listener(move |n, _, _, cx| n.toggle_folder(open.clone(), cx))))
                    .when(is_note, |d| {
                        let open = path.clone();
                        d.on_click(cx.listener(move |n, _, _, cx| n.read(open.clone(), cx)))
                    })
            }));
        let main = match (&self.note, &self.chat) {
            _ if self.history.is_some() => self.history.clone().expect("checked").into_any_element(),
            (Some((path, view)), _) => div().size_full().flex().flex_col().child(div().px(px(16.)).pt(px(10.)).font_weight(FontWeight::BOLD).child(path.clone())).child(div().flex_1().min_h_0().child(view.clone())).into_any_element(),
            (None, Some((_, chat))) => chat.clone().into_any_element(),
            (None, None) => div().p(px(16.)).text_color(theme.quiet).child("Opening a Notes chat… (Notes must be on, with a vault: Settings → Add-ons)").into_any_element(),
        };
        div()
            .id("notes")
            .role(Role::Region)
            .aria_label("Notes")
            .key_context("Notes")
            .on_action(cx.listener(|n, _: &NewChat, window, cx| n.open(None, window, cx)))
            .on_action(cx.listener(|n, _: &PreviousChat, window, cx| n.step(-1, window, cx)))
            .on_action(cx.listener(|n, _: &NextChat, window, cx| n.step(1, window, cx)))
            .on_action(cx.listener(|n, _: &ToggleScribe, _, cx| {
                n.scribe_shown = !n.scribe_shown;
                cx.notify();
            }))
            .size_full()
            .flex()
            .child(side)
            .child(div().flex_1().min_w_0().h_full().child(main))
            .when(self.scribe_shown, |d| d.child(self.scribe.clone()))
    }
}
