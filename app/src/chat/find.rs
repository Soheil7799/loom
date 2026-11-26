//! Find in the conversation: where a text appears, as selection positions (message, segment,
//! byte), in reading order. Case is ignored for ASCII letters (Persian has none).

use super::select::{Pos, Selection};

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
                out.push(Selection { anchor: Pos { msg, seg, byte }, head: Pos { msg, seg, byte: byte + needle.len() } });
                from = byte + needle.len().max(1);
            }
        }
    }
    out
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
        let at: Vec<(usize, usize, usize)> = found.iter().map(|s| (s.anchor.msg, s.anchor.seg, s.anchor.byte)).collect();
        assert_eq!(at, [(0, 0, 0), (1, 0, "سلام ".len()), (1, 0, "سلام loom، ".len())]);
        assert_eq!(found[0].head.byte, 4);
        assert!(matches(2, texts, "").is_empty());
    }
}
