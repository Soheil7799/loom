//! Edit Home: the deck's widgets moved, sized, added and removed. By pointer: a card dragged to
//! its new place (a filled placeholder where it would land), a catalog row dragged onto the
//! deck, a card dropped on the catalog. Every drag has a key and a menu item too (WCAG 2.5.7).
//! Each change is saved at once and said in one polite live region. While editing, the cards'
//! content takes no input: a drag or a click never answers a permission, never opens an agent.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyElement, Bounds, Context, FocusHandle, FontWeight, Pixels, Point, Role, SharedString, Window, div, prelude::*, px};
use loom_ui::scale;
use loom_ui::theme::Theme;
use serde_json::{Map, Value, json};

use super::super::grid::{self, Size};
use super::super::{DeckAbove, DeckBelow, DeckEarlier, DeckEscape, DeckLarger, DeckLater, DeckRemove, DeckSmaller, EditingChanged, Overview};
use super::{Drawn, GAP, ROW, card};

/// Edit Home, while on: the columns frozen as it began (0 until the deck is measured); the deck
/// as the user is making it (saved at each change, and drawn from here until done, so a key
/// pressed again before loomd answers builds on the last); a drag in progress; the last change
/// said; where each card was placed and laid out, and each widget's focus handle.
pub(crate) struct Edit {
    pub(crate) cols: u16,
    /// The frames drawn before the columns froze.
    frames: u8,
    pub(super) order: Vec<String>,
    pub(super) hidden: Vec<String>,
    pub(super) sizes: Map<String, Value>,
    drag: Option<Dragging>,
    said: String,
    cells: RefCell<Vec<(&'static str, grid::Cell)>>,
    /// The widgets with nothing to show (gone from Home after Done), as last drawn: Small,
    /// after the others, so entering edit mode moves no card that shows something.
    folded: RefCell<Vec<&'static str>>,
    rects: Rc<RefCell<Vec<(&'static str, Bounds<Pixels>)>>>,
    handles: RefCell<HashMap<&'static str, FocusHandle>>,
}

/// A widget being dragged over the deck: which, its place among the others there (`grid::moved`'s
/// slot, kept from flipping back), and whether it comes from the catalog.
#[derive(Clone, Copy, PartialEq)]
struct Dragging {
    key: &'static str,
    slot: grid::Slot,
    new: bool,
}

/// A card being dragged: its widget, drawn under the pointer at the card's size.
#[derive(Clone)]
pub(crate) struct DraggedWidget {
    key: &'static str,
    size: gpui::Size<Pixels>,
}

impl DraggedWidget {
    pub(crate) fn key(&self) -> &'static str {
        self.key
    }
}

impl Render for DraggedWidget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        ghost(self.key, &theme).w(self.size.width).h(self.size.height)
    }
}

/// A catalog row being dragged onto the deck.
#[derive(Clone)]
pub(crate) struct DraggedNew {
    key: &'static str,
}

impl DraggedNew {
    pub(crate) fn key(&self) -> &'static str {
        self.key
    }
}

impl Render for DraggedNew {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        ghost(self.key, &theme).w(px(CATALOG_ROW.0)).h(px(CATALOG_ROW.1))
    }
}

/// A catalog row's size (the panel's 300 px less its edge and padding): a row dragged is drawn
/// so, the pointer staying where it took it.
const CATALOG_ROW: (f32, f32) = (266., 56.);

/// What a drag shows under the pointer: the widget's frame and name, filled as a thing picked
/// up (the cards' fill would blend in), lifted by one soft shadow.
fn ghost(key: &'static str, theme: &Theme) -> gpui::Div {
    div()
        .p(px(scale::SPACE_LG))
        .rounded(px(scale::RADIUS_MD))
        .bg(theme.selected())
        .shadow_lg()
        .cursor_grabbing()
        .flex()
        .items_start()
        .gap(px(6.))
        .text_size(px(scale::TEXT_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.on_selected_quiet())
        .child(crate::icons::icon(icon_of(key), theme.on_selected_quiet(), scale::ICON))
        .child(name_of(key))
}

/// Said when Needs you is asked to move, go or open its menu.
const LOCKED: &str = "Needs you stays first, on Home";

/// Each widget's icon and what it shows, for the catalog (a widget not here: the widgets' icon,
/// nothing said).
const ABOUT: &[(&str, &str, &str)] = &[
    ("clock", crate::icons::CLOCK, "The time, and how many agents work, wait or rest"),
    ("limits", crate::icons::GAUGE, "How much of your plan's limits is used, and when they reset"),
    ("needs", crate::icons::BELL, "Questions, permissions and failures waiting for you"),
    ("agents", crate::icons::WORKSHOP, "Every agent and what it does now"),
    ("today", crate::icons::CLOCK, "The prompts scheduled for today"),
    ("jobs", crate::icons::JOBS, "Commands running in the Jobs panel, and the last finished"),
    ("done", crate::icons::CIRCLE_CHECK, "Turns, files, commits and steps done today"),
    ("tokens", crate::icons::CHART, "The tokens used on each of the last 7 days"),
    ("repos", crate::icons::GRAPH, "Repos with changes or commits not pushed"),
    ("who", crate::icons::CHANGES, "The files each agent edited lately"),
    ("outside", crate::icons::OUTSIDE, "Claude Code's sessions running outside loom"),
    ("yours", crate::icons::WIDGETS, "Your own commands' output (set in Settings)"),
    ("cards", crate::icons::WIDGETS, "Cards your agents pin here"),
    ("digest", crate::icons::HISTORY, "What happened while you were away"),
    ("todo", crate::icons::TODO, "The working agent's todo: how far, and what now"),
    ("decisions", crate::icons::SCRIBE, "The decisions agents kept with you"),
];

fn icon_of(key: &str) -> &'static str {
    ABOUT.iter().find(|(k, ..)| *k == key).map_or(crate::icons::WIDGETS, |(_, icon, _)| *icon)
}

fn about(key: &str) -> &'static str {
    ABOUT.iter().find(|(k, ..)| *k == key).map_or("", |(.., about)| *about)
}

/// A widget's name, as Settings lists it.
fn name_of(key: &str) -> &'static str {
    loom_core::settings::DECK.iter().find(|(k, _)| *k == key).map_or("Widget", |(_, name)| *name)
}

/// What a widget drawing nothing at all says in edit mode, where it still has its frame (the
/// others say their own words, from their bodies: one string for each).
fn nothing(key: &str) -> &'static str {
    match key {
        "needs" => "Nothing needs you",
        _ => "Nothing to show now",
    }
}

/// A widget with nothing to show, in edit mode: Small, on the pane's colour (not a card's: it
/// isn't on Home after Done), its words and "Hidden while empty".
fn folded(key: &'static str, icon: &'static str, said: &str, theme: &Theme) -> AnyElement {
    // (wrapped, never cut: a Small card is narrow)
    let line = |text: String| div().w_full().text_center().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(text);
    card(key, name_of(key), icon, Size::Small.cells(), None, theme).bg(theme.pane).child(div().flex_1().flex().flex_col().justify_center().gap(px(2.)).child(line(said.to_owned())).child(line("Hidden while empty".to_owned()))).into_any_element()
}

/// The placeholder's fill: the accent at 40 %. (Against a card that is about 2:1 dark and 1.5:1
/// light; the 3:1 of a mark would need 54 % to 78 %, where no text keeps 4.5:1 on it: its words,
/// in `fg`, carry it.)
const PLACEHOLDER: f32 = 0.40;

/// Where widget `key`, dragged, would land (`slot`): its size, filled with the accent, no
/// outline, "{name} goes here" on its `first` card, fading in at each new place (none with less
/// motion: GPUI drops it).
fn placeholder(key: &'static str, (_, h): (u16, u16), first: bool, slot: usize, theme: &Theme) -> AnyElement {
    let fill = div()
        .flex_1()
        .min_h(px(ROW * h as f32 + GAP * (h as f32 - 1.)))
        .flex()
        .items_center()
        .justify_center()
        .px(px(scale::SPACE_SM))
        .rounded(px(scale::RADIUS_MD))
        .bg(theme.accent.opacity(PLACEHOLDER))
        .text_size(px(scale::TEXT_SM))
        .text_color(theme.fg)
        .when(first, |d| d.child(format!("{} goes here", name_of(key))));
    // shortcut: the other cards jump to their new places, no slide; add a 200 ms FLIP keyed by widget if the jump reads badly
    loom_ui::motion::fade_in(fill, SharedString::from(format!("deck-placeholder-{key}-{slot}")), 160).into_any_element()
}

impl Overview {
    /// Edit Home is on.
    pub(crate) fn editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Edit Home begun: the deck as saved, the keys on its first widget after Needs you.
    pub(crate) fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            return;
        }
        let (order, hidden) = self.deck_settings();
        let sizes = self.deck_sizes().as_object().cloned().unwrap_or_default();
        self.edit = Some(Edit { cols: 0, frames: 0, order, hidden, sizes, drag: None, said: String::new(), cells: RefCell::default(), folded: RefCell::default(), rects: Rc::default(), handles: RefCell::default() });
        if let Some(first) = self.shown_keys().into_iter().find(|k| *k != grid::PINNED).or(self.shown_keys().first().copied()) {
            self.focus_widget(first, window, cx);
        }
        cx.emit(EditingChanged);
        cx.notify();
    }

    /// Edit Home done (Done, Esc, or Home left).
    pub(crate) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if self.edit.take().is_some() {
            self.menu = None;
            cx.emit(EditingChanged);
            cx.notify();
        }
    }

    /// Before a frame while editing: the columns frozen once the deck is measured beside the
    /// catalog (the first frames' width is from before it took its room; until then they follow
    /// the width), and a drag that ended off any drop target forgotten (the cards back).
    pub(in crate::overview) fn edit_frame(&mut self, cx: &mut Context<Self>) {
        let width = self.width.get();
        let Some(edit) = self.edit.as_mut() else { return };
        if edit.cols == 0 && width > 0. {
            edit.frames = edit.frames.saturating_add(1);
            if edit.frames > 2 {
                edit.cols = super::columns(width);
            }
        }
        if edit.drag.is_some() && !cx.has_active_drag() {
            edit.drag = None;
        }
    }

    /// The widgets shown, in the order edit mode draws them: Needs you first, the folded ones
    /// last. (Saved so: a folded one's place is its place among the folded; they fold away again
    /// after Done, the others where they were.)
    fn shown_keys(&self) -> Vec<&'static str> {
        let (order, hidden) = self.deck_settings();
        let mut keys: Vec<&'static str> = loom_core::settings::deck(&order, &hidden).into_iter().filter(|(_, off)| !off).map(|(k, _)| k).collect();
        let folded = self.edit.as_ref().map(|e| e.folded.borrow().clone()).unwrap_or_default();
        keys.sort_by_key(|k| (*k != grid::PINNED, folded.contains(k)));
        keys
    }

    /// The widgets hidden (the catalog's), in loom's order (the catalog stays put as they come
    /// and go).
    fn hidden_keys(&self) -> Vec<&'static str> {
        let (order, hidden) = self.deck_settings();
        let mut keys: Vec<&'static str> = loom_core::settings::deck(&order, &hidden).into_iter().filter(|(_, off)| *off).map(|(k, _)| k).collect();
        keys.sort_by_key(|k| loom_core::settings::DECK.iter().position(|(d, _)| d == k));
        keys
    }

    /// Widget `key`'s focus handle in edit mode (made the first time it is asked for).
    fn edit_handle(&self, key: &'static str, cx: &mut Context<Self>) -> Option<FocusHandle> {
        let edit = self.edit.as_ref()?;
        Some(edit.handles.borrow_mut().entry(key).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone())
    }

    fn focus_widget(&self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.edit_handle(key, cx) {
            handle.focus(window, cx);
        }
    }

    /// Widget `key`'s size now: the user's, else its own.
    fn size_now(&self, key: &str) -> Size {
        self.chosen(key).unwrap_or_else(|| grid::size(key, None))
    }

    /// Widget `key`'s size as said: the user's, else its own; "Auto" for those sized by what
    /// they hold until the user picks one (none is drawn at a size it doesn't say).
    fn size_said(&self, key: &str) -> &'static str {
        match self.chosen(key) {
            None if grid::BY_CONTENT.contains(&key) => "Auto",
            _ => self.size_now(key).name(),
        }
    }

    /// The deck saved as `shown` (in that order) and `hidden`, `said` in the live region.
    fn save_deck(&mut self, shown: &[&str], hidden: &[&str], said: String, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut() else { return };
        edit.order = shown.iter().chain(hidden).map(|k| (*k).to_owned()).collect();
        edit.hidden = hidden.iter().map(|k| (*k).to_owned()).collect();
        edit.said = said;
        loom_core::window::conn::command("loom window", "set_settings", json!({ "changes": { "deck_order": edit.order, "deck_hidden": edit.hidden } }));
        cx.notify();
    }

    /// The place widget `key` has in `shown`, said ("place 4 of 9").
    fn place_said(shown: &[&str], key: &str) -> String {
        format!("place {} of {}", shown.iter().position(|k| *k == key).map_or(0, |p| p + 1), shown.len())
    }

    /// ←/→ (and the menu's Move earlier/later): widget `key` one place earlier or later.
    fn move_widget(&mut self, key: &'static str, by: isize, cx: &mut Context<Self>) {
        let shown = self.shown_keys();
        match grid::stepped(&shown, key, by) {
            Some(moved) => {
                let said = format!("{} moved to {}", name_of(key), Self::place_said(&moved, key));
                self.save_deck(&moved, &self.hidden_keys(), said, cx);
            }
            None => self.say_edit(format!("{} stays at {}", name_of(key), Self::place_said(&shown, key)), cx),
        }
    }

    /// ↑/↓: widget `key` to the place of the widget over or under it.
    fn move_vertical(&mut self, key: &'static str, down: bool, cx: &mut Context<Self>) {
        let shown = self.shown_keys();
        let other = self.edit.as_ref().and_then(|e| grid::neighbour(&e.cells.borrow(), key, down));
        match other.filter(|_| key != grid::PINNED).filter(|o| *o != grid::PINNED) {
            Some(other) => {
                let moved = grid::moved_to(&shown, key, other, down);
                let said = format!("{} moved to {}", name_of(key), Self::place_said(&moved, key));
                self.save_deck(&moved, &self.hidden_keys(), said, cx);
            }
            None => self.say_edit(format!("{} stays at {}", name_of(key), Self::place_said(&shown, key)), cx),
        }
    }

    /// Shift+←/→: widget `key` one size smaller or larger, among those it can take.
    fn resize_widget(&mut self, key: &'static str, by: isize, cx: &mut Context<Self>) {
        let now = self.size_now(key);
        match grid::resized(key, now, by) {
            Some(size) => self.set_size(key, size, cx),
            None => self.say_edit(format!("{} stays {}", name_of(key), self.size_said(key)), cx),
        }
    }

    /// Widget `key` made `size`, saved at once.
    fn set_size(&mut self, key: &'static str, size: Size, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut() else { return };
        edit.sizes.insert(key.to_owned(), Value::from(size.key()));
        edit.said = format!("{} is now {}", name_of(key), size.name());
        loom_core::window::conn::command("loom window", "set_settings", json!({ "changes": { "deck_sizes": edit.sizes } }));
        cx.notify();
    }

    /// Delete (the menu's Remove, a card dropped on the catalog): widget `key` hidden, in the
    /// catalog; the keys on the widget after it.
    fn remove_widget(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // (Needs you is locked: first, full width, on Home)
        if key == grid::PINNED {
            return self.say_edit(LOCKED.to_owned(), cx);
        }
        let shown = self.shown_keys();
        let Some(at) = shown.iter().position(|k| *k == key) else { return };
        let left: Vec<&str> = shown.iter().copied().filter(|k| *k != key).collect();
        let mut hidden = self.hidden_keys();
        hidden.push(key);
        self.save_deck(&left, &hidden, format!("{} hidden: drag it back from the right", name_of(key)), cx);
        if let Some(next) = left.get(at).or(left.last()).copied() {
            self.focus_widget(next, window, cx);
        }
    }

    /// Enter on a catalog row, or its row dropped on the deck: widget `key` shown, at `slot`
    /// among the others (None: last); the keys follow it.
    fn add_widget(&mut self, key: &'static str, slot: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown_keys();
        let added = grid::moved(&shown, key, slot.unwrap_or(shown.len()));
        let hidden: Vec<&str> = self.hidden_keys().into_iter().filter(|k| *k != key).collect();
        let said = format!("{} added at {}", name_of(key), Self::place_said(&added, key));
        self.save_deck(&added, &hidden, said, cx);
        self.focus_widget(key, window, cx);
    }

    /// `said` in the live region (nothing changed).
    fn say_edit(&mut self, said: String, cx: &mut Context<Self>) {
        if let Some(edit) = self.edit.as_mut() {
            edit.said = said;
            cx.notify();
        }
    }

    /// Esc: a drag cancelled; else edit mode left.
    pub(in crate::overview) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dragging = self.edit.as_ref().is_some_and(|e| e.drag.is_some());
        if cx.stop_active_drag(window) || dragging {
            if let Some(edit) = self.edit.as_mut() {
                edit.drag = None;
            }
            cx.notify();
        } else {
            self.stop_editing(cx);
        }
    }

    /// A drag over the window: where widget `key` (`new`: from the catalog) would land, from
    /// the pointer; a catalog row only over the deck (`inside`), a card anywhere (dragged to the
    /// catalog, its placeholder stays where it was).
    pub(in crate::overview) fn drag_to(&mut self, key: &'static str, new: bool, pointer: Point<Pixels>, inside: bool, cx: &mut Context<Self>) {
        let shown = self.shown_keys();
        let Some(edit) = self.edit.as_mut() else { return };
        if new && !inside {
            if edit.drag.take().is_some() {
                cx.notify();
            }
            return;
        }
        let current = match edit.drag {
            Some(d) if d.key == key => d.slot,
            _ if new => grid::Slot::new(shown.len(), pointer),
            _ => grid::Slot::new(shown.iter().position(|k| *k == key).unwrap_or(0), pointer),
        };
        // (a column's width: going back to the slot before needs that much of a move)
        let cols = edit.cols.max(1) as f32;
        let column = (self.width.get() - GAP * (cols - 1.)) / cols;
        let slot = grid::next_slot(&edit.rects.borrow(), pointer, key, current, column);
        let dragging = Some(Dragging { key, slot, new });
        if edit.drag != dragging {
            edit.drag = dragging;
            cx.notify();
        }
    }

    /// A drag dropped on the deck: its widget where its placeholder is. A card (`lifted`) let go
    /// where it was, the pointer a few pixels on, was clicked: its menu.
    pub(in crate::overview) fn drop_dragged(&mut self, lifted: Option<&DraggedWidget>, window: &mut Window, cx: &mut Context<Self>) {
        let drag = self.edit.as_mut().and_then(|e| e.drag.take());
        if let Some(card) = lifted
            && drag.is_none_or(|d| d.slot.clicked(window.mouse_position()))
        {
            return self.widget_menu(card.key, window, cx);
        }
        let Some(d) = drag else { return };
        if d.new {
            return self.add_widget(d.key, Some(d.slot.now), window, cx);
        }
        let shown = self.shown_keys();
        let moved = grid::moved(&shown, d.key, d.slot.now);
        if moved != shown {
            let said = format!("{} moved to {}", name_of(d.key), Self::place_said(&moved, d.key));
            self.save_deck(&moved, &self.hidden_keys(), said, cx);
        }
        cx.notify();
    }

    /// A card dropped on the catalog: its widget removed.
    fn drop_on_catalog(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.edit.as_mut() {
            edit.drag = None;
        }
        self.remove_widget(key, window, cx);
    }

    /// Widget `key`'s menu (Enter or Space on it, a click, a right click): move it, size it,
    /// remove it; under its card.
    fn widget_menu(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // (Needs you has nothing to choose: it stays first and on Home)
        if key == grid::PINNED {
            return self.say_edit(LOCKED.to_owned(), cx);
        }
        let shown = self.shown_keys();
        // (the size it has, checked; none for "Auto")
        let (now, sizes) = ((self.chosen(key).is_some() || !grid::BY_CONTENT.contains(&key)).then(|| self.size_now(key)), grid::allowed(key));
        let below = self.edit.as_ref().and_then(|e| e.rects.borrow().iter().find(|(k, _)| *k == key).map(|(_, b)| *b));
        let this = cx.entity().downgrade();
        let menu = cx.new(|cx| {
            let mut menu = loom_ui::menu::Menu::new(format!("{}'s menu", name_of(key)), window, cx)
                .item("Move earlier", loom_ui::menu::on(&this, move |o, _, cx| o.move_widget(key, -1, cx)))
                .hint("←")
                .enabled_because(grid::stepped(&shown, key, -1).is_some(), "It is first")
                .item("Move later", loom_ui::menu::on(&this, move |o, _, cx| o.move_widget(key, 1, cx)))
                .hint("→")
                .enabled_because(grid::stepped(&shown, key, 1).is_some(), "It is last");
            if sizes.len() > 1 {
                menu = menu.section();
                for &size in sizes {
                    menu = menu.item(size.name(), loom_ui::menu::on(&this, move |o, _, cx| o.set_size(key, size, cx))).chosen(Some(size) == now);
                }
            }
            menu.section().item("Remove from Home", loom_ui::menu::on(&this, move |o, window, cx| o.remove_widget(key, window, cx))).hint("Delete").danger()
        });
        let place = below.map_or(loom_ui::popover::Place::At(window.mouse_position()), loom_ui::popover::Place::Below);
        loom_ui::menu::show(self, |o| &mut o.menu, menu, place, window, cx, move |o, window, cx| o.focus_widget(key, window, cx));
    }

    /// The deck in edit mode: every widget shown as a card (one with nothing to show, its frame),
    /// the one dragged as a filled placeholder where it would land, each with a handle over it
    /// taking the pointer and the keys for the whole card.
    pub(super) fn edit_deck(&self, drawn: Vec<(&'static str, Drawn)>, cols: u16, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(edit) = &self.edit else { return Vec::new() };
        let mut cards: Vec<(&'static str, (u16, u16), Option<AnyElement>)> = Vec::new();
        let mut folds = Vec::new();
        for (key, d) in drawn {
            match d {
                Drawn::Card(size, card) | Drawn::Loading(size, card) => cards.push((key, size, Some(card))),
                Drawn::Empty(icon, said) => {
                    folds.push(key);
                    cards.push((key, Size::Small.cells(), Some(folded(key, icon, &said, theme))));
                }
            }
        }
        // (Needs you with nothing: still there, to see where it goes)
        for (key, _) in loom_core::settings::deck(&edit.order, &edit.hidden).into_iter().filter(|(_, off)| !off) {
            if !cards.iter().any(|(k, ..)| *k == key) {
                folds.push(key);
                cards.push((key, Size::Small.cells(), Some(folded(key, icon_of(key), nothing(key), theme))));
            }
        }
        // (known before the order: the folded go last in it)
        *edit.folded.borrow_mut() = folds;
        let mut order = self.shown_keys();
        if let Some(d) = edit.drag {
            if d.new {
                cards.push((d.key, grid::size(d.key, None).cells(), None));
            }
            // (a widget of several cards keeps their footprint: each a placeholder at its span)
            for card in cards.iter_mut().filter(|(k, ..)| *k == d.key) {
                card.2 = None;
            }
            order = grid::moved(&order, d.key, d.slot.now);
        }
        // (every widget removed: a place to drop one back, the deck's full width)
        if cards.is_empty() {
            edit.rects.borrow_mut().clear();
            let zone = div().flex_1().min_h(px(ROW)).flex().items_center().justify_center().rounded(px(scale::RADIUS_MD)).bg(theme.pane).text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child("Drag a widget here");
            return vec![super::cell(grid::Cell { col: 0, row: 0, w: cols.max(1), h: 1 }).child(zone).into_any_element()];
        }
        cards.sort_by_key(|(k, ..)| order.iter().position(|o| o == k).unwrap_or(usize::MAX));
        let spans: Vec<(&str, (u16, u16))> = cards.iter().map(|(k, size, _)| (*k, *size)).collect();
        let cells = grid::place(&spans, cols);
        *edit.cells.borrow_mut() = cards.iter().map(|(k, ..)| *k).zip(cells.iter().copied()).collect();
        // (each card's size as last laid out, before the measures start over: a drag's ghost)
        let laid: Vec<(&str, gpui::Size<Pixels>)> = edit.rects.borrow().iter().map(|(k, b)| (*k, b.size)).collect();
        edit.rects.borrow_mut().clear();
        let mut seen: Vec<&str> = Vec::new();
        let counts: Vec<&str> = cards.iter().map(|(k, ..)| *k).collect();
        cards
            .into_iter()
            .zip(cells)
            .map(|((key, size, card), at)| {
                seen.push(key);
                // (its place among its widget's cards: the first takes the keys)
                let n = (seen.iter().filter(|k| **k == key).count(), counts.iter().filter(|k| **k == key).count());
                let slot = edit.drag.map_or(0, |d| d.slot.now);
                let body = match card {
                    // (the clock has no card: editing, it gets one, a thing to pick up like the rest)
                    Some(card) if key == "clock" => div().flex_1().flex().flex_col().justify_center().min_h(px(ROW)).py(px(scale::SPACE_SM)).rounded(px(scale::RADIUS_MD)).bg(theme.bubble).child(card).into_any_element(),
                    Some(card) => card,
                    None => placeholder(key, size, n.0 == 1, slot, theme),
                };
                let size = laid.iter().find(|(k, _)| *k == key).map_or(gpui::size(px(240.), px(ROW)), |(_, s)| *s);
                super::cell(at).relative().child(body).child(self.handle_over(key, n, size, &order, theme, cx)).into_any_element()
            })
            .collect()
    }

    /// Over card `n` (from 1, of `of`) of widget `key` in edit mode: what takes the pointer (a
    /// click or a right click opens its menu, a drag moves it, drops land here) and, on its first
    /// card, the keys; its bounds kept for the drag.
    fn handle_over(&self, key: &'static str, (n, of): (usize, usize), size: gpui::Size<Pixels>, order: &[&str], theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.edit else { return div().into_any_element() };
        let rects = edit.rects.clone();
        let measure = gpui::canvas(move |bounds, _, _| rects.borrow_mut().push((key, bounds)), |_, _, _, _| {}).absolute().inset_0();
        let overlay = loom_ui::focus::ring(div(), theme)
            // (by widget, not by place: its state stays with it as the cards move)
            .id(SharedString::from(format!("deck-edit-{key}-{n}")))
            .absolute()
            .inset_0()
            .rounded(px(scale::RADIUS_MD))
            // (the card under it takes no click: no Allow, no row opening its agent)
            .occlude()
            .hover(|d| d.bg(theme.hover()))
            .child(measure)
            // (a grip in the top padding, centred: it can be picked up; Needs you can't)
            .when(key != grid::PINNED, |d| d.child(div().absolute().top_0().left_0().right_0().flex().justify_center().child(crate::icons::icon(crate::icons::GRIP, theme.quiet, scale::ICON))))
            .on_click(cx.listener(move |o, _, window, cx| o.widget_menu(key, window, cx)))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |o, _, window, cx| o.widget_menu(key, window, cx)))
            // (Needs you is locked: never lifted)
            .when(key != grid::PINNED, |d| d.cursor_grab().on_drag(DraggedWidget { key, size }, |dragged, _, _, cx| cx.new(|_| dragged.clone())))
            .on_drop(cx.listener(|o, card: &DraggedWidget, window, cx| o.drop_dragged(Some(card), window, cx)))
            .on_drop(cx.listener(|o, _: &DraggedNew, window, cx| o.drop_dragged(None, window, cx)));
        if n > 1 {
            return overlay.role(Role::Button).aria_label(format!("{}, card {n} of {of}", name_of(key))).into_any_element();
        }
        let Some(handle) = self.edit_handle(key, cx) else { return overlay.into_any_element() };
        let label = if key == grid::PINNED {
            LOCKED.to_owned()
        } else if edit.folded.borrow().contains(&key) {
            format!("{}, hidden while empty, {}. Enter for options", name_of(key), Self::place_said(order, key))
        } else {
            format!("{}, {}, {}. Enter for options", name_of(key), self.size_said(key), Self::place_said(order, key))
        };
        overlay
            .track_focus(&handle)
            .key_context("DeckEdit")
            .role(Role::Button)
            .aria_label(label)
            .aria_keyshortcuts("Enter ArrowLeft ArrowRight ArrowUp ArrowDown Shift+ArrowLeft Shift+ArrowRight Delete")
            .on_action(cx.listener(move |o, _: &DeckEarlier, _, cx| o.move_widget(key, -1, cx)))
            .on_action(cx.listener(move |o, _: &DeckLater, _, cx| o.move_widget(key, 1, cx)))
            .on_action(cx.listener(move |o, _: &DeckAbove, _, cx| o.move_vertical(key, false, cx)))
            .on_action(cx.listener(move |o, _: &DeckBelow, _, cx| o.move_vertical(key, true, cx)))
            .on_action(cx.listener(move |o, _: &DeckSmaller, _, cx| o.resize_widget(key, -1, cx)))
            .on_action(cx.listener(move |o, _: &DeckLarger, _, cx| o.resize_widget(key, 1, cx)))
            .on_action(cx.listener(move |o, _: &DeckRemove, window, cx| o.remove_widget(key, window, cx)))
            .into_any_element()
    }

    /// Above the deck in edit mode: "Editing Home", what the keys do or the last change (said
    /// by a screen reader as it changes), and Done.
    pub(in crate::overview) fn edit_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.edit.as_ref()?;
        let said = edit.said.clone();
        let shown = if said.is_empty() { "Drag to move. Arrows move, Shift+arrows resize, Delete removes".to_owned() } else { said.clone() };
        let this = cx.entity().downgrade();
        Some(
            div()
                .id("deck-edit-bar")
                .role(Role::Toolbar)
                .aria_label("Editing Home")
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(scale::SPACE_LG))
                .py(px(scale::SPACE_SM))
                .rounded(px(scale::RADIUS_MD))
                .bg(theme.bubble)
                .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).child("Editing Home"))
                .child(
                    div()
                        .id("deck-edit-said")
                        .role(Role::Status)
                        .aria_label(SharedString::from(said.clone()))
                        .a11y_synthetic_children(move |b| {
                            let node = b.parent_node();
                            node.set_live(gpui::accesskit::Live::Polite);
                            node.set_value(said.clone());
                        })
                        // (wrapped, never cut: a narrow window still reads all of it)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(scale::TEXT_SM))
                        .text_color(theme.quiet)
                        .child(shown),
                )
                .child(
                    loom_ui::button::small("deck-edit-done", "Done", theme, move |_, cx| {
                        this.update(cx, |o, cx| o.stop_editing(cx)).ok();
                    })
                    .aria_keyshortcuts("Escape"),
                )
                .into_any_element(),
        )
    }

    /// The catalog, beside Home in edit mode (where the right rail is elsewhere): the widgets not
    /// on Home, each a row to drag onto the deck or add with Enter; a card dropped on it is
    /// removed from Home.
    pub(crate) fn catalog(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx);
        let hidden = self.hidden_keys();
        let card_dragged = self.edit.as_ref().and_then(|e| e.drag).is_some_and(|d| !d.new);
        let words = if card_dragged {
            "Drop it here to remove it from Home"
        } else if hidden.is_empty() {
            "Every widget is on Home. Drag a card here to remove it."
        } else {
            "Drag one onto Home, or press Enter on it. Drag a card here to remove it."
        };
        let rows = hidden.into_iter().enumerate().map(|(i, key)| {
            let (name, about, size) = (name_of(key), about(key), grid::size(key, None).name());
            loom_ui::focus::ring(div(), &theme)
                .id(("deck-catalog", i))
                .role(Role::Button)
                .aria_label(format!("Add {name} to Home. {about}. {size}"))
                .tab_index(0)
                .h(px(56.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .rounded(px(scale::RADIUS_SM))
                .cursor_grab()
                .hover(|d| d.bg(theme.hover()))
                .child(crate::icons::icon(icon_of(key), theme.quiet, scale::ICON))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_size(px(scale::TEXT_MD)).font_weight(FontWeight::MEDIUM).child(name))
                        .child(div().truncate().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(about)),
                )
                .child(div().flex_shrink_0().px(px(6.)).rounded(px(scale::RADIUS_XS)).bg(theme.fg.opacity(0.08)).text_size(px(scale::TEXT_XS)).text_color(theme.quiet).child(size))
                .on_click(cx.listener(move |o, _, window, cx| o.add_widget(key, None, window, cx)))
                .on_drag(DraggedNew { key }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        });
        let selected = theme.selected();
        div()
            .id("deck-catalog")
            .key_context("DeckEditing")
            .on_action(cx.listener(|o, _: &DeckEscape, window, cx| o.escape(window, cx)))
            .role(Role::Region)
            .aria_label("Add to Home")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(scale::SPACE_SM))
            .p(px(scale::SPACE_LG))
            .overflow_y_scroll()
            .drag_over::<DraggedWidget>(move |style, _, _, _| style.bg(selected))
            .on_drop(cx.listener(|o, dragged: &DraggedWidget, window, cx| o.drop_on_catalog(dragged.key, window, cx)))
            .child(div().text_size(px(scale::TEXT_MD)).font_weight(FontWeight::MEDIUM).child("Add to Home"))
            .child(div().text_size(px(scale::TEXT_SM)).text_color(theme.quiet).child(words))
            .child(div().id("deck-catalog-list").role(Role::List).aria_label("Widgets not on Home").flex().flex_col().gap(px(2.)).children(rows))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholders_words_read_in_every_theme() {
        let painted = |c: gpui::Hsla| {
            let c = c.to_rgb();
            [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8)
        };
        for (id, ..) in loom_proto::palette::THEMES {
            for dark in [true, false] {
                let t = Theme::named(id, dark);
                let fill = t.pane.blend(t.accent.opacity(PLACEHOLDER));
                let ratio = loom_proto::palette::contrast(painted(fill.blend(t.fg)), painted(fill));
                assert!(ratio >= 4.5, "{id} {dark}: {ratio}");
            }
        }
    }
}
