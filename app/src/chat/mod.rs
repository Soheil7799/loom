//! An agent's conversation, read-only for now: block-level rows in a virtual list (only what
//! is on screen is laid out), selection across messages, copy in reading order.

pub mod model;
pub mod render;
pub mod rows;
pub mod select;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, DispatchPhase, KeyBinding, ListAlignment, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role as A11yRole, Task, Window,
    actions, canvas, div, list, point, prelude::*, px, relative,
};
use loom_core::window::feed::Feed;
use loom_ui::fonts;
use loom_ui::theme::Theme;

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
    messages: Shared<Vec<Message>>,
    /// The list's rows, finer than messages (rows.rs).
    index: Shared<RowIndex>,
    list: ListState,
    sel: SharedSel,
    _follow: Option<Task<()>>,
}

impl Chat {
    /// Agent `agent`'s conversation, kept up to date as loomd sends it.
    pub fn follow(agent: u32, cx: &mut Context<Self>) -> Chat {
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
        chat._follow = Some(follow);
        chat.update(cx);
        chat
    }

    /// A fixed conversation (debug: a chat fixture, `fixture:` in devhooks).
    pub fn fixed(messages: Vec<Message>) -> Chat {
        let chat = Chat::empty(None);
        let index = RowIndex::new(&messages);
        chat.list.reset(index.len());
        *chat.index.borrow_mut() = index;
        *chat.messages.borrow_mut() = messages;
        chat.list.scroll_to_end();
        chat
    }

    fn empty(feed: Option<Feed>) -> Chat {
        // Bottom alignment with no anchor: the list opens at its end, as loom's chat does.
        let list = ListState::new(0, ListAlignment::Bottom, px(1000.));
        Chat { feed, sources: Vec::new(), messages: Rc::default(), index: Rc::default(), list, sel: SharedSel::default(), _follow: None }
    }

    /// Applies what loomd sent: messages from the first changed item on are made again, and
    /// only their rows are laid out again.
    fn update(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = &self.feed else { return };
        feed.update();
        let sources: Vec<Source> = feed.items().iter().filter_map(Source::of).collect();
        let same = self.sources.iter().zip(&sources).take_while(|(a, b)| a == b).count();
        if same == sources.len() && same == self.sources.len() {
            return;
        }
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let mut messages = self.messages.borrow_mut();
        messages.truncate(same);
        messages.extend(sources[same..].iter().map(|s| s.message(fg)));
        let mut index = self.index.borrow_mut();
        let old_len = index.len();
        // The rows from the message before the first changed one (its bottom gap may change).
        let from = if same == 0 { 0 } else { index.first.get(same - 1).copied().unwrap_or(old_len) };
        *index = RowIndex::new(&messages);
        self.list.splice(from..old_len, index.len() - from);
        self.sources = sources;
        // A selection in a message that changed may point past its text: let it go.
        let mut sel = self.sel.borrow_mut();
        if sel.selection.is_some_and(|s| s.anchor.msg >= same || s.head.msg >= same) {
            sel.selection = None;
        }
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
                .child(div().w_full().max_w(px(COLUMN_MAX)).child(render::row_body(&messages[*msg], part, ix == mine.start, message_end, &mut segs)))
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
