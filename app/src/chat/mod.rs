//! An agent's conversation: block-level rows in a virtual list (only what is on screen is laid
//! out), selection across messages, copy in reading order, and the composer below. A streaming
//! reply re-cuts only its own rows; the list follows the end while it is scrolled there.

mod ask;
mod chrome;
mod composer;
mod diagram;
mod dictate;
mod draft;
mod events;
mod feed;
mod links;
mod mentions;
mod nav;
mod side;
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

use render::{CHAT_PADDING, COLUMN_MAX, LINE_HEIGHT, MESSAGE_GAP, Segs};
use rows::RowIndex;
use select::{Selection, SharedSel};
pub use draft::{keep_all as keep_drafts, unkept as unkept_drafts};
pub(crate) use links::{open_linked_file, open_outside};
use chrome::{Mark, rail};
use feed::Pace;
use mentions::Completion;
use nav::{failed, needs_attention, scrolled_up, selection_listeners};

actions!(
    chat,
    [
        CopySelection, Allow, Deny, SendForm, Stop, SendNow, NextMode, TakeSuggestion, Older, Newer, Top, End, PageUp,
        PageDown, PreviousMine, NextMine, NextAttention, PreviousAttention, BackToInput, Find, FindNext, FindPrevious,
        CloseFind, CompleteUp, CompleteDown, CompleteTake, CompleteClose, LinkMenu, Dictate,
        EveryTool, SideQuestion, SideToAgent, CloseSide, DenyWhy, CloseWhy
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
        KeyBinding::new("alt-shift-n", DenyWhy, Some("Chat")),
        // The deny's reason box, ahead of the chat's Esc (stop the turn).
        KeyBinding::new("escape", CloseWhy, Some("DenyWhy")),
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
        KeyBinding::new("ctrl-shift-space", Dictate, Some("Chat")),
        KeyBinding::new("alt-o", EveryTool, Some("Chat")),
        KeyBinding::new("ctrl-;", SideQuestion, Some("Chat")),
        // The side question's card, ahead of the chat's Esc (stop the turn).
        KeyBinding::new("f", SideToAgent, Some("SideAnswer")),
        KeyBinding::new("escape", CloseSide, Some("SideAnswer")),
        KeyBinding::new("menu", LinkMenu, Some("Chat")),
        KeyBinding::new("shift-f10", LinkMenu, Some("Chat")),
        // At the find box itself, ahead of the text input's own Enter (send) and Shift+Enter.
        KeyBinding::new("enter", FindNext, Some("Find > Input")),
        KeyBinding::new("shift-enter", FindPrevious, Some("Find > Input")),
        KeyBinding::new("escape", CloseFind, Some("Find")),
        // The found link's menu; elsewhere (no link found) the box's own menu.
        KeyBinding::new("menu", LinkMenu, Some("Find > Input")),
        KeyBinding::new("shift-f10", LinkMenu, Some("Find > Input")),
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

/// Whether to trust this agent's project, to ask (a notice's button).
pub struct AskTrust(pub u32);

impl gpui::EventEmitter<AskTrust> for Chat {}

/// A file asked to be shown (a call worked on it, a link): its path, and the line to show.
pub struct OpenFile(pub std::path::PathBuf, pub Option<usize>);

impl gpui::EventEmitter<OpenFile> for Chat {}

/// A file or folder asked to be selected in the Files panel's tree (a link's menu).
pub struct RevealFile(pub std::path::PathBuf);

impl gpui::EventEmitter<RevealFile> for Chat {}

/// A web address asked to be opened in loom's browser (a link's menu): the chat's agent (its
/// project's browser), and the address.
pub struct OpenInBrowser(pub Option<u32>, pub String);

impl gpui::EventEmitter<OpenInBrowser> for Chat {}

/// A file that runs a program asked to be opened with its app (a link's menu): asked first.
pub struct ConfirmOpen(pub std::path::PathBuf);

impl gpui::EventEmitter<ConfirmOpen> for Chat {}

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
    /// The conversation's items before this one are of finished turns (model::settled).
    settled: usize,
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
    diagrams: diagram::Diagrams,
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
    /// Every project's jobs (`jobs`): its own show above the composer.
    jobs: Option<Feed>,
    /// The message box's text, as told to loomd and back (draft.rs).
    draft: draft::Draft,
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
    /// While the chat is empty: whether a key opened it (Ctrl+N), read once as it emptied, so
    /// its rise is skipped then and a later mouse move doesn't start it.
    empty_keyed: Option<bool>,
    /// The microphone's button focus, and dictation under way (dictate.rs).
    mic_focus: FocusHandle,
    dictation: Option<dictate::Dictation>,
    /// A session setting's menu open (model, effort…), and where.
    option_menu: loom_ui::menu::Open,
    /// Pictures pasted or dropped, shown in the composer and sent with the next message.
    images: Vec<std::sync::Arc<gpui::Image>>,
    /// Ctrl+;: a side question's card (side.rs).
    side: Option<side::Side>,
    /// Alt+Shift+N: the box for why permission question `.0` is denied (ask.rs).
    why: Option<(String, Entity<Input>)>,
    /// Ctrl+F: the find box, the matches, and which one is shown.
    finding: Option<Entity<Input>>,
    found: Vec<select::Selection>,
    found_at: usize,
    /// What was searched for (the matches are found again when it changes, or the chat does).
    found_query: String,
    /// Opened from a search of past conversations: the words its message holds, the match
    /// shown the first in such a message (until the user moves on).
    found_target: Vec<String>,
    /// ↑/↓ through the messages sent: which one is shown, and what was typed before.
    history_at: Option<usize>,
    history_draft: String,
    /// When a redraw is due (a time shown changes then: how long a call or job has run).
    ticking: Option<std::time::Instant>,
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
    /// The Copied label's timer (a newer copy replaces it, so it can't clear that one early).
    _copied: Option<Task<()>>,
    /// When each notice button was last pressed here (a second click within 2 s is dropped).
    pressed: std::collections::HashMap<String, std::time::Instant>,
    /// Alt+Y / Alt+N / Alt+Shift+N never answer a permission not yet read: the waiting
    /// question's entry and since when it is the one waiting (as drawn), and what else holds
    /// them back (a key still held from an answer, an answer just sent).
    waiting_since: Option<(String, std::time::Instant)>,
    settle: crate::pill::Settle,
    /// Where what sits over the message box is scrolled to (`strips`).
    strips_scroll: gpui::ScrollHandle,
    /// The questions answered here, until loomd says so: what the answer was ("Allowed").
    given: Shared<std::collections::HashMap<String, &'static str>>,
    /// When the turn was last told to stop here (the status line says so until it did).
    stopping: Option<std::time::Instant>,
    /// The rows with a button over the message box (queued messages, subagents, jobs) as last
    /// drawn, and when they last changed (`strips_settled`).
    strips: (Vec<String>, Option<std::time::Instant>),
    /// The crew strip folded away (the status line's Show opens it again).
    crew_hidden: bool,
    /// What the status line's live region says: changed only when the line is worth saying
    /// (`Line::announce`).
    said_aloud: RefCell<gpui::SharedString>,
    /// The text colour its messages' code was last coloured for (RGB).
    coloured_for: [u8; 3],
    /// Its owner opens files, folders and pages for its links (`OpenFile`, `RevealFile`,
    /// `OpenInBrowser`, `ConfirmOpen`): a link's menu offers those only then.
    pub opens_links: bool,
}

impl Chat {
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

    /// This agent's item in `feed` (inputs or agents).
    fn mine(&self, feed: &Option<Feed>) -> Option<Value> {
        let id = self.agent?.to_string();
        feed.as_ref()?.items().iter().find(|i| i["id"].as_str() == Some(id.as_str())).cloned()
    }

    /// The user's last message's entry, if the conversation has one.
    pub fn last_user_entry(&self) -> Option<String> {
        // (another agent's message is not the user's to edit)
        self.sources.iter().rev().find(|s| s.kind == "user" && loom_core::aware::told(&s.text).is_none()).map(|s| s.id.clone())
    }

    /// The conversation as markdown (see `model::markdown`).
    pub fn markdown(&self) -> String {
        model::markdown(&self.sources)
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

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        render::set_theme(theme);
        // The question waiting changed: the keys wait the settle delay for it.
        let waiting = self.messages.borrow().iter().rev().filter_map(|m| m.question.as_ref()).find(|q| q.waiting).map(|q| q.entry.clone());
        if waiting.as_ref() != self.waiting_since.as_ref().map(|(entry, _)| entry) {
            self.waiting_since = waiting.map(|entry| (entry, std::time::Instant::now()));
        }
        let strips = self.strip_rows();
        if strips != self.strips.0 {
            self.strips = (strips, Some(std::time::Instant::now()));
        }
        let scale = cx.try_global::<crate::agents::TextScale>().map_or(1.0, |s| s.0);
        if scale != self.scale {
            // Rows measured at the old size: measured again.
            self.scale = scale;
            self.list.remeasure();
        }
        render::set_scale(scale);
        if !(self.sources.is_empty() && self.agent.is_some()) {
            self.empty_keyed = None;
        } else if self.empty_keyed.is_none() {
            self.empty_keyed = Some(window.last_input_was_keyboard());
        }
        // Segments re-register as they paint this frame.
        self.sel.borrow_mut().begin_frame();
        let listeners = (self.list.clone(), self.sel.clone(), self.drag.clone(), cx.entity().downgrade());
        let (messages, index, shared) = (self.messages.clone(), self.index.clone(), self.sel.clone());
        let chat = cx.entity().downgrade();
        let act: render::Do = Rc::new(move |act, window, cx| {
            chat.update(cx, |chat, cx| match act {
                render::Act::Menu(n, at) => {
                    if !chat.link_menu(n, at, window, cx) {
                        chat.message_menu(n, at, window, cx);
                    }
                }
                render::Act::DenyWhy(entry) => chat.deny_why(Some(entry), window, cx),
                act => chat.act(act, cx),
            })
            .ok();
        });
        let forms = self.forms.clone();
        let diagrams = self.diagrams.clone();
        let pictures = self.pictures.clone();
        let form_boxes = self.form_boxes.clone();
        let toggled = self.toggled.clone();
        let given = self.given.clone();
        let editable = self.agent.is_some();
        let chat_id = cx.entity_id();
        // The rail down the left: from the user's first message to the end.
        let first_turn = self.messages.borrow().iter().position(|m| m.role == model::Role::User);
        let working = self.mine(&self.agents).is_some_and(|me| matches!(me["status"].as_str(), Some("working" | "starting")));
        // Drawn again when a time shown can change: a call under way (among the last messages)
        // each second, its jobs and the status line as their ticks say.
        let line = self.status_line();
        let calling = working && self.messages.borrow().iter().rev().take(4).any(|m| m.tools.iter().any(|t| model::running(&t.status)));
        let tick = if calling { Some(1) } else { [self.jobs_tick(), line.as_ref().and_then(|l| l.tick)].into_iter().flatten().min() };
        // (one due sooner than the one waited for, a job just started, is waited for too)
        let due = tick.map(|tick| std::time::Instant::now() + std::time::Duration::from_secs(tick));
        if let Some(due) = due.filter(|due| self.ticking.is_none_or(|at| at > *due)) {
            self.ticking = Some(due);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(due.saturating_duration_since(std::time::Instant::now())).await;
                this.update(cx, |c, cx| {
                    // (else a sooner one took its place, and drew)
                    if c.ticking == Some(due) {
                        c.ticking = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        // The rail's ring alone breathes in a chat; not once the agent went quiet (it is not at
        // work), nor behind other windows (each frame would be drawn for nobody).
        let stalled = line.as_ref().is_some_and(|l| l.stalled);
        let reduce = cx.reduce_motion() || stalled || !window.is_window_active();
        let cwd = self.agent_cwd();
        let rows = list(self.list.clone(), move |ix, _window, _cx| {
            render::drawing(chat_id);
            let index = index.borrow();
            let (msg, part) = &index.rows[ix];
            let mine = index.rows_of(*msg);
            let mut segs = Segs { msg: *msg, next: 0, shared: shared.clone() };
            let messages = messages.borrow();
            // A call whose waiting card follows, saying its title: drawn once, in the card.
            if render::asked_below(&messages, *msg, part.block) {
                return div().id(ix).into_any_element();
            }
            let last = ix + 1 == index.len();
            let message_end = ix + 1 == mine.end;
            let (role, level, label) = render::row_a11y(&messages[*msg], part, ix == mine.start);
            let on_menu = act.clone();
            let msg_ix = *msg;
            let below = if last {
                CHAT_PADDING[2]
            } else if message_end {
                MESSAGE_GAP
            } else {
                0.0
            };
            let rail = first_turn.filter(|&f| msg_ix >= f).map(|f| {
                let m = &messages[msg_ix];
                let first = ix == mine.start;
                // A failed call's mark on its own row (a folded group's on its one row).
                let failed_here = if m.folded { first && m.tools.iter().any(failed) } else { m.tools.get(part.block).is_some_and(failed) };
                let mark = if first && m.role == model::Role::User {
                    Some(Mark::Turn)
                } else if let Some(q) = m.question.as_ref().filter(|_| first) {
                    Some(if q.options.is_empty() { Mark::Ask } else { Mark::Allow })
                } else if failed_here {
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
                        .child(render::row_body(&messages[*msg], part, ix == mine.start, message_end, &mut segs, &render::Ctx { act: &act, forms: &forms, diagrams: &diagrams, pictures: &pictures, form_boxes: &form_boxes, msg: *msg, toggled: &toggled, cwd: cwd.as_deref(), given: &given }))
                        // A finished reply: its text copied whole (as markdown).
                        .when(message_end && messages[*msg].role == model::Role::Agent && !messages[*msg].streaming, |d| d.child(render::copy_button(*msg, &act)))
                        // One of the user's messages, of an agent (not a read-only one): edit from there.
                        .when(message_end && messages[*msg].role == model::Role::User && editable, |d| d.child(render::rewind_button(*msg, &act))),
                );
            // Never faded in: the user's own message comes by a key (Enter), and a reply's rows
            // arrive streaming.
            row.into_any_element()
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
            // (a key let go: Alt+Y answers again, once settled; a held one's repeats don't)
            .on_key_up(cx.listener(|c, _: &gpui::KeyUpEvent, _, _| c.settle.released()))
            // (in the capture phase: a button pressed stops it going further)
            .capture_any_mouse_down(cx.listener(|_, _, _, cx| cx.emit(Pressed)))
            .on_drop(cx.listener(|c, paths: &gpui::ExternalPaths, window, cx| c.dropped(paths.paths(), window, cx)))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(|c, _: &libnevis::input::InputCopy, w, cx| c.copy(&CopySelection, w, cx)))
            .on_action(cx.listener(|c, _: &Allow, _, cx| c.allow(true, cx)))
            .on_action(cx.listener(|c, _: &Deny, _, cx| c.allow(false, cx)))
            .on_action(cx.listener(|c, _: &DenyWhy, window, cx| c.deny_why(None, window, cx)))
            .on_action(cx.listener(|c, _: &CloseWhy, window, cx| c.close_why(window, cx)))
            .on_action(cx.listener(|c, _: &SendForm, _, cx| {
                if let Some(q) = c.waiting() {
                    c.send_form(&q.entry, false, cx);
                }
            }))
            .on_action(cx.listener(|c, Pick(n): &Pick, window, cx| {
                // Digits pick only while the composer is empty, and never from the find box
                // (a digit searched for must not answer a question); otherwise they are typed.
                let empty = c.composer.as_ref().is_none_or(|i| i.read(cx).text().is_empty());
                // (nor from a form's answer box: typed there)
                let in_box = c.form_boxes.borrow().values().chain(c.why.as_ref().map(|(_, b)| b)).any(|b| b.read(cx).is_focused(window));
                if in_box || c.side_typing() || c.finding_focused(window, cx) || !(empty && c.pick(*n, cx)) {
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
            .on_action(cx.listener(Self::toggle_dictation))
            .on_action(cx.listener(|c, _: &EveryTool, window, cx| {
                // A row focused moves (rows come or go before it): the chat keeps the keys.
                if !c.composer_focused(window, cx) {
                    c.focus_handle.focus(window, cx);
                }
                c.toggle(model::ALL_TOOLS, cx);
            }))
            .on_action(cx.listener(|c, _: &SideQuestion, window, cx| c.open_side(window, cx)))
            .on_action(cx.listener(|c, _: &CloseSide, window, cx| c.close_side(window, cx)))
            // (typed while its box is open)
            .on_action(cx.listener(|c, _: &SideToAgent, window, cx| if c.side_typing() { cx.propagate() } else { c.side_to_agent(window, cx) }))
            .on_action(cx.listener(|c, _: &LinkMenu, window, cx| c.keyed_link_menu(window, cx)))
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
            .children(self.header(&theme))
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
                    // The box gives way, never the count.
                    .child(div().flex_1().min_w_0().child(input))
                    .child(div().id("find-count").role(A11yRole::Status).aria_label(count.clone()).flex_shrink_0().text_size(px(12.)).text_color(theme.quiet).child(count))
            }))
            .child({
                // A new conversation: what the composer takes, and the keys around it, where
                // the messages will be.
                let empty = self.sources.is_empty() && self.agent.is_some();
                let hint = |keys: &'static str, what: &'static str| div().flex().gap(px(10.)).child(div().w(px(150.)).flex().justify_end().font(fonts::font(fonts::MONO, gpui::FontWeight::NORMAL)).text_color(theme.fg.opacity(0.8)).child(keys)).child(div().text_color(theme.quiet).child(what));
                // A plain fade: it is placed absolutely, so a rise would move nothing.
                let jump = scrolled_up(&self.list).then(|| {
                    loom_ui::motion::fade_in(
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
                    )
                });
                let place = self.mine(&self.agents).map(|me| (me["project"].as_str().unwrap_or_default().to_owned(), me["place"].as_str().unwrap_or_default().to_owned())).filter(|(p, _)| !p.is_empty());
                div().relative().flex_1().min_h_0().flex().flex_col().child(rows).child(libnevis::scrollbar::vertical("chat-bar", &self.list).color(theme.fg)).children(jump).when(empty, |d| {
                    d.child(
                        div().absolute().inset_0().overflow_hidden().flex().items_center().justify_center().child(
                            {
                                let note = div()
                                    .id("empty-chat")
                                    .role(A11yRole::Note)
                                    .aria_label("A new conversation: @ mentions a file, / runs a command")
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
                                            .child(div().text_size(px(loom_ui::scale::TEXT_XL)).font_weight(gpui::FontWeight::MEDIUM).text_color(theme.fg).child(project))
                                            .children((!place.is_empty()).then(|| div().text_color(theme.quiet).child(place)))
                                    }))
                                    .child(hint("@ file", "mention a file"))
                                    .child(hint("/ command", "Claude's commands"));
                                if self.empty_keyed == Some(true) { note.into_any_element() } else { loom_ui::motion::enter(note, "empty-chat-in", 220, 6.).into_any_element() }
                            },
                        ),
                    )
                })
            })
            .children(self.strips(&theme, cx))
            .children(self.side_card(&theme, cx))
            .children(self.why_card(&theme, cx))
            .children(self.input_bar(&theme, window, line.as_ref(), cx))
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
                            .border_color(if focused { theme.ring() } else { theme.fg.opacity(0.18) })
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
