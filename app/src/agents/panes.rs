//! Split view: each agent's chat, the panes laid out, added, closed and saved as sets.

use super::*;

impl Agents {
    /// The chat of `agent`, made if it isn't yet.
    pub(super) fn chat_of(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) -> Entity<Chat> {
        if let Some(chat) = self.chats.get(&agent) {
            return chat.clone();
        }
        let chat = cx.new(|cx| Chat::follow(agent, window, cx));
        // Edit from here, under one of the user's messages: how, asked.
        cx.subscribe_in(&chat, window, |a, _, crate::chat::Rewind(agent, entry): &crate::chat::Rewind, window, cx| a.ask_rewind(*agent, entry.clone(), window, cx)).detach();
        cx.subscribe_in(&chat, window, |a, _, crate::chat::AskTrust(agent): &crate::chat::AskTrust, window, cx| {
            if let Some(cwd) = a.agent_item(*agent)["cwd"].as_str().map(PathBuf::from) {
                a.trust_project(&cwd, window, cx);
            }
        })
        .detach();
        // A press in a pane of split view: its agent in front. The keyboard follows (its
        // composer) unless the press put it in the pane already (a form's box, the find box).
        cx.subscribe_in(&chat, window, move |a, chat, _: &crate::chat::Pressed, window, cx| {
            if a.panes.contains(&agent) && a.focused != Some(agent) {
                if chat.read(cx).holds_focus(window, cx) {
                    a.bring_forward(agent, window, cx);
                } else {
                    a.focus(agent, window, cx);
                }
            }
        })
        .detach();
        // Review all, above the composer: every change in one view.
        // A file a call worked on: shown in the files panel.
        cx.subscribe(&chat, |a, _, crate::chat::OpenFile(path, line): &crate::chat::OpenFile, cx| {
            let fg = Theme::of(cx).fg.to_rgb();
            let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
            a.files.update(cx, |f, cx| match line {
                Some(line) => f.show_at(path, *line, fg, cx),
                None => f.show(path, fg, cx),
            });
            a.files_open = true;
            a.jobs_open = false;
            cx.notify();
        })
        .detach();
        // A link (a folder's, or its menu's Show in the Files panel): selected in the tree, when
        // it is in the panel's project.
        cx.subscribe(&chat, |a, _, crate::chat::RevealFile(path): &crate::chat::RevealFile, cx| {
            if !a.files.read(cx).project_dir().is_some_and(|root| path.starts_with(root)) {
                return a.show_toast("Not in this project's files".into(), cx);
            }
            a.files.update(cx, |f, cx| f.reveal_in_tree(path, cx));
            a.files_open = true;
            a.jobs_open = false;
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&chat, window, |a, _, crate::chat::OpenInBrowser(agent, url): &crate::chat::OpenInBrowser, window, cx| {
            a.open_browser(*agent, Some(url.clone()), window, cx);
        })
        .detach();
        // A link's file that runs a program, to open with its app: asked first.
        cx.subscribe_in(&chat, window, |a, _, crate::chat::ConfirmOpen(path): &crate::chat::ConfirmOpen, window, cx| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let path = path.clone();
            let dialog = cx.new(|cx| {
                loom_ui::dialog::Dialog::new(format!("This runs a program: {name}. Open it?"), "An agent named this file. Open it only if you trust it.", cx)
                    .button("Cancel", |_, _| {}, cx)
                    .button("Open it", move |_, cx| cx.open_with_system(&path), cx)
            });
            a.show_dialog(dialog, window, cx);
        })
        .detach();
        chat.update(cx, |c, _| c.opens_links = true);
        // A subagent's conversation, opened from the crew strip: shown in place of the chat.
        // Back (or Esc) returns to the agent's chat.
        cx.subscribe_in(&chat, window, |a, _, crate::chat::OpenSubagent(agent, id, name): &crate::chat::OpenSubagent, window, cx| {
            let (agent, id, name) = (*agent, id.clone(), name.clone());
            let show = move |a: &mut Agents, window: &mut Window, cx: &mut Context<Agents>| {
                let page = cx.new(|cx| crate::subagent::SubagentPage::new(agent, &id, &name, window, cx));
                cx.subscribe_in(&page, window, |a, _, _: &crate::subagent::Close, window, cx| {
                    a.page = None;
                    a.close_overlay(window, cx);
                })
                .detach();
                a.page = Some(page.into());
                a.view = View::Workshop;
                cx.notify();
            };
            a.leave_page(show, window, cx);
        })
        .detach();
        self.chats.insert(agent, chat.clone());
        chat
    }

    /// Two panes' divider made again if they show other agents now (none otherwise: three or
    /// four are laid out in a grid as drawn). Every pane's chat is made already.
    pub(super) fn lay_out_split(&mut self, cx: &mut Context<Self>) {
        let pair = match self.panes[..] {
            [left, right] => Some([left, right]),
            _ => None,
        };
        if self.split.as_ref().map(|(shown, _)| *shown) != pair {
            self.split = pair.and_then(|[left, right]| {
                let (left, right) = (self.chats.get(&left)?.clone(), self.chats.get(&right)?.clone());
                Some((pair?, cx.new(|cx| loom_ui::split::Split::new(left.into(), right.into(), cx))))
            });
        }
        self.keep_open(cx);
        cx.notify();
    }

    /// Split view as drawn (none when not split): two panes with their divider, or three or
    /// four in a grid, two to a row (a row of one is the width's).
    pub(super) fn panes_view(&self, theme: &Theme) -> Option<gpui::AnyElement> {
        if let Some((_, split)) = &self.split {
            return Some(split.clone().into_any_element());
        }
        if self.panes.len() < 3 {
            return None;
        }
        // Each pane kept to its own width: what overflows one never paints over the next.
        let pane = |id: &u32| div().flex_1().min_w(px(240.)).h_full().overflow_hidden().children(self.chats.get(id).map(|c| c.clone().cached(full())));
        let line = |d: gpui::Div| d.flex_shrink_0().bg(theme.line);
        let rows = self.panes.chunks(2).enumerate().flat_map(|(i, row)| {
            let mut cells = div().flex().flex_1().min_h_0().w_full();
            for (j, id) in row.iter().enumerate() {
                if j > 0 {
                    cells = cells.child(line(div().w(px(1.)).h_full()));
                }
                cells = cells.child(pane(id));
            }
            [(i > 0).then(|| line(div().h(px(1.)).w_full())), Some(cells)]
        });
        Some(div().size_full().flex().flex_col().overflow_hidden().children(rows.flatten()).into_any_element())
    }

    /// Ctrl+\\: the previous agent beside this one, or back to one.
    pub(super) fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let split = !self.panes.is_empty();
        self.panes.clear();
        if !split
            && let (Some(focused), Some(previous)) = (self.focused, self.previous)
            && focused != previous
            && self.agents().iter().any(|a| a.id == previous)
        {
            self.chat_of(previous, window, cx);
            self.panes = vec![focused, previous];
        }
        self.lay_out_split(cx);
    }

    /// Ctrl+B A: the next agent in a pane of its own (up to four), focused.
    pub(super) fn add_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = self.focused() else { return };
        if self.panes.len() >= grid::MOST {
            return self.show_toast(format!("{} agents side by side at most: Ctrl+B Q closes a pane", grid::MOST), cx);
        }
        let mut panes = if self.panes.is_empty() { vec![focused] } else { self.panes.clone() };
        let previous = self.previous.filter(|p| self.agents().iter().any(|a| a.id == *p));
        let Some(agent) = grid::next_to_add(&panes, previous, &self.order()) else {
            return self.show_toast("No other agent to show beside this one".into(), cx);
        };
        panes.push(agent);
        self.leave_page(
            move |a, window, cx| {
                a.panes = panes;
                a.focus(agent, window, cx);
            },
            window,
            cx,
        );
    }

    /// Ctrl+B Q: the focused pane closed (its agent goes on, in the sidebar); the one in its
    /// place focused.
    pub(super) fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page(
            |a, window, cx| {
                if let Some(next) = a.focused.and_then(|focused| grid::remove(&mut a.panes, focused)) {
                    a.focus(next, window, cx);
                }
            },
            window,
            cx,
        );
    }

    /// The split shown saved as set `name` (one of that name replaced), written at once.
    pub(super) fn save_set(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.calm() {
            return;
        }
        let agents = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let panes = grid::to_set(&self.panes, &agents);
        if panes.is_empty() {
            return self.show_error("Not saved: none of these agents has a conversation yet".into(), cx);
        }
        let skipped = self.panes.len() - panes.len();
        self.sets.retain(|s| s["name"].as_str() != Some(name));
        self.sets.push(json!({ "name": name, "panes": panes }));
        // (now, not debounced: a save still waiting would write the sets as they were)
        self._save_widths = None;
        if let Err(err) = Agents::write_widths(&self.saved_widths(cx)) {
            return self.show_error(format!("The set couldn't be saved: {err}"), cx);
        }
        let left = if skipped > 0 { format!(" ({skipped} left out: no conversation yet)") } else { String::new() };
        self.show_toast(format!("Split saved{left}: \"Open set: {name}\" in the palette brings it back"), cx);
    }

    /// Set `name` shown side by side: those of its agents still open, the first focused.
    pub(super) fn open_set(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // (calm freezes the layout: leaving calm, it is as it was)
        if self.calm() {
            return;
        }
        let agents = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let set = self.sets.iter().find(|s| s["name"].as_str() == Some(name)).and_then(|s| s["panes"].as_array().cloned()).unwrap_or_default();
        let panes = grid::from_set(&set, &agents, grid::MOST);
        let Some(&first) = panes.first() else {
            return self.show_toast(format!("None of {name}'s agents is open now"), cx);
        };
        self.leave_page(
            move |a, window, cx| {
                for &agent in &panes {
                    a.chat_of(agent, window, cx);
                }
                // (one left is no split: shown alone)
                a.panes = if panes.len() < 2 { Vec::new() } else { panes };
                a.focus(first, window, cx);
            },
            window,
            cx,
        );
    }

    /// Alt+← / Alt+→: the focus to the pane `by` places on, round the grid.
    pub(super) fn step_pane(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = grid::step(&self.panes, self.focused, by) {
            self.focus(agent, window, cx);
        }
    }
}
