//! Find in the conversation: where a text appears, as selection positions (message, segment,
//! byte), in reading order. Case is ignored for ASCII letters (Persian has none).
//! The find bar over the conversation (opened, stepped through, closed) is here too.

use super::select::{Selection, pos};
use super::*;

/// Every place `query` appears in the messages' segment texts (`texts(m)`, as select.rs
/// numbers them), as selections of it.
pub fn matches(count: usize, texts: impl Fn(usize) -> Vec<String>, query: &str) -> Vec<Selection> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_ascii_lowercase();
    let mut out = Vec::new();
    for msg in 0..count {
        for (seg, text) in texts(msg).iter().enumerate() {
            let hay = text.to_ascii_lowercase();
            let mut from = 0;
            while let Some(at) = hay[from..].find(&needle) {
                let byte = from + at;
                out.push(Selection { anchor: pos(msg, seg, byte), head: pos(msg, seg, byte + needle.len()) });
                from = byte + needle.len().max(1);
            }
        }
    }
    out
}

impl Chat {
    /// Whether the find box has the keyboard focus.
    pub(super) fn finding_focused(&self, window: &Window, cx: &App) -> bool {
        self.finding.as_ref().is_some_and(|f| f.read(cx).is_focused(window))
    }

    /// Ctrl+F: the find box (focused), or the next match when it is open.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.finding {
            Some(input) => input.clone(),
            None => {
                let input = crate::field::new("Find in the conversation", "Find… (Enter: next, Shift+Enter: previous, Esc: close)", cx);
                cx.observe(&input, |chat, input, cx| {
                    let query = input.read(cx).text().to_string();
                    // Only a new query searches again (the box notifies on caret moves too).
                    if query != chat.found_query {
                        chat.found_query = query;
                        chat.search(true, cx);
                    }
                })
                .detach();
                self.finding = Some(input.clone());
                input
            }
        };
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        cx.notify();
    }

    /// The matches of the query found again; `restart`: the one nearest the end shown (where
    /// the conversation is read from), else the current one kept where it can be.
    pub(super) fn search(&mut self, restart: bool, cx: &mut Context<Self>) {
        let found = {
            let messages = self.messages.borrow();
            find::matches(messages.len(), |m| render::segment_texts(&messages[m]), &self.found_query)
        };
        self.found = found;
        self.found_at = if restart { self.found.len().saturating_sub(1) } else { self.found_at.min(self.found.len().saturating_sub(1)) };
        self.show_found(cx);
    }

    pub(super) fn find_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.found.is_empty() {
            return;
        }
        self.found_at = (self.found_at as isize + by).rem_euclid(self.found.len() as isize) as usize;
        self.show_found(cx);
    }

    /// The current match selected (Ctrl+C copies it) and brought into view.
    pub(super) fn show_found(&mut self, cx: &mut Context<Self>) {
        let found = self.found.get(self.found_at).copied();
        self.sel.borrow_mut().set_selection(found);
        if let Some(found) = found {
            self.reveal(found.anchor.seg.0);
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = None;
        self.found.clear();
        self.found_query.clear();
        if let Some(composer) = &self.composer {
            let focus = composer.read(cx).focus_handle(cx);
            focus.focus(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_place_in_reading_order_ignoring_case() {
        let texts = |m: usize| match m {
            0 => vec!["Loom runs agents".to_owned(), "".to_owned()],
            _ => vec!["سلام loom، loom".to_owned()],
        };
        let found = matches(2, texts, "LOOM");
        let at: Vec<(usize, usize, usize)> = found.iter().map(|s| (s.anchor.seg.0, s.anchor.seg.1, s.anchor.byte)).collect();
        assert_eq!(at, [(0, 0, 0), (1, 0, "سلام ".len()), (1, 0, "سلام loom، ".len())]);
        assert_eq!(found[0].head.byte, 4);
        assert!(matches(2, texts, "").is_empty());
    }
}
