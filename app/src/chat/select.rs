//! Text selection across the chat's messages.
//!
//! Every piece of text in a message (a line, a table cell, a code box, a tool row) is a
//! segment, numbered in reading order. A position is (message, segment, byte), so one
//! selection spans messages whether or not their rows are on screen. `SelText` wraps a
//! segment's `StyledText`: it paints its part of the selection under the glyphs and records
//! its laid-out text for hit-testing (`Shared::painted`, refilled every frame).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, Pixels, Point, SharedString, StyledText, TextAlign, TextLayout, TextRun, Window,
    fill, point, px,
};

use loom_ui::bidi;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub msg: usize,
    pub seg: usize,
    pub byte: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub anchor: Pos,
    pub head: Pos,
}

impl Selection {
    pub fn ordered(&self) -> (Pos, Pos) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// This segment's selected bytes, if any.
    fn in_segment(&self, msg: usize, seg: usize, len: usize) -> Option<(usize, usize)> {
        let (s, e) = self.ordered();
        let key = (msg, seg);
        if key < (s.msg, s.seg) || key > (e.msg, e.seg) {
            return None;
        }
        // (clamped: a streaming reply's segment may be shorter for a moment as it is parsed again)
        let lo = if key == (s.msg, s.seg) { s.byte.min(len) } else { 0 };
        let hi = if key == (e.msg, e.seg) { e.byte.min(len) } else { len };
        (lo < hi).then_some((lo, hi))
    }
}

/// A segment as painted this frame.
#[derive(Clone)]
pub struct Painted {
    layout: TextLayout,
    align: TextAlign,
    text: SharedString,
    links: Links,
}

/// A segment's links: their bytes in its text, and where each goes (`loom-file:` a path).
pub type Links = Vec<(std::ops::Range<usize>, String)>;

#[derive(Default)]
pub struct Shared {
    pub selection: Option<Selection>,
    pub dragging: bool,
    pub painted: HashMap<(usize, usize), Painted>,
    /// Where the pointer was last seen during a drag, and whether autoscroll is running.
    pub drag_point: Option<Point<Pixels>>,
    pub autoscrolling: bool,
    /// What a drag extends by: 1 characters, 2 words, 3 whole segments (the press's click
    /// count), and the word or segment first clicked.
    pub unit: usize,
    pub unit_anchor: (Pos, Pos),
}

impl Shared {
    pub fn painted_text(&self, msg: usize, seg: usize) -> Option<String> {
        self.painted.get(&(msg, seg)).map(|p| p.text.to_string())
    }

    /// The link drawn under the point `p`: on one of its glyphs, as gpui-base's text view
    /// tests it (not the nearest caret position, which reached past a line's ends).
    pub fn link_under(&self, p: Point<Pixels>) -> Option<String> {
        self.painted.values().filter(|s| s.layout.bounds().contains(&p)).find_map(|s| s.link_under(p))
    }
}

pub type SharedSel = Rc<RefCell<Shared>>;

/// A segment's text element: a StyledText that paints its selection and registers itself.
pub struct SelText {
    text: StyledText,
    string: SharedString,
    links: Links,
    key: (usize, usize),
    shared: SharedSel,
    highlight: Hsla,
    /// Inline code: its bytes and background, drawn as rounded chips (as gpui-kit's text view
    /// does) rather than the run's flat, edge-to-edge background.
    chips: Vec<(std::ops::Range<usize>, Hsla)>,
}

impl SelText {
    pub fn new(
        string: SharedString,
        runs: Vec<TextRun>,
        links: Links,
        key: (usize, usize),
        shared: SharedSel,
        highlight: Hsla,
    ) -> Self {
        let (mut chips, mut at) = (Vec::<(std::ops::Range<usize>, Hsla)>::new(), 0);
        let runs = runs
            .into_iter()
            .map(|mut run| {
                if let Some(bg) = run.background_color.take() {
                    // A code span cut in script pieces (Persian inside it) stays one chip.
                    match chips.last_mut() {
                        Some((r, c)) if r.end == at && *c == bg => r.end = at + run.len,
                        _ => chips.push((at..at + run.len, bg)),
                    }
                }
                at += run.len;
                run
            })
            .collect::<Vec<_>>();
        Self {
            text: StyledText::new(string.clone()).with_runs(runs),
            string,
            links,
            key,
            shared,
            highlight,
            chips,
        }
    }
}

impl Element for SelText {
    type RequestLayoutState = ();
    /// Its hitbox: the pointer an I-beam over its text, a hand over a link.
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<ElementId> {
        // (needed to be in the accessibility tree; one per segment of its row)
        Some(ElementId::Integer(self.key.1 as u64))
    }

    /// A group holding its text as runs (gpui-base's, as the message box's): read by
    /// character (graphemes, so a Persian ZWNJ or an emoji is one), word and line.
    fn a11y_role(&self) -> Option<gpui::Role> {
        Some(gpui::Role::GenericContainer)
    }

    fn a11y_synthetic_children(&mut self, _: &mut Self::PrepaintState, builder: &mut gpui::A11ySubtreeBuilder) {
        if let Some(runs) = loom_ui::a11y_text::A11yTextRuns::capture(&self.string, None, 1.0, |_| None) {
            runs.push(builder);
        }
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Hitbox {
        self.text
            .prepaint(id, inspector_id, bounds, state, window, cx);
        window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut gpui::Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let painted = Painted {
            layout: self.text.layout().clone(),
            align: window.text_style().text_align,
            text: self.string.clone(),
            links: self.links.clone(),
        };
        let selected = self.shared.borrow().selection.and_then(|s| {
            s.in_segment(self.key.0, self.key.1, self.string.len())
        });
        for (range, bg) in &self.chips {
            for quad in painted.highlight(range.start, range.end) {
                let chip = Bounds::from_corners(point(quad.left() - px(2.), quad.top() + px(1.)), point(quad.right() + px(2.), quad.bottom() - px(1.)));
                window.paint_quad(fill(chip, *bg).corner_radii(px(4.)));
            }
        }
        if let Some((lo, hi)) = selected {
            for quad in painted.highlight(lo, hi) {
                window.paint_quad(fill(quad, self.highlight));
            }
        }
        let over_link = hitbox.is_hovered(window) && painted.link_under(window.mouse_position()).is_some();
        window.set_cursor_style(if over_link { gpui::CursorStyle::PointingHand } else { gpui::CursorStyle::IBeam }, hitbox);
        // Onto a link or off it: drawn again, so the pointer changes (only segments with links).
        if !painted.links.is_empty() {
            let probe = painted.clone();
            window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, window, _| {
                if phase == gpui::DispatchPhase::Bubble {
                    let on = probe.layout.bounds().contains(&e.position) && probe.link_under(e.position).is_some();
                    if on != over_link {
                        window.refresh();
                    }
                }
            });
        }
        self.text
            .paint(id, inspector_id, bounds, state, &mut (), window, cx);
        self.shared.borrow_mut().painted.insert(self.key, painted);
    }
}

impl Painted {
    /// Each hard line (split at '\n') with its start byte, top y, and drawn rows.
    fn lines(&self) -> Vec<(usize, Pixels, Vec<bidi::Row>)> {
        let bounds = self.layout.bounds();
        let line_height = self.layout.line_height();
        let mut out = Vec::new();
        let (mut start, mut top) = (0, bounds.top());
        for (layout, text) in self
            .layout
            .line_layouts()
            .into_iter()
            .zip(self.text.split('\n'))
        {
            let height = layout.size(line_height).height;
            out.push((start, top, bidi::wrapped_rows(&layout, text)));
            start += text.len() + 1;
            top += height;
        }
        out
    }

    fn row_left(&self, row: &bidi::Row) -> Pixels {
        let bounds = self.layout.bounds();
        bounds.left() + bidi::align_offset(self.align, bounds.size.width, row.width)
    }

    /// The selection quads for bytes `lo..hi`: one per visual piece on each row.
    fn highlight(&self, lo: usize, hi: usize) -> Vec<Bounds<Pixels>> {
        let line_height = self.layout.line_height();
        let mut quads = Vec::new();
        for (start, top, rows) in self.lines() {
            for (r, row) in rows.iter().enumerate() {
                let left = self.row_left(row);
                let y = top + line_height * r as f32;
                let (lo, hi) = (lo.saturating_sub(start), hi.saturating_sub(start));
                for (a, b) in bidi::selected_spans(row, lo, hi) {
                    quads.push(Bounds::from_corners(
                        point(left + a, y),
                        point(left + b, y + line_height),
                    ));
                }
            }
        }
        quads
    }

    /// The byte nearest to `p` (window coordinates, anywhere: clamped to the text).
    /// The byte of the glyph under `p`, if `p` is on one.
    fn glyph_at(&self, p: Point<Pixels>) -> Option<usize> {
        let lines = self.lines();
        let (start, top, rows) = lines.iter().rev().find(|(_, top, _)| p.y >= *top)?;
        let row = rows.get(((p.y - *top) / self.layout.line_height()) as usize)?;
        let x = p.x - self.row_left(row);
        row.cells.iter().find(|c| x >= c.left && x < c.right).map(|c| start + c.index)
    }

    fn link_under(&self, p: Point<Pixels>) -> Option<String> {
        let at = self.glyph_at(p)?;
        self.links.iter().find(|(r, _)| r.contains(&at)).map(|(_, link)| link.clone())
    }

    fn index_at(&self, p: Point<Pixels>) -> usize {
        let line_height = self.layout.line_height();
        let lines = self.lines();
        let Some((start, top, rows)) = lines
            .iter()
            .rev()
            .find(|(_, top, _)| p.y >= *top)
            .or(lines.first())
        else {
            return 0;
        };
        let r = (((p.y - *top) / line_height).max(0.) as usize).min(rows.len() - 1);
        let row = &rows[r];
        let line_len = self.text[*start..].split('\n').next().map_or(0, str::len);
        let all = bidi::cluster_starts(rows);
        let i = start + bidi::index_for_x_in(row, &all, line_len, p.x - self.row_left(row));
        // A truncated row's layout can index past its own text into the ellipsis.
        let mut i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }
}

/// The position under `p`: in the segment under it, else the end of the nearest segment
/// above, else the start of the first one below.
pub fn hit(shared: &Shared, p: Point<Pixels>) -> Option<Pos> {
    let pos = |key: &(usize, usize), byte| Pos {
        msg: key.0,
        seg: key.1,
        byte,
    };
    let dx = |b: &Bounds<Pixels>| {
        if p.x < b.left() {
            b.left() - p.x
        } else if p.x > b.right() {
            p.x - b.right()
        } else {
            px(0.)
        }
    };
    let on_band = shared
        .painted
        .iter()
        .map(|(k, s)| (k, s, s.layout.bounds()))
        .filter(|(_, _, b)| p.y >= b.top() && p.y < b.bottom())
        .min_by(|a, b| f32::from(dx(&a.2)).total_cmp(&f32::from(dx(&b.2))).then(a.0.cmp(b.0)));
    if let Some((k, s, _)) = on_band {
        return Some(pos(k, s.index_at(p)));
    }
    let above = shared
        .painted
        .iter()
        .filter(|(_, s)| s.layout.bounds().bottom() <= p.y)
        .max_by(|a, b| {
            let (ba, bb) = (a.1.layout.bounds().bottom(), b.1.layout.bounds().bottom());
            f32::from(ba).total_cmp(&f32::from(bb)).then(a.0.cmp(b.0))
        });
    if let Some((k, s)) = above {
        return Some(pos(k, s.text.len()));
    }
    shared.painted.keys().min().map(|k| pos(k, 0))
}

/// The word (or run of spaces/punctuation) around `byte` in the segment's text.
pub fn word_at(text: &str, byte: usize) -> (usize, usize) {
    let r = loom_ui::text_input::word_at(text, byte);
    (r.start, r.end)
}

/// The selected text in reading order: segments joined by newlines, messages by blank lines.
pub fn selected_text(segments: impl Fn(usize) -> Vec<String>, sel: &Selection) -> String {
    let (s, e) = sel.ordered();
    let mut out = String::new();
    for msg in s.msg..=e.msg {
        let segs = segments(msg);
        let first = if msg == s.msg { s.seg } else { 0 };
        let last = if msg == e.msg { e.seg } else { usize::MAX };
        let mut parts = Vec::new();
        for (k, text) in segs.iter().enumerate().skip(first) {
            if k > last {
                break;
            }
            let clamp = |b: usize| {
                let mut b = b.min(text.len());
                while !text.is_char_boundary(b) {
                    b -= 1;
                }
                b
            };
            let lo = if (msg, k) == (s.msg, s.seg) { clamp(s.byte) } else { 0 };
            let hi = if (msg, k) == (e.msg, e.seg) { clamp(e.byte) } else { text.len() };
            parts.push(&text[lo..hi.max(lo)]);
        }
        if msg > s.msg {
            out.push_str("\n\n");
        }
        out.push_str(&parts.join("\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_in_reading_order_across_messages() {
        let msgs = [vec!["one two", "three"], vec!["سلام دنیا"], vec!["x", "", "yz"]];
        let segs = |m: usize| msgs[m].iter().map(|s| s.to_string()).collect();
        let sel = Selection {
            // Dragged upwards: head before anchor.
            anchor: Pos { msg: 2, seg: 2, byte: 1 },
            head: Pos { msg: 0, seg: 0, byte: 4 },
        };
        assert_eq!(selected_text(segs, &sel), "two\nthree\n\nسلام دنیا\n\nx\n\ny");
        let sel = Selection {
            anchor: Pos { msg: 1, seg: 0, byte: "سلام ".len() },
            head: Pos { msg: 1, seg: usize::MAX, byte: usize::MAX },
        };
        assert_eq!(selected_text(segs, &sel), "دنیا");
    }

    #[test]
    fn segment_ranges() {
        let sel = Selection {
            anchor: Pos { msg: 1, seg: 1, byte: 3 },
            head: Pos { msg: 3, seg: 0, byte: 2 },
        };
        assert_eq!(sel.in_segment(1, 0, 9), None);
        assert_eq!(sel.in_segment(1, 1, 9), Some((3, 9)));
        assert_eq!(sel.in_segment(2, 5, 9), Some((0, 9)));
        assert_eq!(sel.in_segment(3, 0, 9), Some((0, 2)));
        assert_eq!(sel.in_segment(3, 1, 9), None);
    }

    #[test]
    fn double_click_word() {
        let t = "hello سلام دنیا!";
        let at = t.find("سلام").unwrap() + 2;
        let (a, b) = word_at(t, at);
        assert_eq!(&t[a..b], "سلام");
        assert_eq!(word_at("ab", 5), (0, 2), "past the end: the last word");
    }
}
