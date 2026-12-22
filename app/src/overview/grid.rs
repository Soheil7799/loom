//! Home's grid: the size each widget takes, and where each card goes. An order plus a size per
//! widget, packed first-fit, survives widgets that fold, grow or come and any column count;
//! nothing is stored per width.

/// A widget's size in grid cells (columns by rows, on four columns): Small 1x1, Medium 2x1,
/// Large 2x2, Wide 4x1. On two columns a span is cut to two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Small,
    Medium,
    Large,
    Wide,
}

impl Size {
    /// Its (columns, rows).
    pub fn cells(self) -> (u16, u16) {
        match self {
            Size::Small => (1, 1),
            Size::Medium => (2, 1),
            Size::Large => (2, 2),
            Size::Wide => (4, 1),
        }
    }

    /// As the setting (`deck_sizes`) keeps it.
    pub fn key(self) -> &'static str {
        match self {
            Size::Small => "s",
            Size::Medium => "m",
            Size::Large => "l",
            Size::Wide => "w",
        }
    }

    /// From the setting; None for anything else.
    pub fn from_key(key: &str) -> Option<Size> {
        [Size::Small, Size::Medium, Size::Large, Size::Wide].into_iter().find(|s| s.key() == key)
    }

    /// Its name, as the user reads it.
    pub fn name(self) -> &'static str {
        match self {
            Size::Small => "Small",
            Size::Medium => "Medium",
            Size::Large => "Large",
            Size::Wide => "Wide",
        }
    }
}

use Size::{Large, Medium, Small, Wide};

/// Each widget (`loom_core::settings::DECK`'s keys): its size unless the user gives it another,
/// and the sizes it can take.
pub const DECK: &[(&str, Size, &[Size])] = &[
    ("clock", Wide, &[Wide]),
    // (Small: the fuller limit's ring; Medium: both)
    ("limits", Medium, &[Small, Medium]),
    ("needs", Wide, &[Wide]),
    // (Medium: three rows, the rest "and N more")
    ("agents", Medium, &[Medium, Large, Wide]),
    ("today", Medium, &[Medium, Large]),
    ("jobs", Medium, &[Small, Medium, Large]),
    ("done", Medium, &[Small, Medium, Large]),
    ("tokens", Medium, &[Small, Medium, Wide]),
    ("repos", Medium, &[Medium, Large]),
    ("who", Medium, &[Medium, Large]),
    ("outside", Medium, &[Small, Medium, Large]),
    // (unless the user gives them one: Small with a value only, Medium with lines)
    ("yours", Small, &[Small, Medium, Large]),
    ("cards", Small, &[Small, Medium, Large]),
    ("digest", Wide, &[Medium, Wide]),
    ("todo", Medium, &[Medium, Large]),
    ("decisions", Medium, &[Medium, Large]),
];

/// The widgets of several cards, each its own size by what it holds (a value only: Small; lines:
/// Medium) until the user gives them one: their size reads "Auto" until then.
pub const BY_CONTENT: [&str; 2] = ["yours", "cards"];

/// The widget that comes first, the full width, wherever the order puts it.
pub const PINNED: &str = "needs";

/// The sizes widget `key` can take (Medium only for one not in `DECK`).
pub fn allowed(key: &str) -> &'static [Size] {
    DECK.iter().find(|(k, ..)| *k == key).map_or(&[Medium], |(_, _, sizes)| *sizes)
}

/// The size the user gave widget `key` (`saved`, as the setting keeps it), if it can take it.
pub fn chosen(key: &str, saved: Option<&str>) -> Option<Size> {
    saved.and_then(Size::from_key).filter(|s| allowed(key).contains(s))
}

/// Widget `key`'s size: the user's (`saved`) if it can take it, else its own.
pub fn size(key: &str, saved: Option<&str>) -> Size {
    chosen(key, saved).unwrap_or_else(|| DECK.iter().find(|(k, ..)| *k == key).map_or(Medium, |(_, own, _)| *own))
}

/// The size after `now` among those widget `key` can take, round to the first after the last.
pub fn next(key: &str, now: Size) -> Size {
    let sizes = allowed(key);
    let at = sizes.iter().position(|s| *s == now);
    sizes[at.map_or(0, |at| (at + 1) % sizes.len())]
}

/// Where a card goes: its first column and row (from 0) and the columns and rows it spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub col: u16,
    pub row: u16,
    pub w: u16,
    pub h: u16,
}

/// The cards, in order (each its widget's key and its (columns, rows)), packed into `cols`
/// columns: each at the first place it fits, row by row, so a later card fills a hole an
/// earlier one left. `PINNED` goes first and the full width. One cell per card, in the cards'
/// order.
pub fn place(cards: &[(&str, (u16, u16))], cols: u16) -> Vec<Cell> {
    let cols = cols.max(1);
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let mut cells = vec![Cell { col: 0, row: 0, w: 1, h: 1 }; cards.len()];
    let mut order: Vec<usize> = (0..cards.len()).collect();
    order.sort_by_key(|&i| cards[i].0 != PINNED);
    for i in order {
        let (key, (w, h)) = cards[i];
        let w = if key == PINNED { cols } else { w.clamp(1, cols) };
        let h = h.max(1);
        let free = |taken: &Vec<Vec<bool>>, row: usize, col: usize| (row..row + h as usize).all(|r| (col..col + w as usize).all(|c| !taken.get(r).is_some_and(|line| line[c])));
        let (row, col) = (0..).flat_map(|row| (0..=(cols - w) as usize).map(move |col| (row, col))).find(|&(row, col)| free(&taken, row, col)).unwrap_or_default();
        for r in row..row + h as usize {
            if taken.len() <= r {
                taken.resize(r + 1, vec![false; cols as usize]);
            }
            taken[r][col..col + w as usize].fill(true);
        }
        cells[i] = Cell { col: col as u16, row: row as u16, w, h };
    }
    cells
}

/// `order` with widget `key` at `slot` among the others (its place in `order` without it; a
/// key not in `order` comes in there), `PINNED` kept first.
pub fn moved<'a>(order: &[&'a str], key: &'a str, slot: usize) -> Vec<&'a str> {
    let mut moved: Vec<&str> = order.iter().copied().filter(|k| *k != key).collect();
    moved.insert(slot.min(moved.len()), key);
    moved.sort_by_key(|k| *k != PINNED);
    moved
}

/// `order` with widget `key` one place earlier (`by` -1) or later (1); None at either end, and
/// for `PINNED` or a place before it.
pub fn stepped<'a>(order: &[&'a str], key: &'a str, by: isize) -> Option<Vec<&'a str>> {
    let at = order.iter().position(|k| *k == key).filter(|_| key != PINNED)? as isize;
    let first = isize::from(order.first() == Some(&PINNED));
    let to = at + by;
    (first..order.len() as isize).contains(&to).then(|| moved(order, key, to as usize))
}

/// `order` with widget `key` in `other`'s place: before it (going up), after it (going down).
pub fn moved_to<'a>(order: &[&'a str], key: &'a str, other: &str, after: bool) -> Vec<&'a str> {
    let others: Vec<&str> = order.iter().copied().filter(|k| *k != key).collect();
    let at = others.iter().position(|k| *k == other).map_or(others.len(), |at| at + usize::from(after));
    moved(order, key, at)
}

/// The widget over (`down` false) or under widget `key`'s first card, at its first column, as
/// `cells` (each card's key and cell, from `place`) lay them out.
pub fn neighbour<'a>(cells: &[(&'a str, Cell)], key: &str, down: bool) -> Option<&'a str> {
    let at = cells.iter().find(|(k, _)| *k == key)?.1;
    let row = if down { at.row + at.h } else { at.row.checked_sub(1)? };
    cells.iter().find(|(k, c)| *k != key && (c.col..c.col + c.w).contains(&at.col) && (c.row..c.row + c.h).contains(&row)).map(|(k, _)| *k)
}

/// The size one step smaller (`by` -1) or larger (1) than `now` among those widget `key` can
/// take; None past either end.
pub fn resized(key: &str, now: Size, by: isize) -> Option<Size> {
    let sizes = allowed(key);
    let at = sizes.iter().position(|s| *s == now)? as isize + by;
    usize::try_from(at).ok().and_then(|at| sizes.get(at)).copied()
}

/// Where widget `dragged` would land, dragged to `pointer`: its place among the others (`moved`'s
/// `slot`). `rects`: each card's key and bounds as last laid out, in the order shown, the
/// dragged one's placeholder among them at `current`. Over a card: before its widget in its
/// leading half, after it in its trailing half. Over the placeholder or no card: `current`
/// (the placeholder moves under the pointer and stays, never flickering between two places).
pub fn slot_at(rects: &[(&str, gpui::Bounds<gpui::Pixels>)], pointer: gpui::Point<gpui::Pixels>, dragged: &str, current: usize) -> usize {
    let Some((key, bounds)) = rects.iter().find(|(_, b)| b.contains(&pointer)) else { return current };
    if *key == dragged {
        return current;
    }
    let mut shown: Vec<&str> = Vec::new();
    for (k, _) in rects {
        if !shown.contains(k) {
            shown.push(k);
        }
    }
    let at = shown.iter().position(|k| k == key).unwrap_or(shown.len());
    let mut slot = at + usize::from(pointer.x >= bounds.center().x);
    if shown.iter().position(|k| *k == dragged).is_some_and(|p| p < slot) {
        slot -= 1;
    }
    slot
}

/// A drag's landing place as it goes: the slot now (`moved`'s), the one before it, and where
/// the pointer was when it last changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub now: usize,
    pub before: Option<usize>,
    pub at: gpui::Point<gpui::Pixels>,
}

impl Slot {
    /// A drag starting at `now`, the pointer at `at`.
    pub fn new(now: usize, at: gpui::Point<gpui::Pixels>) -> Slot {
        Slot { now, before: None, at }
    }

    /// Let go at `pointer`, never having left its place: a click whose hand shook, not a drag.
    pub fn clicked(&self, pointer: gpui::Point<gpui::Pixels>) -> bool {
        self.before.is_none() && f32::from(pointer.x - self.at.x).hypot(f32::from(pointer.y - self.at.y)) < 8.
    }
}

/// `slot` with the pointer at `pointer`: `slot_at`'s answer, except going back to the slot
/// before, refused until the pointer is `column` px (a column's width) from where the last change
/// happened. (First-fit can put a third card under a still pointer, whose half gives the old
/// slot back: without this, the placeholder flips between two places at every pixel.)
pub fn next_slot(rects: &[(&str, gpui::Bounds<gpui::Pixels>)], pointer: gpui::Point<gpui::Pixels>, dragged: &str, slot: Slot, column: f32) -> Slot {
    let to = slot_at(rects, pointer, dragged, slot.now);
    if to == slot.now {
        return slot;
    }
    let (dx, dy) = (f32::from(pointer.x - slot.at.x), f32::from(pointer.y - slot.at.y));
    if Some(to) == slot.before && dx.hypot(dy) < column {
        return slot;
    }
    Slot { now: to, before: Some(slot.now), at: pointer }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shaky_click_is_no_drag() {
        let at = |x: f32, y: f32| gpui::point(gpui::px(x), gpui::px(y));
        let slot = Slot::new(2, at(100., 100.));
        assert!(slot.clicked(at(104., 97.)));
        assert!(!slot.clicked(at(140., 100.)), "carried off and brought back near");
        assert!(!Slot { before: Some(1), ..slot }.clicked(at(100., 100.)), "it went to another place first");
    }

    fn at(cells: &[Cell]) -> Vec<(u16, u16)> {
        cells.iter().map(|c| (c.col, c.row)).collect()
    }

    #[test]
    fn needs_you_comes_first_the_full_width_wherever_it_is() {
        let cells = place(&[("clock", (4, 1)), ("jobs", (2, 1)), ("needs", (4, 2))], 4);
        assert_eq!(cells[2], Cell { col: 0, row: 0, w: 4, h: 2 });
        assert_eq!(at(&cells), [(0, 2), (0, 3), (0, 0)]);
        let narrow = place(&[("jobs", (1, 1)), ("needs", (4, 1))], 2);
        assert_eq!((narrow[1].w, narrow[1].row, narrow[0].row), (2, 0, 1), "full width on two columns too");
    }

    #[test]
    fn four_columns_and_two() {
        let cards = [("clock", Wide.cells()), ("agents", Medium.cells()), ("jobs", Medium.cells()), ("tokens", Large.cells()), ("done", Small.cells())];
        let wide = place(&cards, 4);
        assert_eq!(at(&wide), [(0, 0), (0, 1), (2, 1), (0, 2), (2, 2)]);
        let narrow = place(&cards, 2);
        assert_eq!(at(&narrow), [(0, 0), (0, 1), (0, 2), (0, 3), (0, 5)]);
        assert!(narrow.iter().all(|c| c.col + c.w <= 2), "nothing past two columns");
        assert_eq!(narrow[0].w, 2, "Wide is cut to two");
    }

    #[test]
    fn a_later_card_fills_a_hole_an_earlier_one_left() {
        // Small, then Wide (no room beside it), then Small: the second Small goes beside the
        // first, not under the Wide one.
        let cells = place(&[("jobs", (1, 1)), ("clock", (4, 1)), ("done", (1, 1)), ("tokens", (2, 1))], 4);
        assert_eq!(at(&cells), [(0, 0), (0, 1), (1, 0), (2, 0)]);
        // A Large one beside two Small ones stacked.
        let cells = place(&[("repos", (2, 2)), ("jobs", (1, 1)), ("done", (1, 1)), ("tokens", (1, 1)), ("who", (1, 1))], 4);
        assert_eq!(at(&cells), [(0, 0), (2, 0), (3, 0), (2, 1), (3, 1)]);
    }

    #[test]
    fn a_folded_or_hidden_widget_leaves_no_gap() {
        let all = [("agents", (2, 1)), ("today", (2, 1)), ("jobs", (2, 1))];
        let without_today = [all[0], all[2]];
        assert_eq!(at(&place(&without_today, 4)), [(0, 0), (2, 0)], "jobs moves up into today's place");
    }

    #[test]
    fn moving_keeps_needs_you_first() {
        let order = ["needs", "clock", "agents", "jobs"];
        assert_eq!(moved(&order, "jobs", 0), ["needs", "jobs", "clock", "agents"], "nothing goes before Needs you");
        assert_eq!(moved(&order, "repos", 2), ["needs", "clock", "repos", "agents", "jobs"], "a new one comes in at its place");
        assert_eq!(stepped(&order, "agents", -1), Some(vec!["needs", "agents", "clock", "jobs"]));
        assert_eq!(stepped(&order, "clock", -1), None, "not before Needs you");
        assert_eq!(stepped(&order, "jobs", 1), None, "the last stays last");
        assert_eq!(stepped(&order, "needs", 1), None, "Needs you never moves");
        assert_eq!(stepped(&["clock", "jobs"], "jobs", -1), Some(vec!["jobs", "clock"]), "without Needs you, anything can be first");
        assert_eq!(moved_to(&order, "clock", "jobs", true), ["needs", "agents", "jobs", "clock"]);
        assert_eq!(moved_to(&order, "jobs", "clock", false), ["needs", "jobs", "clock", "agents"]);
    }

    #[test]
    fn up_and_down_go_to_the_widget_over_or_under() {
        let cards = [("clock", (4, 1)), ("agents", (2, 2)), ("jobs", (2, 1)), ("done", (2, 1)), ("repos", (2, 1))];
        let cells: Vec<(&str, Cell)> = cards.iter().map(|(k, _)| *k).zip(place(&cards, 4)).collect();
        assert_eq!(neighbour(&cells, "done", false), Some("jobs"));
        assert_eq!(neighbour(&cells, "jobs", true), Some("done"));
        assert_eq!(neighbour(&cells, "agents", true), Some("repos"), "under a two-row card: the row after both");
        assert_eq!(neighbour(&cells, "agents", false), Some("clock"));
        assert_eq!(neighbour(&cells, "clock", false), None);
        assert_eq!(neighbour(&cells, "repos", true), None);
        assert_eq!((resized("jobs", Medium, 1), resized("jobs", Large, 1), resized("jobs", Small, -1)), (Some(Large), None, None));
    }

    /// The cards of `order` (with `sizes`) as `place` lays them on `cols` columns of `cell` px
    /// squares, no gaps: each key and bounds, in order.
    fn laid_out<'a>(order: &[&'a str], sizes: &[(&str, (u16, u16))], cols: u16, cell: f32) -> Vec<(&'a str, gpui::Bounds<gpui::Pixels>)> {
        use gpui::{bounds, point, px, size};
        let cards: Vec<(&str, (u16, u16))> = order.iter().map(|k| (*k, sizes.iter().find(|(s, _)| s == k).map_or((1, 1), |(_, c)| *c))).collect();
        order.iter().zip(place(&cards, cols)).map(|(k, c)| (*k, bounds(point(px(c.col as f32 * cell), px(c.row as f32 * cell)), size(px(c.w as f32 * cell), px(c.h as f32 * cell))))).collect()
    }

    /// The slots a drag of `dragged` goes through as the pointer takes `path`, the deck laid out
    /// again after each change (`guard`: with `next_slot`, else plain `slot_at`).
    fn drag_through(order: &[&str], sizes: &[(&str, (u16, u16))], dragged: &str, path: &[(f32, f32)], guard: bool) -> Vec<usize> {
        use gpui::{point, px};
        let start = order.iter().position(|k| *k == dragged).unwrap_or(0);
        let mut slot = Slot::new(start, point(px(path[0].0), px(path[0].1)));
        let mut slots = vec![start];
        for &(x, y) in path {
            // (each pointer move sees the layout its last change made, and may change it again)
            for _ in 0..3 {
                let shown = moved(order, dragged, slot.now);
                let rects = laid_out(&shown, sizes, 4, 100.);
                let pointer = point(px(x), px(y));
                slot = if guard { next_slot(&rects, pointer, dragged, slot, 100.) } else { Slot { now: slot_at(&rects, pointer, dragged, slot.now), ..slot } };
                if slots.last() != Some(&slot.now) {
                    slots.push(slot.now);
                }
            }
        }
        slots
    }

    /// How many times `slots` goes back to the slot it left the change before (A, B, A).
    fn flips(slots: &[usize]) -> usize {
        slots.windows(3).filter(|w| w[0] == w[2]).count()
    }

    #[test]
    fn a_still_pointer_never_flips_the_slot_back_and_forth() {
        // The critic's case: 100 px cells, 4 columns; two Wide, then four Small; the second Small
        // dragged to (108, 163).
        let order = ["w1", "w2", "s1", "s2", "s3", "s4"];
        let sizes = [("w1", (4, 1)), ("w2", (4, 1))];
        let path: Vec<(f32, f32)> = (0..6).map(|i| (108. + i as f32, 163.)).collect();
        assert!(flips(&drag_through(&order, &sizes, "s2", &path, false)) > 1, "plain slot_at flips here");
        let guarded = drag_through(&order, &sizes, "s2", &path, true);
        assert!(flips(&guarded) == 0, "guarded: {guarded:?}");
    }

    #[test]
    fn one_pixel_moves_never_flip_more_than_once() {
        // Random decks and pointer walks of 1 px steps, from a fixed seed (xorshift, no crate).
        let mut seed: u64 = 0x5eed_dec4;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        const KEYS: [&str; 10] = ["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7", "k8", "k9"];
        let spans = [(1, 1), (2, 1), (2, 2), (4, 1)];
        let mut unguarded = 0;
        for _ in 0..2000 {
            let n = 5 + next(6) as usize;
            let order: Vec<&str> = KEYS[..n].to_vec();
            let sizes: Vec<(&str, (u16, u16))> = order.iter().map(|k| (*k, spans[next(4) as usize])).collect();
            let dragged = order[next(n as u64) as usize];
            let (mut x, mut y) = (next(400) as f32, next(500) as f32);
            let path: Vec<(f32, f32)> = (0..60)
                .map(|_| {
                    x += next(3) as f32 - 1.;
                    y += next(3) as f32 - 1.;
                    (x, y)
                })
                .collect();
            assert!(flips(&drag_through(&order, &sizes, dragged, &path, true)) <= 1, "{order:?} {sizes:?} {dragged} from {:?}", path[0]);
            unguarded += flips(&drag_through(&order, &sizes, dragged, &path, false));
        }
        assert!(unguarded > 0, "the walks do meet the flip without the guard");
    }

    #[test]
    fn a_drag_lands_by_the_half_it_is_over_and_holds_still_over_its_placeholder() {
        use gpui::{bounds, point, px, size};
        // Four Small cards in a row, 100 px each: a, b (dragged, at place 1), c, d.
        let rects: Vec<(&str, gpui::Bounds<gpui::Pixels>)> = ["a", "b", "c", "d"].iter().enumerate().map(|(i, k)| (*k, bounds(point(px(i as f32 * 100.), px(0.)), size(px(100.), px(100.))))).collect();
        let at = |x: f32| slot_at(&rects, point(px(x), px(50.)), "b", 1);
        assert_eq!(at(10.), 0, "a's leading half: before a");
        assert_eq!(at(90.), 1, "a's trailing half: after a, where it is");
        assert_eq!(at(150.), 1, "over its placeholder: unchanged");
        assert_eq!(at(210.), 1, "c's leading half: before c, where it is");
        assert_eq!(at(290.), 2, "c's trailing half: after c");
        assert_eq!(at(390.), 3, "d's trailing half: last");
        assert_eq!(slot_at(&rects, point(px(50.), px(500.)), "b", 2), 2, "over no card: unchanged");
        assert_eq!(moved(&["a", "b", "c", "d"], "b", at(290.)), ["a", "c", "b", "d"]);
        // A new one from the catalog, its placeholder last: over b's leading half, before b.
        assert_eq!(slot_at(&rects, point(px(110.), px(50.)), "new", 4), 1);
    }

    #[test]
    fn a_size_a_widget_cant_take_falls_back_to_its_own() {
        assert_eq!(size("jobs", Some("l")), Large);
        assert_eq!(size("jobs", Some("w")), Medium, "Jobs can't be Wide");
        assert_eq!(size("needs", Some("s")), Wide);
        assert_eq!(size("tokens", Some("nonsense")), Medium);
        assert_eq!(size("tokens", None), Medium);
        assert_eq!(chosen("jobs", Some("w")), None);
        assert_eq!((next("jobs", Small), next("jobs", Large), next("needs", Wide)), (Medium, Small, Wide));
        assert!(DECK.iter().all(|(_, own, sizes)| sizes.contains(own)), "each widget can take its own size");
        assert!(loom_core::settings::DECK.iter().all(|(k, _)| DECK.iter().any(|(g, ..)| g == k)), "every widget has a size");
        assert!([Small, Medium, Large, Wide].iter().all(|s| Size::from_key(s.key()) == Some(*s)));
    }
}
