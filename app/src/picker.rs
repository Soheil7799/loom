//! A picker: type to filter a list, ↑/↓ (PageUp/PageDown by pages) to choose, Enter to take,
//! Esc to clear the filter and then to leave (Ctrl+K: go to an agent; Ctrl+Shift+P: every
//! action). The palette's model is gpui-kit's command palette (Longbridge, Apache-2.0): items in
//! groups, with keywords, their key, a toggle's state, a destructive mark; the selection kept in
//! view and moved by the pointer; "No matches"; Esc clearing first. Beyond it, as Sublime's,
//! Zed's and VS Code's: fuzzy matching with scoring (letters in order, word starts first), the
//! recently used first, and pages (an action asking which agent or mode opens a second list;
//! Backspace in an empty filter, or Esc, goes back).

use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FontWeight, HighlightStyle, KeyBinding, Role, ScrollHandle,
    SharedString, StyledText, Window, accesskit, actions, div, prelude::*, px,
};
use crate::field::Input;
use gpui::Focusable as _;
use loom_ui::theme::Theme;

actions!(picker, [Up, Down, PageUp, PageDown, Take, Close, Back, More, Second, Snooze, Elsewhere, NextTab, PreviousTab]);

/// How far PageUp and PageDown move.
const PAGE: isize = 8;

pub fn bind_keys(cx: &mut App) {
    let context = Some("Picker");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("escape", Close, context),
        // At the filter itself, ahead of its own Enter (which sends nothing while it is empty)
        // and its Backspace (which does nothing in an empty box).
        KeyBinding::new("enter", Take, Some("Picker > Input")),
        KeyBinding::new("backspace", Back, Some("Picker > Input")),
        // What else can be done with the row (as Raycast's action panel).
        KeyBinding::new("ctrl-k", More, context),
        // The row's second action, if its owner has one (the inbox: mark it seen).
        KeyBinding::new("ctrl-enter", Second, Some("Picker > Input")),
        // The row put off until it has news (the inbox: snooze it).
        KeyBinding::new("alt-s", Snooze, Some("Picker > Input")),
        // The row taken another way, if its owner has one (new agent: in its own worktree).
        KeyBinding::new("alt-enter", Elsewhere, Some("Picker > Input")),
        // A picker with tabs switches them; one without lets the keys move the focus as before.
        KeyBinding::new("tab", NextTab, context),
        KeyBinding::new("shift-tab", PreviousTab, context),
    ]);
}

/// An item was taken: its id.
pub struct Picked(pub String);

/// Ctrl+K on an item that has more to do: its id (the owner opens a page of it).
pub struct MoreOf(pub String);

/// Ctrl+Enter on an item: its id (the owner's second action on it, if it has one).
pub struct SecondOf(pub String);

/// Alt+S on an item: its id (the owner puts it off, if it can).
pub struct SnoozeOf(pub String);

/// Alt+Enter on an item: its id (the owner takes it another way, if it has one).
pub struct ElsewhereOf(pub String);

/// Another tab was switched to (`tab()` says which); the owner lists its items.
pub struct Tabbed;

/// A live picker's query changed (what is typed now): its owner lists the items for it.
pub struct Typed(pub String);

/// A first character that narrows the list to some groups (`>` loom's commands, `@` agents…).
pub struct Prefix {
    pub mark: &'static str,
    pub what: &'static str,
    pub groups: &'static [&'static str],
}

/// One thing to pick.
#[derive(Clone, Default, Debug)]
pub struct Item {
    pub id: String,
    pub label: String,
    /// Its section ("Agent", "Project", "Settings"…), shown as a heading, and matched too.
    pub group: SharedString,
    /// Other words it is found by ("kill" for Stop), not shown.
    pub keywords: String,
    /// Its key, shown at the right. A digit (1–9) typed into the empty filter takes it.
    pub key: Option<String>,
    /// A toggle's state: shown as on or off.
    pub checked: Option<bool>,
    /// It destroys or can't be undone: shown in the error colour, and taken by a second Enter.
    pub danger: bool,
    /// Ctrl+K opens a page of what else can be done with it.
    pub more: bool,
}

impl Item {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Item {
        Item { id: id.into(), label: label.into(), ..Default::default() }
    }

    pub fn group(mut self, group: impl Into<SharedString>) -> Item {
        self.group = group.into();
        self
    }

    pub fn keywords(mut self, words: impl Into<String>) -> Item {
        self.keywords = words.into();
        self
    }

    pub fn key(mut self, key: Option<String>) -> Item {
        self.key = key;
        self
    }

    pub fn checked(mut self, on: bool) -> Item {
        self.checked = Some(on);
        self
    }

    pub fn danger(mut self) -> Item {
        self.danger = true;
        self
    }

    pub fn more(mut self) -> Item {
        self.more = true;
        self
    }
}

impl From<(String, String)> for Item {
    fn from((id, label): (String, String)) -> Item {
        Item::new(id, label)
    }
}

/// A list on the picker's stack: its title, its items, and the filter typed in it.
struct Page {
    title: SharedString,
    items: Vec<Item>,
    query: String,
}

pub struct Picker {
    title: SharedString,
    items: Vec<Item>,
    /// The pages under this one (an action that asked for a choice opened this one).
    below: Vec<Page>,
    input: Entity<Input>,
    selected: usize,
    scroll: ScrollHandle,
    /// Asking for words, not choosing: Enter with nothing listed takes what was typed.
    asking: bool,
    /// Remembering what is taken (by this name), to list it first next time.
    recent: Option<&'static str>,
    /// A destructive item waiting for its second Enter.
    armed: Option<String>,
    /// With something typed, a last item doing this with it ("Ask the agent": the words go to
    /// the agent), so a filter that matches nothing still leads somewhere.
    fallback: Option<&'static str>,
    /// The first characters that narrow the list (`?` lists them).
    prefixes: &'static [Prefix],
    /// Fixed views of the list (labels with their counts) and the one shown; the owner fills
    /// each when it is switched to.
    tabs: Vec<SharedString>,
    tab: usize,
    /// A quiet line under the list: the keys it takes (the filter's placeholder stays short).
    foot: Option<&'static str>,
    /// Live: its owner lists the items for each query (`Typed`), shown as they come, not
    /// filtered here.
    live: bool,
    /// Live, the items for the query typed not come yet.
    waiting: bool,
}

impl EventEmitter<MoreOf> for Picker {}
impl EventEmitter<SecondOf> for Picker {}
impl EventEmitter<SnoozeOf> for Picker {}
impl EventEmitter<ElsewhereOf> for Picker {}
impl EventEmitter<Tabbed> for Picker {}
impl EventEmitter<Typed> for Picker {}
impl EventEmitter<Picked> for Picker {}
impl EventEmitter<DismissEvent> for Picker {}

/// How well `word` (lowercase) matches `text` as letters in order, and the bytes it matched;
/// None when it doesn't. A run of letters, a word's start and the text's start score more, a
/// gap less (Sublime's and fzy's idea, made small).
pub fn fuzzy(text: &str, word: &str) -> Option<(i32, Vec<usize>)> {
    let lower: Vec<(usize, char)> = text.char_indices().flat_map(|(i, c)| c.to_lowercase().map(move |l| (i, l))).collect();
    let starts = |k: usize| k == 0 || !lower[k - 1].1.is_alphanumeric() || (text[lower[k].0..].starts_with(char::is_uppercase) && text[..lower[k].0].ends_with(char::is_lowercase));
    let needle: Vec<char> = word.chars().collect();
    // As one piece: best, and at a word's start better still.
    let flat: String = lower.iter().map(|(_, c)| c).collect();
    if let Some(at) = flat.find(word) {
        let k = flat[..at].chars().count();
        let bytes = (k..k + needle.len()).map(|j| lower[j].0).collect();
        return Some((100 + needle.len() as i32 * 10 + if starts(k) { 40 } else { 0 } + if k == 0 { 20 } else { 0 }, bytes));
    }
    // Letters in order: each at the next word's start when one comes, else the next place.
    let (mut at, mut score, mut last, mut bytes) = (0, 0i32, None::<usize>, Vec::new());
    for (n, c) in needle.iter().enumerate() {
        let rest = &needle[n + 1..];
        let fits = |from: usize| {
            let mut k = from;
            rest.iter().all(|r| match lower[k..].iter().position(|(_, l)| l == r) {
                Some(p) => {
                    k += p + 1;
                    true
                }
                None => false,
            })
        };
        let mut chosen = None;
        for (k, (_, l)) in lower.iter().enumerate().skip(at) {
            if l == c {
                if chosen.is_none() {
                    chosen = Some(k);
                }
                if starts(k) && fits(k + 1) {
                    chosen = Some(k);
                    break;
                }
            }
        }
        let k = chosen?;
        score += 10 + if starts(k) { 15 } else { 0 } + if last == Some(k.wrapping_sub(1)) { 8 } else { 0 };
        score -= (k - at).min(10) as i32;
        bytes.push(lower[k].0);
        last = Some(k);
        at = k + 1;
    }
    Some((score, bytes))
}

/// `items` matching `query` (every word, fuzzily, in its label, group or keywords), best first,
/// those scoring under half the best left out; with an empty query, as given. A switch (toggled
/// in place) comes after the rest for a short query unless its label has a word starting with
/// each word typed. Each with the bytes of its label to mark.
pub fn ranked<'a>(items: &'a [Item], query: &str, recent: &HashMap<String, u64>) -> Vec<(&'a Item, Vec<usize>)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        // The recently used first (latest first), then the rest in their order.
        let mut out: Vec<(usize, &Item)> = items.iter().enumerate().collect();
        out.sort_by_key(|(i, item)| (std::cmp::Reverse(recent.get(&item.id).copied().unwrap_or(0)), *i));
        return out.into_iter().map(|(_, item)| (item, Vec::new())).collect();
    }
    let mut scored: Vec<(i64, usize, &Item, Vec<usize>)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let mut score = 0i64;
            let mut marks = Vec::new();
            for w in &words {
                let label = fuzzy(&item.label, w);
                let other = [item.group.as_ref(), item.keywords.as_str()].iter().filter_map(|t| fuzzy(t, w)).map(|(s, _)| s).max();
                match (label, other) {
                    (Some((s, bytes)), o) if o.is_none_or(|o| s >= o / 2) => {
                        score += s as i64;
                        marks.extend(bytes);
                    }
                    (_, Some(o)) => score += o as i64 / 2,
                    _ => return None,
                }
            }
            // Used before: a little higher, not above a much better match.
            if recent.contains_key(&item.id) {
                score += 25;
            }
            Some((score, i, item, marks))
        })
        .collect();
    // Letters scattered through a long label match nearly anything: only near the best.
    let best = scored.iter().map(|(score, ..)| *score).max().unwrap_or(0);
    scored.retain(|(score, ..)| *score * 2 >= best);
    let short = query.trim().chars().count() <= 4;
    let at_word_start = |item: &Item| {
        let label = item.label.to_lowercase();
        words.iter().all(|w| label.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(w.as_str())))
    };
    scored.sort_by_key(|(score, i, item, _)| (short && item.checked.is_some() && !at_word_start(item), std::cmp::Reverse(*score), *i));
    scored.into_iter().map(|(_, _, item, marks)| (item, marks)).collect()
}

/// What the system's file dialog answered (`cx.prompt_for_paths` and its like): None when the
/// user cancelled, and when there is no dialog at all, which is said (`missing`), not swallowed.
pub async fn chosen<T, E: std::fmt::Display>(answer: impl Future<Output = Result<Result<Option<T>, E>, impl Sized>>, missing: &str) -> Option<T> {
    match answer.await {
        Ok(Ok(chosen)) => chosen,
        Ok(Err(why)) => {
            loom_core::log::write("window", &format!("no file dialog: {why}"));
            loom_core::window::conn::tell_error(missing);
            None
        }
        Err(_) => None,
    }
}

/// Said when a project's folder can't be picked, and when any other file or folder can't.
pub const NO_FOLDER_PICKER: &str = "No folder picker found. Install xdg-desktop-portal and a backend for your desktop, or run `loom <folder>`.";
pub const NO_FILE_PICKER: &str = "No file picker found. Install xdg-desktop-portal and a backend for your desktop.";

/// The file the palette's recently used are kept in (a test instance keeps its own).
fn recent_file(name: &str) -> std::path::PathBuf {
    let app = std::env::var("LOOM_APP_ID").unwrap_or_default();
    let suffix = app.rsplit('.').next().filter(|s| *s != "Loom" && !s.is_empty()).map(|s| format!("-{s}")).unwrap_or_default();
    loom_core::paths::data_dir().join("loom").join(format!("recent-{name}{suffix}.json"))
}

fn read_recent(name: &str) -> HashMap<String, u64> {
    std::fs::read_to_string(recent_file(name)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// `id` taken now: kept (the latest 200) for the next time the list opens.
fn remember(name: &str, id: &str) {
    let mut recent = read_recent(name);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    recent.insert(id.to_owned(), now);
    if recent.len() > 200 {
        let mut by_age: Vec<(String, u64)> = recent.into_iter().collect();
        by_age.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        by_age.truncate(200);
        recent = by_age.into_iter().collect();
    }
    let file = recent_file(name);
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, serde_json::to_string(&recent).unwrap_or_default()));
    if let Err(err) = written {
        eprintln!("loom: the palette's recent list not kept: {err}");
    }
}

impl Picker {
    /// A picker called `title` over `items` (id and label, or whole items), its filter focused.
    pub fn new<I: Into<Item>>(title: impl Into<SharedString>, items: Vec<I>, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        Picker::make(title.into(), "Type to filter, ↑/↓ to choose, Enter to go", items.into_iter().map(Into::into).collect(), false, window, cx)
    }

    /// A box asking for words (`placeholder` says which): Enter takes them (as `Picked`).
    pub fn ask(title: impl Into<SharedString>, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        Picker::make(title.into(), placeholder, Vec::new(), true, window, cx)
    }

    /// With something typed, a last item `label: what was typed` (taken as `ask:<typed>`).
    pub fn fallback(mut self, label: &'static str) -> Picker {
        self.fallback = Some(label);
        self
    }

    /// First characters that narrow the list to some groups; `?` lists them.
    pub fn prefixes(mut self, prefixes: &'static [Prefix]) -> Picker {
        self.prefixes = prefixes;
        self
    }

    /// Live: its owner lists the items for each query typed (`Typed`, then `set_items`).
    pub fn live(mut self) -> Picker {
        self.live = true;
        self
    }

    /// What is taken is remembered (as `name`) and listed first the next time.
    pub fn remembering(mut self, name: &'static str) -> Picker {
        self.recent = Some(name);
        self
    }

    fn make(title: SharedString, placeholder: &'static str, items: Vec<Item>, asking: bool, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        let input = crate::field::new(title.clone(), placeholder, cx);
        // On a new query only (the box also notifies as its caret blinks).
        cx.subscribe(&input, |picker, input, event: &crate::field::InputEvent, cx| {
            if matches!(event, crate::field::InputEvent::Changed) {
                picker.selected = 0;
                picker.scroll.scroll_to_item(0);
                picker.armed = None;
                // (the first page's: a page pushed over it has its own rows)
                if let Some(item) = keyed(&picker.items, input.read(cx).text()).filter(|_| picker.below.is_empty()) {
                    cx.emit(Picked(item.id.clone()));
                }
                if picker.live {
                    let typed = input.read(cx).text().to_string();
                    picker.waiting = !typed.trim().is_empty();
                    cx.emit(Typed(typed));
                }
                cx.notify();
            }
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        Picker { title, items, below: Vec::new(), input, selected: 0, scroll: ScrollHandle::new(), asking, recent: None, armed: None, fallback: None, prefixes: &[], tabs: Vec::new(), tab: 0, foot: None, live: false, waiting: false }
    }

    /// What the empty filter says.
    pub fn set_placeholder(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_placeholder(text, cx));
    }

    /// The keys it takes, said in a quiet line under the list.
    pub fn set_foot(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.foot = Some(text);
        cx.notify();
    }

    /// What is typed in the box.
    pub fn typed(&self, cx: &App) -> String {
        self.input.read(cx).text().to_string()
    }

    /// `text` put in the box, as if typed.
    pub fn set_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    /// More items, at the end (they arrived later: past conversations).
    pub fn extend<I: Into<Item>>(&mut self, more: Vec<I>, cx: &mut Context<Self>) {
        self.items.extend(more.into_iter().map(Into::into));
        cx.notify();
    }

    /// The first page's items, all new (its owner listed them again).
    pub fn set_items(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        // A page pushed over it keeps showing: the first one is changed under it.
        if let Some(first) = self.below.first_mut() {
            first.items = items;
            return cx.notify();
        }
        self.items = items;
        self.waiting = false;
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        self.armed = None;
        cx.notify();
    }

    /// Tabs over the list (labels with their counts), `tab` the one shown.
    pub fn set_tabs(&mut self, tabs: Vec<SharedString>, tab: usize, cx: &mut Context<Self>) {
        self.tabs = tabs;
        self.tab = tab;
        cx.notify();
    }

    /// The tab shown.
    pub fn tab(&self) -> usize {
        self.tab
    }

    /// Which list shows: how many are under it, and its title (an answer that comes later is
    /// pushed only on the list that asked for it).
    pub fn page(&self) -> (usize, SharedString) {
        (self.below.len(), self.title.clone())
    }

    /// A second list over this one (the choice an action asks for); Backspace in its empty
    /// filter, or Esc, goes back.
    pub fn push(&mut self, title: impl Into<SharedString>, items: Vec<Item>, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().to_string();
        let title = std::mem::replace(&mut self.title, title.into());
        let items = std::mem::replace(&mut self.items, items);
        self.below.push(Page { title, items, query });
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        self.armed = None;
        cx.notify();
    }

    /// Back to the first list, from however many pages over it.
    #[allow(clippy::wrong_self_convention)] // ("to" as in going back, not a conversion)
    pub fn to_first(&mut self, cx: &mut Context<Self>) {
        while self.pop(cx) {}
    }

    /// Back to the list under this one (its filter as it was); false at the first.
    fn pop(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.below.pop() else { return false };
        self.title = page.title;
        self.items = page.items;
        self.input.update(cx, |input, cx| input.set_text(&page.query, cx));
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        self.armed = None;
        cx.notify();
        true
    }

    fn recent(&self) -> HashMap<String, u64> {
        // (only the first page's choices are remembered: the others are a step's own)
        match self.recent {
            Some(name) if self.below.is_empty() => read_recent(name),
            _ => HashMap::new(),
        }
    }

    fn shown(&self, cx: &App) -> Vec<(Item, Vec<usize>)> {
        let recent = self.recent();
        let query = self.input.read(cx).text().trim_start().to_owned();
        let on_first = self.below.is_empty();
        // Live: as its owner listed them for this query, its words marked.
        if self.live && on_first {
            return self.items.iter().map(|i| (i.clone(), word_marks(&i.label, &query))).collect();
        }
        // `?`: the prefixes, each taken puts its mark in the box.
        if on_first && query == "?" && !self.prefixes.is_empty() {
            return self.prefixes.iter().map(|p| (Item::new(format!("prefix:{}", p.mark), format!("{}  {}", p.mark, p.what)), Vec::new())).collect();
        }
        // A prefix: only its groups, filtered by the rest.
        let narrowed = self.prefixes.iter().find(|p| on_first && query.starts_with(p.mark));
        let (items, query): (Vec<Item>, String) = match narrowed {
            Some(p) => (self.items.iter().filter(|i| p.groups.contains(&i.group.as_ref())).cloned().collect(), query[p.mark.len()..].trim().to_owned()),
            None => (self.items.clone(), query.trim().to_owned()),
        };
        let mut shown: Vec<(Item, Vec<usize>)> = ranked(&items, &query, &recent).into_iter().map(|(i, m)| (i.clone(), m)).collect();
        // Only when nothing else matches: a weak match beats leaving the list.
        if let (Some(label), false, true, None, true) = (self.fallback, query.is_empty(), on_first, narrowed, shown.is_empty()) {
            shown.push((Item::new(format!("ask:{query}"), format!("{label}: {query}")), Vec::new()));
        }
        shown
    }

    fn take(&mut self, cx: &mut Context<Self>) {
        match self.shown(cx).get(self.selected) {
            Some((item, _)) if item.id.starts_with("prefix:") => {
                let mark = item.id["prefix:".len()..].to_owned();
                self.input.update(cx, |input, cx| input.set_text(&mark, cx));
            }
            Some((item, _)) => {
                // Destructive: the first Enter arms it, the second takes it.
                if item.danger && self.armed.as_deref() != Some(&item.id) {
                    self.armed = Some(item.id.clone());
                    return cx.notify();
                }
                if let (Some(name), true) = (self.recent, self.below.is_empty()) {
                    remember(name, &item.id);
                }
                cx.emit(Picked(item.id.clone()));
            }
            None if self.asking => {
                let words = self.input.read(cx).text().trim().to_owned();
                if !words.is_empty() {
                    cx.emit(Picked(words));
                }
            }
            None => cx.emit(DismissEvent),
        }
    }

    /// ↑/↓ go round the ends; a page stops at them.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let shown = self.shown(cx);
        let count = shown.len().max(1) as isize;
        let at = self.selected as isize + by;
        self.selected = if by.abs() == 1 { at.rem_euclid(count) } else { at.clamp(0, count - 1) } as usize;
        self.armed = None;
        let headed = headed(shown.iter().map(|(item, _)| item.group.as_ref()), !self.input.read(cx).text().trim().is_empty());
        self.scroll.scroll_to_item(child_of(&headed, self.selected, by < 0));
        cx.notify();
    }

    /// Ctrl+K: the selected item's page of what else can be done with it.
    fn more(&mut self, cx: &mut Context<Self>) {
        if let Some((item, _)) = self.shown(cx).get(self.selected).filter(|(i, _)| i.more) {
            cx.emit(MoreOf(item.id.clone()));
        }
    }

    /// Ctrl+Enter: the selected item's second action, its owner's to do.
    fn second(&mut self, cx: &mut Context<Self>) {
        if let Some((item, _)) = self.shown(cx).get(self.selected) {
            cx.emit(SecondOf(item.id.clone()));
        }
    }

    /// Alt+S: the selected item put off, its owner's to do.
    fn snooze(&mut self, cx: &mut Context<Self>) {
        if let Some((item, _)) = self.shown(cx).get(self.selected) {
            cx.emit(SnoozeOf(item.id.clone()));
        }
    }

    /// Alt+Enter: the selected item taken another way, its owner's to do.
    fn elsewhere(&mut self, cx: &mut Context<Self>) {
        if let Some((item, _)) = self.shown(cx).get(self.selected) {
            cx.emit(ElsewhereOf(item.id.clone()));
        }
    }

    /// Tab, Shift+Tab: the next or previous tab, round the ends (on the first page only; with
    /// no tabs, the key goes on).
    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.tabs.is_empty() || !self.below.is_empty() {
            return cx.propagate();
        }
        self.show_tab((self.tab as isize + by).rem_euclid(self.tabs.len() as isize) as usize, cx);
    }

    /// Tab `tab` shown (its owner lists its items).
    fn show_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.tab = tab;
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        self.armed = None;
        cx.emit(Tabbed);
        cx.notify();
    }

    /// Esc: a typed filter cleared first, then back a page, then the picker closed.
    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.input.read(cx).text().is_empty() {
            return self.input.update(cx, |input, cx| input.set_text("", cx));
        }
        if !self.pop(cx) {
            cx.emit(DismissEvent);
        }
    }

    /// Backspace: in an empty filter, back a page; else the box's own.
    fn back(&mut self, cx: &mut Context<Self>) {
        if !self.input.read(cx).text().is_empty() || !self.pop(cx) {
            cx.propagate();
        }
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let shown = self.shown(cx);
        let query = self.input.read(cx).text().to_owned();
        let searching = !query.trim().is_empty();
        let nothing = shown.is_empty() && !self.asking && searching;
        let mark = HighlightStyle { color: Some(theme.accent), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
        let count = shown.len();
        let none = if self.waiting { "Searching…" } else { "No matches" };
        let status: SharedString = if nothing { none.into() } else { format!("{count} {}", if count == 1 { "result" } else { "results" }).into() };
        let armed = self.armed.clone();
        let headed = headed(shown.iter().map(|(item, _)| item.group.as_ref()), searching);
        let mut rows = Vec::with_capacity(count * 2);
        for (i, (item, marks)) in shown.into_iter().enumerate() {
            // Headings while browsing (no filter); while filtering, best first with the group
            // at the right.
            if headed[i] {
                rows.push(div().px(px(10.)).pt(px(8.)).pb(px(2.)).text_size(px(12.)).text_color(theme.quiet).child(item.group.clone()).into_any_element());
            }
            let lit = i == self.selected;
            // On the lit row, matches by weight in the text's colour, and secondary text in
            // `on_selected_quiet`: accent and quiet fall under 4.5:1 on its tint in light themes.
            let mark = if lit { HighlightStyle { color: None, ..mark } } else { mark };
            let aside = if lit { theme.on_selected_quiet() } else { theme.quiet };
            let highlights = marks_to_ranges(&item.label, &marks).into_iter().map(|r| (r, mark)).collect::<Vec<_>>();
            let is_armed = armed.as_deref() == Some(item.id.as_str());
            let id = item.id.clone();
            let label = if is_armed { format!("{} · Enter again to confirm", item.label) } else { item.label.clone() };
            rows.push(
                div()
                    .id(SharedString::from(format!("pick-{}", item.id)))
                    .role(Role::ListBoxOption)
                    .aria_label(label.clone())
                    .aria_selected(i == self.selected)
                    .when(i == self.selected, |d| d.aria_active_descendant())
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .when_some(item.checked, |d, on| d.aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False }))
                    .when_some(item.key.clone(), |d, k| d.aria_keyshortcuts(k))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(item.danger, |d| d.text_color(theme.err))
                    // The window's one selected fill (a destroying item: its err tint, as menus).
                    .when(lit, |d| d.bg(if item.danger { theme.err_tint() } else { theme.selected() }))
                    .on_hover(cx.listener(move |p, hovered: &bool, _, cx| {
                        if *hovered && p.selected != i {
                            p.selected = i;
                            p.armed = None;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.selected = i;
                        p.take(cx);
                        let _ = &id;
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(if is_armed { StyledText::new(label) } else { StyledText::new(item.label.clone()).with_highlights(highlights) }))
                    .when(searching && !item.group.is_empty(), |d| d.child(div().flex_shrink_0().text_size(px(12.)).text_color(aside).child(item.group.clone())))
                    .children(item.checked.map(|on| {
                        div().flex_shrink_0().text_size(px(12.)).text_color(if lit { aside } else if on { theme.accent } else { theme.quiet }).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(if on { "On" } else { "Off" })
                    }))
                    .children(item.key.clone().map(|k| div().flex_shrink_0().text_size(px(12.)).text_color(aside).child(k)))
                    .when(item.more && lit, |d| d.child(div().flex_shrink_0().text_size(px(12.)).text_color(aside).child("Ctrl+K more")))
                    .into_any_element(),
            );
        }
        // Linear's inbox: the views side by side, the one shown marked.
        let tabs = (!self.tabs.is_empty() && self.below.is_empty()).then(|| {
            div().id("picker-tabs").role(Role::TabList).aria_label(self.title.clone()).flex().gap(px(14.)).px(px(4.)).text_size(px(12.)).children(self.tabs.iter().enumerate().map(|(i, label)| {
                let on = i == self.tab;
                div()
                    .id(("picker-tab", i))
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(on)
                    .text_color(if on { theme.fg } else { theme.quiet })
                    .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .cursor_pointer()
                    .on_click(cx.listener(move |p, _, _, cx| p.show_tab(i, cx)))
                    .child(label.clone())
            }))
        });
        let crumbs = (!self.below.is_empty()).then(|| {
            let trail = self.below.iter().map(|p| p.title.to_string()).chain([self.title.to_string()]).collect::<Vec<_>>().join(" › ");
            div().px(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(format!("{trail}  ·  Backspace goes back"))
        });
        div()
            .id("picker")
            .role(Role::Dialog)
            .aria_label(self.title.clone())
            .key_context("Picker")
            .on_action(cx.listener(|p, _: &Up, _, cx| p.step(-1, cx)))
            .on_action(cx.listener(|p, _: &Down, _, cx| p.step(1, cx)))
            .on_action(cx.listener(|p, _: &PageUp, _, cx| p.step(-PAGE, cx)))
            .on_action(cx.listener(|p, _: &PageDown, _, cx| p.step(PAGE, cx)))
            .on_action(cx.listener(|p, _: &Take, _, cx| p.take(cx)))
            .on_action(cx.listener(|p, _: &Close, _, cx| p.close(cx)))
            .on_action(cx.listener(|p, _: &Back, _, cx| p.back(cx)))
            .on_action(cx.listener(|p, _: &More, _, cx| p.more(cx)))
            .on_action(cx.listener(|p, _: &Second, _, cx| p.second(cx)))
            .on_action(cx.listener(|p, _: &Snooze, _, cx| p.snooze(cx)))
            .on_action(cx.listener(|p, _: &Elsewhere, _, cx| p.elsewhere(cx)))
            .on_action(cx.listener(|p, _: &NextTab, _, cx| p.turn(1, cx)))
            .on_action(cx.listener(|p, _: &PreviousTab, _, cx| p.turn(-1, cx)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .w(px(560.))
            // As tall as what it lists, not the overlay.
            .self_start()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .children(tabs)
            .children(crumbs)
            .child(self.input.clone())
            // The count, announced as it changes (a screen reader hears how many, not the list).
            .child(
                div()
                    .id("picker-count")
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .a11y_synthetic_children({
                        let status = status.clone();
                        move |b| {
                            let node = b.parent_node();
                            node.set_live(accesskit::Live::Polite);
                            node.set_value(status.to_string());
                        }
                    })
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(
                div().relative().child(
                    div()
                        .id("picked")
                        .role(Role::ListBox)
                        .aria_label(self.title.clone())
                        .flex()
                        .flex_col()
                        // Up to 420 px, less in a short window: it stays inside it.
                        .max_h((window.viewport_size().height - px(220.)).clamp(px(120.), px(420.)))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .children(rows)
                        .when(nothing, |d| d.child(div().px(px(10.)).py(px(5.)).text_color(theme.quiet).child(none))),
                )
                .child(libnevis::scrollbar::vertical("picked-bar", &self.scroll).color(theme.fg)),
            )
            .children(self.foot.map(|foot| div().px(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(foot)))
    }
}

/// Whether each item (by its group) has its group's heading drawn over it: the first of a run
/// of one group, while browsing (no filter).
fn headed<'a>(groups: impl Iterator<Item = &'a str>, searching: bool) -> Vec<bool> {
    let mut last = None;
    groups.map(|group| last.replace(group) != Some(group) && !group.is_empty() && !searching).collect()
}

/// Item `at`'s place among the list's children, where headings count too; its heading's instead
/// when coming to it from below, or at the first (the heading shows with it).
fn child_of(headed: &[bool], at: usize, from_below: bool) -> usize {
    let child = at + headed.iter().take(at + 1).filter(|h| **h).count();
    if (from_below || at == 0) && headed.get(at) == Some(&true) { child - 1 } else { child }
}

/// The item whose key is `typed`, a digit from 1 to 9 (typed into the empty filter).
fn keyed<'a>(items: &'a [Item], typed: &str) -> Option<&'a Item> {
    let digit = matches!(typed.as_bytes(), [b'1'..=b'9']);
    items.iter().find(|i| digit && i.key.as_deref() == Some(typed))
}

/// Where `query`'s words (any case) are in `label`: the bytes each character starts at.
fn word_marks(label: &str, query: &str) -> Vec<usize> {
    let lower = label.to_lowercase();
    // (lowercasing changed a length: nothing marked rather than the wrong letters)
    if lower.len() != label.len() {
        return Vec::new();
    }
    let mut marks = Vec::new();
    for word in query.to_lowercase().split_whitespace() {
        for (at, found) in lower.match_indices(word) {
            marks.extend(found.char_indices().map(|(i, _)| at + i));
        }
    }
    marks
}

/// Matched bytes of `text` as ranges, each a whole character.
fn marks_to_ranges(text: &str, marks: &[usize]) -> Vec<Range<usize>> {
    let mut marks = marks.to_vec();
    marks.sort_unstable();
    marks.dedup();
    let mut out: Vec<Range<usize>> = Vec::new();
    for at in marks {
        let Some(c) = text[at..].chars().next() else { continue };
        let end = at + c.len_utf8();
        match out.last_mut() {
            Some(r) if r.end == at => r.end = end,
            _ => out.push(at..end),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_pickers_words_are_marked_wherever_they_are() {
        assert_eq!(marks_to_ranges("the dentist on friday", &word_marks("the dentist on friday", "Friday DENT")), [4..8, 15..21]);
        let persian = marks_to_ranges("سلام loom", &word_marks("سلام loom", "سلام"));
        assert_eq!((persian.len(), persian.first()), (1, Some(&(0.."سلام".len()))));
        assert!(word_marks("anything", "").is_empty());
    }

    #[test]
    fn fuzzy_finds_letters_in_order_word_starts_first() {
        assert!(fuzzy("New agent", "nwag").is_some(), "n-w … a-g in order");
        assert!(fuzzy("New agent", "tw").is_none(), "out of order");
        let (s1, m1) = fuzzy("New agent", "na").unwrap();
        assert_eq!(m1, [0, 4], "both at word starts");
        let (s2, _) = fuzzy("Snow tea", "na").unwrap();
        assert!(s1 > s2, "letters at word starts beat letters in words' middles");
        let (whole, _) = fuzzy("Open a project folder", "proj").unwrap();
        let (spread, _) = fuzzy("Open a project folder", "pjfd").unwrap();
        assert!(whole > spread, "a run beats scattered letters");
        assert!(fuzzy("بررسی کد", "کد").is_some(), "Persian too");
    }

    #[test]
    fn ranked_puts_the_best_match_and_the_recent_first() {
        let items = vec![Item::new("a", "Rename the agent"), Item::new("b", "New agent").group("Agent"), Item::new("c", "Settings").keywords("preferences options")];
        let ids = |q: &str, recent: &HashMap<String, u64>| ranked(&items, q, recent).into_iter().map(|(i, _)| i.id.clone()).collect::<Vec<_>>();
        let none = HashMap::new();
        assert_eq!(ids("new agent", &none)[0], "b");
        assert_eq!(ids("prefs", &none), ["c"], "found by a keyword");
        let recent = HashMap::from([("c".to_owned(), 5)]);
        assert_eq!(ids("", &recent), ["c", "a", "b"], "empty: the recent first");
    }

    #[test]
    fn weak_matches_drop_and_switches_wait_for_a_word_start() {
        let items = vec![Item::new("a", "New agent"), Item::new("b", "Show the window's ancient options in a list")];
        let ids = |items: &[Item], q: &str| ranked(items, q, &HashMap::new()).into_iter().map(|(i, _)| i.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&items, "new"), ["a"], "scattered letters far under the best are left out");
        let items = vec![Item::new("s", "Confirm quit").checked(true), Item::new("f", "Firmware")];
        assert_eq!(ids(&items, "irm"), ["f", "s"], "a short query: the switch matching inside a word waits");
        assert_eq!(ids(&items, "conf")[0], "s", "at its word's start: in its place");
    }

    #[test]
    fn the_lit_rows_place_counts_the_headings_above_it() {
        // drawn: A a0 a1 | B b2 | (no group) c3 | A a4
        let groups = ["A", "A", "B", "", "A"];
        let browsing = headed(groups.into_iter(), false);
        assert_eq!(browsing, [true, false, true, false, true]);
        assert_eq!((0..5).map(|at| child_of(&browsing, at, false)).collect::<Vec<_>>(), [0, 2, 4, 5, 7]);
        assert_eq!((child_of(&browsing, 2, true), child_of(&browsing, 1, true)), (3, 2), "from below, its heading comes along");
        let filtered = headed(groups.into_iter(), true);
        assert_eq!((0..5).map(|at| child_of(&filtered, at, false)).collect::<Vec<_>>(), [0, 1, 2, 3, 4], "filtered: no headings");
    }

    #[test]
    fn a_digit_takes_the_item_keyed_so() {
        let items = vec![Item::new("a", "Fix login").key(Some("1".into())), Item::new("b", "Tests").key(Some("2".into())), Item::new("c", "Quit").key(Some("Ctrl+Q".into()))];
        assert_eq!(keyed(&items, "2").map(|i| i.id.as_str()), Some("b"));
        assert!(keyed(&items, "3").is_none() && keyed(&items, "12").is_none() && keyed(&items, "").is_none());
        assert!(keyed(&[Item::new("x", "x").key(Some("x".into()))], "x").is_none(), "only digits");
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // (a list of one range is what is meant)
    fn marks_join_into_ranges() {
        assert_eq!(marks_to_ranges("New agent", &[0, 1, 4]), [0..2, 4..5]);
        assert_eq!(marks_to_ranges("سلام", &[0, 2]), [0..4]);
    }
}
