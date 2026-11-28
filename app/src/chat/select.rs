//! Text selection across the chat's messages, from libnevis's `select`.
//!
//! Every piece of text in a message (a line, a table cell, a code box, a tool row) is a
//! segment, keyed (message, segment) in reading order, so one selection spans messages
//! whether or not their rows are on screen.

pub use libnevis::select::Links;

/// A segment: (message, segment in it).
pub type Key = (usize, usize);
pub type Pos = libnevis::select::Pos<Key>;
pub type Selection = libnevis::select::Selection<Key>;
pub type SharedSel = libnevis::select::SharedSelection<Key>;
pub type SelText = libnevis::select::SelectableText<Key>;

/// A position in message `msg`, segment `seg`.
pub fn pos(msg: usize, seg: usize, byte: usize) -> Pos {
    Pos { seg: (msg, seg), byte }
}

/// The selected text in reading order: segments joined by newlines, messages by blank lines.
/// `segments(m)` are message `m`'s segment texts.
pub fn selected_text(segments: impl Fn(usize) -> Vec<String>, sel: &Selection) -> String {
    let (s, e) = sel.ordered();
    // An end with nothing selected in it (a press past a line's end) adds no blank line.
    let all = (s.seg.0..=e.seg.0)
        .flat_map(|m| segments(m).into_iter().enumerate().map(move |(k, t)| ((m, k), t)))
        .filter(|(k, t)| !((*k == s.seg || *k == e.seg) && sel.range_in(k, t).is_some_and(|r| r.is_empty())));
    libnevis::select::selected_text(sel, all, |a, b| if a.0 == b.0 { "\n" } else { "\n\n" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_in_reading_order_across_messages() {
        let msgs = [vec!["one two", "three"], vec!["سلام دنیا"], vec!["x", "", "yz"]];
        let segs = |m: usize| msgs[m].iter().map(ToString::to_string).collect();
        // Dragged upwards: head before anchor.
        let sel = Selection { anchor: pos(2, 2, 1), head: pos(0, 0, 4) };
        assert_eq!(selected_text(segs, &sel), "two\nthree\n\nسلام دنیا\n\nx\n\ny");
        let sel = Selection { anchor: pos(1, 0, "سلام ".len()), head: pos(1, usize::MAX, usize::MAX) };
        assert_eq!(selected_text(segs, &sel), "دنیا");
        // From past the end of "three" into the next message: no leading blank line.
        let sel = Selection { anchor: pos(0, 1, 99), head: pos(1, 0, "سلام".len()) };
        assert_eq!(selected_text(segs, &sel), "سلام");
    }

    #[test]
    fn a_message_without_text_adds_one_break() {
        let msgs: [Vec<&str>; 3] = [vec!["a"], vec![], vec!["b"]];
        let segs = |m: usize| msgs[m].iter().map(ToString::to_string).collect();
        let sel = Selection { anchor: pos(0, 0, 0), head: pos(2, 0, 1) };
        assert_eq!(selected_text(segs, &sel), "a\n\nb");
    }
}
