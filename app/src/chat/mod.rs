//! An agent's conversation: block-level rows in a virtual list (only what is on screen is laid
//! out), selection across messages, copy in reading order, and the composer below. A streaming
//! reply re-cuts only its own rows; the list follows the end while it is scrolled there.

pub mod find;
pub mod model;
pub mod render;
pub mod rows;
pub mod select;

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, DispatchPhase, Entity, FocusHandle, FollowMode, KeyBinding, ListAlignment,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Role as A11yRole, Task, Window, actions, canvas, div, list, point, prelude::*, px, relative,
};
use loom_core::window::{conn, feed::{Changed, Feed}};
use loom_ui::fonts;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use libnevis::autoscroll::Autoscroll;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use model::{Message, Source};

/// What the empty composer says when Claude suggests nothing.
const COMPOSER_HINT: &str = "Ask Claude";
const ASLEEP_HINT: &str = "Ask Claude. It wakes when you send.";

/// See `Chat::pace`.
struct Pace {
    id: String,
    shown: usize,
    came: usize,
}
use render::{CHAT_PADDING, COLUMN_MAX, LINE_HEIGHT, MESSAGE_GAP, Segs};
use rows::RowIndex;
use select::{Selection, SharedSel};

actions!(
    chat,
    [
        CopySelection, Allow, Deny, SendForm, Stop, SendNow, NextMode, TakeSuggestion, Older, Newer, Top, End, PageUp,
        PageDown, PreviousMine, NextMine, NextAttention, PreviousAttention, BackToInput, Find, FindNext, FindPrevious,
        CloseFind, CompleteUp, CompleteDown, CompleteTake, CompleteClose
    ]
);

/// An agent's permission modes (id, name), the one on, its session settings and Claude's
/// commands (name, about), for the palette.
pub type PaletteFacts = (Vec<(String, String)>, String, Vec<Value>, Vec<(String, String)>);

/// Picks option n (from 1) of the waiting question.
#[derive(Clone, Debug, PartialEq, gpui::Action, serde::Deserialize, schemars::JsonSchema)]
#[action(namespace = chat)]
pub struct Pick(pub usize);

/// The same, while typing (Alt+n).
#[derive(Clone, Debug, PartialEq, gpui::Action, serde::Deserialize, schemars::JsonSchema)]
#[action(namespace = chat)]
pub struct AltPick(pub usize);

pub fn bind_keys(cx: &mut App) {
    // In the window's context, not none: a focused text input's own Ctrl+C comes first (and
    // hands it on when it has nothing selected: `text_input::Copy` below).
    cx.bind_keys([
        KeyBinding::new("ctrl-c", CopySelection, Some("Window")),
        KeyBinding::new("alt-y", Allow, Some("Chat")),
        KeyBinding::new("alt-n", Deny, Some("Chat")),
        KeyBinding::new("alt-enter", SendForm, Some("Chat")),
        KeyBinding::new("escape", Stop, Some("Chat")),
        KeyBinding::new("ctrl-enter", SendNow, Some("Chat")),
        KeyBinding::new("shift-tab", NextMode, Some("Chat")),
        KeyBinding::new("tab", TakeSuggestion, Some("Chat")),
        KeyBinding::new("up", Older, Some("Chat")),
        KeyBinding::new("down", Newer, Some("Chat")),
        KeyBinding::new("ctrl-home", Top, Some("Chat")),
        KeyBinding::new("ctrl-end", End, Some("Chat")),
        KeyBinding::new("pageup", PageUp, Some("Chat")),
        KeyBinding::new("pagedown", PageDown, Some("Chat")),
        KeyBinding::new("ctrl-up", PreviousMine, Some("Chat")),
        KeyBinding::new("ctrl-down", NextMine, Some("Chat")),
        KeyBinding::new("f8", NextAttention, Some("Chat")),
        KeyBinding::new("shift-f8", PreviousAttention, Some("Chat")),
        KeyBinding::new("ctrl-l", BackToInput, Some("Chat")),
        KeyBinding::new("ctrl-f", Find, Some("Chat")),
        // At the find box itself, ahead of the text input's own Enter (send) and Shift+Enter.
        KeyBinding::new("enter", FindNext, Some("Find > Input")),
        KeyBinding::new("shift-enter", FindPrevious, Some("Find > Input")),
        KeyBinding::new("escape", CloseFind, Some("Find")),
        // While a completion list is open, at the composer itself: ahead of its own keys.
        KeyBinding::new("up", CompleteUp, Some("Completing > Input")),
        KeyBinding::new("down", CompleteDown, Some("Completing > Input")),
        KeyBinding::new("tab", CompleteTake, Some("Completing > Input")),
        KeyBinding::new("enter", CompleteTake, Some("Completing > Input")),
        KeyBinding::new("escape", CompleteClose, Some("Completing > Input")),
    ]);
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const ALT_DIGITS: [&str; 9] = ["alt-1", "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8", "alt-9"];
    for n in 0..9 {
        cx.bind_keys([KeyBinding::new(DIGITS[n], Pick(n + 1), Some("Chat")), KeyBinding::new(ALT_DIGITS[n], AltPick(n + 1), Some("Chat"))]);
    }
}

type Shared<T> = Rc<RefCell<T>>;

/// A subagent's conversation asked for: the agent, the subagent's id, its name.
pub struct OpenSubagent(pub u32, pub String, pub String);

impl gpui::EventEmitter<OpenSubagent> for Chat {}

/// One of the user's messages to edit: the agent, the message's entry (the shell asks how).
pub struct Rewind(pub u32, pub String);

impl gpui::EventEmitter<Rewind> for Chat {}

/// A file asked to be shown (a call worked on it): its path.
pub struct OpenFile(pub String);

impl gpui::EventEmitter<OpenFile> for Chat {}

/// Pressed somewhere in the chat (split view: its pane comes in front).
pub struct Pressed;

impl gpui::EventEmitter<Pressed> for Chat {}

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
    /// The text zoom the rows were measured at.
    scale: f32,
    sel: SharedSel,
    /// A selection drag's autoscroll.
    drag: Rc<RefCell<Autoscroll>>,
    /// A fixed conversation's items (debug).
    fixed: Vec<Value>,
    /// The chat's own focus: its keys work while nothing inside it (the composer) has focus.
    focus_handle: gpui::FocusHandle,
    /// Where the user writes to the agent (none for a fixture).
    composer: Option<Entity<Input>>,
    /// What the message box says while empty, as last set.
    hint_shown: gpui::SharedString,
    /// The agent followed (none for a fixture: answers are printed instead).
    agent: Option<u32>,
    /// Forms being filled in, by question entry.
    forms: render::Forms,
    /// The diagrams drawn (or being drawn), by their code.
    diagrams: render::Diagrams,
    /// The pictures sent messages carry, fetched from loomd once each.
    pictures: render::Pictures,
    /// The text boxes of the forms waiting (an answer of your own, "Other").
    form_boxes: render::FormBoxes,
    /// The question each form was made for (its message and schema): another question under
    /// the same entry id (loomd restarted) gets a form of its own.
    form_of: std::collections::HashMap<String, Value>,
    /// The agent's plan (its to-do list), as it last said it.
    plan: Option<Feed>,
    /// The agent's subagents (tasks it runs) while its turn goes on (`crew/<agent>`).
    crew: Option<Feed>,
    /// Its context used, cost and the account's limits (`usage`).
    usage: Option<Feed>,
    /// The draft loomd last gave the input (a rewind's message, a queued one taken back).
    draft_seen: String,
    /// What waits in the agents' inputs (queued messages, a suggestion), and the agents (this
    /// one's mode, whether a turn is under way).
    inputs: Option<Feed>,
    agents: Option<Feed>,
    /// `/` and `@` completion: what is offered for the word at the caret (its byte range), and
    /// which one is chosen; the file search under way (a newer one drops it).
    completion: Option<Completion>,
    completing: Option<Task<()>>,
    /// The composer's text and caret completion last looked at: the box also notifies as its
    /// caret blinks, which must not offer again (and reset the choice, or search files anew).
    completed_at: (String, usize),
    /// The send and jump-to-latest buttons' focus (this chat's own: two chats show side by side).
    send_focus: FocusHandle,
    jump_focus: FocusHandle,
    /// A session setting's menu open (model, effort…), and where.
    option_menu: loom_ui::menu::Open,
    /// Pictures pasted or dropped, shown in the composer and sent with the next message.
    images: Vec<std::sync::Arc<gpui::Image>>,
    /// Ctrl+F: the find box, the matches, and which one is shown.
    finding: Option<Entity<Input>>,
    found: Vec<select::Selection>,
    found_at: usize,
    /// What was searched for (the matches are found again when it changes, or the chat does).
    found_query: String,
    /// ↑/↓ through the messages sent: which one is shown, and what was typed before.
    history_at: Option<usize>,
    history_draft: String,
    /// A redraw a second from now is due (a call under way shows how long it has run).
    ticking: bool,
    _follow: Option<Task<()>>,
    /// The streaming reply shown a little at a time: its id, how much of it shows (bytes),
    /// and how much has come; the task revealing more each frame.
    pace: Option<Pace>,
    /// The streaming reply's finished blocks (model::StreamCache).
    stream_cache: model::StreamCache,
    /// On screen (the shown chat, or beside it): only then is a reply paced in; a hidden one
    /// takes each update whole.
    visible: bool,
    /// The focused pane of split view: a line across its top says so.
    marked: bool,
    _pacer: Option<Task<()>>,
    /// Messages that came while the chat was shown (index, when): they fade in, once.
    fresh: Rc<RefCell<std::collections::HashMap<usize, std::time::Instant>>>,
    /// The Copied label's timer (a newer copy replaces it, so it can't clear that one early).
    _copied: Option<Task<()>>,
    /// When each notice button was last pressed here (a second click within 2 s is dropped).
    pressed: std::collections::HashMap<String, std::time::Instant>,
}

impl Chat {
    /// Agent `agent`'s conversation, kept up to date as loomd sends it.
    pub fn follow(agent: u32, window: &mut Window, cx: &mut Context<Self>) -> Chat {
        let composer = crate::field::make("Message", COMPOSER_HINT, crate::field::Kind { bare: true, ..Default::default() }, cx);
        cx.observe(&composer, |chat, composer, cx| chat.complete(&composer, cx)).detach();
        cx.subscribe(&composer, move |chat, _, e: &InputEvent, cx| {
            // A picture pasted (the clipboard had no text): it goes with the next message.
            if let InputEvent::PastePictures(pictures) = e {
                chat.images.extend(pictures.iter().cloned().map(std::sync::Arc::new));
                return cx.notify();
            }
            let InputEvent::Submit(text) = e else { return };
            let pictures = std::mem::take(&mut chat.images);
            let images: Vec<String> = pictures.iter().map(|image| loom_core::api::wire::base64(&image.bytes)).collect();
            let mut message = serde_json::json!({ "agent": agent.to_string(), "text": text });
            if !images.is_empty() {
                message["images"] = images.into();
            }
            // Refused (loomd gone, the agent closed): what was typed comes back, not lost.
            let (refused, back) = async_channel::bounded::<()>(1);
            conn::command_then("loom window", "send", message, move |result| {
                if result.is_none() {
                    let _ = refused.try_send(());
                }
            });
            let text = text.clone();
            cx.spawn(async move |this, cx| {
                if back.recv().await.is_ok() {
                    this.update(cx, |chat, cx| {
                        if let Some(composer) = chat.composer.clone() {
                            composer.update(cx, |c, cx| if c.text().is_empty() { c.set_text(&text, cx) });
                        }
                        chat.images = pictures;
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
            chat.history_at = None;
            // Sending brings the end into view, as typing a message does.
            chat.list.scroll_to_end();
            cx.notify();
        })
        .detach();
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        let (wake, woken) = async_channel::bounded::<()>(1);
        let plan_wake = wake.clone();
        let feed = Feed::new(&format!("conversation/{agent}"), move || {
            let _ = wake.try_send(());
        });
        let feed_of = |resource: String, wake: async_channel::Sender<()>| {
            Feed::new(&resource, move || {
                let _ = wake.try_send(());
            })
        };
        let plan = feed_of(format!("plan/{agent}"), plan_wake.clone());
        let crew = feed_of(format!("crew/{agent}"), plan_wake.clone());
        let usage = feed_of("usage".into(), plan_wake.clone());
        let inputs = feed_of("inputs".into(), plan_wake.clone());
        let agents = feed_of("agents".into(), plan_wake);
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |chat, cx| chat.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Chat::empty(feed, cx);
        chat.composer = Some(composer);
        chat.agent = Some(agent);
        chat.plan = plan;
        chat.crew = crew;
        chat.usage = usage;
        chat.inputs = inputs;
        chat.agents = agents;
        chat._follow = Some(follow);
        // What came with the feed (Feed::new took it in already): drawn whole.
        if let Some(feed) = chat.feed.take() {
            chat.apply(&feed.items(), 0, cx);
            chat.feed = Some(feed);
        }
        chat
    }

    /// A conversation followed read-only, from loomd's `resource` (a subagent's,
    /// `subagent/<agent>/<id>`): no composer.
    pub fn reading(resource: &str, cx: &mut Context<Self>) -> Chat {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = Feed::new(resource, move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |chat, cx| chat.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Chat::empty(feed, cx);
        chat._follow = Some(follow);
        if let Some(feed) = chat.feed.take() {
            chat.apply(&feed.items(), 0, cx);
            chat.feed = Some(feed);
        }
        chat
    }

    /// The agent's subagents, above the composer while they run: each one's name, what it
    /// did last and its state, to open (its own conversation) or stop.
    fn crew_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let agent = self.agent?;
        let crew: Vec<Value> = self.crew.as_ref()?.items().iter().filter(|c| c["ended"].is_null()).cloned().collect();
        if crew.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).child(
                div()
                    .id("crew")
                    .role(A11yRole::List)
                    .aria_label(format!("Subagents, {} running", crew.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pb(px(6.))
                    .children(crew.into_iter().enumerate().map(|(i, c)| {
                        let id = c["id"].as_str().unwrap_or_default().to_owned();
                        let name = c["name"].as_str().unwrap_or("A subagent").to_owned();
                        let (open, stop, this) = (id.clone(), id, this.clone());
                        let open_name = name.clone();
                        div()
                            .id(("subagent", i))
                            .role(A11yRole::ListItem)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(8.))
                            .bg(theme.pane)
                            .text_size(px(12.))
                            .child(div().size(px(7.)).rounded_full().flex_shrink_0().bg(if c["state"] == "requires_action" { theme.wait } else { theme.accent }))
                            .child(div().flex_shrink_0().child(name.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_color(theme.quiet).child(c["step"].as_str().unwrap_or_default().to_owned()))
                            .child(loom_ui::button::small(gpui::SharedString::from(format!("open-sub-{i}")), "Open", theme, move |_, cx| {
                                this.update(cx, |_, cx| cx.emit(OpenSubagent(agent, open.clone(), open_name.clone()))).ok();
                            }).aria_label(format!("Open {name}'s conversation")))
                            .child(loom_ui::button::small(gpui::SharedString::from(format!("stop-sub-{i}")), "Stop", theme, move |_, _| {
                                conn::command("loom window", "stop_subagent", serde_json::json!({ "agent": agent.to_string(), "subagent": stop }));
                            }).aria_label(format!("Stop {name}")))
                    })),
            ),
        )
    }

    /// A fixed conversation (debug: a chat fixture, `fixture:` in devhooks), of items as loomd
    /// sends them.
    pub fn fixed(items: Vec<Value>, cx: &mut Context<Self>) -> Chat {
        let mut chat = Chat::empty(None, cx);
        chat.apply(&items, 0, cx);
        chat.fixed = items;
        chat
    }

    /// A fixed view of one text, drawn as a reply (a note read in the Notes view).
    pub fn show_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let items = vec![serde_json::json!({ "id": "note", "kind": "agent", "text": text })];
        self.apply(&items, 0, cx);
        self.fixed = items;
    }

    /// Debug: the fixed conversation's last reply is now `text` (a new one at first), as a
    /// streamed append from loomd would make it; still streaming until `done`.
    pub fn stream_fake(&mut self, text: &str, done: bool, cx: &mut Context<Self>) {
        let mut items = std::mem::take(&mut self.fixed);
        let status = if done { "done" } else { "streaming" };
        match items.last_mut() {
            Some(last) if last["id"] == "fakestream" => {
                last["text"] = text.into();
                last["status"] = status.into();
            }
            _ => items.push(serde_json::json!({ "id": "fakestream", "kind": "agent", "text": text, "status": status })),
        }
        // Only the last item changed, as loomd's append says.
        let from = self.sources.len().saturating_sub(usize::from(self.sources.last().is_some_and(|s| s.id == "fakestream")));
        self.apply(&items, from, cx);
        self.fixed = items;
    }

    fn empty(feed: Option<Feed>, cx: &mut Context<Self>) -> Chat {
        // Bottom alignment, following the end: the list opens there and stays there while a
        // reply streams in, until the user scrolls up (and again once they scroll back down).
        let list = ListState::new(0, ListAlignment::Bottom, px(1000.));
        list.set_follow_mode(FollowMode::Tail);
        // Scrolled up from the end or back: drawn again, for the jump-to-latest button (as
        // gpui-kit's message scroller does; only when that changes).
        // (read after the scroll: the list is borrowed while its handler runs)
        // (the list reached through the chat, not held: the handler lives in the list)
        let chat = cx.weak_entity();
        let was_up = Rc::new(std::cell::Cell::new(false));
        list.set_scroll_handler(move |_, _, cx| {
            let (chat, was_up) = (chat.clone(), was_up.clone());
            cx.defer(move |cx| {
                chat.update(cx, |c, cx| {
                    let up = scrolled_up(&c.list);
                    if was_up.replace(up) != up {
                        cx.notify();
                    }
                })
                .ok();
            });
        });
        Chat { feed, sources: Vec::new(), item_ix: Vec::new(), toggled: HashSet::new(), messages: Rc::default(), index: Rc::default(), list, scale: 1.0, sel: SharedSel::default(), drag: Rc::default(), fixed: Vec::new(), focus_handle: cx.focus_handle(), composer: None, hint_shown: gpui::SharedString::default(), agent: None, forms: Rc::default(), diagrams: Rc::default(), pictures: Rc::default(), form_boxes: Rc::default(), form_of: Default::default(), plan: None, crew: None, usage: None, draft_seen: String::new(), inputs: None, agents: None, history_at: None, history_draft: String::new(), ticking: false, completion: None, completing: None, completed_at: (String::new(), 0), send_focus: cx.focus_handle().tab_stop(true), jump_focus: cx.focus_handle().tab_stop(true), option_menu: None, images: Vec::new(), finding: None, found: Vec::new(), found_at: 0, found_query: String::new(), _follow: None, pace: None, stream_cache: Default::default(), visible: false, marked: false, _pacer: None, fresh: Rc::default(), _copied: None, pressed: Default::default() }
    }

    /// Applies what loomd sent: compared from the first message it changed.
    fn update(&mut self, cx: &mut Context<Self>) {
        for side in [&self.plan, &self.crew, &self.usage].into_iter().flatten() {
            if side.update() != Changed::Nothing {
                cx.notify();
            }
        }
        for side in [&self.inputs, &self.agents].into_iter().flatten() {
            if side.update() != Changed::Nothing {
                // What completion offers may have come (Claude's commands, this agent): the word
                // at the caret is looked at again.
                self.completed_at = (String::new(), usize::MAX);
                cx.notify();
            }
        }
        // A draft given (a rewind's message, a queued one taken back) goes into an empty input.
        // shortcut: its pictures (draft_images) are not attached again.
        let draft = self.mine(&self.inputs).and_then(|i| i["draft"].as_str().map(str::to_owned)).unwrap_or_default();
        if draft != self.draft_seen {
            if !draft.is_empty()
                && let Some(composer) = &self.composer
                && composer.read(cx).text().is_empty()
            {
                composer.update(cx, |c, cx| c.set_text(&draft.clone(), cx));
            }
            self.draft_seen = draft;
        }
        // Claude's suggested next prompt: written in the empty composer, Tab takes it.
        let suggestion = self.mine(&self.inputs).and_then(|i| i["suggestion"].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        if let Some(composer) = &self.composer {
            let placeholder: gpui::SharedString = match suggestion {
                Some(s) => format!("{s}   · Tab takes it").into(),
                // Asleep: what sending does (its settings show as it will start).
                None if self.mine(&self.agents).is_some_and(|me| me["status"] == "suspended") => ASLEEP_HINT.into(),
                None => COMPOSER_HINT.into(),
            };
            if self.hint_shown != placeholder {
                self.hint_shown = placeholder.clone();
                composer.update(cx, |c, cx| c.set_placeholder(placeholder, cx));
            }
        }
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
                Some(model::first_changed(&self.item_ix, &self.sources, first))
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
        let (same, mut tail) = model::tail_from(&self.item_ix, &self.sources, items, from);
        self.pace_tail(&mut tail, cx);
        let new_count = from + tail.len();
        // The items each message covers may have moved (thinking taken away): kept current.
        self.item_ix.truncate(from);
        self.item_ix.extend(tail.iter().map(|(range, _)| range.clone()));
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
        let streamed = same + 1 == old_count && new_count == old_count;
        if streamed {
            // The last message changed (a reply streaming): its rows from the first change.
            let new = sources[0].message_cached(fg, &self.toggled, &mut self.stream_cache);
            let (rows, added) = index.replace_last(&messages[same], &new);
            messages[same] = new;
            self.list.splice(rows, added);
        } else if same == old_count {
            // Messages added at the end; the old last row loses its bottom padding. New ones
            // (not the conversation loading) fade in.
            if old_count > 0 {
                let now = std::time::Instant::now();
                let mut fresh = self.fresh.borrow_mut();
                fresh.retain(|_, at| now.duration_since(*at).as_millis() < 1000);
                fresh.extend((old_count..old_count + sources.len()).map(|m| (m, now)));
            }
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
        // A form question waiting: its form, to fill in (kept while it waits), and a box for
        // each answer in words.
        let mut wanted_boxes = Vec::new();
        {
            let mut forms = self.forms.borrow_mut();
            forms.retain(|entry, _| messages.iter().any(|m| m.question.as_ref().is_some_and(|q| q.waiting && q.entry == *entry)));
            self.form_of.retain(|entry, _| forms.contains_key(entry));
            // Every waiting one (not only those changed: a question kept from before a restart
            // is checked too).
            for q in messages.iter().filter_map(|m| m.question.as_ref()).filter(|q| q.waiting) {
                if let Some(schema) = &q.form {
                    // A form kept for this entry id but of another question (loomd restarted:
                    // its ids begin again; AskUserQuestion's fields are always question_N) gives
                    // way, with its boxes; the same question keeps what was filled in.
                    let asked = json!({ "text": q.title, "schema": schema });
                    if self.form_of.get(&q.entry).is_some_and(|before| *before != asked) {
                        forms.remove(&q.entry);
                        self.form_boxes.borrow_mut().retain(|(entry, _), _| *entry != q.entry);
                    }
                    self.form_of.insert(q.entry.clone(), asked);
                    let model = forms.entry(q.entry.clone()).or_insert_with(|| loom_core::agent::form::FormModel::from_schema(schema));
                    for (f, field) in model.fields.iter().enumerate() {
                        if let loom_core::agent::form::Kind::Text { text, .. } = &field.kind
                            && !self.form_boxes.borrow().contains_key(&(q.entry.clone(), f))
                        {
                            let optional = !model.requires(&field.key);
                            // Claude Code's per-question "Other" (question_N_custom): named by its question.
                            let other = field.key.strip_suffix("_custom").map(|question| model.fields.iter().find(|q| q.key == question).map_or_else(String::new, |q| q.title.clone()));
                            wanted_boxes.push((q.entry.clone(), f, field.title.clone(), text.clone(), optional, other, field.description.clone()));
                        }
                    }
                }
            }
            self.form_boxes.borrow_mut().retain(|(entry, _), _| forms.contains_key(entry));
        }
        let fresh: Vec<(String, String)> = messages[same..]
            .iter()
            .filter(|m| !m.streaming)
            .flat_map(|m| m.blocks.iter())
            .filter_map(|b| match b {
                loom_proto::blocks::Block::Code { lang, code, .. } if loom_core::diagram::is_diagram(lang) => Some((lang.clone(), code.clone())),
                _ => None,
            })
            .collect();
        let wanted: std::collections::BTreeSet<String> = messages[same..].iter().flat_map(|m| m.images.iter()).filter(|id| !self.pictures.borrow().contains_key(*id)).cloned().collect();
        drop((messages, index));
        for (entry, field, title, text, optional, other, hint) in wanted_boxes {
            // Claude Code's own hint ("Type your own answer, or add a note to the option you
            // chose above"), else ours.
            let placeholder = match (&other, optional) {
                (Some(_), _) if !hint.is_empty() => format!("Other: {hint}"),
                (Some(_), true) => "Other: your own answer (optional)".to_owned(),
                (Some(_), false) => "Other: your own answer".to_owned(),
                (None, _) => title.clone(),
            };
            let label = match other {
                Some(question) if !question.is_empty() => format!("Your own answer to {question}"),
                Some(_) => "Your own answer".to_owned(),
                None => title,
            };
            let input = crate::field::kept(label, placeholder, cx);
            // Its default shown (it is what would be sent).
            if !text.is_empty() {
                input.update(cx, |i, cx| i.set_text(&text, cx));
            }
            let at = entry.clone();
            cx.subscribe(&input, move |chat, input, e: &InputEvent, cx| match e {
                InputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    if let Some(model) = chat.forms.borrow_mut().get_mut(&at) {
                        model.set_text(field, &text);
                    }
                }
                // (Enter keeps the text: the form goes with Alt+Enter, once every question has
                // its answer)
                _ => {}
            })
            .detach();
            self.form_boxes.borrow_mut().insert((entry, field), input);
        }
        for id in wanted {
            self.fetch_picture(id, cx);
        }
        // A search open: its matches follow the conversation (one may be gone).
        if self.finding.is_some() && !self.found_query.is_empty() {
            self.search(false, cx);
        }
        for (lang, code) in fresh {
            self.draw_diagram(lang, code, cx);
        }
        self.sources.truncate(same);
        self.sources.extend(sources);

        // A selection in a message that changed may point past its text: let it go. A reply
        // streaming only grows, so one reaching into it stays (its ends are clamped as drawn).
        let mut sel = self.sel.borrow_mut();
        if !streamed && sel.selection().is_some_and(|s| s.anchor.seg.0 >= same || s.head.seg.0 >= same) {
            sel.set_selection(None);
        }
        cx.notify();
    }

    /// A streaming reply at the end shows only what has been revealed of it so far (deltas
    /// glide in rather than jump); the pacer reveals the rest frame by frame. A finished
    /// reply shows whole.
    fn pace_tail(&mut self, tail: &mut [(Range<usize>, Source)], cx: &mut Context<Self>) {
        let Some((_, last)) = tail.last_mut().filter(|(_, s)| s.kind == "agent" && s.streaming && self.visible) else {
            self.pace = None;
            return;
        };
        let shown = match &self.pace {
            Some(p) if p.id == last.id => p.shown,
            // A reply already on screen (the window opened mid-stream) starts from all of it.
            _ => self.sources.iter().rfind(|s| s.id == last.id).map_or(0, |s| s.text.len()),
        };
        // A new reply opens with its first frame's worth, never empty.
        let shown = if shown == 0 { model::pace_step(last.text.len()) } else { shown };
        let shown = last.text.floor_char_boundary(shown.min(last.text.len()));
        self.pace = Some(Pace { id: last.id.clone(), shown, came: last.text.len() });
        if shown >= last.text.len() {
            return;
        }
        last.text.truncate(shown);
        if self._pacer.is_none() {
            self._pacer = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                    let more = this.update(cx, |c, cx| c.pace_frame(cx)).unwrap_or(false);
                    if !more {
                        this.update(cx, |c, _| c._pacer = None).ok();
                        return;
                    }
                }
            }));
        }
    }

    /// One frame of the pacer: more of the reply shown; false once all that came shows.
    fn pace_frame(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(p) = &mut self.pace else { return false };
        if p.shown >= p.came {
            return false;
        }
        p.shown += model::pace_step(p.came - p.shown);
        let from = self.sources.len().saturating_sub(1);
        if let Some(feed) = self.feed.take() {
            self.apply(&feed.items(), from, cx);
            self.feed = Some(feed);
        } else {
            let items = std::mem::take(&mut self.fixed);
            self.apply(&items, from, cx);
            self.fixed = items;
        }
        self.pace.as_ref().is_some_and(|p| p.shown < p.came)
    }

    /// Opens or closes the group or call `id` (a click or Enter on its line): its message is
    /// made again and its rows laid out again.
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
        if id.starts_with("diagram-") {
            // A diagram shown as its code, or back: its row changes height.
            self.list.remeasure();
            return cx.notify();
        }
        let found = self.messages.borrow().iter().position(|m| m.id == id || m.tools.iter().any(|t| t.id == id));
        let Some(at) = found else { return };
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        let mut messages = self.messages.borrow_mut();
        messages[at] = self.sources[at].message(fg, &self.toggled);
        let mut index = self.index.borrow_mut();
        // Only its rows: the later ones keep their measured heights, so nothing jumps.
        let old = index.rows_of(at);
        *index = RowIndex::new(&messages);
        self.list.splice(old, index.rows_of(at).len());
        cx.notify();
    }

    /// A sent picture fetched from loomd (`blob`), once; its row drawn again when it comes.
    /// shortcut: kept whole for the chat's life (a big screenshot decodes to tens of MB for a
    /// 96 px square); keep a thumbnail instead if many pictures make it heavy.
    fn fetch_picture(&mut self, id: String, cx: &mut Context<Self>) {
        self.pictures.borrow_mut().insert(id.clone(), None);
        // Its bytes; none (gone from loomd's memory, or loomd away): its empty square stays.
        let (sent, came) = async_channel::bounded::<Vec<u8>>(1);
        conn::command_result("loom window", "blob", json!({ "id": id }), move |result| {
            if let Some(data) = result.ok().and_then(|r| r["data"].as_str().map(loom_proto::wire::bytes_of)) {
                let _ = sent.try_send(data);
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(bytes) = came.recv().await else { return };
            let format = gpui::ImageFormat::from_mime_type(image_mime(&bytes)).unwrap_or(gpui::ImageFormat::Png);
            this.update(cx, |chat, cx| {
                chat.pictures.borrow_mut().insert(id, Some(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))));
                chat.list.remeasure();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Draws a diagram off the UI thread (Mermaid runs a headless browser), once.
    fn draw_diagram(&mut self, lang: String, code: String, cx: &mut Context<Self>) {
        let key = render::diagram_key(&lang, &code);
        if self.diagrams.borrow().contains_key(&key) {
            return;
        }
        self.diagrams.borrow_mut().insert(key, render::Diagram::Drawing);
        let dark = Theme::of(cx).window.l < 0.5;
        let work = cx.background_executor().spawn(async move {
            let svg = if lang.eq_ignore_ascii_case("mermaid") { loom_core::diagram::mermaid(&code, dark) } else { Ok(code) };
            svg.map(|svg| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.into_bytes())))
        });
        cx.spawn(async move |this, cx| {
            let drawn = work.await;
            this.update(cx, |chat, cx| {
                chat.diagrams.borrow_mut().insert(key, match drawn {
                    Ok(image) => render::Diagram::Ready(image),
                    Err(why) => render::Diagram::Failed(why),
                });
                // Its row changes height.
                chat.list.remeasure();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What a row asked for.
    /// A link in the chat clicked: a web address in the browser; a file (`loom-file:` a path,
    /// `file://`, or a relative link: from the agent's folder; `~/` from home) in the files
    /// panel, its `:line` dropped.
    fn open_link(&mut self, link: &str, cx: &mut Context<Self>) {
        if link.starts_with("http://") || link.starts_with("https://") || link.starts_with("mailto:") {
            return cx.open_url(link);
        }
        let cwd = self.agents.as_ref().and_then(|f| {
            let id = self.agent?.to_string();
            f.items().iter().find(|a| a["id"].as_str() == Some(id.as_str())).and_then(|a| a["cwd"].as_str().map(std::path::PathBuf::from))
        });
        if let Some(path) = file_link(link, cwd.as_deref()) {
            cx.emit(OpenFile(path.to_string_lossy().into_owned()));
        }
    }

    fn act(&mut self, act: render::Act, cx: &mut Context<Self>) {
        use render::Act;
        match act {
            Act::Toggle(id) => self.toggle(&id, cx),
            Act::Answer { entry, option } => self.answer(&entry, json!({ "option": option })),
            // A double click presses once ("Log in" twice would start two logins); pressed
            // again later (a retry), it runs again.
            Act::Press(entry) if self.pressed.get(&entry).is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2)) => {}
            Act::Press(entry) => {
                self.pressed.insert(entry.clone(), std::time::Instant::now());
                match self.agent {
                    Some(agent) => conn::command("loom window", "press", json!({ "agent": agent.to_string(), "entry": entry })),
                    None => println!("PRESS {entry}"),
                }
            }
            Act::Pick { entry, field, option } => {
                if let Some(model) = self.forms.borrow_mut().get_mut(&entry) {
                    let on = match &model.fields.get(field).map(|f| &f.kind) {
                        Some(loom_core::agent::form::Kind::Choice { multi: true, picked, .. }) => !picked.get(option).copied().unwrap_or(false),
                        _ => true,
                    };
                    model.set_picked(field, option, on);
                }
                self.redraw_question(&entry, cx);
            }
            Act::Flag { entry, field } => {
                if let Some(model) = self.forms.borrow_mut().get_mut(&entry) {
                    let on = matches!(model.fields.get(field).map(|f| &f.kind), Some(loom_core::agent::form::Kind::Flag { on: true }));
                    model.set_flag(field, !on);
                }
                self.redraw_question(&entry, cx);
            }
            Act::Send { entry, skip } => self.send_form(&entry, skip),
            Act::OpenFile(path) => cx.emit(OpenFile(path)),
            Act::Rewind(n) => {
                if let (Some(agent), Some(source)) = (self.agent, self.sources.get(n)) {
                    cx.emit(Rewind(agent, source.id.clone()));
                }
            }
            Act::Reveal(n) => {
                self.reveal(n);
                cx.notify();
            }
            Act::CopyMessage(n) => {
                if let Some(source) = self.sources.get(n) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(source.text.clone()));
                    self.show_copied(format!("reply:{n}"), cx);
                }
            }
            Act::CopyText(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                self.show_copied(text, cx);
            }
            Act::Menu(..) => {}
        }
    }

    /// The Copy that copied `key` reads Copied for a moment (1.2 s), then Copy again.
    fn show_copied(&mut self, key: String, cx: &mut Context<Self>) {
        render::set_copied(cx.entity_id(), Some(key));
        cx.notify();
        self._copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1200)).await;
            this.update(cx, |_, cx| {
                render::set_copied(cx.entity_id(), None);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Message `n`'s right-click menu: what is selected copied, the message
    /// copied whole, edit from it (one of the user's), or quoted into the message box.
    fn message_menu(&mut self, n: usize, at: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.sources.get(n) else { return };
        let mine = self.messages.borrow().get(n).is_some_and(|m| m.role == model::Role::User);
        let selected = self.selected_text();
        let text = source.text.clone();
        let quoted = selected.clone().unwrap_or_else(|| text.trim().to_owned());
        let this = cx.entity().downgrade();
        let (rewind, quote) = (this.clone(), this);
        let editable = self.agent.is_some();
        let menu = cx.new(|cx| {
            loom_ui::menu::Menu::new("The message's menu", window, cx)
                .item("Copy", move |_, cx| {
                    if let Some(t) = &selected {
                        cx.write_to_clipboard(ClipboardItem::new_string(t.clone()));
                    }
                })
                .hint("Ctrl+C")
                .enabled(self.selected_text().is_some())
                .item("Copy the whole message", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
                .item("Edit from here", move |_, cx| {
                    rewind.update(cx, |c, cx| c.act(render::Act::Rewind(n), cx)).ok();
                })
                .enabled(mine && editable)
                .section()
                .item("Quote in your reply", move |window, cx| {
                    quote.update(cx, |c, cx| c.quote(&quoted, window, cx)).ok();
                })
                .enabled(self.composer.is_some())
        });
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, |v, window, cx| {
            v.focus(window, cx);
        });
    }

    /// `@path` at the end of the message box, which takes the focus.
    pub fn mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        composer.update(cx, |c, cx| {
            let before = c.text().to_string();
            let gap = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
            c.set_text(&format!("{before}{gap}@{path} "), cx);
        });
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    }

    /// `text` as a quote (`> ` lines) at the end of the message box, which takes the focus.
    fn quote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        let quote: String = text.lines().map(|l| format!("> {l}\n")).collect();
        composer.update(cx, |c, cx| {
            let before = c.text().trim_end().to_owned();
            let joined = if before.is_empty() { format!("{quote}\n") } else { format!("{before}\n\n{quote}\n") };
            c.set_text(&joined, cx);
        });
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    }

    /// Sends `answer` (its `option`, `content` or `skip`) for question `entry`: to loomd, or
    /// printed for a fixture (`ANSWER {…}`).
    fn answer(&self, entry: &str, mut answer: Value) {
        answer["entry"] = entry.into();
        match self.agent {
            Some(agent) => {
                answer["agent"] = agent.to_string().into();
                conn::command("loom window", "answer", answer);
            }
            None => println!("ANSWER {answer}"),
        }
    }

    fn send_form(&self, entry: &str, skip: bool) {
        if skip {
            return self.answer(entry, json!({ "skip": true }));
        }
        let content = self.forms.borrow().get(entry).map(|m| m.content());
        match content {
            Some(Ok(content)) => self.answer(entry, json!({ "content": content })),
            Some(Err(why)) => conn::tell(&why),
            None => {}
        }
    }

    /// The waiting question (the last one, if it waits).
    fn waiting(&self) -> Option<model::Question> {
        self.messages.borrow().iter().rev().find_map(|m| m.question.clone()).filter(|q| q.waiting)
    }

    /// Option `n` (from 1) of the waiting question: a permission's option, or a choice in the
    /// form's first list of choices.
    fn pick(&mut self, n: usize, cx: &mut Context<Self>) -> bool {
        let Some(q) = self.waiting() else { return false };
        if let Some((id, ..)) = q.options.get(n - 1) {
            self.answer(&q.entry, json!({ "option": id }));
            return true;
        }
        let field = self.forms.borrow().get(&q.entry).and_then(|m| m.fields.iter().position(|f| matches!(f.kind, loom_core::agent::form::Kind::Choice { .. })));
        match field {
            Some(field) => {
                self.act(render::Act::Pick { entry: q.entry, field, option: n - 1 }, cx);
                true
            }
            None => false,
        }
    }

    /// Alt+Y / Alt+N: the waiting permission question's first option allowing, or denying.
    fn allow(&mut self, allow: bool) {
        let Some(q) = self.waiting() else { return };
        let wanted = if allow { "allow" } else { "reject" };
        if let Some((id, ..)) = q.options.iter().find(|(_, _, kind)| kind.starts_with(wanted)) {
            self.answer(&q.entry, json!({ "option": id }));
        }
    }

    /// Question `entry`'s row drawn again (its form changed).
    fn redraw_question(&mut self, entry: &str, cx: &mut Context<Self>) {
        let at = self.messages.borrow().iter().position(|m| m.id == entry);
        if let Some(at) = at {
            let row = self.index.borrow().first[at];
            self.list.remeasure_items(row..row + 1);
            cx.notify();
        }
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selected text, in reading order across messages.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.sel.borrow().selection()?;
        if sel.is_empty() {
            return None;
        }
        let messages = self.messages.borrow();
        Some(select::selected_text(|m| messages.get(m).map(render::segment_texts).unwrap_or_default(), &sel))
    }

    /// Selects messages `a` through `b` whole (debug: `select:` in devhooks).
    pub fn select_messages(&mut self, a: usize, b: usize, cx: &mut Context<Self>) {
        let Some(last) = self.messages.borrow().len().checked_sub(1) else { return };
        self.sel.borrow_mut().set_selection(Some(Selection { anchor: select::pos(a.min(last), 0, 0), head: select::pos(b.min(last), usize::MAX, usize::MAX) }));
        cx.notify();
    }

    /// What the palette offers for this agent: its permission modes (id, name) and the one on,
    /// its session settings (model, effort…), and Claude's slash commands (name, about).
    pub fn palette_facts(&self) -> PaletteFacts {
        let me = self.mine(&self.agents);
        let modes = me.as_ref().and_then(|m| m["modes"].as_array().cloned()).unwrap_or_default().iter().filter_map(|m| {
            let id = m.as_str().or(m["id"].as_str())?.to_owned();
            let name = m["name"].as_str().map_or_else(|| id.clone(), str::to_owned);
            Some((id, name))
        }).collect();
        let mode = me.as_ref().and_then(|m| m["mode"].as_str().map(str::to_owned)).unwrap_or_default();
        let options = me.as_ref().and_then(|m| m["options"].as_array().cloned()).unwrap_or_default().into_iter().filter(|o| o["id"] != "mode" && !Self::option_values(o).is_empty()).collect();
        let commands = self.mine(&self.inputs).and_then(|i| i["commands"].as_array().cloned()).unwrap_or_default().iter().filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["about"].as_str().unwrap_or_default().to_owned()))).collect();
        (modes, mode, options, commands)
    }

    /// A setting's values (value, name), for the palette.
    pub fn values_of(option: &Value) -> Vec<(String, String)> {
        Self::option_values(option)
    }

    /// `text` added to the message box after what is typed there (a draft is never lost),
    /// focused, the caret at its end.
    pub fn add_to_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.composer.as_ref().map(|c| c.read(cx).text().trim_end().to_owned()).unwrap_or_default();
        let text = if typed.is_empty() { text.to_owned() } else { format!("{typed}\n\n{text}") };
        self.put_in_composer(&text, window, cx);
    }

    /// `text` put in the message box (replacing what is there), focused, the caret at its end.
    pub fn put_in_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(composer) = &self.composer {
            composer.update(cx, |c, cx| c.set_text(text, cx));
            composer.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// This agent's item in `feed` (inputs or agents).
    fn mine(&self, feed: &Option<Feed>) -> Option<Value> {
        let id = self.agent?.to_string();
        feed.as_ref()?.items().iter().find(|i| i["id"].as_str() == Some(id.as_str())).cloned()
    }

    /// Esc: the agent's turn stopped (while one is under way).
    fn stop(&mut self, _: &Stop, _: &mut Window, cx: &mut Context<Self>) {
        match (self.agent, self.mine(&self.agents)) {
            (Some(agent), Some(me)) if me["busy"].as_bool().unwrap_or(false) => {
                conn::command("loom window", "stop", json!({ "agent": agent.to_string() }));
            }
            _ => cx.propagate(),
        }
    }

    /// Ctrl+Enter: what is typed goes too, and the queue goes into the running turn now.
    fn send_now(&mut self, _: &SendNow, _: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        if let Some(composer) = &self.composer {
            composer.update(cx, |c, cx| c.submit(cx));
        }
        conn::command("loom window", "send_now", json!({ "agent": agent.to_string() }));
    }

    /// Shift+Tab: the agent's next permission mode.
    fn next_mode(&mut self, _: &NextMode, window: &mut Window, cx: &mut Context<Self>) {
        // Only from the message box: elsewhere Shift+Tab goes back a field (a question's options).
        if !self.composer_focused(window, cx) {
            return cx.propagate();
        }
        let (Some(agent), Some(me)) = (self.agent, self.mine(&self.agents)) else { return cx.propagate() };
        // Bypass is never one key press away (its own pick in the mode menu).
        let modes: Vec<&str> = me["modes"].as_array().into_iter().flatten().filter_map(|m| m.as_str().or(m["id"].as_str())).filter(|m| *m != "bypassPermissions").collect();
        let now = me["mode"].as_str().unwrap_or_default();
        let at = modes.iter().position(|m| *m == now).map_or(0, |i| i + 1);
        if let Some(next) = modes.get(at % modes.len().max(1)) {
            conn::command("loom window", "set_mode", json!({ "agent": agent.to_string(), "mode": next }));
        }
    }

    /// Whether the composer has the keyboard focus.
    fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.as_ref().is_some_and(|c| c.read(cx).is_focused(window))
    }

    /// Whether the find box has the keyboard focus.
    fn finding_focused(&self, window: &Window, cx: &App) -> bool {
        self.finding.as_ref().is_some_and(|f| f.read(cx).is_focused(window))
    }

    /// Tab in an empty composer: the agent's suggested next message (otherwise Tab moves on).
    fn take_suggestion(&mut self, _: &TakeSuggestion, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer_focused(window, cx) {
            return cx.propagate();
        }
        let suggestion = self.mine(&self.inputs).and_then(|i| i["suggestion"].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        match (suggestion, &self.composer) {
            (Some(text), Some(composer)) if composer.read(cx).text().is_empty() => composer.update(cx, |c, cx| c.set_text(&text, cx)),
            _ => cx.propagate(),
        }
    }

    /// ↑ (`older`) or ↓ on the composer's edge: through the messages sent; past the newest,
    /// what was being typed.
    fn recall(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return cx.propagate() };
        let history: Vec<String> = self.sources.iter().filter(|s| s.kind == "user").map(|s| s.text.clone()).collect();
        if history.is_empty() {
            return;
        }
        let next = match (self.history_at, older) {
            (None, true) => {
                self.history_draft = composer.read(cx).text().to_string();
                Some(history.len() - 1)
            }
            (None, false) => return,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) if i + 1 < history.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        self.history_at = next;
        let text = next.map_or_else(|| self.history_draft.clone(), |i| history[i].clone());
        // Going back, the caret at the start (↑ again goes on back); forward, at the end.
        composer.update(cx, |c, cx| {
            c.set_text(&text, cx);
            if older {
                c.select(0..0, cx);
            }
        });
    }

    /// A session setting's values (`options`, flattened from groups): (value, name).
    fn option_values(option: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for entry in option["options"].as_array().into_iter().flatten() {
            if entry["options"].is_array() {
                out.extend(Self::option_values(entry));
            } else if let Some(value) = entry["value"].as_str() {
                out.push((value.to_owned(), entry["name"].as_str().unwrap_or(value).to_owned()));
            }
        }
        out
    }

    /// The menu of setting `option`'s values, at `at`; the one picked is set (`set_option`).
    fn open_option_menu(&mut self, option: Value, at: gpui::Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        let id = option["id"].as_str().unwrap_or_default().to_owned();
        let name = option["name"].as_str().unwrap_or(&id).to_owned();
        let menu = cx.new(|cx| {
            Self::option_values(&option).into_iter().fold(loom_ui::menu::Menu::new(name, window, cx), |menu, (value, label)| {
                let id = id.clone();
                menu.item(label, move |_, _| {
                    conn::command("loom window", "set_option", json!({ "agent": agent.to_string(), "option": id, "value": value }));
                })
            })
        });
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, |v, window, cx| {
            v.focus(window, cx);
        });
    }

    /// The key bound to `action` in the chat, as people read it (`fallback` before the chat is
    /// first drawn), so the line above the composer and Send's tip say the key that works.
    fn key_of(&self, action: &dyn gpui::Action, fallback: &str, window: &Window) -> String {
        loom_ui::kbd::binding_in(action, &self.focus_handle, window).unwrap_or_else(|| fallback.to_owned())
    }

    /// Above the composer: the messages queued for when the turn ends (× takes one back), the
    /// suggestion, and the mode chip.
    fn input_bar(&self, theme: &Theme, window: &Window) -> Option<impl IntoElement + use<>> {
        let agent = self.agent?;
        let input = self.mine(&self.inputs);
        let me = self.mine(&self.agents);
        let queued: Vec<String> = input.as_ref().and_then(|i| i["queued"].as_array().cloned()).unwrap_or_default().iter().map(|q| q.as_str().or(q["text"].as_str()).unwrap_or_default().to_owned()).collect();
        let busy = me.as_ref().is_some_and(|m| m["busy"].as_bool().unwrap_or(false));
        // The hint bar says the keys already: then only the state.
        let working = if loom_core::settings::get().hint_bar { "Working…".to_owned() } else { format!("Working · {} stops · {} sends now", self.key_of(&Stop, "Esc", window), self.key_of(&SendNow, "Ctrl+Enter", window)) };
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(6.)).child(
                div()
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .children(queued.into_iter().enumerate().map(|(i, text)| {
                        div()
                            .id(("queued", i))
                            .role(A11yRole::ListItem)
                            .aria_label(format!("Queued: {text}"))
                            .flex()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(theme.pane)
                            .child(div().text_color(theme.quiet).child("Queued"))
                            .child(div().flex_1().truncate().child(text))
                            .child(
                                div()
                                    .id(("unqueue", i))
                                    .role(A11yRole::Button)
                                    .aria_label("Take it back")
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .text_color(theme.quiet)
                                    .on_click(move |_, _, _| conn::command("loom window", "unqueue", json!({ "agent": agent.to_string(), "index": i })))
                                    .child("×"),
                            )
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .text_color(theme.quiet)
                            .when(busy, |d| d.child(working)),
                    ),
            ),
        )
    }

    /// The composer's own controls: the permission mode (a click: the
    /// next one), the session's settings (each a menu of its values), and Send.
    fn composer_controls(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let me = self.mine(&self.agents);
        let mode = me.as_ref().and_then(|m| m["mode"].as_str().map(str::to_owned));
        let busy = me.as_ref().is_some_and(|m| m["busy"].as_bool().unwrap_or(false));
        // Claude Code's fast mode is left out: a niche switch that read as noise in the row.
        let options: Vec<Value> = me.as_ref().and_then(|m| m["options"].as_array().cloned()).unwrap_or_default().into_iter().filter(|o| o["id"] != "mode" && !o["name"].as_str().unwrap_or_default().starts_with("Fast") && !Self::option_values(o).is_empty()).collect();
        let this = cx.entity().downgrade();
        // Each control shows its value only (its name in its tooltip and spoken label); the
        // permission mode a shield before it. One row, however narrow the chat.
        let pill = |id: gpui::ElementId, name: String, value: String, strong: bool| {
            loom_ui::focus::ring(div(), theme)
                .id(id)
                .role(A11yRole::Button)
                .map(|d| crate::tips::tip_label(d, format!("{name}: {value}"), None))
                .tab_index(0)
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .text_size(px(13.))
                .cursor_pointer()
                .when(strong, |d| d.bg(theme.accent.opacity(0.16)).child(crate::icons::icon(crate::icons::SHIELD, theme.accent, 14.)))
                .hover(|d| d.bg(theme.fg.opacity(0.08)))
                .child(div().min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).text_color(if strong { theme.accent } else { theme.fg }).child(value))
                .child(crate::icons::icon(crate::icons::CHEVRON_DOWN, theme.quiet, 12.))
        };
        let send_this = this.clone();
        let send_focus = self.send_focus.clone();
        let stop_key = self.key_of(&Stop, "Esc", window);
        let empty = self.composer.as_ref().is_none_or(|i| i.read(cx).text().is_empty());
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .pb(px(8.))
            .child(div().flex_1().min_w_0().flex().items_center().gap(px(4.)).overflow_hidden().children(mode.map(|mode| {
                let this = this.clone();
                let mut letters = mode.chars();
                let shown = letters.next().map(|c| c.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default();
                pill("mode".into(), "Permissions".into(), shown, true).on_click(move |_, window, cx| {
                    this.update(cx, |c, cx| c.next_mode(&NextMode, window, cx)).ok();
                })
            }))
            .children(options.into_iter().enumerate().map(|(i, option)| {
                let current = option["currentValue"].as_str().unwrap_or_default().to_owned();
                let shown = Self::option_values(&option).into_iter().find(|(v, _)| *v == current).map_or(current, |(_, n)| n);
                // "Default (recommended)" reads long in a row of controls: its first word.
                let shown = shown.split(" (").next().unwrap_or_default().to_owned();
                let name = option["name"].as_str().unwrap_or_default().trim_end_matches(" mode").to_owned();
                let this = this.clone();
                // Where it is drawn, for its menu to drop from it (above, with no room below).
                let placed = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
                let at = placed.clone();
                pill(("option", i).into(), name, shown, false)
                    .on_click(move |_, window, cx| {
                        let option = option.clone();
                        this.update(cx, |c, cx| c.open_option_menu(option, at.get(), window, cx)).ok();
                    })
                    .child(gpui::canvas(move |b, _, _| placed.set(b), |_, _, _, _| {}).absolute().inset_0())
            })))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id("send")
                    .role(A11yRole::Button)
                    .tab_index(0)
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(if busy || empty { theme.fg.opacity(0.08) } else { theme.accent })
                    .when(!empty || busy, |d| d.cursor_pointer())
                    .when(empty && !busy, |d| d.aria_description("nothing to send yet"))
                    .when(!empty && !busy, |d| d.hover(|d| d.bg(theme.accent.opacity(0.85))).active(|d| d.bg(theme.accent.opacity(0.7))))
                    .when(busy, |d| d.hover(|d| d.bg(theme.fg.opacity(0.14))).active(|d| d.bg(theme.fg.opacity(0.2))))
                    .map(|d| if busy { crate::tips::tip_focus_label(d, &send_focus, "Stop the turn", Some(&stop_key)) } else { crate::tips::tip_focus_label(d, &send_focus, "Send", Some("Enter")) })
                    .on_click(move |_, window, cx| {
                        send_this
                            .update(cx, |c, cx| {
                                if busy {
                                    c.stop(&Stop, window, cx)
                                } else if let Some(composer) = c.composer.clone() {
                                    composer.update(cx, |input, cx| input.submit(cx));
                                }
                            })
                            .ok();
                    })
                    .child(if busy {
                        loom_ui::motion::breathing(crate::icons::MARK_SQUARE, theme.fg, 10., cx.reduce_motion()).into_any_element()
                    } else {
                        crate::icons::icon(crate::icons::UP, if empty { theme.quiet } else { theme.on_accent }, 16.).into_any_element()
                    }),
            )
    }

    /// The agent's context, as a chip: used of its size and how full, warning from 80 % (or
    /// near where it compacts); what fills it, its cost and the account's limits in its tip.
    /// The chat's header: project / where it works › title, and its
    /// context and cost on the right.
    fn header(&self, theme: &Theme, reduce: bool) -> Option<impl IntoElement + use<>> {
        let me = self.mine(&self.agents)?;
        let (project, place, title) = (me["project"].as_str().unwrap_or_default().to_owned(), me["place"].as_str().unwrap_or_default().to_owned(), me["title"].as_str().unwrap_or_default().to_owned());
        let crumb = if place.is_empty() { project } else { format!("{project} / {place}") };
        let working = matches!(me["status"].as_str().unwrap_or_default(), "working" | "starting");
        let colour = match me["status"].as_str().unwrap_or_default() {
            "working" | "starting" => theme.accent,
            "asking" | "blocked" => theme.wait,
            "failed" => theme.err,
            "suspended" => theme.fg.opacity(0.35),
            _ => theme.ok,
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(20.))
                // The file reader's header beside it (files.rs) is 40 px over its line: so is this.
                .h(px(41.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(theme.line)
                .child(div().min_w_0().max_w(relative(0.4)).truncate().text_size(px(13.)).text_color(theme.quiet).child(crumb))
                .child(div().text_size(px(13.)).text_color(theme.quiet).child("›"))
                .child({
                    if working {
                        loom_ui::motion::breathing(crate::icons::MARK_DOT, colour, 7., reduce).into_any_element()
                    } else {
                        div().size(px(7.)).flex_shrink_0().rounded_full().bg(colour).into_any_element()
                    }
                })
                .child(div().flex_1().min_w_0().truncate().text_size(px(15.)).font_weight(gpui::FontWeight::MEDIUM).child(title))
                .children(self.usage_chip(theme).map(|c| div().text_size(px(13.)).child(c))),
        )
    }

    fn usage_chip(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let me = self.mine(&self.usage)?;
        let (used, size) = (me["used"].as_u64()?, me["size"].as_u64().filter(|s| *s > 0)?);
        let pct = used * 100 / size;
        let near = me["compacts_at"].as_u64().is_some_and(|at| used * 10 >= at * 9);
        let k = |n: u64| match n {
            n if n >= 1_000_000 && n % 1_000_000 == 0 => format!("{}M", n / 1_000_000),
            n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
            n if n >= 10_000 => format!("{}k", n / 1000),
            n => format!("{:.1}k", n as f64 / 1000.0),
        };
        let mut tip = vec![format!("Context: {} of {} tokens ({pct} %)", k(used), k(size))];
        for part in me["parts"].as_array().into_iter().flatten() {
            let tokens = part["tokens"].as_u64().unwrap_or(0);
            tip.push(format!("  {}: {} ({} %)", part["name"].as_str().unwrap_or_default(), k(tokens), tokens * 100 / used.max(1)));
        }
        if let Some(at) = me["compacts_at"].as_u64() {
            tip.push(format!("Compacts at {}", k(at)));
        }
        if let Some(amount) = me["cost"]["amount"].as_f64() {
            tip.push(format!("Cost: {amount:.2} {}", me["cost"]["currency"].as_str().unwrap_or("USD")));
        }
        let account = self.usage.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "account").cloned());
        for w in account.as_ref().and_then(|a| a["windows"].as_array().cloned()).unwrap_or_default() {
            let used = w["utilization"].as_f64().map(|u| if u <= 1.0 { u * 100.0 } else { u }).unwrap_or(0.0);
            tip.push(format!("Plan, {}: {used:.0} %", w["kind"].as_str().unwrap_or_default().replace('_', " ")));
        }
        let tip = tip.join("\n");
        let warn = pct >= 80 || near;
        Some(
            div()
                .id("usage")
                .role(A11yRole::Status)
                .map(|d| crate::tips::tip_label(d, tip, None))
                .px(px(8.))
                .rounded(px(10.))
                .bg(theme.fg.opacity(0.06))
                .text_color(if warn { theme.wait } else { theme.quiet })
                .child(format!("{} / {} · {pct} %", k(used), k(size))),
        )
    }

    /// The first list row of message `msg`, brought into view.
    fn reveal(&self, msg: usize) {
        if let Some(&row) = self.index.borrow().first.get(msg) {
            self.list.scroll_to_reveal_item(row);
        }
    }

    /// The message at the top of the view.
    fn message_in_view(&self) -> usize {
        let row = self.list.logical_scroll_top().item_ix;
        let index = self.index.borrow();
        index.rows.get(row.min(index.len().saturating_sub(1))).map_or(0, |(msg, _)| *msg)
    }

    /// The nearest message before (`down` false) or after the one in view that `wanted` picks.
    fn jump(&mut self, down: bool, wanted: impl Fn(&Message) -> bool, cx: &mut Context<Self>) {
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
    fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let step = self.list.viewport_bounds().size.height * 0.85;
        // From a bottom-aligned list's "at the end" anchor, scroll_by doesn't move: go by the
        // scrollbar's offset instead.
        let above = -self.list.scroll_px_offset_for_scrollbar().y;
        let to = if down { above + step } else { (above - step).max(px(0.)) };
        self.list.set_offset_from_scrollbar(point(px(0.), -to));
        cx.notify();
    }

    /// Ctrl+F: the find box (focused), or the next match when it is open.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.finding {
            Some(input) => input.clone(),
            None => {
                let input = crate::field::new("Find in the conversation", "Find… (Enter: next, Shift+Enter: previous, Esc: close)", cx);
                cx.observe(&input, |chat, input, cx| {
                    let query = input.read(cx).text().to_string();
                    // Only a new query searches again (the box notifies on caret moves too).
                    if query != chat.found_query {
                        chat.found_query = query;
                        chat.search(true, cx);
                    }
                })
                .detach();
                self.finding = Some(input.clone());
                input
            }
        };
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        cx.notify();
    }

    /// The matches of the query found again; `restart`: the one nearest the end shown (where
    /// the conversation is read from), else the current one kept where it can be.
    fn search(&mut self, restart: bool, cx: &mut Context<Self>) {
        let found = {
            let messages = self.messages.borrow();
            find::matches(messages.len(), |m| render::segment_texts(&messages[m]), &self.found_query)
        };
        self.found = found;
        self.found_at = if restart { self.found.len().saturating_sub(1) } else { self.found_at.min(self.found.len().saturating_sub(1)) };
        self.show_found(cx);
    }

    fn find_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.found.is_empty() {
            return;
        }
        self.found_at = (self.found_at as isize + by).rem_euclid(self.found.len() as isize) as usize;
        self.show_found(cx);
    }

    /// The current match selected (Ctrl+C copies it) and brought into view.
    fn show_found(&mut self, cx: &mut Context<Self>) {
        let found = self.found.get(self.found_at).copied();
        self.sel.borrow_mut().set_selection(found);
        if let Some(found) = found {
            self.reveal(found.anchor.seg.0);
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = None;
        self.found.clear();
        self.found_query.clear();
        if let Some(composer) = &self.composer {
            let focus = composer.read(cx).focus_handle(cx);
            focus.focus(window, cx);
        }
        cx.notify();
    }

    /// What the composer's word at the caret could become: `/` at the start, the agent's
    /// commands; after `@`, the project's files (asked of loomd), or its board's cards, the
    /// notes or other agents' todos (`@card`, `@note`, `@todo`).
    fn complete(&mut self, composer: &Entity<Input>, cx: &mut Context<Self>) {
        let (text, caret) = {
            let c = composer.read(cx);
            (c.text().to_string(), c.selection().end.min(c.text().len()))
        };
        if (text.as_str(), caret) == (self.completed_at.0.as_str(), self.completed_at.1) {
            return;
        }
        self.completed_at = (text.clone(), caret);
        let before = &text[..caret];
        let word_start = before.rfind(char::is_whitespace).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
        let word = &before[word_start..];
        if word_start == 0 && word.starts_with('/') && !word.is_empty() {
            let commands: Vec<(String, String)> = self
                .mine(&self.inputs)
                .and_then(|i| i["commands"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|c| Some((format!("/{}", c["name"].as_str()?), c["about"].as_str().unwrap_or_default().to_owned())))
                .filter(|(name, _)| name.starts_with(word))
                .take(8)
                .collect();
            return self.offer(word_start..caret, commands, cx);
        }
        if let Some(query) = word.strip_prefix('@') {
            let Some(me) = self.mine(&self.agents) else { return };
            let project = me["project_id"].as_str().unwrap_or_default().to_owned();
            let (range, word) = (word_start..caret, word.to_owned());
            let (done, answer) = async_channel::bounded::<Vec<(String, String)>>(1);
            match mention_kind(query) {
                Some(("card", filter)) => {
                    let filter = filter.to_owned();
                    conn::command_then("loom window", "board", json!({ "project": project }), move |result| {
                        let _ = done.try_send(result.map(|board| card_mentions(&board, &filter)).unwrap_or_default());
                    });
                }
                Some(("note", filter)) => {
                    // Only with Notes on (and a vault): the vault walked off the UI thread.
                    let Some(vault) = loom_core::vault::current() else { return };
                    let filter = filter.to_owned();
                    cx.background_spawn(async move {
                        let _ = done.try_send(note_mentions(&loom_core::vault::all_notes(&vault), &filter));
                    })
                    .detach();
                }
                Some((_, filter)) => {
                    let agents = self.agents.as_ref().map(|f| f.items().clone()).unwrap_or_default();
                    let _ = done.try_send(todo_mentions(&agents, &me, filter));
                }
                None => {
                    let query = query.to_owned();
                    conn::command_then("loom window", "files_find", json!({ "project": project, "query": query, "limit": 8 }), move |result| {
                        let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f.as_str().map(|f| (format!("@{f}"), String::new()))).collect();
                        let _ = done.try_send(files);
                    });
                }
            }
            let this = cx.entity().downgrade();
            self.completing = Some(cx.spawn(async move |_, cx| {
                if let Ok(items) = answer.recv().await {
                    this.update(cx, |chat, cx| {
                        // Still the word it was asked for (an answer can come after more typing).
                        let still = chat.composer.as_ref().is_some_and(|c| c.read(cx).text().get(range.clone()) == Some(word.as_str()));
                        if still {
                            chat.offer(range, items, cx);
                        }
                    })
                    .ok();
                }
            }));
            return;
        }
        if self.completion.take().is_some() {
            cx.notify();
        }
    }

    fn offer(&mut self, range: std::ops::Range<usize>, items: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.completion = (!items.is_empty()).then_some(Completion { range, items, chosen: 0 });
        cx.notify();
    }

    fn complete_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(c) = self.completion.as_mut() {
            c.chosen = (c.chosen as isize + by).rem_euclid(c.items.len() as isize) as usize;
            cx.notify();
        }
    }

    /// The chosen completion replaces the word (a space after it).
    fn complete_take(&mut self, cx: &mut Context<Self>) {
        let (Some(c), Some(composer)) = (self.completion.take(), self.composer.clone()) else { return };
        let Some((text, _)) = c.items.get(c.chosen) else { return };
        let with_space = format!("{text} ");
        composer.update(cx, |input, cx| input.replace_range(c.range.clone(), &with_space, cx));
        cx.notify();
    }

    /// Files dropped on the conversation: pictures go with the next message (Claude sees
    /// them), anything else is mentioned in the composer (`@path`).
    pub fn dropped(&mut self, paths: &[std::path::PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        let (pictures, others): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(|p| crate::files::picture_format(p).is_some());
        let mentions: String = others.iter().map(|p| format!("@{} ", p.display())).collect();
        composer.update(cx, |input, cx| {
            let at = input.selection();
            input.replace_range(at, &mentions, cx);
        });
        composer.read(cx).focus_handle(cx).focus(window, cx);
        if pictures.is_empty() {
            return;
        }
        // Read off the window's thread: a photo can be megabytes. Over 20 MB (or unreadable),
        // one is left out and said so.
        const MAX: u64 = 20 << 20;
        let read = cx.background_executor().spawn(async move {
            let (mut taken, mut left) = (Vec::new(), Vec::new());
            for p in pictures {
                let small = std::fs::metadata(&p).is_ok_and(|m| m.len() <= MAX);
                match (small, crate::files::picture_format(&p), std::fs::read(&p).ok().filter(|_| small)) {
                    (true, Some(format), Some(bytes)) => taken.push(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))),
                    _ => left.push(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                }
            }
            (taken, left)
        });
        cx.spawn(async move |this, cx| {
            let (taken, left) = read.await;
            if !left.is_empty() {
                conn::tell_error(&format!("Not attached (over 20 MB or unreadable): {}", left.join(", ")));
            }
            this.update(cx, |c, cx| {
                c.images.extend(taken);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The user's last message's entry, if the conversation has one.
    pub fn last_user_entry(&self) -> Option<String> {
        self.sources.iter().rev().find(|s| s.kind == "user").map(|s| s.id.clone())
    }

    /// The conversation as markdown (see `model::markdown`).
    pub fn markdown(&self) -> String {
        model::markdown(&self.sources)
    }

    /// Files copied in a file manager and pasted (their paths or file:// links, one a line):
    /// taken as if dropped (pictures attached, the rest mentioned); else the paste goes on.
    fn paste_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        if let Some(paths) = pasted_files(&text) {
            cx.stop_propagation();
            self.dropped(&paths, window, cx);
        }
    }

    /// The pictures to send, in the composer: a square of each, cropped to fill it, and a
    /// button taking it out.
    fn pictures(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        const SIDE: f32 = 64.;
        (!self.images.is_empty()).then(|| {
            div().flex().flex_wrap().gap(px(8.)).px(px(12.)).pt(px(10.)).children(self.images.iter().enumerate().map(|(i, image)| {
                div()
                    .relative()
                    .size(px(SIDE))
                    .flex_shrink_0()
                    .child(render::picture_square(gpui::img(image.clone()).id(("picture", i)).aria_label(format!("Picture {} to send", i + 1)), SIDE, theme.fg.opacity(0.18)))
                    .child(
                        div()
                            .id(("drop-picture", i))
                            .role(A11yRole::Button)
                            .aria_label(format!("Take out picture {}", i + 1))
                            .tab_index(0)
                            .absolute()
                            .top(px(-6.))
                            .right(px(-6.))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.line)
                            .bg(theme.pane)
                            .text_size(px(12.))
                            .text_color(theme.fg)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bubble))
                            .child("×")
                            .on_click(cx.listener(move |c, _, _, cx| {
                                if i < c.images.len() {
                                    c.images.remove(i);
                                }
                                cx.notify();
                            })),
                    )
            }))
        })
    }

    /// The completion list above the composer.
    fn completion_list(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let c = self.completion.as_ref()?;
        Some(
            div().w_full().child(
                div()
                    .id("completion")
                    .role(A11yRole::ListBox)
                    .aria_label("Completions")
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .p(px(4.))
                    .mb(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .children(c.items.iter().enumerate().map(|(i, (text, about))| {
                        div()
                            .id(("completion-item", i))
                            .role(A11yRole::ListBoxOption)
                            .aria_label(if about.is_empty() { text.clone() } else { format!("{text}: {about}") })
                            .aria_selected(i == c.chosen)
                            .flex()
                            .gap(px(10.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .when(i == c.chosen, |d| d.bg(theme.bubble))
                            .child(div().font(fonts::font(fonts::MONO, gpui::FontWeight::NORMAL)).child(text.clone()))
                            .child(div().flex_1().truncate().text_color(theme.quiet).child(about.clone()))
                    })),
            ),
        )
    }

    /// The plan card above the composer, while the plan has steps left.
    fn plan_card(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let plan = self.plan.as_ref()?;
        let steps: Vec<(String, String)> = plan.items().iter().map(|s| (s["content"].as_str().unwrap_or_default().to_owned(), s["status"].as_str().unwrap_or_default().to_owned())).collect();
        if steps.is_empty() || steps.iter().all(|(_, status)| status == "completed") {
            return None;
        }
        let done = steps.iter().filter(|(_, s)| s == "completed").count();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(8.)).child(
                div()
                    .id("plan")
                    .role(A11yRole::List)
                    .aria_label(format!("Plan, {done} of {} done", steps.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .child(div().text_color(theme.quiet).child(format!("Plan · {done}/{}", steps.len())))
                    .children(steps.into_iter().enumerate().map(|(i, (step, status))| {
                        let (mark, color) = match status.as_str() {
                            "completed" => ("☑", theme.quiet),
                            "in_progress" => ("◐", theme.accent),
                            _ => ("☐", theme.fg),
                        };
                        div().id(("step", i)).role(A11yRole::ListItem).aria_label(format!("{step}, {status}")).flex().gap(px(8.)).text_color(color).child(mark).child(step)
                    })),
            ),
        )
    }

    /// Gives the chat the keyboard focus: its composer's, or its own (a fixed one has none).
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match &self.composer {
            Some(composer) => composer.read(cx).focus_handle(cx).focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// On screen or not: a hidden chat takes replies whole instead of pacing them in.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// The focused pane of split view, or not.
    pub fn set_marked(&mut self, marked: bool, cx: &mut Context<Self>) {
        if self.marked != marked {
            self.marked = marked;
            cx.notify();
        }
    }

    pub fn is_marked(&self) -> bool {
        self.marked
    }

    /// Whether the keyboard focus is in the chat (its composer, a form's box, itself).
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    /// The list, to scroll it from outside (debug: the scroll test).
    pub fn list(&self) -> ListState {
        self.list.clone()
    }


}

/// The chat's mouse handling for selection, registered each frame while painting (window-level
/// listeners, so a drag keeps going outside the list and the window).
fn selection_listeners(list: ListState, sel: SharedSel, drag: Rc<RefCell<Autoscroll>>, chat: gpui::WeakEntity<Chat>, over: gpui::Hitbox, window: &mut Window) {
    {
        let (sel, over, drag) = (sel.clone(), over.clone(), drag.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _cx| {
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
                    window.refresh();
                }
                return;
            }
            shared.press_at(e.position, e.click_count, e.modifiers.shift);
            drop(shared);
            window.refresh();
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
            drag_to(&list, &sel, e.position, window);
            let (list, sel, chat) = (list.clone(), sel.clone(), chat.clone());
            let view = list.viewport_bounds();
            drag.borrow_mut().update(e.position, view, window, cx, move |delta, at, window, cx| autoscroll(&list, &sel, &chat, delta, at, window, cx));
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
fn offer_primary(chat: &gpui::WeakEntity<Chat>, cx: &mut App) {
    chat.update(cx, |c, cx| {
        if let Some(text) = c.selected_text() {
            cx.write_to_primary(gpui::ClipboardItem::new_string(text));
        }
    })
    .ok();
}

/// Whether the reader has scrolled up from the latest messages (gpui-kit's
/// `MessageScrollerState::is_scrolled_up`).
fn scrolled_up(list: &ListState) -> bool {
    list.max_offset_for_scrollbar().y > px(0.) && !list.is_following_tail() && !list.is_scrolled_to_end().unwrap_or(false)
}

/// Moves the selection's head to the text under `p`, held inside the list's viewport.
fn drag_to(list: &ListState, sel: &SharedSel, p: Point<Pixels>, window: &mut Window) {
    let view = list.viewport_bounds();
    let p = point(p.x, p.y.clamp(view.top(), view.bottom() - px(1.)));
    if sel.borrow_mut().drag_at(p) {
        window.refresh();
    }
}

/// One tick of a drag's autoscroll: the list scrolled by `delta`, the selection's head to `at`.
/// False (no more ticks) when the drag ended, the chat is hidden or gone (its listeners would
/// never see the release), or the list has reached that edge.
/// shortcut: untested (needs a Chat in a test window); add a gpui test if these rules grow.
fn autoscroll(list: &ListState, sel: &SharedSel, chat: &gpui::WeakEntity<Chat>, delta: Pixels, at: Point<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    let shown = chat.upgrade().is_some_and(|c| c.read(cx).visible);
    let top = list.logical_scroll_top();
    let can_move = if delta > px(0.) { list.is_scrolled_to_end() != Some(true) } else { top.item_ix > 0 || top.offset_in_item > px(0.) };
    if !shown || !sel.borrow().is_dragging() || !can_move {
        return false;
    }
    list.scroll_by(delta);
    drag_to(list, sel, at, window);
    window.refresh();
    true
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        render::set_theme(theme);
        let scale = cx.try_global::<crate::agents::TextScale>().map_or(1.0, |s| s.0);
        if scale != self.scale {
            // Rows measured at the old size: measured again.
            self.scale = scale;
            self.list.remeasure();
        }
        render::set_scale(scale);
        // Segments re-register as they paint this frame.
        self.sel.borrow_mut().begin_frame();
        let listeners = (self.list.clone(), self.sel.clone(), self.drag.clone(), cx.entity().downgrade());
        let (messages, index, shared) = (self.messages.clone(), self.index.clone(), self.sel.clone());
        let chat = cx.entity().downgrade();
        let act: render::Do = Rc::new(move |act, window, cx| {
            chat.update(cx, |chat, cx| match act {
                render::Act::Menu(n, at) => chat.message_menu(n, at, window, cx),
                act => chat.act(act, cx),
            })
            .ok();
        });
        let forms = self.forms.clone();
        let diagrams = self.diagrams.clone();
        let pictures = self.pictures.clone();
        let form_boxes = self.form_boxes.clone();
        let toggled = self.toggled.clone();
        let editable = self.agent.is_some();
        let fresh = self.fresh.clone();
        let chat_id = cx.entity_id();
        // The rail down the left: from the user's first message to the end.
        let first_turn = self.messages.borrow().iter().position(|m| m.role == model::Role::User);
        let working = self.mine(&self.agents).is_some_and(|me| matches!(me["status"].as_str(), Some("working" | "starting")));
        // A call under way (among the last messages): drawn again in a second, for its time.
        let calling = working && self.messages.borrow().iter().rev().take(4).any(|m| m.tools.iter().any(|t| model::running(&t.status)));
        if calling && !self.ticking {
            self.ticking = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                this.update(cx, |c, cx| {
                    c.ticking = false;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let reduce = cx.reduce_motion();
        let rows = list(self.list.clone(), move |ix, _window, _cx| {
            render::drawing(chat_id);
            let index = index.borrow();
            let (msg, part) = &index.rows[ix];
            let mine = index.rows_of(*msg);
            let mut segs = Segs { msg: *msg, next: 0, shared: shared.clone() };
            let messages = messages.borrow();
            let last = ix + 1 == index.len();
            let message_end = ix + 1 == mine.end;
            let (role, level, label) = render::row_a11y(&messages[*msg], part, ix == mine.start);
            let on_menu = act.clone();
            let msg_ix = *msg;
            // Came a moment ago: it fades in (only then; a scroll back later draws it plain).
            let new = fresh.borrow().get(&msg_ix).is_some_and(|at| at.elapsed().as_millis() < 400);
            let below = if last {
                CHAT_PADDING[2]
            } else if message_end {
                MESSAGE_GAP
            } else {
                0.0
            };
            let rail = first_turn.filter(|&f| msg_ix >= f).map(|f| {
                let m = &messages[msg_ix];
                let mark = if ix != mine.start {
                    None
                } else if m.role == model::Role::User {
                    Some(Mark::Turn)
                } else if m.question.is_some() {
                    Some(Mark::Wait)
                } else if needs_attention(m) {
                    Some(Mark::Failed)
                } else {
                    None
                };
                rail(ix, msg_ix, mark, msg_ix == f && ix == mine.start, last.then_some(working), below, &label, reduce, &act)
            });
            let row = div()
                .id(ix)
                .group("chat-row")
                .on_mouse_down(gpui::MouseButton::Right, move |e: &gpui::MouseDownEvent, window, cx| on_menu(render::Act::Menu(msg_ix, e.position), window, cx))
                .when_some(role, |d, role| d.role(role).aria_label(label))
                .when_some(level, |d, level| d.aria_level(level))
                .w_full()
                .flex()
                .justify_center()
                .px(px(CHAT_PADDING[1]))
                .when(ix == 0, |d| d.pt(px(CHAT_PADDING[0])))
                .pb(px(below))
                .child(
                    div()
                        .relative()
                        .children(rail)
                        .w_full()
                        .max_w(px(COLUMN_MAX))
                        .child(render::row_body(&messages[*msg], part, ix == mine.start, message_end, &mut segs, &render::Ctx { act: &act, forms: &forms, diagrams: &diagrams, pictures: &pictures, form_boxes: &form_boxes, msg: *msg, toggled: &toggled }))
                        // A finished reply: its text copied whole (as markdown).
                        .when(message_end && messages[*msg].role == model::Role::Agent && !messages[*msg].streaming, |d| d.child(render::copy_button(*msg, &act)))
                        // One of the user's messages, of an agent (not a read-only one): edit from there.
                        .when(message_end && messages[*msg].role == model::Role::User && editable, |d| d.child(render::rewind_button(*msg, &act))),
                );
            // Only the user's own new message fades in (a reply's rows arrive streaming: fading
            // whole row trees costs every frame and says nothing).
            if new && messages[*msg].role == model::Role::User { loom_ui::motion::fade_in(row, ("msg-in", ix), 200).into_any_element() } else { row.into_any_element() }
        })
        .flex_1();
        div()
            .id("conversation")
            // A document: the rows' text runs read as its text (AccessKit gives text to a
            // document, a label or a text field only, not to a paragraph).
            .role(A11yRole::Document)
            .aria_label("Conversation")
            .key_context("Chat")
            .track_focus(&self.focus_handle)
            // (in the capture phase: a button pressed stops it going further)
            .capture_any_mouse_down(cx.listener(|_, _, _, cx| cx.emit(Pressed)))
            .on_drop(cx.listener(|c, paths: &gpui::ExternalPaths, window, cx| c.dropped(paths.paths(), window, cx)))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(|c, _: &libnevis::input::InputCopy, w, cx| c.copy(&CopySelection, w, cx)))
            .on_action(cx.listener(|c, _: &Allow, _, _| c.allow(true)))
            .on_action(cx.listener(|c, _: &Deny, _, _| c.allow(false)))
            .on_action(cx.listener(|c, _: &SendForm, _, _| {
                if let Some(q) = c.waiting() {
                    c.send_form(&q.entry, false);
                }
            }))
            .on_action(cx.listener(|c, Pick(n): &Pick, window, cx| {
                // Digits pick only while the composer is empty, and never from the find box
                // (a digit searched for must not answer a question); otherwise they are typed.
                let empty = c.composer.as_ref().is_none_or(|i| i.read(cx).text().is_empty());
                // (nor from a form's answer box: typed there)
                let in_box = c.form_boxes.borrow().values().any(|b| b.read(cx).is_focused(window));
                if in_box || c.finding_focused(window, cx) || !(empty && c.pick(*n, cx)) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|c, AltPick(n): &AltPick, window, cx| {
                // Alt+n answers option n of a waiting question; with none, it goes on (the
                // window's tools, Alt+1 to 4).
                if c.finding_focused(window, cx) || !c.pick(*n, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(Self::send_now))
            .on_action(cx.listener(Self::next_mode))
            .on_action(cx.listener(Self::take_suggestion))
            .on_action(cx.listener(|c, _: &Top, _, cx| {
                c.list.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.) });
                cx.notify();
            }))
            .on_action(cx.listener(|c, _: &End, _, cx| {
                c.list.scroll_to_end();
                cx.notify();
            }))
            .on_action(cx.listener(|c, _: &PageUp, _, cx| c.page(false, cx)))
            .on_action(cx.listener(|c, _: &PageDown, _, cx| c.page(true, cx)))
            .on_action(cx.listener(|c, _: &PreviousMine, _, cx| c.jump(false, |m| m.role == model::Role::User, cx)))
            .on_action(cx.listener(|c, _: &NextMine, _, cx| c.jump(true, |m| m.role == model::Role::User, cx)))
            .on_action(cx.listener(|c, _: &NextAttention, _, cx| c.jump(true, needs_attention, cx)))
            .on_action(cx.listener(|c, _: &PreviousAttention, _, cx| c.jump(false, needs_attention, cx)))
            .on_action(cx.listener(|c, _: &BackToInput, window, cx| {
                if let Some(composer) = &c.composer {
                    let focus = composer.read(cx).focus_handle(cx);
                    focus.focus(window, cx);
                }
            }))
            .on_action(cx.listener(|c, _: &Find, window, cx| c.open_find(window, cx)))
            .on_action(cx.listener(|c, _: &CompleteUp, _, cx| c.complete_step(-1, cx)))
            .on_action(cx.listener(|c, _: &CompleteDown, _, cx| c.complete_step(1, cx)))
            .on_action(cx.listener(|c, _: &CompleteTake, _, cx| c.complete_take(cx)))
            .on_action(cx.listener(|c, _: &CompleteClose, _, cx| {
                c.completion = None;
                cx.notify();
            }))
            .capture_action(cx.listener(|c, _: &libnevis::input::InputPaste, window, cx| if c.composer_focused(window, cx) { c.paste_files(window, cx) }))
            .on_action(cx.listener(|c, _: &FindNext, _, cx| c.find_step(1, cx)))
            .on_action(cx.listener(|c, _: &FindPrevious, _, cx| c.find_step(-1, cx)))
            .on_action(cx.listener(|c, _: &CloseFind, window, cx| c.close_find(window, cx)))
            .on_action(cx.listener(|c, _: &Older, window, cx| if c.composer_focused(window, cx) { c.recall(true, cx) } else { cx.propagate() }))
            .on_action(cx.listener(|c, _: &Newer, window, cx| if c.composer_focused(window, cx) { c.recall(false, cx) } else { cx.propagate() }))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font(fonts::font(fonts::SANS, gpui::FontWeight::NORMAL))
            .text_size(px(render::font_px()))
            .line_height(relative(LINE_HEIGHT))
            .text_color(theme.fg)
            .children(self.header(&theme, cx.reduce_motion()))
            .children(self.finding.clone().map(|input| {
                let count = if self.found.is_empty() { "No matches".to_owned() } else { format!("{} of {}", self.found_at + 1, self.found.len()) };
                div()
                    .key_context("Find")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(CHAT_PADDING[1]))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(div().flex_1().child(input))
                    .child(div().id("find-count").role(A11yRole::Status).aria_label(count.clone()).text_size(px(12.)).text_color(theme.quiet).child(count))
            }))
            .child({
                // A new conversation: what the composer takes, and the keys around it, where
                // the messages will be.
                let empty = self.sources.is_empty() && self.agent.is_some();
                let hint = |keys: &'static str, what: &'static str| div().flex().gap(px(10.)).child(div().w(px(150.)).flex().justify_end().font(fonts::font(fonts::MONO, gpui::FontWeight::NORMAL)).text_color(theme.fg.opacity(0.8)).child(keys)).child(div().text_color(theme.quiet).child(what));
                let jump = scrolled_up(&self.list).then(|| {
                    loom_ui::motion::enter(
                        loom_ui::focus::ring(div(), &theme)
                            .id("jump-latest")
                            .role(A11yRole::Button)
                            .aria_label("Jump to the latest message")
                            .tab_index(0)
                            .map(|d| crate::tips::tip_focus(d, &self.jump_focus, "To the latest", Some("Ctrl+End")))
                            .absolute()
                            .bottom(px(12.))
                            .right(px(20.))
                            .size(px(32.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.pane)
                            .shadow_md()
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.bubble))
                            .on_click(cx.listener(|c, _, _, cx| {
                                c.list.scroll_to_end();
                                cx.notify();
                            }))
                            .child(crate::icons::icon(crate::icons::CHEVRON_DOWN, theme.fg, 16.)),
                        "jump-in",
                        160,
                        6.,
                    )
                });
                let place = self.mine(&self.agents).map(|me| (me["project"].as_str().unwrap_or_default().to_owned(), me["place"].as_str().unwrap_or_default().to_owned())).filter(|(p, _)| !p.is_empty());
                div().relative().flex_1().min_h_0().flex().flex_col().child(rows).child(libnevis::scrollbar::vertical("chat-bar", &self.list).color(theme.fg)).children(jump).when(empty, |d| {
                    d.child(
                        div().absolute().inset_0().flex().items_center().justify_center().child(
                            loom_ui::motion::enter(
                                div()
                                    .id("empty-chat")
                                    .role(A11yRole::Note)
                                    .aria_label("A new conversation: @ mentions a file (@card, @note and @todo the rest), / runs a command, ! runs a shell line in the tray")
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    // Where you are, said first: the project and where in it.
                                    .children(place.clone().map(|(project, place)| {
                                        div()
                                            .mb(px(14.))
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap(px(2.))
                                            .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::MEDIUM).text_color(theme.fg).child(project))
                                            .children((!place.is_empty()).then(|| div().text_color(theme.quiet).child(place)))
                                    }))
                                    .child(hint("@ file", "mention a file"))
                                    .child(hint("@card @note @todo", "mention a card, a note, a todo"))
                                    .child(hint("/ command", "Claude's commands"))
                                    .child(hint("! line", "run it in the tray"))
                                    .child(div().h(px(8.)))
                                    .child(hint("Ctrl+J", "run a command"))
                                    .child(hint("Ctrl+`", "scratch terminal"))
                                    .child(hint("Ctrl+/", "every key")),
                                "empty-chat-in",
                                220,
                                6.,
                            ),
                        ),
                    )
                })
            })
            .children(self.plan_card(&theme))
            .children(self.crew_strip(&theme, cx))
            .children(self.input_bar(&theme, window))
            .children(self.option_menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
            .children(self.composer.clone().map(|composer| {
                let completing = self.completion.is_some();
                let focused = composer.read(cx).is_focused(window);
                let controls = self.agent.map(|_| self.composer_controls(&theme, window, cx));
                let pictures = self.pictures(&theme, cx);
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(CHAT_PADDING[1]))
                    .pb(px(16.))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .max_w(px(COLUMN_MAX))
                            .flex()
                            .flex_col()
                            // Over the conversation, not taking its room (it would push it up).
                            .children(self.completion_list(&theme).map(|list| div().absolute().bottom_full().left_0().right_0().child(list)))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(if focused { theme.accent.opacity(0.55) } else { theme.fg.opacity(0.18) })
                            .bg(theme.fg.opacity(0.07))
                            .children(pictures)
                            .child(div().min_h(px(52.)).pt(px(4.)).when(completing, |d| d.key_context("Completing")).child(composer))
                            .children(controls),
                    )
            }))
            .child(
                canvas(
                    {
                        // Over the chat's viewport, after it: hovered only when nothing that
                        // blocks the mouse (a popover, a dialog) lies over the chat there.
                        // (less the scrollbar's strip at its right while it can scroll: a press
                        // there is the bar's)
                        let list = listeners.0.clone();
                        move |_, window, _| {
                            let mut view = list.viewport_bounds();
                            if list.max_offset_for_scrollbar().y > px(0.) {
                                view.size.width = (view.size.width - libnevis::scrollbar::WIDTH).max(px(0.));
                            }
                            window.insert_hitbox(view, gpui::HitboxBehavior::Normal)
                        }
                    },
                    move |_, hitbox, window, _| {
                        let (list, sel, drag, chat) = listeners;
                        selection_listeners(list, sel, drag, chat, hitbox, window);
                    },
                )
                .absolute()
                .size_0(),
            )
            // Split view's focused pane: a quiet line across its top (nothing moves under it).
            .when(self.marked, |d| d.child(div().absolute().top_0().left_0().right_0().h(px(2.)).bg(theme.accent.opacity(0.6))))
    }
}

/// A mark on the rail, at the first row of a message.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    /// One of the user's messages: a dot.
    Turn,
    /// A question waiting for the user: a diamond.
    Wait,
    /// A tool call that failed: a square.
    Failed,
}

/// Where a mark sits from its row's top: the middle of the first line.
const MARK_Y: f32 = 22.;

/// One row's piece of the rail, left of the column: the line through it (from the mark on the
/// `first` turn's row; to the end of the content on the last row, where `working` adds a
/// ring), and the row's mark. Each row draws its own, so the virtual list needs no
/// positions of rows off screen; `below` (the row's bottom padding) is covered too, so the
/// pieces join. Decorative to a screen reader: every jump is a key too (Ctrl+↑/↓, F8).
#[allow(clippy::too_many_arguments)]
fn rail(ix: usize, msg: usize, mark: Option<Mark>, first: bool, working: Option<bool>, below: f32, label: &str, reduce: bool, act: &render::Do) -> gpui::AnyElement {
    const WIDTH: f32 = 24.;
    let theme = render::theme();
    let line_top = if first { MARK_Y } else { 0. };
    // The last row: the line stops at the content's end (at the ring's middle while working).
    let line_bottom = match working {
        Some(true) => below - 5.,
        Some(false) => below,
        None => 0.,
    };
    let mut rail = div()
        .absolute()
        .top_0()
        .bottom(px(-below))
        // 14 px left of the text, in the column's gutter (CHAT_PADDING's 28).
        .left(px(-15. - WIDTH / 2.))
        .w(px(WIDTH))
        .child(div().absolute().top(px(line_top)).bottom(px(line_bottom.max(0.))).left(px(WIDTH / 2. - 1.)).w(px(2.)).bg(theme.accent.opacity(0.24)));
    if working == Some(true) {
        let ring = loom_ui::motion::breathing(crate::icons::MARK_RING, theme.accent, 10., reduce);
        rail = rail.child(div().absolute().bottom(px(below - 10.)).left(px(WIDTH / 2. - 5.)).size(px(10.)).child(ring));
    }
    if let Some(mark) = mark {
        let shape = match mark {
            // Your turns on the rail: neutral (gold is kept for what waits for you).
            Mark::Turn => div().size(px(12.)).flex().items_center().justify_center().rounded_full().bg(theme.pane).child(div().size(px(8.)).rounded_full().bg(theme.fg.opacity(0.6))).into_any_element(),
            Mark::Wait => div().size(px(12.)).flex().items_center().justify_center().rounded(px(2.)).bg(theme.pane).child(gpui::svg().path(crate::icons::MARK_SQUARE).size(px(8.)).text_color(theme.wait).with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::FRAC_PI_4)))).into_any_element(),
            Mark::Failed => div().size(px(11.)).flex().items_center().justify_center().bg(theme.pane).child(div().size(px(7.)).rounded(px(1.)).bg(theme.err)).into_any_element(),
        };
        let key = if mark == Mark::Turn { "Ctrl+↑/↓" } else { "F8" };
        let words: String = label.chars().take(70).collect();
        let tip = format!("{}{}", words.replace('\n', " "), if label.chars().count() > 70 { "…" } else { "" });
        let act = act.clone();
        rail = rail.child(
            div()
                .id(("rail-mark", ix))
                .absolute()
                // A failed call's row is one short line: its middle is higher.
                .top(px(if mark == Mark::Failed { 13. } else { MARK_Y } - WIDTH / 2.))
                .left_0()
                .size(px(WIDTH))
                .flex()
                .items_center()
                .justify_center()
                .role(A11yRole::Button)
                .cursor_pointer()
                .map(|d| crate::tips::tip_label(d, tip, Some(key)))
                .on_click(move |_, window, cx| act(render::Act::Reveal(msg), window, cx))
                .child(shape),
        );
    }
    rail.into_any_element()
}

/// What F8 stops at: a question, or a tool call that failed.
fn needs_attention(m: &Message) -> bool {
    m.question.is_some() || m.tools.iter().any(|t| matches!(t.status.as_str(), "failed" | "cancelled"))
}

/// What the composer's word at the caret could become.
struct Completion {
    /// The word's bytes in the composer.
    range: std::ops::Range<usize>,
    /// What is offered: its text, and what it is about.
    items: Vec<(String, String)>,
    chosen: usize,
}

/// Paths a paste names, if it is nothing else: every line an absolute path or a file:// link
/// (percent-encoded, as file managers copy them) to a file or folder that is there.
fn pasted_files(text: &str) -> Option<Vec<std::path::PathBuf>> {
    let decode = |s: &str| -> Option<String> {
        let (mut out, mut bytes) = (Vec::new(), s.bytes());
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            } else {
                out.push(b);
            }
        }
        String::from_utf8(out).ok()
    };
    let paths: Vec<std::path::PathBuf> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.strip_prefix("file://") {
            // file://host/path: only this machine's (no host, or localhost).
            Some(rest) => decode(rest.strip_prefix("localhost").unwrap_or(rest)).filter(|p| p.starts_with('/')).map(Into::into),
            None => l.starts_with('/').then(|| l.into()),
        })
        .collect::<Option<_>>()?;
    (!paths.is_empty() && paths.iter().all(|p| p.exists())).then_some(paths)
}

/// The file a chat link names, absolute: `loom-file:src/a.rs:42`, `file:///x`, a plain
/// relative or absolute path; relative ones from `cwd`, `~/` from home. None: not a file link
/// (another scheme), or relative with no folder to start from.
fn file_link(link: &str, cwd: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let path = link.strip_prefix("loom-file:").or_else(|| link.strip_prefix("file://")).unwrap_or(link);
    if path.contains("://") || path.starts_with("mailto:") {
        return None;
    }
    // `src/a.rs:42:7`: the line and column dropped.
    let mut path = path;
    while let Some((head, tail)) = path.rsplit_once(':') {
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
            break;
        }
        path = head;
    }
    let path = std::path::Path::new(path);
    if let Ok(rest) = path.strip_prefix("~") {
        return Some(loom_core::paths::home().join(rest));
    }
    if path.is_absolute() { Some(path.to_path_buf()) } else { cwd.map(|c| c.join(path)) }
}

/// What `@<query>` mentions besides a file: `card`, `note` or `todo`, alone or narrowed by
/// `:words` (`@card:login`), with those words. Any other word (`@cardinal.rs`) is a file's.
fn mention_kind(query: &str) -> Option<(&'static str, &str)> {
    ["card", "note", "todo"].into_iter().find_map(|kind| {
        let rest = query.strip_prefix(kind)?;
        if rest.is_empty() { Some((kind, "")) } else { rest.strip_prefix(':').map(|filter| (kind, filter)) }
    })
}

/// Whether `text` holds `filter`, case aside (an empty one: everything).
fn mentions_match(text: &str, filter: &str) -> bool {
    text.to_lowercase().contains(&filter.to_lowercase())
}

/// The board's cards (loomd's `board` answer) whose title or id holds `filter`, as mentions
/// the agent can look up with loom_board: `card c12 "title"`, with its lane.
fn card_mentions(board: &Value, filter: &str) -> Vec<(String, String)> {
    let lanes = board["lanes"].as_array().map(Vec::as_slice).unwrap_or_default();
    lanes
        .iter()
        .flat_map(|lane| lane["cards"].as_array().into_iter().flatten().map(move |card| (lane, card)))
        .filter_map(|(lane, card)| {
            let (id, title) = (card["id"].as_u64()?, card["title"].as_str()?);
            (mentions_match(title, filter) || mentions_match(&format!("c{id}"), filter)).then(|| (format!("card c{id} \"{title}\""), lane["title"].as_str().unwrap_or_default().to_owned()))
        })
        .take(8)
        .collect()
}

/// The vault's notes (path, name, when changed; the newest first) whose path holds `filter`,
/// as mentions the agent reads with loom_note_read: `note "Work/Plans.md"`.
fn note_mentions(notes: &[(String, String, u64)], filter: &str) -> Vec<(String, String)> {
    notes.iter().filter(|(path, ..)| mentions_match(path, filter)).take(8).map(|(path, name, _)| (format!("note \"{path}\""), name.clone())).collect()
}

/// The other agents of `me`'s project (loomd's `agents` items) whose title holds `filter`, as
/// mentions of their todo, read with loom_todo: `todo of "title"`.
/// shortcut: every other agent is offered, a todo or none (loom_todo says "No todo."); read
/// each one's `todo/<agent>` to offer only those with one if that turns out to matter.
fn todo_mentions(agents: &[Value], me: &Value, filter: &str) -> Vec<(String, String)> {
    agents
        .iter()
        .filter(|a| a["project_id"] == me["project_id"] && a["id"] != me["id"])
        .filter_map(|a| a["title"].as_str().filter(|t| !t.is_empty() && mentions_match(t, filter)))
        .take(8)
        .map(|title| (format!("todo of \"{title}\""), "its todo".to_owned()))
        .collect()
}

#[cfg(test)]
mod mention_tests {
    use serde_json::json;

    #[test]
    fn card_note_and_todo_are_mentions_and_other_words_files() {
        assert_eq!(super::mention_kind("card"), Some(("card", "")));
        assert_eq!(super::mention_kind("note:plans"), Some(("note", "plans")));
        assert_eq!(super::mention_kind("todo:"), Some(("todo", "")));
        assert_eq!(super::mention_kind("cardinal.rs"), None);
        assert_eq!(super::mention_kind("src/main.rs"), None);
    }

    #[test]
    fn mentions_name_what_the_agent_looks_up() {
        let board = json!({ "lanes": [{ "title": "Doing", "cards": [{ "id": 12, "title": "Fix login" }, { "id": 3, "title": "Docs" }] }] });
        assert_eq!(super::card_mentions(&board, "LOGIN"), [("card c12 \"Fix login\"".to_owned(), "Doing".to_owned())]);
        assert_eq!(super::card_mentions(&board, "c3").len(), 1);
        assert_eq!(super::card_mentions(&board, "").len(), 2);
        assert!(super::card_mentions(&json!(null), "").is_empty());
        let notes = [("Work/Plans.md".to_owned(), "Plans".to_owned(), 2), ("Home.md".to_owned(), "Home".to_owned(), 1)];
        assert_eq!(super::note_mentions(&notes, "work"), [("note \"Work/Plans.md\"".to_owned(), "Plans".to_owned())]);
        let agents = [json!({ "id": "1", "title": "Me", "project_id": "/p" }), json!({ "id": "2", "title": "Tests", "project_id": "/p" }), json!({ "id": "3", "title": "Elsewhere", "project_id": "/q" })];
        let todos: Vec<String> = super::todo_mentions(&agents, &agents[0], "").into_iter().map(|(text, _)| text).collect();
        assert_eq!(todos, ["todo of \"Tests\""]);
    }
}

#[cfg(test)]
mod link_tests {
    use super::file_link;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_chat_link_names_its_file() {
        let cwd = Some(Path::new("/w/p"));
        assert_eq!(file_link("loom-file:src/a.rs:42", cwd), Some(PathBuf::from("/w/p/src/a.rs")));
        assert_eq!(file_link("loom-file:src/a.rs:42:7", cwd), Some(PathBuf::from("/w/p/src/a.rs")));
        assert_eq!(file_link("loom-file:/etc/hosts", cwd), Some(PathBuf::from("/etc/hosts")));
        assert_eq!(file_link("file:///tmp/x.md", cwd), Some(PathBuf::from("/tmp/x.md")));
        assert_eq!(file_link("../b.rs", cwd), Some(PathBuf::from("/w/p/../b.rs")));
        assert_eq!(file_link("docs/a.md", None), None);
        assert_eq!(file_link("ftp://x/y", cwd), None);
        assert!(file_link("loom-file:~/n.md", cwd).unwrap().ends_with("n.md"));
    }

    #[test]
    fn files_copied_in_a_file_manager_paste_as_files() {
        use super::pasted_files;
        let dir = std::env::temp_dir().join(format!("loom-paste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a b.png"), dir.join("c.txt"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        let uri = format!("file://{}/a%20b.png", dir.display());
        assert_eq!(pasted_files(&format!("{uri}\r\n{}\n", b.display())), Some(vec![a.clone(), b.clone()]));
        assert_eq!(pasted_files(&format!("file://localhost{}/c.txt", dir.display())), Some(vec![b.clone()]));
        assert_eq!(pasted_files(&format!("{} and more", b.display())), None, "a sentence stays text");
        assert_eq!(pasted_files(&format!("{}/gone.md", dir.display())), None);
        assert_eq!(pasted_files("file://other-host/etc/hosts"), None);
        assert_eq!(pasted_files("src/main.rs"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// A picture's type by its first bytes (what loomd kept: PNG mostly, JPEG, GIF or WebP).
fn image_mime(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xff, 0xd8, ..] => "image/jpeg",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "image/png",
    }
}
