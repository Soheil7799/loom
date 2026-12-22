//! What shows over the window: toasts, dialogs and overlays (the cheatsheet, usage, go to an agent).

use super::*;

impl Agents {
    /// A toast saying `text`, gone after a few seconds.
    pub fn show_toast(&mut self, text: String, cx: &mut Context<Self>) {
        let toast = cx.new(|cx| loom_ui::toast::Toast::new(text, cx));
        self.put_toast(toast, cx);
    }

    /// A toast saying the error `text`, kept until it is closed.
    pub fn show_error(&mut self, text: String, cx: &mut Context<Self>) {
        let toast = cx.new(|_| loom_ui::toast::Toast::error(text));
        self.put_toast(toast, cx);
    }

    pub(super) fn put_toast(&mut self, toast: Entity<loom_ui::toast::Toast>, cx: &mut Context<Self>) {
        // (an error stays until closed: a passing notice doesn't hide it)
        if self.toast.as_ref().is_some_and(|t| t.read(cx).is_error()) && !toast.read(cx).is_error() {
            return;
        }
        cx.subscribe(&toast, |a, _, _: &gpui::DismissEvent, cx| {
            a.toast = None;
            cx.notify();
        })
        .detach();
        self.toast = Some(toast);
        cx.notify();
    }

    /// Something floating over the window, dropped (and the focus back) when it is done.
    pub(super) fn show_overlay<V: gpui::EventEmitter<gpui::DismissEvent> + Render>(&mut self, view: Entity<V>, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog open is modal: nothing opens under it.
        if self.dialog.is_some() {
            return;
        }
        cx.subscribe_in(&view, window, |a, _, _: &gpui::DismissEvent, window, cx| a.close_overlay(window, cx)).detach();
        // One overlay replacing another keeps the first one's opener.
        if self.overlay.is_none() {
            self.overlay_opener = window.focused(cx).map(|f| f.downgrade());
        }
        // (each overlay focuses itself as it is made)
        self.overlay_focus = window.focused(cx).map(|f| f.downgrade());
        self.overlay = Some(view.into());
        cx.notify();
    }

    /// A dialog over the window: it draws its own scrim and gives the focus back itself.
    pub(crate) fn show_dialog(&mut self, dialog: Entity<loom_ui::dialog::Dialog>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(&dialog, window, |a, _, _: &gpui::DismissEvent, window, cx| {
            a.dialog = None;
            // It gave the focus back where it was; with nowhere to give it, the chat takes it.
            if window.focused(cx).is_none() {
                match &a.shown {
                    Some(chat) => chat.update(cx, |chat, cx| chat.focus(window, cx)),
                    None => a.focus_handle.focus(window, cx),
                }
            }
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.dialog = Some(dialog);
        cx.notify();
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        let own = self.overlay_focus.take().and_then(|f| f.upgrade());
        // Its action put the focus somewhere (a new chat, the terminal): it stays there. The
        // opener can't tell (the last frame still draws it, behind what now shows).
        if window.focused(cx).is_some() && !own.is_some_and(|own| own.contains_focused(window, cx)) {
            self.overlay_opener = None;
            return cx.notify();
        }
        // Back to what opened it, while it is still drawn.
        if let Some(opener) = self.overlay_opener.take().and_then(|f| f.upgrade()).filter(|f| f.is_rendered(window)) {
            opener.focus(window, cx);
            return cx.notify();
        }
        // Else the chat only when drawn: focus on one hidden behind a page takes the window's keys.
        match &self.shown {
            Some(chat) if self.page.is_none() && self.view == View::Workshop => chat.update(cx, |chat, cx| chat.focus(window, cx)),
            _ => match self.notes.clone().filter(|_| self.view == View::Notes && self.page.is_none()) {
                Some(notes) => notes.read(cx).focus_handle.clone().focus(window, cx),
                None => self.focus_handle.focus(window, cx),
            },
        }
        cx.notify();
    }

    pub(super) fn cheatsheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return self.close_overlay(window, cx);
        }
        let sheet = cx.new(|cx| Cheatsheet::new(window, cx));
        self.show_overlay(sheet, window, cx);
    }

    /// What the agents' turns used, by day, project and model.
    pub(super) fn usage_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let history = cx.new(|cx| crate::usage::UsageHistory::new(window, cx));
        self.show_overlay(history, window, cx);
    }

    /// Ctrl+K: go to an agent by typing part of its name or project.
    pub(super) fn go_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agents = self.agents();
        let labels = go_to_labels(agents.iter().map(|a| (a.title.as_str(), a.project_name.as_str())));
        let items = agents.iter().zip(labels).map(|(a, label)| (a.id.to_string(), label)).collect();
        let picker = cx.new(|cx| Picker::new("Go to an agent", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Ok(id) = id.parse() {
                a.focus(id, window, cx);
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }
}

/// Go to an agent's rows, "title · project"; one that repeats an earlier row gets its count
/// ("New agent (2) · lg-ta"): two agents of one name in one project read as one row twice.
pub(crate) fn go_to_labels<'a>(agents: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let mut seen: std::collections::HashMap<(&str, &str), usize> = std::collections::HashMap::new();
    agents
        .map(|(title, project)| {
            let n = seen.entry((title, project)).or_default();
            *n += 1;
            if *n == 1 { format!("{title} · {project}") } else { format!("{title} ({n}) · {project}") }
        })
        .collect()
}
