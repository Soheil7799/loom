//! The chat's list rows: finer than messages, so a huge reply is laid out a screenful at a
//! time. A message is cut into a row per block, and long blocks (text lines, table rows, code
//! lines) into chunks of CHUNK. Each row knows the first selection segment it draws, so
//! segments stay numbered in reading order across a message's rows.

use std::ops::Range;

use super::model::{Message, Role};
use loom_proto::blocks::{Block, LineKind};

/// Lines (text, code) or rows (table) per list row. Small, so a row coming into view costs
/// little: at 40, the huge reply still had 10 % of its scroll frames over 25 ms, at 10 about 3 %.
pub const CHUNK: usize = 10;

/// One list row's part of a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub block: usize,
    pub chunk: usize,
    /// How many chunks its block has.
    pub chunks: usize,
    /// The block's lines (text, code) or rows (table) this row draws.
    pub range: Range<usize>,
    /// The message's first segment drawn by this row.
    pub seg0: usize,
}

impl Part {
    pub fn first_chunk(&self) -> bool {
        self.chunk == 0
    }
    pub fn last_chunk(&self) -> bool {
        self.chunk + 1 == self.chunks
    }
}

fn block_len(b: &Block) -> usize {
    match b {
        Block::Text(lines) => lines.len(),
        Block::Code { lines, .. } => lines.len(),
        Block::Table { rows, .. } => rows.len(),
        Block::Rule => 0,
    }
}

/// Segments drawn by `range` of block `b`: a text line each, a code chunk one, a table cell
/// each, a rule none.
fn segments_in(b: &Block, range: &Range<usize>) -> usize {
    match b {
        Block::Text(_) => range.len(),
        Block::Code { .. } => 1,
        Block::Table { rows, .. } => rows[range.clone()].iter().map(Vec::len).sum(),
        Block::Rule => 0,
    }
}

/// The message's rows in order. A tool message is a row per call of its group (one when
/// folded, or a plain line); `block` is the call.
pub fn parts(m: &Message) -> Vec<Part> {
    let whole = |chunks| Part { block: 0, chunk: 0, chunks, range: 0..0, seg0: 0 };
    if m.role == Role::Tool {
        // A finished turn's group with nothing left to show (model::Fold): no rows.
        if m.tools.is_empty() && m.blocks.is_empty() {
            return Vec::new();
        }
        if m.tools.is_empty() || m.folded {
            return vec![whole(1)];
        }
        return (0..m.tools.len()).map(|i| Part { block: i, chunk: 0, chunks: 1, range: 0..0, seg0: i }).collect();
    }
    if m.blocks.is_empty() || m.question.is_some() {
        return vec![whole(1)];
    }
    let mut out = Vec::new();
    let mut seg = 0;
    for (block, b) in m.blocks.iter().enumerate() {
        let len = block_len(b);
        // A diagram is one picture: one row, never cut.
        if let Block::Code { lang, code, .. } = b
            && super::diagram::drawable(lang, code)
        {
            out.push(Part { block, chunk: 0, chunks: 1, range: 0..len, seg0: seg });
            seg += 1;
            continue;
        }
        let chunks = len.div_ceil(CHUNK).max(1);
        for chunk in 0..chunks {
            let range = chunk * CHUNK..((chunk + 1) * CHUNK).min(len);
            let seg0 = seg;
            seg += segments_in(b, &range);
            out.push(Part { block, chunk, chunks, range, seg0 });
        }
    }
    out
}

/// A row's segment texts, in the order it numbers them (see `segment_texts`).
pub fn part_texts(m: &Message, p: &Part, out: &mut Vec<String>) {
    if m.role == Role::Tool {
        out.push(super::model::tool_line(m, p.block));
        return;
    }
    if let Some(q) = &m.question {
        out.extend(super::model::question_texts(q));
        return;
    }
    let spans = |s: &[loom_proto::blocks::Span]| s.iter().map(|s| s.text.as_str()).collect();
    // A message with no text yet (a reply just begun) has one empty row: no texts.
    let Some(block) = m.blocks.get(p.block) else { return };
    match block {
        Block::Text(lines) => out.extend(lines[p.range.clone()].iter().map(|l| match l.kind {
            LineKind::Blank => String::new(),
            _ => spans(&l.spans),
        })),
        Block::Code { lines, .. } => out.push(
            lines[p.range.clone()]
                .iter()
                .map(|l| l.iter().map(|r| r.text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Block::Table { rows, .. } => out.extend(rows[p.range.clone()].iter().flatten().map(|c| spans(c))),
        Block::Rule => {}
    }
}

/// Whether row `p` draws the same thing in `a` and `b` (a streaming message re-parsed).
pub fn same_part(a: &Message, b: &Message, p: &Part) -> bool {
    if a.role == Role::Tool || b.role == Role::Tool {
        // A group's row: the same call drawn the same way (or the same folded line).
        return a.role == b.role
            && a.folded == b.folded
            && if a.folded { a.tools.len() == b.tools.len() } else { a.tools.get(p.block).is_some() && a.tools.get(p.block) == b.tools.get(p.block) };
    }
    let (Some(x), Some(y)) = (a.blocks.get(p.block), b.blocks.get(p.block)) else {
        return false;
    };
    match (x, y) {
        (Block::Text(l), Block::Text(m)) => l.get(p.range.clone()) == m.get(p.range.clone()),
        (Block::Code { lines: l, lang: la, .. }, Block::Code { lines: m, lang: lb, .. }) => {
            la == lb && l.get(p.range.clone()) == m.get(p.range.clone())
        }
        (Block::Table { rows: l, rtl: lr }, Block::Table { rows: m, rtl: mr }) => {
            lr == mr && l.get(p.range.clone()) == m.get(p.range.clone())
        }
        (Block::Rule, Block::Rule) => true,
        _ => false,
    }
}

/// Whether two parts draw the same rows of a block: same lines, segments and box edges
/// (a block growing more chunks doesn't change its earlier, non-last ones).
fn draws_alike(a: &Part, b: &Part) -> bool {
    (a.block, a.chunk, &a.range, a.seg0, a.last_chunk())
        == (b.block, b.chunk, &b.range, b.seg0, b.last_chunk())
}

/// List row index <-> (message, part), both ways.
#[derive(Default)]
pub struct RowIndex {
    /// Every row: its message and part.
    pub rows: Vec<(usize, Part)>,
    /// Each message's first row.
    pub first: Vec<usize>,
}

impl RowIndex {
    pub fn new(messages: &[Message]) -> Self {
        let mut index = Self::default();
        for m in messages {
            index.push(m);
        }
        index
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Adds a message at the end.
    pub fn push(&mut self, m: &Message) {
        let msg = self.first.len();
        self.first.push(self.rows.len());
        self.rows.extend(parts(m).into_iter().map(|p| (msg, p)));
    }

    /// The rows of message `msg`.
    pub fn rows_of(&self, msg: usize) -> Range<usize> {
        self.first[msg]..self.first.get(msg + 1).copied().unwrap_or(self.rows.len())
    }

    /// The row drawing chunk `chunk` of block `block` of message `msg` (the reverse map).
    pub fn row_of(&self, msg: usize, block: usize, chunk: usize) -> Option<usize> {
        self.rows_of(msg)
            .find(|&r| self.rows[r].1.block == block && self.rows[r].1.chunk == chunk)
    }

    /// The rows where diagram `id` (`diagram-<key>`) is drawn: each code block it is, by its
    /// first row (a diagram is one).
    pub fn diagram_rows(&self, messages: &[Message], id: &str) -> Vec<usize> {
        let mut rows = Vec::new();
        for (at, m) in messages.iter().enumerate() {
            for (block, b) in m.blocks.iter().enumerate() {
                if let Block::Code { lang, code, .. } = b
                    && format!("diagram-{:x}", super::diagram::diagram_key(lang, code)) == id
                    && let Some(row) = self.row_of(at, block, 0)
                {
                    rows.push(row);
                }
            }
        }
        rows
    }

    /// The last message changed from `old` to `new`: its rows are re-cut. Returns the list
    /// splice: the old rows from the first changed one, and how many new rows replace them.
    /// The message's old last row is always included (its bottom padding may change).
    pub fn replace_last(&mut self, old: &Message, new: &Message) -> (Range<usize>, usize) {
        let msg = self.first.len() - 1;
        let start = self.first[msg];
        let old_rows = self.rows.len() - start;
        let new_parts = parts(new);
        let same = new_parts
            .iter()
            .zip(&self.rows[start..])
            .take_while(|(n, (_, o))| draws_alike(n, o) && same_part(old, new, n))
            .count()
            .min(old_rows.saturating_sub(1));
        self.rows.truncate(start + same);
        let added = new_parts.len() - same;
        self.rows.extend(new_parts.into_iter().skip(same).map(|p| (msg, p)));
        (start + same..start + old_rows, added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_proto::blocks::{Line, Run, Span, Style};
    use crate::chat::model::{Message, Role};

    #[test]
    fn a_reply_with_no_text_yet_has_one_empty_row() {
        let m = Message::new(Role::Agent, Vec::new());
        let p = parts(&m);
        assert_eq!(p.len(), 1);
        let mut texts = Vec::new();
        part_texts(&m, &p[0], &mut texts);
        assert!(texts.is_empty());
    }

    fn text_line(t: &str) -> Line {
        Line {
            kind: LineKind::Plain,
            spans: vec![Span { text: t.into(), style: Style::default() }],
            rtl: false,
        }
    }

    fn big() -> Message {
        let code: Vec<Vec<Run>> = (0..100)
            .map(|i| vec![Run { text: format!("code {i}"), rgb: [0; 3], bold: false, italic: false }])
            .collect();
        let rows: Vec<Vec<Vec<Span>>> = (0..90)
            .map(|i| {
                (0..3)
                    .map(|c| vec![Span { text: format!("r{i}c{c}"), style: Style::default() }])
                    .collect()
            })
            .collect();
        Message::new(
            Role::Agent,
            vec![
                Block::Text((0..50).map(|i| text_line(&format!("p{i}"))).collect()),
                Block::Code { lang: "rs".into(), code: String::new(), lines: code },
                Block::Rule,
                Block::Table { rows, rtl: false },
            ]
        )
    }

    const C: usize = CHUNK;
    /// Segments before the table in `big()`: 50 text lines, one per code chunk.
    fn table_seg0() -> usize {
        50 + 100usize.div_ceil(C)
    }

    #[test]
    fn a_big_message_is_cut_into_chunks() {
        let p = parts(&big());
        let mut want = Vec::new();
        for c in 0..50usize.div_ceil(C) {
            want.push((0, c, c * C..((c + 1) * C).min(50), c * C));
        }
        for c in 0..100usize.div_ceil(C) {
            want.push((1, c, c * C..((c + 1) * C).min(100), 50 + c));
        }
        want.push((2, 0, 0..0, table_seg0()));
        for c in 0..90usize.div_ceil(C) {
            want.push((3, c, c * C..((c + 1) * C).min(90), table_seg0() + c * C * 3));
        }
        let got: Vec<_> = p.iter().map(|p| (p.block, p.chunk, p.range.clone(), p.seg0)).collect();
        assert_eq!(got, want);
        let code: Vec<_> = p.iter().filter(|p| p.block == 1).collect();
        assert!(code[0].first_chunk() && !code[0].last_chunk());
        assert!(code.last().unwrap().last_chunk());
    }

    #[test]
    fn a_diagram_is_found_by_its_id() {
        let tool = Message::new(Role::Tool, vec![Block::Text(vec![text_line("ls")])]);
        let chart = || Block::Code { lang: "mermaid".into(), code: "graph TD; a-->b".into(), lines: vec![vec![Run { text: "graph TD; a-->b".into(), rgb: [0; 3], bold: false, italic: false }]] };
        let reply = Message::new(Role::Agent, vec![Block::Text(vec![text_line("here")]), chart()]);
        let messages = [tool, reply];
        let index = RowIndex::new(&messages);
        let id = format!("diagram-{:x}", super::super::diagram::diagram_key("mermaid", "graph TD; a-->b"));
        assert_eq!(index.diagram_rows(&messages, &id), [index.row_of(1, 1, 0).unwrap()]);
        assert_ne!(index.row_of(1, 1, 0), index.row_of(1, 0, 0), "its own row, not the text's");
        assert!(index.diagram_rows(&messages, "diagram-0").is_empty());
    }

    #[test]
    fn rows_map_both_ways() {
        let tool = Message::new(Role::Tool, vec![Block::Text(vec![text_line("ls")])]);
        let messages = [tool.clone(), big(), tool];
        let index = RowIndex::new(&messages);
        let n = parts(&big()).len();
        assert_eq!(index.len(), 1 + n + 1);
        assert_eq!(index.rows_of(1), 1..1 + n);
        for r in 0..index.len() {
            let (msg, p) = &index.rows[r];
            assert_eq!(index.row_of(*msg, p.block, p.chunk), Some(r));
        }
        let last_table_chunk = 90usize.div_ceil(C) - 1;
        assert_eq!(index.row_of(1, 3, last_table_chunk), Some(n));
        assert_eq!(index.row_of(1, 3, last_table_chunk + 1), None);
        assert_eq!(index.row_of(2, 0, 0), Some(n + 1));
    }

    #[test]
    fn copy_across_chunk_boundaries_is_in_order() {
        use crate::chat::select::{Selection, pos, selected_text};
        let messages = [big()];
        let segs = |m: usize| crate::chat::render::segment_texts(&messages[m]);
        // From "p38" (chunk 0 of the text) to "code 85" (chunk 2 of the code block).
        let all = segs(0);
        assert_eq!(all.len(), table_seg0() + 270);
        // The head: inside the code chunk holding line 81, just after "code 81".
        let chunk = 81 / C;
        let head_byte = (chunk * C..=81).map(|i| format!("code {i}")).collect::<Vec<_>>().join("\n").len();
        let sel = Selection {
            anchor: pos(0, 38, 1),
            head: pos(0, 50 + chunk, head_byte),
        };
        let mut want: Vec<String> = vec!["38".into(), "p39".into()];
        want.extend((40..50).map(|i| format!("p{i}")));
        want.extend((0..82).map(|i| format!("code {i}")));
        assert_eq!(selected_text(segs, &sel), want.join("\n"));
        // Table cells across its chunk boundary (rows 39 -> 40).
        let r39 = table_seg0() + 39 * 3;
        let sel = Selection {
            anchor: pos(0, r39 + 2, 0),
            head: pos(0, r39 + 4, 5),
        };
        assert_eq!(selected_text(segs, &sel), "r39c2\nr40c0\nr40c1");
    }

    #[test]
    fn streaming_resplices_only_the_tail() {
        let short = Message::new(Role::Agent, vec![Block::Text((0..45).map(|i| text_line(&format!("p{i}"))).collect())]);
        let mut longer = short.clone();
        if let Block::Text(l) = &mut longer.blocks[0] {
            l.extend((45..90).map(|i| text_line(&format!("p{i}"))));
        }
        assert_ne!(45 % C, 0, "the test needs a part-filled last chunk");
        let mut index = RowIndex::new(std::slice::from_ref(&short));
        let (full, rows) = (45 / C, 45usize.div_ceil(C));
        assert_eq!(index.len(), rows);
        // The full chunks are unchanged; the part-filled one grows and new ones follow.
        let (old, added) = index.replace_last(&short, &longer);
        assert_eq!((old, added), (full..rows, 90usize.div_ceil(C) - full));
        let n = index.len();
        assert_eq!(n, 90usize.div_ceil(C));
        // Same text again: only the last row is redone.
        let (old, added) = index.replace_last(&longer, &longer);
        assert_eq!((old, added), (n - 1..n, 1));
    }

    #[test]
    fn a_streaming_mermaid_block_that_becomes_a_diagram_is_one_row() {
        let lines = |n: usize| (0..n).map(|i| vec![Run { text: format!("l{i}"), rgb: [0; 3], bold: false, italic: false }]).collect::<Vec<_>>();
        let block = |code: &str| Message::new(Role::Agent, vec![Block::Code { lang: "mermaid".into(), code: code.into(), lines: lines(25) }]);
        // Half written: not a diagram yet, cut like any code.
        let half = block("grap");
        assert_eq!(parts(&half).len(), 3);
        let whole = block("graph TD\n  A --> B");
        let mut index = RowIndex::new(std::slice::from_ref(&half));
        let (old, added) = index.replace_last(&half, &whole);
        assert_eq!((old, added), (0..3, 1));
        assert_eq!(index.rows_of(0), 0..1);
        assert_eq!(index.rows[0].1.range, 0..25);
    }
}
