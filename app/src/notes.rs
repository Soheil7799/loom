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

actions!(notes, [NewChat, PreviousChat, NextChat, CloseNote]);

/// The Notes view's tools on the right, picked from the window's strip.
#[derive(Clone, Copy, PartialEq)]
pub enum Tool {
    Scribe,
    Vault,
    Topics,
    History,
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewChat, Some("Notes")),
        KeyBinding::new("alt-up", PreviousChat, Some("Notes")),
        KeyBinding::new("alt-down", NextChat, Some("Notes")),
        KeyBinding::new("escape", CloseNote, Some("Notes")),
    ]);
}

pub struct Notes {
    /// The view's own focus (its keys: Ctrl+N a new chat, Alt+↑/↓ the chats).
    pub focus_handle: gpui::FocusHandle,
    chats: Option<Feed>,
    vault: Option<Feed>,
    /// The Notes chat open (its agent), or a note being read (its path and conversation-like
    /// view of its text).
    chat: Option<(u32, Entity<Chat>)>,
    note: Option<(String, Entity<Chat>)>,
    /// Scribe and the topics, on the right while shown.
    scribe: Entity<crate::scribe::ScribePanel>,
    /// The note being edited (its editor in place of its reading), if one is.
    editing: Option<Entity<crate::editor::EditorPage>>,
    /// The tool shown on the right (the window's strip picks it).
    pub tool: Tool,
    /// Scribe's full history (the History tool), made the first time it shows.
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
        let scribe = cx.new(|cx| {
            let mut panel = crate::scribe::ScribePanel::new(cx);
            (panel.fill, panel.tabs) = (true, false);
            panel
        });
        cx.subscribe_in(&scribe, window, |n, _, crate::scribe::ChatAbout(topic): &crate::scribe::ChatAbout, window, cx| n.open_with(json!({ "topic": topic }), window, cx)).detach();
        // Its Full history button: the History tool.
        cx.subscribe_in(&scribe, window, |n, _, _: &crate::scribe::ShowHistory, window, cx| n.pick(Tool::History, window, cx)).detach();
        let mut notes = Notes { focus_handle: cx.focus_handle(), chats, vault, chat: None, note: None, editing: None, scribe, tool: Tool::Scribe, history: None, folders: std::collections::HashMap::new(), wake, _follow: follow };
        // The chat open in loomd (the current one), else a new one.
        let current = notes.past().into_iter().find(|c| c["current"].as_bool().unwrap_or(false)).and_then(|c| c["id"].as_str().map(str::to_owned));
        notes.open(current, window, cx);
        notes
    }

    fn past(&self) -> Vec<Value> {
        self.chats.as_ref().map(|f| f.items().clone()).unwrap_or_default()
    }

    /// Opens the Notes chat of `session` (none: a new one) and shows it.
    pub fn open(&mut self, session: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let params = match session {
            Some(session) => json!({ "session": session }),
            None => json!({}),
        };
        self.open_with(params, window, cx);
    }

    /// `notes_open` with `params` (a past chat's session, a topic to talk about, or neither:
    /// a new chat), and the chat it opens shown (a note with unsaved changes asks first).
    pub fn open_with(&mut self, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_editor(move |n, window, cx| n.open_chat(params, window, cx), window, cx);
    }

    fn open_chat(&mut self, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Option<u32>>(1);
        conn::command_then("loom window", "notes_open", params, move |result| {
            let _ = done.try_send(result.and_then(|r| r["agent"].as_str().and_then(|a| a.parse().ok())));
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(agent)) = answer.recv().await {
                this.update_in(cx, |n, window, cx| {
                    let chat = cx.new(|cx| Chat::follow(agent, window, cx));
                    // The Notes chat shows whenever Notes does: its replies paced in.
                    chat.update(cx, |c, _| c.set_visible(true));
                    n.chat = Some((agent, chat));
                    n.note = None;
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

    /// Whether the note being edited has changes not yet saved.
    pub fn unsaved(&self, cx: &App) -> bool {
        self.editing.as_ref().is_some_and(|p| p.read(cx).is_modified(cx))
    }

    /// `then` once the note being edited may go (`editor::leave`), its editor gone.
    fn leave_editor(&mut self, then: impl FnOnce(&mut Notes, &mut Window, &mut Context<Notes>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        crate::editor::leave(
            self.editing.clone(),
            self,
            |n, window, cx| {
                n.editing = None;
                then(n, window, cx);
            },
            window,
            cx,
        );
    }

    /// The note read closed: back to the chat.
    fn close_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.note.take().is_none() {
            return cx.propagate();
        }
        match &self.chat {
            Some((_, chat)) => chat.clone().update(cx, |chat, cx| chat.focus(window, cx)),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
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
        let (target, keep) = (view.clone(), path);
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
        cx.notify();
    }
}

impl Notes {
    fn row(id: SharedString, label: String, selected: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .role(Role::ListItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .tab_index(0)
            .mx(px(8.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(6.))
            .truncate()
            .cursor_pointer()
            .when(selected, |d| d.bg(theme.selected()))
            .when(!selected, |d| d.hover(|d| d.bg(theme.hover())))
            .active(|d| d.bg(theme.pressed()))
            .focus_visible(|d| d.bg(theme.fg.opacity(0.06)))
            .child(label)
    }

    /// The note read opened to edit, in loom's editor (its file in the vault).
    fn edit_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((path, _)), Some(vault)) = (self.note.clone(), loom_core::vault::current()) else { return };
        let this = cx.entity().downgrade();
        crate::editor::EditorPage::open(vault.join(&path), window, cx, move |page, window, cx| {
            this.update(cx, |n, cx| {
                // Closed: the note read again (its new text), in place of the editor.
                // (a link followed in the editor: the note it ended on)
                cx.subscribe_in(&page, window, move |n, page, _: &crate::editor::Close, _, cx| {
                    let last = loom_core::vault::current().and_then(|v| page.read(cx).path().strip_prefix(v).ok().map(|p| p.to_string_lossy().into_owned()));
                    n.editing = None;
                    n.read(last.unwrap_or_else(|| path.clone()), cx);
                })
                .detach();
                n.editing = Some(page);
                cx.notify();
            })
            .ok();
        });
    }

    /// Tool `tool` shown on the right: the topics asked for again, the history read anew (it
    /// is made each time it opens, and dropped when it closes).
    pub fn pick(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.tool = tool;
        if matches!(tool, Tool::Scribe | Tool::Topics) {
            let topics = tool == Tool::Topics;
            self.scribe.update(cx, |p, cx| p.show_topics(topics, cx));
        }
        self.history = (tool == Tool::History).then(|| {
            let page = cx.new(|cx| crate::scribe::HistoryPage::new(window, cx));
            // Its Close: back to Scribe.
            cx.subscribe(&page, |n, _, _: &crate::scribe::CloseHistory, cx| {
                n.tool = Tool::Scribe;
                n.history = None;
                cx.notify();
            })
            .detach();
            page
        });
        cx.notify();
    }

    /// The view's keys on an element of the window's (the left sidebar's chats list): the
    /// same as on the view itself.
    fn keys(el: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        el.key_context("Notes")
            .on_action(cx.listener(|n, _: &NewChat, window, cx| n.open(None, window, cx)))
            .on_action(cx.listener(|n, _: &PreviousChat, window, cx| n.step(-1, window, cx)))
            .on_action(cx.listener(|n, _: &NextChat, window, cx| n.step(1, window, cx)))
            .on_action(cx.listener(|n, _: &CloseNote, window, cx| n.close_note(window, cx)))
    }

    /// The window's left sidebar in the Notes view: the chats (New chat is at its foot).
    pub fn side(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::of(cx);
        let past = self.past();
        Self::keys(div().id("notes-side"), cx)
            .role(Role::List)
            .aria_label("Notes chats")
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().mx(px(18.)).pt(px(4.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(if past.is_empty() { "Chats".to_owned() } else { format!("Chats · {}", past.len()) }))
            // (none yet: what the list will hold, not a bare zero)
            .when(past.is_empty() && self.chats.as_ref().is_none_or(Feed::synced), |d| d.child(div().mx(px(18.)).pt(px(4.)).text_size(px(13.)).text_color(theme.quiet).child("No chats yet. Ask your notes something: each chat is kept here.")))
            .children(past.iter().take(80).enumerate().map(|(i, c)| {
                let session = c["id"].as_str().map(str::to_owned);
                let title = c["title"].as_str().unwrap_or("A Notes chat").to_owned();
                Self::row(SharedString::from(format!("notes-chat-{i}")), title, c["current"].as_bool().unwrap_or(false), &theme).on_click(cx.listener(move |n, _, window, cx| n.open(session.clone(), window, cx)))
            }))
            .into_any_element()
    }

    /// The Notes view's tool on the right: Scribe, the vault, the topics, or the history.
    pub fn panel(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::of(cx);
        match self.tool {
            Tool::Scribe | Tool::Topics => self.scribe.clone().into_any_element(),
            Tool::History => match &self.history {
                Some(page) => page.clone().into_any_element(),
                None => div().p(px(12.)).text_color(theme.quiet).child("Opening the history…").into_any_element(),
            },
            Tool::Vault => {
                let vault = self.vault_rows();
                let answered = self.vault.as_ref().is_none_or(Feed::synced);
                let reading = self.note.as_ref().map(|(p, _)| p.clone());
                Self::keys(div().id("vault"), cx)
                    .role(Role::Tree)
                    .aria_label("The vault")
                    .size_full()
                    .overflow_y_scroll()
                    .py(px(4.))
                    .when(vault.is_empty() && !answered, |d| d.child(crate::files::loading("vault-loading", &theme)))
                    .when(vault.is_empty() && answered, |d| d.child(div().p(px(12.)).text_color(theme.quiet).child("No vault: Settings → Add-ons → Notes picks one.")))
                    .children(vault.iter().take(600).enumerate().map(|(i, (depth, e))| {
                        let path = e["path"].as_str().unwrap_or_default().to_owned();
                        let (is_note, is_folder) = (e["kind"] == "note", e["kind"] == "folder");
                        let opened = self.folders.contains_key(&path);
                        let name = if is_folder { e["name"].as_str() } else { e["title"].as_str().or(e["name"].as_str()) }.unwrap_or_default().to_owned();
                        let open = path.clone();
                        Self::row(SharedString::from(format!("vault-{i}")), String::new(), reading.as_deref() == Some(path.as_str()), &theme)
                            .role(Role::TreeItem)
                            .aria_label(name.clone())
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .pl(px(10. + 14. * *depth as f32))
                            .child(if is_folder {
                                crate::icons::icon(if opened { crate::icons::CHEVRON_DOWN } else { crate::icons::CHEVRON_RIGHT }, theme.quiet, 12.).into_any_element()
                            } else {
                                div().w(px(12.)).into_any_element()
                            })
                            .child(div().truncate().child(name))
                            .when(is_folder, |d| d.aria_expanded(opened).on_click(cx.listener(move |n, _, _, cx| n.toggle_folder(open.clone(), cx))))
                            .when(is_note, |d| {
                                let open = path.clone();
                                d.on_click(cx.listener(move |n, _, window, cx| {
                                    let open = open.clone();
                                    n.leave_editor(move |n, _, cx| n.read(open, cx), window, cx);
                                }))
                            })
                    }))
                    .into_any_element()
            }
        }
    }
}

impl Render for Notes {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let main = match (&self.editing, &self.note, &self.chat) {
            (Some(editor), ..) => editor.clone().into_any_element(),
            (None, Some((path, view)), _) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(20.))
                        .py(px(10.))
                        .border_b_1()
                        .border_color(theme.line)
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(path.clone()))
                        .child(loom_ui::button::small("edit-note", "Edit", &theme, {
                            let this = cx.entity().downgrade();
                            move |window, cx| {
                                this.update(cx, |n, cx| n.edit_note(window, cx)).ok();
                            }
                        }))
                        .child(
                            loom_ui::button::small("close-note", "Close", &theme, {
                                let this = cx.entity().downgrade();
                                move |window, cx| {
                                    this.update(cx, |n, cx| n.close_note(window, cx)).ok();
                                }
                            })
                            .map(|b| crate::tips::tip(b, "Back to the chat", Some("Esc"))),
                        ),
                )
                .child(div().flex_1().min_h_0().child(view.clone()))
                .into_any_element(),
            (None, None, Some((_, chat))) => chat.clone().into_any_element(),
            (None, None, None) => div().p(px(16.)).text_color(theme.quiet).child("Opening a Notes chat… (Notes must be on, with a vault: Settings → Notes)").into_any_element(),
        };
        Self::keys(div().id("notes"), cx)
            .role(Role::Region)
            .aria_label("Notes")
            .track_focus(&self.focus_handle)
            .size_full()
            .child(main)
    }
}
