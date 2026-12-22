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

/// Which of `found` to show: the first in a message whose texts hold every word of `target`
/// (lowercase); None when none does.
pub fn landing(found: &[Selection], texts: impl Fn(usize) -> Vec<String>, target: &[String]) -> Option<usize> {
    found.iter().position(|s| {
        let said = texts(s.anchor.seg.0).join(" ").to_lowercase();
        target.iter().all(|w| said.contains(w.as_str()))
    })
}

impl Chat {
    /// `query` found in the conversation, the match shown the first in a message holding
    /// every word of `target` (a past conversation's search: it may still be loading, so it
    /// lands there as it comes).
    pub fn find_text(&mut self, query: &str, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(window, cx);
        // (set first: the box's change then searches nothing again)
        self.found_query = query.to_owned();
        self.found_target = target.to_lowercase().split_whitespace().map(str::to_owned).collect();
        if let Some(input) = &self.finding {
            input.update(cx, |input, cx| input.set_text(query, cx));
        }
        self.search(false, cx);
    }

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
                        chat.found_target.clear();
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
        let (found, landing) = self.matches_now();
        self.found = found;
        self.found_at = match landing {
            Some(at) => at,
            None if restart => self.found.len().saturating_sub(1),
            None => self.found_at.min(self.found.len().saturating_sub(1)),
        };
        self.show_found(cx);
    }

    fn matches_now(&self) -> (Vec<Selection>, Option<usize>) {
        let messages = self.messages.borrow();
        let texts = |m: usize| messages.get(m).map(render::segment_texts).unwrap_or_default();
        let found = matches(messages.len(), texts, &self.found_query);
        let landing = (!self.found_target.is_empty()).then(|| landing(&found, texts, &self.found_target)).flatten();
        (found, landing)
    }

    /// The conversation changed: the matches found again, the current one kept, the view and
    /// what is selected left as they are (the user may read, or select, elsewhere). Only the
    /// message a search of past conversations wants, come at last, is shown.
    pub(super) fn find_again(&mut self, cx: &mut Context<Self>) {
        let current = self.found.get(self.found_at).copied();
        let (found, landing) = self.matches_now();
        let landed = landing.filter(|at| found.get(*at).copied() != current);
        self.found_at = landed.or_else(|| found.iter().position(|s| Some(*s) == current)).unwrap_or(self.found_at.min(found.len().saturating_sub(1)));
        self.found = found;
        if landed.is_some() {
            self.show_found(cx);
        }
    }

    pub(super) fn find_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.found.is_empty() {
            return;
        }
        self.found_target.clear();
        self.found_at = (self.found_at as isize + by).rem_euclid(self.found.len() as isize) as usize;
        self.show_found(cx);
    }

    /// The current match selected (Ctrl+C copies it) and brought into view.
    pub(super) fn show_found(&mut self, cx: &mut Context<Self>) {
        let found = self.found.get(self.found_at).copied();
        self.sel.borrow_mut().set_selection(found);
        if let Some(found) = found {
            let row = self.index.borrow().row_showing(found.anchor.seg.0, found.anchor.seg.1);
            if let Some(row) = row {
                self.reveal_row(row);
            }
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = None;
        self.found.clear();
        self.found_query.clear();
        self.found_target.clear();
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

    #[test]
    fn a_search_lands_on_the_first_message_holding_every_word() {
        let texts = |m: usize| match m {
            0 => vec!["The dentist called".to_owned()],
            1 => vec!["Dentist on".to_owned(), "Friday at nine".to_owned()],
            _ => vec!["dentist again".to_owned()],
        };
        let found = matches(3, texts, "dentist");
        let words = ["dentist".to_owned(), "friday".to_owned()];
        assert_eq!(landing(&found, texts, &words), Some(1), "the second match: the message saying both");
        assert_eq!(landing(&found, texts, &["monday".to_owned()]), None);
    }
}
