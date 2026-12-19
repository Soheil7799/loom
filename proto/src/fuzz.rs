//! Tests that what an agent or the API sends never panics a parser here: an agent's markdown,
//! a diff, the API's messages. Inputs are random strings over the characters these parsers
//! split on, and cuts and splices of real samples (std only: a seeded xorshift, so a failure
//! comes back the same each run).

use crate::{blocks, diff, markdown, wire};

/// A seeded xorshift64*: the same inputs every run.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// What the parsers split on, with multi-byte, right-to-left and control characters.
const PIECES: &[&str] = &[
    "\n", "\n\n", " ", "  ", "\t", "\r", "#", "## ", "*", "**", "_", "`", "```", "```rust\n", "~~~", "|", "| a | b |\n|---|---|\n", "-", "- ", "1. ", "+", ">", "[", "]", "(", ")", "![", "](", "<", "</", "&", "&amp;",
    "\\", "{", "}", "\"", ":", ",", "0", "9", "a", "Z", "é", "ß", "日本", "שלום", "مرحبا", "🦊", "\u{200f}", "\u{0}", "\u{1e}", "@@ -1,2 +1,3 @@", "@@ -0,0 +4294967295,99999999999 @@", "--- a/x\n", "+++ b/x\n", "\\ No newline",
    "<b>", "</b>", "<tt>", "<a href=\"", "\">", "</a>", "<span", "/src/x/y.rs:12", "http://x/", "-1", "18446744073709551615",
];

/// `count` random strings, then for each sample its cuts at random char boundaries, pieces put
/// in it, and its splice with another sample.
pub fn inputs(samples: &[&str], count: usize) -> Vec<String> {
    let mut rng = Rng::new(count as u64 + samples.len() as u64);
    let mut out: Vec<String> = Vec::new();
    for _ in 0..count {
        let n = rng.below(40);
        out.push((0..n).map(|_| PIECES[rng.below(PIECES.len())]).collect());
    }
    let cut = |s: &str, rng: &mut Rng| {
        let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).chain([s.len()]).collect();
        ends[rng.below(ends.len())]
    };
    for (i, sample) in samples.iter().enumerate() {
        for _ in 0..count / samples.len().max(1) {
            let at = cut(sample, &mut rng);
            out.push(sample[..at].to_owned());
            out.push(format!("{}{}{}", &sample[..at], PIECES[rng.below(PIECES.len())], &sample[at..]));
            let other = samples[(i + 1 + rng.below(samples.len())) % samples.len()];
            out.push(format!("{}{}", &sample[..at], &other[cut(other, &mut rng)..]));
        }
    }
    out
}

const MARKDOWN: &[&str] = &[
    "# Title\n\nSome **bold** and `code` and [a link](http://x/).\n\n- one\n- two\n\n```rust\nfn a() {}\n```\n",
    "| a | b |\n|---|---|\n| 1 | **2** |\n\n---\n> quote\n\n1. first\n2. second\n",
    "שלום **עולם** and English\n\n```\nplain\n```\n\n![img](x.png) <b>raw</b> &amp; \\* escaped",
    "<b>bold <tt>mono</tt></b> <a href=\"http://x/\">link</a> &lt; &gt;",
];

const DIFFS: &[&str] = &[
    "--- a/x\n+++ b/x\n@@ -1,3 +1,4 @@\n a\n-b\n+c\n+d\n e\n",
    "@@ -10 +10,2 @@ fn x()\n-old\n+new\n+more\n\\ No newline at end of file\n",
];

#[test]
fn markdown_never_panics() {
    for text in inputs(MARKDOWN, 1500) {
        for segments in [markdown::segments(&text), markdown::typed_segments(&text)] {
            // (no colouring here: highlighting has a test of its own, it is slow)
            blocks::from_segments_with(&segments, |_, code| code.lines().map(|_| Vec::new()).collect());
        }
        markdown::looks_like_path(&text);
        blocks::lines(&text);
        blocks::spans(&text);
        blocks::unescape(&text);
        blocks::first_strong_rtl(&text);
    }
}

#[test]
fn highlighting_never_panics() {
    for (n, code) in inputs(MARKDOWN, 60).iter().enumerate() {
        let lang = ["rust", "python", "md", "json", "", "nope"][n % 6];
        blocks::highlight(lang, code, [200, 200, 200]);
    }
}

#[test]
fn diffs_never_panic() {
    let texts = inputs(DIFFS, 1500);
    for (n, text) in texts.iter().enumerate() {
        let mut hunks = diff::parse_unified(text);
        diff::counts(&hunks);
        if n % 20 == 0 {
            diff::colour(&mut hunks, "rust", [200, 200, 200]);
        }
        diff::hunks(text, &texts[(n * 7 + 3) % texts.len()], n % 4);
    }
}

#[test]
fn the_apis_messages_never_panic() {
    let samples = [
        r#"{"sub":"s1","seq":3,"kind":"changes","ops":[{"op":"upsert","item":{"id":"a","text":"x"}},{"op":"append","id":"a","field":"text","text":"y"},{"op":"bytes","id":"a","offset":4,"data":"aGk="},{"op":"order","ids":["a","b"]},{"op":"remove","id":"b"}]}"#,
        r#"{"sub":"s1","seq":1,"kind":"page","items":[{"id":"a","offset":18446744073709551615}]}"#,
        r#"{"sub":"s1","seq":2,"kind":"changes","ops":[{"op":"bytes","id":"a","offset":18446744073709551615,"data":"aGVsbG8="}]}"#,
    ];
    for text in inputs(&samples, 1500) {
        let Ok(message) = serde_json::from_str::<wire::Message>(&text) else { continue };
        let mut items = match &message.body {
            wire::Body::Page { items } => items.clone(),
            _ => vec![serde_json::json!({ "id": "a", "offset": u64::MAX })],
        };
        if let wire::Body::Changes { ops } = &message.body {
            for op in ops {
                wire::apply(&mut items, op);
                if let wire::Op::Bytes { offset, data, .. } = op {
                    wire::unseen(u64::MAX, *offset, data);
                    wire::unseen(0, *offset, data);
                }
            }
        }
    }
}
