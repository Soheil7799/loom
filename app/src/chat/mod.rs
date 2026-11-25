//! An agent's conversation: block-level rows in a virtual list (only what is on screen is laid
//! out), selection across messages, copy in reading order, and the composer below. A streaming
//! reply re-cuts only its own rows; the list follows the end while it is scrolled there.

pub mod model;
pub mod render;
pub mod rows;
pub mod select;

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, DispatchPhase, Entity, FollowMode, KeyBinding, ListAlignment,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Role as A11yRole, Task, Window, actions, canvas, div, list, point, prelude::*, px, relative,
};
use loom_core::window::{conn, feed::{Changed, Feed}};
use loom_ui::fonts;
use loom_ui::text_input::{Submit, TextInput};
use loom_ui::theme::Theme;
use serde_json::Value;

use model::{Message, Source};
use render::{CHAT_PADDING, COLUMN_MAX, FONT_PX, LINE_HEIGHT, MESSAGE_GAP, Segs};
use rows::RowIndex;
use select::{Pos, Selection, SharedSel};

actions!(chat, [CopySelection]);

pub fn bind_keys(cx: &mut App) {
    // In no key context: a focused text input's own Ctrl+C comes first.
    cx.bind_keys([KeyBinding::new("ctrl-c", CopySelection, None)]);
}

type Shared<T> = Rc<RefCell<T>>;

pub struct Chat {
    /// loomd's items, while the chat follows an agent (none for a fixture).
    feed: Option<Feed>,
    /// Each message and what it was drawn from (so an unchanged item isn't parsed again).
    sources: Vec<Source>,
    /// The conversation's items each message covers (a group: several).
    item_ix: Vec<Range<usize>>,
    /// Groups and calls the user opened or closed against how they start (their ids).
    toggled: HashSet<String>,
    messages: Shared<Vec<Message>>,
    /// The list's rows, finer than messages (rows.rs).
    index: Shared<RowIndex>,
    list: ListState,
    sel: SharedSel,
    /// A fixed conversation's items (debug).
    fixed: Vec<Value>,
    /// Where the user writes to the agent (none for a fixture).
    composer: Option<Entity<TextInput>>,
    _follow: Option<Task<()>>,
}

impl Chat {
    /// Agent `agent`'s conversation, kept up to date as loomd sends it.
    pub fn follow(agent: u32, window: &mut Window, cx: &mut Context<Self>) -> Chat {
        let composer = cx.new(|cx| TextInput::new("Message", "Message the agent…", cx));
        cx.subscribe(&composer, move |chat, _, Submit(text), cx| {
            conn::command("loom window", "send", serde_json::json!({ "agent": agent.to_string(), "text": text }));
            // Sending brings the end into view, as typing a message does.
            chat.list.scroll_to_end();
            cx.notify();
        })
        .detach();
        let focus = composer.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = Feed::new(&format!("conversation/{agent}"), move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |chat, cx| chat.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Chat::empty(feed);
        chat.composer = Some(composer);
        chat._follow = Some(follow);
        // What came with the feed (Feed::new took it in already): drawn whole.
        if let Some(feed) = chat.feed.take() {
            chat.apply(&feed.items(), 0, cx);
            chat.feed = Some(feed);
        }
        chat
    }

    /// A fixed conversation (debug: a chat fixture, `fixture:` in devhooks), of items as loomd
    /// sends them.
    pub fn fixed(items: Vec<Value>, cx: &mut Context<Self>) -> Chat {
        let mut chat = Chat::empty(None);
        chat.apply(&items, 0, cx);
        chat.fixed = items;
        chat
    }

    /// Debug: the fixed conversation's last reply is now `text` (a new one at first), as a
    /// streamed append from loomd would make it.
    pub fn stream_fake(&mut self, text: &str, cx: &mut Context<Self>) {
        let mut items = std::mem::take(&mut self.fixed);
        match items.last_mut() {
            Some(last) if last["id"] == "fakestream" => last["text"] = text.into(),
            _ => items.push(serde_json::json!({ "id": "fakestream", "kind": "agent", "text": text })),
        }
        // Only the last item changed, as loomd's append says.
        let from = self.sources.len().saturating_sub(usize::from(self.sources.last().is_some_and(|s| s.id == "fakestream")));
        self.apply(&items, from, cx);
        self.fixed = items;
    }

    fn empty(feed: Option<Feed>) -> Chat {
        // Bottom alignment, following the end: the list opens there and stays there while a
        // reply streams in, until the user scrolls up (and again once they scroll back down).
        let list = ListState::new(0, ListAlignment::Bottom, px(1000.));
        list.set_follow_mode(FollowMode::Tail);
        Chat { feed, sources: Vec::new(), item_ix: Vec::new(), toggled: HashSet::new(), messages: Rc::default(), index: Rc::default(), list, sel: SharedSel::default(), fixed: Vec::new(), composer: None, _follow: None }
    }

    /// Applies what loomd sent: compared from the first message it changed.
    fn update(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = self.feed.take() else { return };
        let from = match feed.update() {
            Changed::Nothing => None,
            Changed::All => Some(0),
            // Changes come near the end (a streaming reply): the earliest changed item, looked
            // for from the end, and the message covering it.
            Changed::Items(mut ids) => {
                let items = feed.items();
                let mut first = items.len();
                for (ix, item) in items.iter().enumerate().rev() {
                    if ids.is_empty() {
                        break;
                    }
                    let before = ids.len();
                    ids.retain(|id| item["id"].as_str() != Some(id.as_str()));
                    if ids.len() < before {
                        first = ix;
                    }
                }
                Some(self.item_ix.partition_point(|r| r.end <= first))
            }
        };
        if let Some(from) = from {
            self.apply(&feed.items(), from, cx);
        }
        self.feed = Some(feed);
    }

    /// The conversation's items are now `items`, the same as before up to message `from`:
    /// messages from the first changed one on are made again, and only rows that changed are
    /// laid out again (a streaming reply: the rows from its first changed block).
    pub fn apply(&mut self, items: &[Value], from: usize, cx: &mut Context<Self>) {
        let from = from.min(self.sources.len());
        let old_count = self.sources.len();
        // The messages from `from` on, made again from their items (compared, then kept where
        // they are the same).
        let start = match self.item_ix.get(from) {
            Some(range) => range.start,
            None => self.item_ix.last().map_or(0, |r| r.end),
        };
        let tail = model::sources_from(items, start);
        let same = from + self.sources[from..].iter().zip(&tail).take_while(|(a, (_, b))| *a == b).count();
        let new_count = from + tail.len();
        if same == new_count && same == old_count {
            return;
        }
        let tail = &tail[same - from..];
        let sources: Vec<Source> = tail.iter().map(|(_, s)| s.clone()).collect();
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let mut messages = self.messages.borrow_mut();
        let mut index = self.index.borrow_mut();
        let old_rows = index.len();
        if same + 1 == old_count && new_count == old_count {
            // The last message changed (a reply streaming): its rows from the first change.
            let new = sources[0].message(fg, &self.toggled);
            let (rows, added) = index.replace_last(&messages[same], &new);
            messages[same] = new;
            self.list.splice(rows, added);
        } else if same == old_count {
            // Messages added at the end; the old last row loses its bottom padding.
            for source in &sources {
                let message = source.message(fg, &self.toggled);
                index.push(&message);
                messages.push(message);
            }
            self.list.splice(old_rows..old_rows, index.len() - old_rows);
            if old_rows > 0 {
                self.list.remeasure_items(old_rows - 1..old_rows);
            }
        } else {
            // Anything else: made again from the first change (and the row before it, whose
            // bottom gap may change).
            messages.truncate(same);
            messages.extend(sources.iter().map(|s| s.message(fg, &self.toggled)));
            let from = if same == 0 { 0 } else { index.first.get(same - 1).copied().unwrap_or(old_rows) };
            *index = RowIndex::new(&messages);
            self.list.splice(from..old_rows, index.len() - from);
        }
        drop((messages, index));
        self.sources.truncate(same);
        self.sources.extend(sources);
        self.item_ix.truncate(same);
        self.item_ix.extend(tail.iter().map(|(range, _)| range.clone()));
        // A selection in a message that changed may point past its text: let it go.
        let mut sel = self.sel.borrow_mut();
        if sel.selection.is_some_and(|s| s.anchor.msg >= same || s.head.msg >= same) {
            sel.selection = None;
        }
        cx.notify();
    }

    /// Opens or closes the group or call `id` (a click or Enter on its line): its message is
    /// made again and its rows laid out again.
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
        let found = self.messages.borrow().iter().position(|m| m.id == id || m.tools.iter().any(|t| t.id == id));
        let Some(at) = found else { return };
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let mut messages = self.messages.borrow_mut();
        messages[at] = self.sources[at].message(fg, &self.toggled);
        let mut index = self.index.borrow_mut();
        let (from, old_rows) = (index.first[at], index.len());
        *index = RowIndex::new(&messages);
        self.list.splice(from..old_rows, index.len() - from);
        cx.notify();
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selected text, in reading order across messages.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.sel.borrow().selection?;
        let (s, e) = sel.ordered();
        if s == e {
            return None;
        }
        let messages = self.messages.borrow();
        Some(select::selected_text(|m| render::segment_texts(&messages[m]), &sel))
    }

    /// Selects messages `a` through `b` whole (debug: `select:` in devhooks).
    pub fn select_messages(&mut self, a: usize, b: usize, cx: &mut Context<Self>) {
        let last = self.messages.borrow().len().saturating_sub(1);
        self.sel.borrow_mut().selection = Some(Selection {
            anchor: Pos { msg: a.min(last), seg: 0, byte: 0 },
            head: Pos { msg: b.min(last), seg: usize::MAX, byte: usize::MAX },
        });
        cx.notify();
    }

    /// The list, to scroll it from outside (debug: the scroll test).
    pub fn list(&self) -> ListState {
        self.list.clone()
    }


}

/// The chat's mouse handling for selection, registered each frame while painting (window-level
/// listeners, so a drag keeps going outside the list and the window).
fn selection_listeners(list: ListState, sel: SharedSel, window: &mut Window) {
    {
        let (list, sel) = (list.clone(), sel.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            let mut shared = sel.borrow_mut();
            let had = shared.selection.is_some();
            if !list.viewport_bounds().contains(&e.position) {
                // A click elsewhere clears the chat's selection.
                shared.selection = None;
                if had {
                    window.refresh();
                }
                return;
            }
            let Some(at) = select::hit(&shared, e.position) else {
                shared.selection = None;
                return;
            };
            let text = || shared.painted_text(at.msg, at.seg).unwrap_or_default();
            shared.selection = Some(match e.click_count {
                1 if e.modifiers.shift && had => Selection { head: at, ..shared.selection.unwrap() },
                1 => Selection { anchor: at, head: at },
                2 => {
                    let (a, b) = select::word_at(&text(), at.byte);
                    Selection { anchor: Pos { byte: a, ..at }, head: Pos { byte: b, ..at } }
                }
                _ => Selection { anchor: Pos { byte: 0, ..at }, head: Pos { byte: text().len(), ..at } },
            });
            shared.dragging = e.click_count == 1;
            drop(shared);
            window.refresh();
        });
    }
    {
        let (list, sel) = (list.clone(), sel.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _cx| {
            if phase != DispatchPhase::Bubble || !sel.borrow().dragging {
                return;
            }
            if e.pressed_button != Some(MouseButton::Left) {
                sel.borrow_mut().dragging = false;
                return;
            }
            drag_to(&list, &sel, e.position, window);
            sel.borrow_mut().drag_point = Some(e.position);
            autoscroll(list.clone(), sel.clone(), e.position, window);
        });
    }
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _window, _cx| {
        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
            sel.borrow_mut().dragging = false;
        }
    });
}

/// Moves the selection's head to the text under `p`, held inside the list's viewport.
fn drag_to(list: &ListState, sel: &SharedSel, p: Point<Pixels>, window: &mut Window) {
    let view = list.viewport_bounds();
    let p = point(p.x, p.y.clamp(view.top(), view.bottom() - px(1.)));
    let mut shared = sel.borrow_mut();
    if let Some(at) = select::hit(&shared, p)
        && let Some(s) = shared.selection.as_mut()
        && s.head != at
    {
        s.head = at;
        window.refresh();
    }
}

/// While a drag is held above or below the list, scroll toward it every frame.
fn autoscroll(list: ListState, sel: SharedSel, p: Point<Pixels>, window: &mut Window) {
    let view = list.viewport_bounds();
    if p.y >= view.top() && p.y <= view.bottom() {
        return;
    }
    {
        let mut shared = sel.borrow_mut();
        shared.drag_point = Some(p);
        if shared.autoscrolling {
            return;
        }
        shared.autoscrolling = true;
    }
    fn tick(list: ListState, sel: SharedSel, window: &mut Window) {
        let view = list.viewport_bounds();
        let (dragging, p) = {
            let s = sel.borrow();
            (s.dragging, s.drag_point)
        };
        let over = match p {
            Some(p) if dragging && p.y < view.top() => p.y - view.top(),
            Some(p) if dragging && p.y > view.bottom() => p.y - view.bottom(),
            _ => {
                sel.borrow_mut().autoscrolling = false;
                return;
            }
        };
        list.scroll_by(over.clamp(px(-40.), px(40.)));
        if let Some(p) = p {
            drag_to(&list, &sel, p, window);
        }
        window.refresh();
        window.on_next_frame(move |window, _| tick(list, sel, window));
    }
    window.on_next_frame(move |window, _| tick(list, sel, window));
}

impl Render for Chat {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        render::set_theme(theme);
        // Segments re-register as they paint this frame.
        self.sel.borrow_mut().painted.clear();
        let listeners = (self.list.clone(), self.sel.clone());
        let (messages, index, shared) = (self.messages.clone(), self.index.clone(), self.sel.clone());
        let chat = cx.entity().downgrade();
        let toggle: render::Toggle = Rc::new(move |id, _window, cx| {
            chat.update(cx, |chat, cx| chat.toggle(id, cx)).ok();
        });
        let rows = list(self.list.clone(), move |ix, _window, _cx| {
            let index = index.borrow();
            let (msg, part) = &index.rows[ix];
            let mine = index.rows_of(*msg);
            let mut segs = Segs { msg: *msg, next: 0, shared: shared.clone() };
            let messages = messages.borrow();
            let last = ix + 1 == index.len();
            let message_end = ix + 1 == mine.end;
            let (role, level, label) = render::row_a11y(&messages[*msg], part, ix == mine.start);
            div()
                .id(ix)
                .when_some(role, |d, role| d.role(role).aria_label(label))
                .when_some(level, |d, level| d.aria_level(level))
                .w_full()
                .flex()
                .justify_center()
                .px(px(CHAT_PADDING[1]))
                .when(ix == 0, |d| d.pt(px(CHAT_PADDING[0])))
                .pb(px(if last {
                    CHAT_PADDING[2]
                } else if message_end {
                    MESSAGE_GAP
                } else {
                    0.0
                }))
                .child(div().w_full().max_w(px(COLUMN_MAX)).child(render::row_body(&messages[*msg], part, ix == mine.start, message_end, &mut segs, &toggle)))
                .into_any_element()
        })
        .flex_1();
        div()
            .id("conversation")
            .role(A11yRole::Feed)
            .aria_label("Conversation")
            .on_action(cx.listener(Self::copy))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .font(fonts::font(fonts::SANS, gpui::FontWeight::NORMAL))
            .text_size(px(FONT_PX))
            .line_height(relative(LINE_HEIGHT))
            .text_color(theme.fg)
            .child(rows)
            .children(self.composer.clone().map(|composer| {
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(CHAT_PADDING[1]))
                    .pb(px(16.))
                    .child(div().w_full().max_w(px(COLUMN_MAX)).child(composer))
            }))
            .child(
                canvas(|_, _, _| {}, move |_, _, window, _| {
                    let (list, sel) = listeners;
                    selection_listeners(list, sel, window)
                })
                .absolute()
                .size_0(),
            )
    }
}
