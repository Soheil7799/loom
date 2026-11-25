//! Caret and hit-testing geometry on gpui's shaped lines, right-to-left included.
//!
//! gpui's own `LineLayout::x_for_index` / `index_for_x` assume glyphs run in byte order, which
//! RTL text breaks, and `TextLayout::position_for_index` ignores alignment. These work on the
//! glyphs as drawn, sorted by x: the Linux shaper (cosmic-text) hands an RTL run's glyphs over
//! in logical order with x decreasing.

use gpui::{LineLayout, Pixels, ShapedGlyph, TextAlign, WrappedLineLayout, px};

/// A glyph as drawn on its row: cluster start byte, left and right x from the row's left edge,
/// and whether it reads right to left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub index: usize,
    pub left: Pixels,
    pub right: Pixels,
    pub rtl: bool,
}

/// One drawn row of a line: its cells in visual order and its width.
pub struct Row {
    pub cells: Vec<Cell>,
    pub width: Pixels,
}

fn strong_dir(c: char) -> Option<bool> {
    let u = c as u32;
    // Letters only: Persian/Arabic digits (۱۲۳) and punctuation (، ؟) are weak or neutral in bidi.
    if c.is_alphabetic() && matches!(u, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF) {
        Some(true)
    } else if c.is_alphabetic() {
        Some(false)
    } else {
        None
    }
}

/// The cells of a row's glyphs, in visual order, x measured from `row_left`.
/// Direction: the character's own when it is a strong letter; otherwise a glyph is
/// right-to-left when its visual neighbours' byte indices run backwards; a lone neutral takes
/// the paragraph's direction.
fn cells(glyphs: &mut [&ShapedGlyph], row_left: Pixels, row_right: Pixels, text: &str) -> Vec<Cell> {
    glyphs.sort_by(|a, b| a.position.x.partial_cmp(&b.position.x).unwrap());
    let para_rtl = loom_proto::blocks::first_strong_rtl(text);
    (0..glyphs.len())
        .map(|k| {
            let g = glyphs[k];
            let right = glyphs.get(k + 1).map_or(row_right, |n| n.position.x);
            let own = text.get(g.index..).and_then(|t| t.chars().next()).and_then(strong_dir);
            let rtl = own.unwrap_or_else(|| {
                match (
                    k.checked_sub(1).map(|p| glyphs[p].index),
                    glyphs.get(k + 1).map(|n| n.index),
                ) {
                    (Some(prev), _) if prev > g.index => true,
                    (_, Some(next)) if next < g.index => true,
                    (Some(_), _) | (_, Some(_)) => false,
                    (None, None) => para_rtl,
                }
            });
            Cell {
                index: g.index,
                left: g.position.x - row_left,
                right: right - row_left,
                rtl,
            }
        })
        .collect()
}

/// A line's rows as drawn: split at its wrap boundaries (none for a single-row line).
pub fn rows(layout: &LineLayout, wraps: &[gpui::WrapBoundary], text: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let mut current: Vec<&ShapedGlyph> = Vec::new();
    let mut left = px(0.);
    let mut wraps = wraps.iter().peekable();
    for (run_ix, run) in layout.runs.iter().enumerate() {
        for (glyph_ix, g) in run.glyphs.iter().enumerate() {
            if wraps
                .next_if(|w| w.run_ix == run_ix && w.glyph_ix == glyph_ix)
                .is_some()
            {
                out.push(Row {
                    cells: cells(&mut current, left, g.position.x, text),
                    width: g.position.x - left,
                });
                current.clear();
                left = g.position.x;
            }
            current.push(g);
        }
    }
    out.push(Row {
        cells: cells(&mut current, left, layout.width, text),
        width: layout.width - left,
    });
    out
}

/// The rows of one hard line of a wrapped text layout.
pub fn wrapped_rows(line: &WrappedLineLayout, text: &str) -> Vec<Row> {
    rows(&line.unwrapped_layout, &line.wrap_boundaries, text)
}

/// Where a row of `width` starts inside `align_width` under `align`.
pub fn align_offset(align: TextAlign, align_width: Pixels, width: Pixels) -> Pixels {
    match align {
        TextAlign::Left => px(0.),
        TextAlign::Center => (align_width - width) / 2.0,
        TextAlign::Right => align_width - width,
    }
}

/// The byte where the cluster starting at `index` ends: the next cluster's start, or `len`.
fn cluster_end(all: &[usize], index: usize, len: usize) -> usize {
    all.iter().copied().filter(|&i| i > index).min().unwrap_or(len)
}

/// The caret position (byte boundary) nearest to `x` on `row` (x from the row's left).
/// `all` holds every cluster start of the whole line, `len` its length.
pub fn index_for_x_in(row: &Row, all: &[usize], len: usize, x: Pixels) -> usize {
    let (Some(first), Some(last)) = (row.cells.first(), row.cells.last()) else {
        return 0;
    };
    let end = |c: &Cell| cluster_end(all, c.index, len);
    if x < first.left {
        return if first.rtl { end(first) } else { first.index };
    }
    let cell = row
        .cells
        .iter()
        .find(|c| x < c.right)
        .unwrap_or(last);
    if x >= last.right {
        return if last.rtl { last.index } else { end(last) };
    }
    let before_mid = x < (cell.left + cell.right) / 2.0;
    // Left half of an LTR glyph is before it; left half of an RTL glyph is after it.
    if before_mid != cell.rtl {
        cell.index
    } else {
        end(cell)
    }
}

/// Every cluster start on the line, sorted.
pub fn cluster_starts(rows: &[Row]) -> Vec<usize> {
    let mut all: Vec<usize> = rows.iter().flat_map(|r| r.cells.iter().map(|c| c.index)).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Where the caret before byte `index` goes on a single-row line: the leading edge of the
/// glyph at `index` (its right edge when right to left), or the trailing edge of the last
/// character at the end.
#[cfg(test)]
pub fn caret_x(line: &LineLayout, text: &str, index: usize) -> Pixels {
    let row = rows(line, &[], text).remove(0);
    if index >= text.len() {
        return match row.cells.iter().max_by_key(|c| c.index) {
            Some(c) if c.rtl => c.left,
            Some(c) => c.right,
            None => px(0.),
        };
    }
    match row.cells.iter().filter(|c| c.index <= index).max_by_key(|c| c.index) {
        Some(c) if c.rtl => c.right,
        Some(c) => c.left,
        None => px(0.),
    }
}

/// The byte boundary nearest to `x` on a single-row line.
#[cfg(test)]
pub fn index_for_x(line: &LineLayout, text: &str, x: Pixels) -> usize {
    let rows = rows(line, &[], text);
    let all = cluster_starts(&rows);
    index_for_x_in(&rows[0], &all, text.len(), x)
}

/// The x spans (from the row's left) of the row's glyphs whose cluster lies in `lo..hi`,
/// adjacent ones merged: one span per visual piece of a bidi selection.
pub fn selected_spans(row: &Row, lo: usize, hi: usize) -> Vec<(Pixels, Pixels)> {
    let mut out: Vec<(Pixels, Pixels)> = Vec::new();
    for c in row.cells.iter().filter(|c| c.index >= lo && c.index < hi) {
        match out.last_mut() {
            Some(last) if (last.1 - c.left).abs() < px(0.5) => last.1 = c.right,
            _ => out.push((c.left, c.right)),
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::{Font, FontFallbacks, FontRun, FontStyle, FontWeight, PlatformTextSystem};
    use gpui_wgpu::CosmicTextSystem;

    #[test]
    fn only_letters_are_strong() {
        assert_eq!(strong_dir('س'), Some(true));
        assert_eq!(strong_dir('a'), Some(false));
        for weak in ['۱', '٣', '،', '؟', '1', ' '] {
            assert_eq!(strong_dir(weak), None, "{weak}");
        }
    }

    /// Lays `text` out with the real Linux shaper: Persian in Vazirmatn, the rest in Onest.
    pub(crate) fn shape(text: &str) -> LineLayout {
        let ts = CosmicTextSystem::new("Vazirmatn");
        let onest: &[u8] = include_bytes!("../../data/fonts/onest.ttf");
        let vazirmatn: &[u8] = include_bytes!("../../data/fonts/Vazirmatn-Regular.ttf");
        ts.add_fonts(vec![onest.into(), vazirmatn.into()]).unwrap();
        let font = |family: &str| Font {
            family: family.to_owned().into(),
            features: Default::default(),
            fallbacks: Some(FontFallbacks::from_fonts(vec!["Vazirmatn".into()])),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        };
        let (sans, fa) = (
            ts.font_id(&font("Onest")).unwrap(),
            ts.font_id(&font("Vazirmatn")).unwrap(),
        );
        let runs: Vec<FontRun> = crate::fonts::by_script(text)
            .into_iter()
            .map(|(len, persian)| FontRun {
                len,
                font_id: if persian { fa } else { sans },
            })
            .collect();
        ts.layout_line(text, px(14.67), &runs)
    }

    fn boundaries(text: &str) -> Vec<usize> {
        text.char_indices().map(|(i, _)| i).chain([text.len()]).collect()
    }

    #[test]
    fn ltr_caret_runs_left_to_right() {
        let t = "hello world";
        let l = shape(t);
        let xs: Vec<_> = boundaries(t).iter().map(|&i| caret_x(&l, t, i)).collect();
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
        assert_eq!(xs[0], px(0.));
        assert_eq!(*xs.last().unwrap(), l.width);
    }

    #[test]
    fn persian_caret_runs_right_to_left() {
        let t = "سلام دنیا";
        let l = shape(t);
        let xs: Vec<_> = boundaries(t).iter().map(|&i| caret_x(&l, t, i)).collect();
        assert!(xs.windows(2).all(|w| w[0] >= w[1]), "{xs:?}");
        assert!((xs[0] - l.width).abs() < px(0.5), "start at the right: {xs:?}");
        assert!(xs.last().unwrap().abs() < px(0.5), "end at the left: {xs:?}");
    }

    #[test]
    fn click_round_trips_every_boundary() {
        for t in ["hello world", "سلام دنیا", "loom در حالت dark", "سلام hello دنیا"] {
            let l = shape(t);
            for i in boundaries(t) {
                let x = caret_x(&l, t, i);
                // Just inside the caret's side of the gap: the same boundary comes back, or
                // one with the same caret position (bidi run edges share an x).
                let back = index_for_x(&l, t, x);
                assert!(
                    (caret_x(&l, t, back) - x).abs() < px(0.5),
                    "{t:?}: {i} at {x:?} came back as {back} at {:?}",
                    caret_x(&l, t, back)
                );
            }
        }
    }

    #[test]
    fn mixed_selection_is_split_visually() {
        // RTL paragraph with an English word: selecting "م h" (the space between) covers the
        // end of the Persian run and the start of the English one, which are far apart.
        let t = "سلام hello دنیا";
        let l = shape(t);
        let rows = rows(&l, &[], t);
        let all_spans = selected_spans(&rows[0], 0, t.len());
        assert_eq!(all_spans.len(), 1, "whole line is one span");
        let lo = "سلا".len();
        let hi = "سلام he".len();
        let spans = selected_spans(&rows[0], lo, hi);
        assert_eq!(spans.len(), 2, "{spans:?}");
    }

    #[test]
    fn clicks_beyond_the_ends() {
        let t = "سلام";
        let l = shape(t);
        assert_eq!(index_for_x(&l, t, px(-10.)), t.len(), "left of RTL text is its end");
        assert_eq!(index_for_x(&l, t, l.width + px(10.)), 0, "right of it is its start");
        let t = "abc";
        let l = shape(t);
        assert_eq!(index_for_x(&l, t, px(-10.)), 0);
        assert_eq!(index_for_x(&l, t, l.width + px(10.)), 3);
    }
}
