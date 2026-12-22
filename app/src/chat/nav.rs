//! Moving through the conversation (pages, jumps to marks) and the mouse handling that
//! selects across it.

use super::*;

impl Chat {
    /// The first list row of message `msg`, brought into view.
    pub(super) fn reveal(&self, msg: usize) {
        if let Some(&row) = self.index.borrow().first.get(msg) {
            self.reveal_row(row);
        }
    }

    /// List row `row` brought into view.
    pub(super) fn reveal_row(&self, row: usize) {
        // (following the end would snap back there on the next layout; it follows again once
        // the user scrolls down to it)
        self.list.pause_following_tail();
        // Below the view and never drawn, its height and those before it are not known: put at
        // the top, as it can't be counted how far it is.
        if row > self.list.logical_scroll_top().item_ix && self.list.bounds_for_item(row).is_none() {
            self.list.scroll_to(gpui::ListOffset { item_ix: row, offset_in_item: px(0.) });
        } else {
            self.list.scroll_to_reveal_item(row);
        }
    }

    /// The message at the top of the view.
    pub(super) fn message_in_view(&self) -> usize {
        let row = self.list.logical_scroll_top().item_ix;
        let index = self.index.borrow();
        index.rows.get(row.min(index.len().saturating_sub(1))).map_or(0, |(msg, _)| *msg)
    }

    /// The nearest message before (`down` false) or after the one in view that `wanted` picks.
    pub(super) fn jump(&mut self, down: bool, wanted: impl Fn(&Message) -> bool, cx: &mut Context<Self>) {
        let here = self.message_in_view();
        let messages = self.messages.borrow();
        let found = if down {
            messages.iter().enumerate().skip(here + 1).find(|(_, m)| wanted(m)).map(|(i, _)| i)
        } else {
            messages.iter().enumerate().take(here).rev().find(|(_, m)| wanted(m)).map(|(i, _)| i)
        };
        drop(messages);
        if let Some(msg) = found {
            self.reveal(msg);
            cx.notify();
        }
    }

    /// A page up or down: most of a screen.
    pub(super) fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let step = self.list.viewport_bounds().size.height * 0.85;
        // From a bottom-aligned list's "at the end" anchor, scroll_by doesn't move: go by the
        // scrollbar's offset instead.
        let above = -self.list.scroll_px_offset_for_scrollbar().y;
        let to = if down { above + step } else { (above - step).max(px(0.)) };
        self.list.set_offset_from_scrollbar(point(px(0.), -to));
        cx.notify();
    }
}

/// The chat's mouse handling for selection, registered each frame while painting (window-level
/// listeners, so a drag keeps going outside the list and the window).
pub(super) fn selection_listeners(list: ListState, sel: SharedSel, drag: Rc<RefCell<Autoscroll>>, chat: gpui::WeakEntity<Chat>, over: gpui::Hitbox, window: &mut Window) {
    {
        let (sel, over, drag, chat) = (sel.clone(), over.clone(), drag.clone(), chat.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            // The last drag's autoscroll stops.
            drag.borrow_mut().stop();
            let mut shared = sel.borrow_mut();
            if !over.is_hovered(window) {
                // A click elsewhere clears the chat's selection.
                if shared.selection().is_some() {
                    shared.set_selection(None);
                    cx.notify(chat.entity_id());
                }
                return;
            }
            shared.press_at(e.position, e.click_count, e.modifiers.shift);
            drop(shared);
            // (only the chat: the window whole would draw every other view again too)
            cx.notify(chat.entity_id());
        });
    }
    {
        let (list, sel, chat, drag) = (list, sel.clone(), chat.clone(), drag.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !sel.borrow().is_dragging() {
                return;
            }
            if e.pressed_button != Some(MouseButton::Left) {
                // Released outside the window: the drag ends, the selection stays and is
                // offered as the primary selection.
                drag.borrow_mut().stop();
                let mut shared = sel.borrow_mut();
                shared.end_drag();
                let selected = shared.selection().is_some_and(|s| !s.is_empty());
                drop(shared);
                if selected {
                    offer_primary(&chat, cx);
                }
                return;
            }
            drag_to(&list, &sel, &chat, e.position, cx);
            let (list, sel, chat) = (list.clone(), sel.clone(), chat.clone());
            let view = list.viewport_bounds();
            drag.borrow_mut().update(e.position, view, window, cx, move |delta, at, _, cx| autoscroll(&list, &sel, &chat, delta, at, cx));
        });
    }
    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
            drag.borrow_mut().stop();
            let mut shared = sel.borrow_mut();
            // A click (nothing selected by it) on a link follows the link, unless something
            // lies over the chat there.
            let link = shared.release(e.position, e.click_count).filter(|_| over.is_hovered(window));
            let selected = shared.selection().is_some_and(|s| !s.is_empty());
            drop(shared);
            // Selected: offered as the primary selection, for a middle click anywhere.
            if selected && link.is_none() {
                offer_primary(&chat, cx);
            }
            // (open_link allows only web, mail and file links)
            if let Some(link) = link {
                chat.update(cx, |c, cx| c.open_link(&link, cx)).ok();
            }
        }
    });
}

/// The chat's selected text offered as the primary selection, for a middle click anywhere.
pub(super) fn offer_primary(chat: &gpui::WeakEntity<Chat>, cx: &mut App) {
    chat.update(cx, |c, cx| {
        if let Some(text) = c.selected_text() {
            cx.write_to_primary(gpui::ClipboardItem::new_string(text));
        }
    })
    .ok();
}

/// Whether the reader has scrolled up from the latest messages (gpui-kit's
/// `MessageScrollerState::is_scrolled_up`).
pub(super) fn scrolled_up(list: &ListState) -> bool {
    list.max_offset_for_scrollbar().y > px(0.) && !list.is_following_tail() && !list.is_scrolled_to_end().unwrap_or(false)
}

/// Moves the selection's head to the text under `p`, held inside the list's viewport.
pub(super) fn drag_to(list: &ListState, sel: &SharedSel, chat: &gpui::WeakEntity<Chat>, p: Point<Pixels>, cx: &mut App) {
    let view = list.viewport_bounds();
    let p = point(p.x, p.y.clamp(view.top(), view.bottom() - px(1.)));
    if sel.borrow_mut().drag_at(p) {
        cx.notify(chat.entity_id());
    }
}

/// One tick of a drag's autoscroll: the list scrolled by `delta`, the selection's head to `at`.
/// False (no more ticks) when the drag ended, the chat is hidden or gone (its listeners would
/// never see the release), or the list has reached that edge.
/// shortcut: untested (needs a Chat in a test window); add a gpui test if these rules grow.
pub(super) fn autoscroll(list: &ListState, sel: &SharedSel, chat: &gpui::WeakEntity<Chat>, delta: Pixels, at: Point<Pixels>, cx: &mut App) -> bool {
    let shown = chat.upgrade().is_some_and(|c| c.read(cx).visible);
    let top = list.logical_scroll_top();
    let can_move = if delta > px(0.) { list.is_scrolled_to_end() != Some(true) } else { top.item_ix > 0 || top.offset_in_item > px(0.) };
    if !shown || !sel.borrow().is_dragging() || !can_move {
        return false;
    }
    list.scroll_by(delta);
    drag_to(list, sel, chat, at, cx);
    cx.notify(chat.entity_id());
    true
}

/// What F8 stops at: a question, or a tool call that failed.
pub(super) fn needs_attention(m: &Message) -> bool {
    m.question.is_some() || m.tools.iter().any(failed)
}

/// A tool call that failed (or was cancelled).
pub(super) fn failed(t: &model::Tool) -> bool {
    matches!(t.status.as_str(), "failed" | "cancelled")
}
