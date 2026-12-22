//! What the window opens beside the chat: an export, a rewind, the terminal, review, the editor, files and the browser.

use super::*;

impl Agents {
    /// The conversation shown, as markdown, saved where the system's dialog says.
    pub(super) fn export_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.shown.clone() else {
            return self.show_toast("Open an agent to export its conversation.".into(), cx);
        };
        let text = chat.read(cx).markdown();
        let folder = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project).unwrap_or_else(loom_core::paths::home);
        let path = cx.prompt_for_new_path(&folder, Some("conversation.md"));
        cx.spawn_in(window, async move |this, cx| {
            if let Some(path) = crate::picker::chosen(path, crate::picker::NO_FILE_PICKER).await {
                let saved = std::fs::write(&path, text);
                this.update(cx, |a, cx| match saved {
                    Ok(()) => a.show_toast(format!("Saved {}", path.display()), cx),
                    Err(err) => a.show_error(format!("Not saved: {err}"), cx),
                })
                .ok();
            }
        })
        .detach();
    }

    /// Editing one of the user's messages: a copy of the conversation from before it, the
    /// message in its box to change; the files Claude changed since put back too, or not.
    pub(super) fn ask_rewind(&mut self, agent: u32, entry: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let rewind = move |files: bool| {
            let (entry, this) = (entry.clone(), this.clone());
            move |_: &mut Window, cx: &mut gpui::App| {
                // The copy, once it shows among the agents, opened (the agents there now are known).
                this.update(cx, |a, _| a.open_next_new = Some(a.agents().iter().map(|a| a.id).collect())).ok();
                conn::command("loom window", "rewind", json!({ "agent": agent.to_string(), "entry": entry, "files": files }));
            }
        };
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new("Edit from this message?", "A copy of the conversation from just before it opens beside this one, with the message in its box to change (or send as it is, to try again). This conversation is kept.", cx)
                .button("Cancel", |_, _| {}, cx)
                .button("Copy, files as they are", rewind(false), cx)
                .button("Copy, files back too", rewind(true), cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// Ctrl+`: the project's scratch terminal shown (made the first time, or again once its
    /// shell ended) and focused, or hidden (its shell goes on).
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_shown {
            self.terminal_shown = false;
            self.close_overlay(window, cx);
            return;
        }
        let Some(folder) = self.project_folder() else {
            return self.show_toast("Open a project first: the terminal starts in its folder".into(), cx);
        };
        self.show_terminal(folder, window, cx);
    }

    /// `folder`'s scratch terminal shown and focused (made the first time, or again once its
    /// shell ended).
    pub(super) fn show_terminal(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.terminals.get(&folder).is_none_or(|t| t.read(cx).exited);
        if gone {
            match crate::terminal::start(&folder) {
                Ok(started) => {
                    // (no observe: shown, it is a child view, so its redraws reach this one)
                    let term = cx.new(|cx| crate::terminal::Terminal::new(started, cx));
                    self.terminals.insert(folder.clone(), term);
                }
                Err(err) => return self.show_error(format!("No terminal: {err}"), cx),
            }
        }
        if let Some(term) = self.terminals.get(&folder) {
            term.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.terminal_shown = true;
        self.terminal_keyed = window.last_input_was_keyboard();
        self.terminal_folder = Some(folder);
        cx.notify();
    }

    /// Every change the focused agent made, in one view in place of the chat.
    pub(super) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.focused else {
            return self.show_toast("Open an agent to review its changes.".into(), cx);
        };
        self.leave_page(move |a, window, cx| a.show_review(agent, window, cx), window, cx);
    }

    fn show_review(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.new(|cx| crate::review::ReviewPage::new(agent, window, cx));
        cx.subscribe_in(&page, window, |a, _, _: &crate::review::Close, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
        })
        .detach();
        cx.subscribe(&page, |a, _, crate::review::Toasted(toast): &crate::review::Toasted, cx| a.put_toast(toast.clone(), cx)).detach();
        // the comments drafted in its box, the review closed: read over, then sent
        cx.subscribe_in(&page, window, |a, _, crate::review::Send(text): &crate::review::Send, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
            if let Some(chat) = a.shown.clone() {
                chat.update(cx, |c, cx| c.add_to_composer(text, window, cx));
            }
        })
        .detach();
        self.page = Some(page.into());
        self.view = View::Workshop;
        cx.notify();
    }

    /// `path` opened to edit, in place of the chat (Close, or picking an agent, leaves it).
    pub fn open_editor(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Open already, with its unsaved changes: shown, not read again over them.
        if self.editor_page().is_some_and(|p| p.read(cx).path() == path && p.read(cx).is_modified(cx)) {
            self.view = View::Workshop;
            return cx.notify();
        }
        self.leave_page(move |a, window, cx| a.show_editor(path, window, cx), window, cx);
    }

    fn show_editor(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // The file read beside the chat gives way to its editor.
        self.files.update(cx, |f, _| f.drop_file());
        let this = cx.entity().downgrade();
        crate::editor::EditorPage::open(path, window, cx, move |page, window, cx| {
            this.update(cx, |a, cx| {
                cx.subscribe_in(&page, window, |a, _, _: &crate::editor::Close, window, cx| {
                    a.page = None;
                    a.close_overlay(window, cx);
                })
                .detach();
                cx.subscribe(&page, |a, _, crate::editor::Saved(path): &crate::editor::Saved, cx| {
                    if a.files.read(cx).shown_path().as_ref() == Some(path) {
                        let fg = Theme::of(cx).fg.to_rgb();
                        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                        let path = path.clone();
                        a.files.update(cx, |f, cx| f.show(&path, fg, cx));
                    }
                })
                .detach();
                // (typed in the page shown while this file was read: asked about again)
                a.leave_page(
                    move |a, _, cx| {
                        a.page = Some(page.into());
                        a.view = View::Workshop;
                        cx.notify();
                    },
                    window,
                    cx,
                );
            })
            .ok();
        });
    }

    /// Ctrl+O: a file picked in the system's dialog, shown in the files panel.
    pub(super) fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(paths) = crate::picker::chosen(paths, crate::picker::NO_FILE_PICKER).await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |a, cx| {
                    let fg = Theme::of(cx).fg.to_rgb();
                    let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                    a.files.update(cx, |f, cx| f.show(&path, fg, cx));
                    a.files_open = true;
                    a.jobs_open = false;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Files dropped on a folder of the files panel's tree (debug: the test hook's way in).
    pub fn drop_on_tree(&mut self, folder: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.files.update(cx, |f, cx| f.drop_into(folder, paths, cx));
    }

    /// Files dropped on the chat shown (debug: the test hook's way in).
    pub fn drop_on_chat(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.shown.clone() {
            chat.update(cx, |c, cx| c.dropped(paths, window, cx));
        }
    }

    /// The browser running on `port`, live, in place of the chat (its Close goes back).
    pub fn show_browser(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        // shown already (an agent asking again): kept, its page and address as they are
        // (one whose browser stopped is made again: it connects to the new one)
        if self.page.clone().and_then(|p| p.downcast::<crate::browser::BrowserView>().ok()).is_some_and(|b| b.read(cx).port == port && !b.read(cx).ended()) {
            self.view = View::Workshop;
            return cx.notify();
        }
        self.leave_page(move |a, window, cx| a.open_browser_view(port, window, cx), window, cx);
    }

    fn open_browser_view(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::browser::BrowserView::new(port, window, cx));
        cx.subscribe_in(&view, window, |a, _, _: &crate::browser::Close, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
        })
        .detach();
        // an element picked: described in the agent's box, the browser closed, to read and send
        cx.subscribe_in(&view, window, |a, _, crate::browser::Picked(text): &crate::browser::Picked, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
            if let Some(chat) = a.shown.clone() {
                chat.update(cx, |c, cx| c.add_to_composer(text, window, cx));
            }
        })
        .detach();
        self.page = Some(view.into());
        self.view = View::Workshop;
        self.tell_browser_drivers(cx);
        cx.notify();
    }

    /// The browser shown: which agents drive it this turn (its pill with Stop).
    pub(crate) fn tell_browser_drivers(&self, cx: &mut Context<Self>) {
        let Some(view) = self.page.clone().and_then(|p| p.downcast::<crate::browser::BrowserView>().ok()) else { return };
        let port = view.read(cx).port;
        let drivers = self.agents().iter().filter(|a| a.browsing && loom_core::browser::port_of(&a.project) == port).map(|a| (a.id, a.title.clone())).collect();
        view.update(cx, |b, cx| b.set_drivers(drivers, cx));
    }

    /// `agent`'s project's browser (the focused agent's, without one): started if it isn't
    /// running, then shown (at `url`, when given).
    pub(super) fn open_browser(&mut self, agent: Option<u32>, url: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = agent.or(self.focused).and_then(|id| self.agents().iter().find(|a| a.id == id).map(|a| a.project.clone())) else {
            return self.show_toast("Open an agent to use its project's browser.".into(), cx);
        };
        // (started: loom waits for it to listen; its port is the project's, always the same)
        let (done, answer) = async_channel::bounded::<bool>(1);
        let started = project.clone();
        conn::command_then("loom window", "browser_open", json!({ "project": started.to_string_lossy() }), move |result| {
            let _ = done.try_send(result.is_some());
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(true) = answer.recv().await {
                let show = move |a: &mut Agents, window: &mut Window, cx: &mut Context<Agents>| {
                    a.show_browser(loom_core::browser::port_of(&project), window, cx);
                    if let (Some(url), Some(view)) = (&url, a.page.clone().and_then(|p| p.downcast::<crate::browser::BrowserView>().ok())) {
                        view.read(cx).navigate(url);
                    }
                };
                this.update_in(cx, |a, window, cx| a.leave_page(show, window, cx))
                .ok();
            }
        })
        .detach();
    }

    /// The folders that waited for loomd's agents, opened now.
    pub(super) fn open_pending_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for folder in std::mem::take(&mut self.pending_folders) {
            self.open_folder(&folder, window, cx);
        }
    }

    /// Shows a fixed conversation instead of an agent's (debug: a fixture).
    pub fn show_chat(&mut self, items: Vec<serde_json::Value>, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.new(|cx| Chat::fixed(items, cx));
        // What had the focus went with the chat shown before: the new one takes it.
        // Not one of the agents' chats, so render() doesn't mark it as on screen: marked here
        // (and a fixed one it replaces, unmarked).
        chat.update(cx, |chat, cx| {
            chat.set_visible(true);
            chat.focus(window, cx);
        });
        if let Some(old) = self.shown.replace(chat)
            && !self.chats.values().any(|c| *c == old)
        {
            old.update(cx, |c, _| c.set_visible(false));
        }
        cx.notify();
    }

    /// Shows `chat` (debug: the switch test).
    pub fn show(&mut self, chat: Entity<Chat>, cx: &mut Context<Self>) {
        self.shown = Some(chat);
        cx.notify();
    }

    /// The conversation shown.
    pub fn chat(&self) -> Option<Entity<Chat>> {
        self.shown.clone()
    }
}
