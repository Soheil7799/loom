//! The composer's text as drawn: hard lines (split at '\n'), each wrapped into rows and
//! aligned by its own direction (first strong character, as Pango does). Byte offsets are
//! into the whole text; points are relative to the text's top-left corner.

use gpui::{Bounds, Pixels, Point, TextAlign, WrappedLineLayout, point, px};

use crate::bidi::{self, Row};

pub struct Para {
    pub start: usize,
    pub len: usize,
    pub align: TextAlign,
    pub rows: Vec<Row>,
    /// Where each row starts, from the line's start.
    row_starts: Vec<usize>,
    /// Every cluster start on the line.
    all: Vec<usize>,
}

pub struct Lines {
    pub paras: Vec<Para>,
    pub width: Pixels,
    pub line_height: Pixels,
}

/// The hard lines of `text` with their start bytes.
pub fn split(text: &str) -> Vec<(usize, &str)> {
    let mut start = 0;
    text.split('\n')
        .map(|line| {
            let s = start;
            start += line.len() + 1;
            (s, line)
        })
        .collect()
}

pub fn line_align(line: &str) -> TextAlign {
    if loom_proto::blocks::first_strong_rtl(line) {
        TextAlign::Right
    } else {
        TextAlign::Left
    }
}

impl Lines {
    /// `layouts`: one per hard line of `text`, in order (gpui's `shape_text` output).
    pub fn new<'a>(
        text: &str,
        layouts: impl IntoIterator<Item = &'a WrappedLineLayout>,
        width: Pixels,
        line_height: Pixels,
    ) -> Self {
        let paras = split(text)
            .into_iter()
            .zip(layouts)
            .map(|((start, line), layout)| {
                let rows = bidi::wrapped_rows(layout, line);
                let row_starts = rows
                    .iter()
                    .enumerate()
                    .map(|(r, row)| {
                        if r == 0 {
                            0
                        } else {
                            row.cells.iter().map(|c| c.index).min().unwrap_or(line.len())
                        }
                    })
                    .collect();
                Para {
                    start,
                    len: line.len(),
                    align: line_align(line),
                    all: bidi::cluster_starts(&rows),
                    rows,
                    row_starts,
                }
            })
            .collect();
        Self {
            paras,
            width,
            line_height,
        }
    }

    pub fn row_count(&self) -> usize {
        self.paras.iter().map(|p| p.rows.len()).sum()
    }

    fn para_of(&self, index: usize) -> usize {
        self.paras
            .iter()
            .rposition(|p| p.start <= index)
            .unwrap_or(0)
    }

    /// (line, row in it, row's top y).
    fn locate(&self, index: usize) -> (usize, usize, Pixels) {
        let p = self.para_of(index);
        let local = index - self.paras[p].start;
        let r = self.paras[p]
            .row_starts
            .iter()
            .rposition(|&s| s <= local)
            .unwrap_or(0);
        let above: usize = self.paras[..p].iter().map(|p| p.rows.len()).sum();
        (p, r, self.line_height * (above + r) as f32)
    }

    fn row_left(&self, para: &Para, row: &Row) -> Pixels {
        bidi::align_offset(para.align, self.width, row.width)
    }

    /// The caret before byte `index`: its x, and the top of its row.
    pub fn caret(&self, index: usize) -> Point<Pixels> {
        let (p, r, y) = self.locate(index);
        let para = &self.paras[p];
        let row = &para.rows[r];
        let local = index - para.start;
        let row_end = para.row_starts.get(r + 1).copied().unwrap_or(para.len);
        let x = if local >= row_end {
            match row.cells.iter().max_by_key(|c| c.index) {
                Some(c) if c.rtl => c.left,
                Some(c) => c.right,
                None => px(0.),
            }
        } else {
            match row.cells.iter().filter(|c| c.index <= local).max_by_key(|c| c.index) {
                Some(c) if c.rtl => c.right,
                Some(c) => c.left,
                None => px(0.),
            }
        };
        // An empty row sits at its alignment edge.
        let x = if row.cells.is_empty() && para.align == TextAlign::Right {
            row.width
        } else {
            x
        };
        point(self.row_left(para, row) + x, y)
    }

    /// The byte boundary nearest to `p`, clamped to the text.
    /// shortcut: past the end of a wrapped row the caret lands on the next row's start (as
    /// gpui's own text does); a per-row "end of row" affinity would fix it.
    pub fn index_at(&self, p: Point<Pixels>) -> usize {
        let mut row_ix = (p.y / self.line_height).max(0.) as usize;
        for para in &self.paras {
            if row_ix < para.rows.len() || std::ptr::eq(para, self.paras.last().unwrap()) {
                let r = row_ix.min(para.rows.len() - 1);
                let row = &para.rows[r];
                let x = p.x - self.row_left(para, row);
                return para.start + bidi::index_for_x_in(row, &para.all, para.len, x);
            }
            row_ix -= para.rows.len();
        }
        0
    }

    /// The boundary on the row above (`-1`) or below (`1`) nearest to the caret's x; past the
    /// first or last row, the text's start or end.
    pub fn vertical(&self, index: usize, dir: i32, text_len: usize) -> usize {
        self.vertical_x(index, dir, self.caret(index).x, text_len)
    }

    /// As `vertical`, aiming for `x` (the column ↑/↓ started from, kept across short lines).
    pub fn vertical_x(&self, index: usize, dir: i32, x: Pixels, text_len: usize) -> usize {
        let c = point(x, self.caret(index).y);
        let y = c.y + self.line_height * (0.5 + dir as f32);
        if y < px(0.) {
            0
        } else if y >= self.line_height * self.row_count() as f32 {
            text_len
        } else {
            self.index_at(point(c.x, y))
        }
    }

    /// Selection rectangles for bytes `lo..hi`: one per visual piece of each row.
    pub fn spans(&self, lo: usize, hi: usize) -> Vec<Bounds<Pixels>> {
        let mut out = Vec::new();
        let mut y = px(0.);
        for para in &self.paras {
            for row in &para.rows {
                if hi > para.start && lo <= para.start + para.len {
                    let left = self.row_left(para, row);
                    let (a, b) = (lo.saturating_sub(para.start), hi - para.start.min(hi));
                    for (x0, x1) in bidi::selected_spans(row, a, b) {
                        out.push(Bounds::from_corners(
                            point(left + x0, y),
                            point(left + x1, y + self.line_height),
                        ));
                    }
                }
                y += self.line_height;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::WrapBoundary;
    use std::sync::Arc;

    const LH: Pixels = px(20.);
    const W: Pixels = px(400.);

    fn unwrapped(line: &str) -> WrappedLineLayout {
        WrappedLineLayout {
            unwrapped_layout: Arc::new(crate::bidi::tests::shape(line)),
            wrap_boundaries: Default::default(),
            wrap_width: None,
        }
    }

    fn lines(text: &str) -> (Vec<WrappedLineLayout>, Lines) {
        let layouts: Vec<_> = split(text).iter().map(|(_, l)| unwrapped(l)).collect();
        let lines = Lines::new(text, &layouts, W, LH);
        (layouts, lines)
    }

    const MIXED: &str = "hello world\nسلام دنیا\n\nlast";

    #[test]
    fn splits_lines_with_their_own_direction() {
        assert_eq!(
            split(MIXED),
            [(0, "hello world"), (12, "سلام دنیا"), (30, ""), (31, "last")]
        );
        let (_, l) = lines(MIXED);
        assert_eq!(l.row_count(), 4);
        let aligns: Vec<_> = l.paras.iter().map(|p| p.align).collect();
        assert_eq!(
            aligns,
            [TextAlign::Left, TextAlign::Right, TextAlign::Left, TextAlign::Left]
        );
        // The Persian line starts at the right edge, on the second row.
        let c = l.caret(12);
        assert!((c.x - W).abs() < px(0.5), "{c:?}");
        assert_eq!(c.y, LH);
        // An English line starts at the left.
        assert_eq!(l.caret(31), point(px(0.), LH * 3.));
    }

    #[test]
    fn clicks_land_on_their_line() {
        let (_, l) = lines(MIXED);
        assert_eq!(l.index_at(point(px(-5.), px(5.))), 0);
        assert_eq!(l.index_at(point(px(-5.), LH * 1.5)), 12 + "سلام دنیا".len(), "left of RTL = end");
        assert_eq!(l.index_at(point(W + px(5.), LH * 1.5)), 12, "right of RTL = start");
        assert_eq!(l.index_at(point(px(50.), LH * 2.5)), 30, "empty line");
        assert_eq!(l.index_at(point(px(500.), LH * 9.)), MIXED.len(), "below the text");
        for i in [0, 5, 11, 12, 20, 30, 31, 33, MIXED.len()] {
            let c = l.caret(i);
            assert_eq!(l.index_at(point(c.x, c.y + LH / 2.)), i, "round trip {i}");
        }
    }

    #[test]
    fn up_and_down_keep_the_x() {
        let t = "abcdef\nabcdef\nabc";
        let (_, l) = lines(t);
        assert_eq!(l.vertical(9, 1, t.len()), 16, "c|d on line 2 -> line 3 at the same x");
        assert_eq!(l.vertical(9, -1, t.len()), 2);
        assert_eq!(l.vertical(2, -1, t.len()), 0, "up from the first row: start");
        assert_eq!(l.vertical(15, 1, t.len()), t.len(), "down from the last row: end");
        assert_eq!(l.vertical(6, 1, t.len()), 13, "line end to the next line's end");
        // From an RTL line down to an LTR one: the caret's screen x is kept, so the start of
        // the Persian line (right edge) goes to the end of the English one.
        let t = "سلام\nabc";
        let (_, l) = lines(t);
        assert_eq!(l.vertical(0, 1, t.len()), t.len());
    }

    #[test]
    fn wrapped_rows() {
        // "hello world" wrapped before "world" (glyph 6): two rows, the second starting at 0.
        let mut layout = unwrapped("hello world");
        layout.wrap_boundaries = vec![WrapBoundary { run_ix: 0, glyph_ix: 6 }].into();
        let l = Lines::new("hello world", [&layout], W, LH);
        assert_eq!(l.row_count(), 2);
        assert_eq!(l.caret(6), point(px(0.), LH));
        assert_eq!(l.index_at(point(px(1.), LH * 1.5)), 6);
        assert!(l.vertical(8, -1, 11) < 6, "up from row 2 lands on row 1");
        assert_eq!(l.spans(0, 11).len(), 2);
    }

    #[test]
    fn selection_across_lines() {
        let (_, l) = lines(MIXED);
        let s = l.spans(6, 16);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[1].top(), LH);
        assert!((s[1].right() - W).abs() < px(0.5), "the Persian part hugs the right edge");
    }
}
