//! The window's shell for now: the sidebar (the Open list, then each project and its agents)
//! and the focused agent's conversation beside it. Everything comes from loomd and follows it
//! live; what the user does goes back as commands.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, KeyBinding, Pixels, Role, SharedString, Task,
    Window, actions, div, prelude::*, px,
};
use loom_core::agent::Status;
use loom_core::window::conn;
use loom_core::window::feed::{Feed, SideAgent, SideProject};
use loom_ui::fonts;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use crate::board::{Board, KeepTry, Resume};
use crate::cheatsheet::Cheatsheet;
use crate::chat::Chat;
use crate::picker::{Picked, Picker};
use crate::files::Files;
use crate::jobs::{self, Tray};
use crate::overview::{Open, Overview};

/// Tool `n` (from 0) of the shown view's right strip, or its panel hidden when it shows
/// (Alt+1 to 4).
#[derive(Clone, Debug, PartialEq, gpui::Action, serde::Deserialize, schemars::JsonSchema)]
#[action(namespace = agents)]
pub struct Tool(pub usize);

mod about;
mod grid;
mod menus;
mod palette;
mod sidebar;

actions!(
    agents,
    [
        CloseAgent,
        ReopenClosed,
        RowMenu,
        Rename,
        CancelRename,
        MoveUp,
        MoveDown,
        SideUp,
        SideDown,
        /// A peek at the agent of the sidebar row: its last reply, and a reply to it (Space).
        PeekAgent,
        NextAgent,
        PreviousAgent,
        Agent1,
        Agent2,
        Agent3,
        Agent4,
        Agent5,
        Agent6,
        Agent7,
        Agent8,
        Agent9,
        ShowCheatsheet,
        ShowUsageHistory,
        GoToAgent,
        ToggleFiles,
        NewAgent,
        /// The new agent's project picked (or a past conversation resumed), whatever is in front.
        PickNewAgent,
        OpenFolder,
        OpenSettings,
        Inbox,
        Palette,
        ShowOverview,
        ToggleSplit,
        /// Split view: the next agent in a pane of its own, up to four (Ctrl+B A).
        AddPane,
        /// Split view: the focused pane closed (its agent goes on) (Ctrl+B Q).
        ClosePane,
        /// Split view: the focus to the pane before (Alt+←).
        PreviousPane,
        /// Split view: the focus to the pane after (Alt+→).
        NextPane,
        FindFile,
        ToggleNotes,
        /// The workshop view: the agents (Ctrl+Alt+1).
        ShowWorkshop,
        /// The Notes view (Ctrl+Alt+2; Ctrl+Shift+M goes there and back).
        ShowNotes,
        Zoom,
        ToggleSidebar,
        /// Calm mode, on or off: one agent in view, the rest only when they need the user (Ctrl+B .).
        ToggleCalm,
        /// The key hints at the window's foot, shown or hidden (Settings' `hint_bar`).
        ToggleHints,
        TextBigger,
        TextSmaller,
        TextReset,
        ChooseAway,
        FindByMeaning,
        /// Words asked for, past conversations holding them listed, the one picked resumed.
        SearchPast,
        SendToBackground,
        ClearConversation,
        ExportConversation,
        ReviewChanges,
        EditLastMessage,
        ToggleTerminal,
        OpenFile,
        OpenElsewhere
    ]
);

/// The text zoom (the `text_scale` setting), for the chats to draw with.
pub struct TextScale(pub f32);

impl gpui::Global for TextScale {}

/// loomd and this window stopped, and the newly installed window started (it starts its
/// loomd): a moment after this one is gone, as there is one window per app id.
fn relaunch(cx: &mut App) {
    let Some(program) = loom_core::paths::loom_program() else { return };
    let spawned = std::process::Command::new("sh")
        .args(["-c", "sleep 3; exec \"$0\""])
        .arg(&program)
        .env("LOOM_APP_ID", Agents::app_id())
        .stdin(std::process::Stdio::null())
        .spawn();
    if let Err(err) = spawned {
        conn::tell_error(&format!("loom couldn't restart: {err}"));
        return;
    }
    // Quit once loomd has the stop (sent and quitting at once, it could be lost).
    let (done, answer) = async_channel::bounded::<()>(1);
    conn::command_then("loom window", "loomd_stop", json!({}), move |_| {
        let _ = done.try_send(());
    });
    cx.spawn(async move |cx| {
        let _ = answer.recv().await;
        crate::LOOMD_STOPPED.store(true, std::sync::atomic::Ordering::Relaxed);
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Ctrl+B .: calm mode on or off (a setting: the window drawn calmer, the layout kept).
/// Refused, the window takes loomd's settings back (as its feed last said them).
fn toggle_calm(cx: &mut Context<Agents>) {
    let (done, answer) = async_channel::bounded::<bool>(1);
    conn::command_result("loom window", "set_settings", json!({ "changes": { "calm": flip_calm() } }), move |result| {
        if let Err(err) = &result {
            conn::tell_error(&format!("That didn't work: {err}"));
        }
        let _ = done.try_send(result.is_ok());
    });
    cx.spawn(async move |this, cx| {
        if answer.recv().await == Ok(false) {
            this.update(cx, |a, cx| {
                a.apply_settings(cx);
                cx.notify();
            })
            .ok();
        }
    })
    .detach();
}

/// This window's own copy of the settings with calm flipped at once (a quick second press
/// flips it back, before loomd's answer comes): calm as it is now.
fn flip_calm() -> bool {
    let calm = !loom_core::settings::get().calm;
    loom_core::settings::adopt(loom_core::settings::Settings { calm, ..loom_core::settings::get() });
    calm
}

/// Ctrl+= / Ctrl+- / Ctrl+0: the text zoom one step up, down (70 % to 160 %), or back.
fn zoom_text(step: f64, current: f64) {
    let scale = if step == 0.0 { 1.0 } else { ((current + step) * 10.0).round().clamp(7.0, 16.0) / 10.0 };
    conn::command("loom window", "set_settings", json!({ "changes": { "text_scale": scale } }));
}

/// The sidebar's keys (the cheatsheet's Agents section).
pub fn bind_keys(cx: &mut App) {
    // In the shell's context, not none: a binding with none matches at the focused element
    // itself and would beat a view's own (the Notes view's Ctrl+N, a chat's keys).
    cx.bind_keys([
        KeyBinding::new("ctrl-w", CloseAgent, Some("Agents")),
        KeyBinding::new("ctrl-shift-t", ReopenClosed, Some("Agents")),
        KeyBinding::new("f2", Rename, Some("Agents")),
        KeyBinding::new("shift-f10", RowMenu, Some("Agents")),
        KeyBinding::new("escape", CancelRename, Some("Rename")),
        KeyBinding::new("alt-shift-up", MoveUp, Some("Agents")),
        KeyBinding::new("up", SideUp, Some("SideList")),
        KeyBinding::new("down", SideDown, Some("SideList")),
        KeyBinding::new("space", PeekAgent, Some("SideList")),
        KeyBinding::new("alt-shift-down", MoveDown, Some("Agents")),
        KeyBinding::new("ctrl-tab", NextAgent, Some("Agents")),
        KeyBinding::new("alt-down", NextAgent, Some("Agents")),
        KeyBinding::new("ctrl-shift-tab", PreviousAgent, Some("Agents")),
        KeyBinding::new("alt-up", PreviousAgent, Some("Agents")),
        KeyBinding::new("ctrl-1", Agent1, Some("Agents")),
        KeyBinding::new("ctrl-2", Agent2, Some("Agents")),
        KeyBinding::new("ctrl-3", Agent3, Some("Agents")),
        KeyBinding::new("ctrl-4", Agent4, Some("Agents")),
        KeyBinding::new("ctrl-5", Agent5, Some("Agents")),
        KeyBinding::new("ctrl-6", Agent6, Some("Agents")),
        KeyBinding::new("ctrl-7", Agent7, Some("Agents")),
        KeyBinding::new("ctrl-8", Agent8, Some("Agents")),
        KeyBinding::new("ctrl-9", Agent9, Some("Agents")),
        KeyBinding::new("ctrl-/", ShowCheatsheet, Some("Agents")),
        KeyBinding::new("ctrl-k", GoToAgent, Some("Agents")),
        KeyBinding::new("ctrl-e", ToggleFiles, Some("Agents")),
        KeyBinding::new("ctrl-n", NewAgent, Some("Agents")),
        KeyBinding::new("ctrl-shift-n", OpenFolder, Some("Agents")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("Agents")),
        KeyBinding::new("ctrl-i", Inbox, Some("Agents")),
        KeyBinding::new("ctrl-shift-p", Palette, Some("Agents")),
        KeyBinding::new("ctrl-\\", ToggleSplit, Some("Agents")),
        KeyBinding::new("ctrl-p", FindFile, Some("Agents")),
        KeyBinding::new("ctrl-shift-m", ToggleNotes, Some("Agents")),
        // The views (the left strip) and the tools of the shown one (the right strip).
        // Ctrl+Alt+digit, not Ctrl+Shift: a shifted digit arrives as its symbol (Ctrl+!) on Linux.
        KeyBinding::new("ctrl-alt-1", ShowWorkshop, Some("Agents")),
        KeyBinding::new("ctrl-alt-2", ShowNotes, Some("Agents")),
        KeyBinding::new("ctrl-alt-3", ShowOverview, Some("Agents")),
        KeyBinding::new("alt-1", Tool(0), Some("Agents")),
        KeyBinding::new("alt-2", Tool(1), Some("Agents")),
        KeyBinding::new("alt-3", Tool(2), Some("Agents")),
        KeyBinding::new("alt-4", Tool(3), Some("Agents")),
        KeyBinding::new("alt-left", PreviousPane, Some("Agents")),
        KeyBinding::new("alt-right", NextPane, Some("Agents")),
        // The Ctrl+B prefix.
        KeyBinding::new("ctrl-b z", Zoom, Some("Agents")),
        KeyBinding::new("ctrl-b b", ToggleSidebar, Some("Agents")),
        KeyBinding::new("ctrl-b .", ToggleCalm, Some("Agents")),
        KeyBinding::new("ctrl-b v", ToggleSplit, Some("Agents")),
        KeyBinding::new("ctrl-b h", PreviousPane, Some("Agents")),
        KeyBinding::new("ctrl-b l", NextPane, Some("Agents")),
        KeyBinding::new("ctrl-b a", AddPane, Some("Agents")),
        KeyBinding::new("ctrl-b q", ClosePane, Some("Agents")),
        KeyBinding::new("ctrl-b j", NextAgent, Some("Agents")),
        KeyBinding::new("ctrl-b k", PreviousAgent, Some("Agents")),
        KeyBinding::new("ctrl-b c", NewAgent, Some("Agents")),
        KeyBinding::new("ctrl-b x", CloseAgent, Some("Agents")),
        KeyBinding::new("ctrl-b d", SendToBackground, Some("Agents")),
        KeyBinding::new("ctrl-b f", ToggleFiles, Some("Agents")),
        KeyBinding::new("ctrl-b r", jobs::RunCommand, Some("Agents")),
        KeyBinding::new("ctrl-b g", FindFile, Some("Agents")),
        KeyBinding::new("ctrl-b s", GoToAgent, Some("Agents")),
        KeyBinding::new("ctrl-b i", Inbox, Some("Agents")),
        KeyBinding::new("ctrl-b m", ToggleNotes, Some("Agents")),
        KeyBinding::new("ctrl-o", OpenFile, Some("Agents")),
        KeyBinding::new("ctrl-`", ToggleTerminal, Some("Agents")),
        KeyBinding::new("ctrl-b t", ToggleTerminal, Some("Agents")),
        KeyBinding::new("ctrl-shift-o", OpenElsewhere, Some("Agents")),
        KeyBinding::new("ctrl-=", TextBigger, Some("Agents")),
        KeyBinding::new("ctrl-+", TextBigger, Some("Agents")),
        KeyBinding::new("ctrl--", TextSmaller, Some("Agents")),
        KeyBinding::new("ctrl-0", TextReset, Some("Agents")),
    ]);
}

/// The palette's actions: what each is called, and the action itself.
type Make = fn() -> Box<dyn gpui::Action>;
const PALETTE: &[(&str, Make)] = &[
    ("New agent in the project in front (Ctrl+N)", || Box::new(NewAgent)),
    ("New agent in a project you pick, or resume a past conversation", || Box::new(PickNewAgent)),
    ("Open a project folder (Ctrl+Shift+N)", || Box::new(OpenFolder)),
    ("Go to an agent (Ctrl+K)", || Box::new(GoToAgent)),
    ("Questions from every agent (Ctrl+I)", || Box::new(Inbox)),
    ("Home: today, usage and who is on what (Ctrl+Alt+3)", || Box::new(ShowOverview)),
    ("The workshop: the agents (Ctrl+Alt+1)", || Box::new(ShowWorkshop)),
    ("The right strip's first tool, or hide it (Alt+1)", || Box::new(Tool(0))),
    ("The right strip's second tool (Alt+2)", || Box::new(Tool(1))),
    ("The right strip's third tool (Alt+3)", || Box::new(Tool(2))),
    ("The right strip's fourth tool (Alt+4)", || Box::new(Tool(3))),
    ("The previous agent beside this one, or back to one (Ctrl+\\)", || Box::new(ToggleSplit)),
    ("The pane before (Alt+←)", || Box::new(PreviousPane)),
    ("Next agent (Ctrl+Tab)", || Box::new(NextAgent)),
    ("Previous agent (Ctrl+Shift+Tab)", || Box::new(PreviousAgent)),
    ("Reopen the last closed agent (Ctrl+Shift+T)", || Box::new(ReopenClosed)),
    ("Rename the agent (F2)", || Box::new(Rename)),
    ("Close the agent (Ctrl+W)", || Box::new(CloseAgent)),
    ("Move the agent up (Alt+Shift+↑)", || Box::new(MoveUp)),
    ("Move the agent down (Alt+Shift+↓)", || Box::new(MoveDown)),
    ("Files panel (Ctrl+E)", || Box::new(ToggleFiles)),
    ("Scratch terminal in the project, and back (Ctrl+`)", || Box::new(ToggleTerminal)),
    ("Open a file (Ctrl+O)", || Box::new(OpenFile)),
    ("Open the file shown in another editor (Ctrl+Shift+O)", || Box::new(OpenElsewhere)),
    ("Clear: a fresh conversation here (/clear)", || Box::new(ClearConversation)),
    ("Export the conversation as markdown…", || Box::new(ExportConversation)),
    ("Review every change the agent made", || Box::new(ReviewChanges)),
    ("Edit my last message, or send it again (a copy from before it)", || Box::new(EditLastMessage)),
    ("Zoom: hide the side panels, and back (Ctrl+B z)", || Box::new(Zoom)),
    ("Sidebar, hidden or shown (Ctrl+B b)", || Box::new(ToggleSidebar)),
    ("What the agent runs now goes on in the background (Ctrl+B d)", || Box::new(SendToBackground)),
    ("Bigger text (Ctrl+=)", || Box::new(TextBigger)),
    ("Smaller text (Ctrl+-)", || Box::new(TextSmaller)),
    ("Text at its normal size (Ctrl+0)", || Box::new(TextReset)),
    ("Away mode: agents decide their own questions until…", || Box::new(ChooseAway)),
    ("Find a file in the project (Ctrl+P)", || Box::new(FindFile)),
    ("Find code by meaning (as loom_find does for agents)…", || Box::new(FindByMeaning)),
    ("Search past conversations…", || Box::new(SearchPast)),
    ("The Notes view (Ctrl+Alt+2)", || Box::new(ShowNotes)),
    ("The Notes view, and back (Ctrl+Shift+M)", || Box::new(ToggleNotes)),
    ("Run a command as a job (Ctrl+J)", || Box::new(jobs::RunCommand)),
    ("The jobs, shown or hidden (Ctrl+Shift+J)", || Box::new(jobs::PeekNewest)),
    ("Clear finished jobs (Ctrl+Shift+X)", || Box::new(jobs::ClearFinished)),
    ("Settings (Ctrl+,)", || Box::new(OpenSettings)),
    ("Keyboard shortcuts (Ctrl+/)", || Box::new(ShowCheatsheet)),
    ("Usage history: tokens and cost by day, project and model", || Box::new(ShowUsageHistory)),
    // New ones go last: the palette remembers the recently used by place.
    ("The pane after (Alt+→)", || Box::new(NextPane)),
    ("Another agent beside, up to four (Ctrl+B A)", || Box::new(AddPane)),
    ("Close the focused pane (Ctrl+B Q)", || Box::new(ClosePane)),
    ("Calm mode: one agent, the rest only when they need you, and back (Ctrl+B .)", || Box::new(ToggleCalm)),
    ("Key hints at the foot, shown or hidden", || Box::new(ToggleHints)),
];

/// loomd's agents became known while launches' folders waited for them.
struct FoldersReady;

impl gpui::EventEmitter<FoldersReady> for Agents {}

/// An agent to open (one that just showed: a rewind's copy).
struct OpenAgent(u32);

impl gpui::EventEmitter<OpenAgent> for Agents {}

/// loomd's resources the sidebar draws.
struct Feeds {
    agents: Option<Feed>,
    projects: Option<Feed>,
    closed: Option<Feed>,
    /// What agents ask of the user beyond the chat (`loom_open`: a file to see).
    asks: Option<Feed>,
    /// loomd's settings: the theme, the text zoom and away mode follow them live.
    settings: Option<Feed>,
    /// For the palette only: drained as they change (nothing draws them).
    schedules: Option<Feed>,
    scribe: Option<Feed>,
    /// People's own view of the agents (each one's `session`): split sets are kept by it.
    overview: Option<Feed>,
}

pub struct Agents {
    /// The window's own focus: the shell's keys work while nothing inside has focus.
    focus_handle: FocusHandle,
    feeds: Feeds,
    /// The sidebar's agents and projects as the feeds last said: made when they change, not
    /// per render (`agents()`, `projects()` hand them out).
    side_agents: std::rc::Rc<Vec<SideAgent>>,
    side_projects: std::rc::Rc<Vec<SideProject>>,
    /// The agent in focus (its id), and the one focused before it.
    focused: Option<u32>,
    previous: Option<u32>,
    /// Split view (Ctrl+\\, Ctrl+B A): the agents shown side by side, in reading order (two
    /// to four; none when not split), the focused one among them; and two panes' divider,
    /// with the agents it was made for (made again only when they change: it keeps its place).
    panes: Vec<u32>,
    split: Option<([u32; 2], Entity<loom_ui::split::Split>)>,
    /// The Running list's order: agents as they started running, kept while they run.
    running: Vec<u32>,
    /// Each opened agent's conversation, kept while the agent lives (switching back is
    /// instant); `shown` is the one in view.
    chats: HashMap<u32, Entity<Chat>>,
    shown: Option<Entity<Chat>>,
    /// The focused project's jobs.
    tray: Entity<Tray>,
    /// The Todo widget (the Widgets tool): where each agent of the project in front is.
    todos: Entity<crate::todo::Todos>,
    /// Pieces drawn as views of their own, cached (redrawn only when their entity notifies):
    /// the sidebar's list, the right panel's jobs, todos and Notes tools, the file read.
    sidebar: Entity<crate::part::Part<Agents>>,
    jobs_panel: Entity<crate::part::Part<Tray>>,
    todo_panel: Entity<crate::part::Part<crate::todo::Todos>>,
    notes_panel: Option<Entity<crate::part::Part<crate::notes::Notes>>>,
    file_reader: Entity<crate::part::Part<crate::files::Files>>,
    /// The files panel (Ctrl+E), and whether it is shown.
    files: Entity<Files>,
    files_open: bool,
    /// The right panel shows the project's jobs (the strip's Jobs button), over either view's
    /// tools.
    jobs_open: bool,
    /// The focused agent's count of changed files, as last seen (its changes are asked for
    /// again when it moves).
    edited: usize,
    /// The page shown is the Notes view.
    /// The view shown (the left strip): the agents' workshop, the Notes, or the overview.
    view: View,
    /// The Notes view (made the first time it shows) and the overview (made each time).
    notes: Option<Entity<crate::notes::Notes>>,
    overview: Option<Entity<Overview>>,
    /// The Notes view's tools on the right shown.
    notes_panel_open: bool,
    /// The footer's sign of loomd (its state, words, tip), checked every second; and whether
    /// a restart is under way (it says so until that is over).
    loomd_sign: (&'static str, String, String),
    restarting: bool,
    /// Each project's scratch terminal (kept while loom runs, its shell going on when hidden),
    /// and whether the focused project's shows.
    terminals: HashMap<PathBuf, Entity<crate::terminal::Terminal>>,
    terminal_shown: bool,
    /// The folder whose terminal shows (the focused project's, or one picked from its menu).
    terminal_folder: Option<PathBuf>,
    /// Each project's icon file (None: its logo still looked for), and whether a look again
    /// is due; the sidebar's two sections folded.
    project_icons: HashMap<(PathBuf, bool), Option<PathBuf>>,
    icons_asked: bool,
    running_folded: bool,
    projects_folded: bool,
    /// The sidebar's width and the Notes view's panel's (dragged on their edges; the
    /// workshop's panel keeps its own); saved a moment after a drag.
    sidebar_width: f32,
    notes_width: f32,
    /// Split views saved under a name (`{name, panes}`, panes as `grid::to_set` keeps them),
    /// kept with the widths.
    sets: Vec<Value>,
    _save_widths: Option<Task<()>>,
    /// A right-click menu open, and where (window pixels).
    menu: loom_ui::menu::Open,
    /// A peek at an agent open (Space on its sidebar row), and where.
    peek: Option<(Entity<crate::peek::Peek>, loom_ui::popover::Place)>,
    /// A dialog open over the window.
    dialog: Option<Entity<loom_ui::dialog::Dialog>>,
    /// The window's tooltips (libnevis's layer: tips.rs), drawn over everything.
    tooltips: Entity<libnevis::tooltip::TooltipLayer>,
    /// The sidebar's scroll, and where each agent's row was last drawn: the focused agent is
    /// scrolled into view (picked by keys it may be out of sight), and Shift+F10 opens its
    /// menu at its row, as gpui-base's lists do.
    sidebar_scroll: gpui::ScrollHandle,
    row_bounds: std::rc::Rc<std::cell::RefCell<HashMap<u32, gpui::Bounds<Pixels>>>>,
    /// The sidebar's rows in order (their focus keys), and the one Tab enters it at: one tab
    /// stop for the whole list, ↑/↓ between its rows.
    side_order: Vec<SharedString>,
    side_cursor: Option<SharedString>,
    revealed: Option<u32>,
    /// The agent whose row is being revealed, and the frames tried (it may not be drawn yet):
    /// 3, then left.
    reveal_tries: (Option<u32>, u8),
    /// After a rewind: the agents there were then; the first new one is opened when it shows.
    open_next_new: Option<Vec<u32>>,
    /// Ctrl+B z: the sidebar and the files panel hidden; Ctrl+B b: the sidebar alone.
    zoomed: bool,
    sidebar_hidden: bool,
    /// Folders launches asked to open before loomd's agents were known (handled once they are).
    pending_folders: Vec<PathBuf>,
    /// The asks already handled.
    asks_done: std::collections::HashSet<String>,
    /// Agents snoozed in the inbox (Alt+S), each with its activity then: out of the inbox until
    /// that changes. The window's own: it hides a row here, nothing loomd tells anyone else.
    snoozed: HashMap<String, Value>,
    /// A page shown in place of the chat: a project's (its board, its past conversations), or
    /// the overview.
    page: Option<gpui::AnyView>,
    /// What floats over the window: the cheatsheet, a picker, the about dialog.
    overlay: Option<gpui::AnyView>,
    /// A notice at the bottom (a refusal from loomd).
    toast: Option<Entity<loom_ui::toast::Toast>>,
    /// The window has drawn a frame: its key bindings can be looked up (the hint bar's);
    /// before, GPUI's dispatch tree is empty and a lookup would panic.
    drawn: bool,
    /// The agent being renamed, and the box its new name is typed in.
    renaming: Option<(u32, Entity<Input>)>,
    /// Applies what loomd sends while the view lives.
    _follow: Task<()>,
    /// Tab with nothing focused, and the desktop turning dark or light.
    /// What happened while the user was away (the home's top, when they come back).
    digest: Entity<crate::digest::Digest>,
    _window_subs: [gpui::Subscription; 3],
}

impl Agents {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Agents {
        // A feed's `ready` comes from the core with no access to the view: it wakes a task
        // that does.
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let feeds = Feeds { agents: feed("agents"), projects: feed("projects"), closed: feed("closed"), asks: feed("asks"), settings: feed("settings"), schedules: feed("schedules"), scribe: feed("scribe"), overview: feed("overview") };
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |agents, cx| agents.update(cx)).is_err() {
                    break;
                }
            }
        });
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        // loomd's refusals of what the user did, in a toast (they come from the core's thread,
        // with no view at hand: through a channel).
        let (refused, refusals) = async_channel::unbounded::<(String, bool)>();
        conn::on_refused(move |text, error| {
            let _ = refused.try_send((text.to_owned(), error));
        });
        cx.spawn(async move |this, cx| {
            while let Ok((text, error)) = refusals.recv().await {
                if this.update(cx, |a, cx| if error { a.show_error(text, cx) } else { a.show_toast(text, cx) }).is_err() {
                    break;
                }
            }
        })
        .detach();
        let tray = cx.new(Tray::new);
        tray.update(cx, |t, _| t.return_focus_to(focus_handle.clone()));
        // The jobs' panel and their count are drawn here: redrawn as the tray changes.
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let todos = cx.new(crate::todo::Todos::new);
        // Its panel is drawn here: redrawn as it changes, while the Widgets panel shows.
        cx.observe(&todos, |a, _, cx| {
            if a.files_open && !a.jobs_open && a.files.read(cx).tab == crate::files::Tab::Widgets {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&tray, window, |a, _, jobs::OpenBrowser(port), window, cx| a.show_browser(*port, window, cx)).detach();
        cx.subscribe_in(&cx.entity(), window, |a, _, _: &FoldersReady, window, cx| a.open_pending_folders(window, cx)).detach();
        cx.subscribe_in(&cx.entity(), window, |a, _, OpenAgent(id): &OpenAgent, window, cx| a.focus(*id, window, cx)).detach();
        let me = cx.entity();
        let sidebar = cx.new(|cx| crate::part::Part::new(&me, Agents::side_list, cx));
        let jobs_panel = cx.new(|cx| crate::part::Part::new(&tray, |t, _, cx| t.panel(cx).into_any_element(), cx));
        let todo_panel = cx.new(|cx| crate::part::Part::new(&todos, |t, _, cx| t.panel(cx).into_any_element(), cx));
        let files = cx.new(Files::new);
        let file_reader = cx.new(|cx| crate::part::Part::new(&files, |f, window, cx| f.file_reader(&Theme::of(cx), window, cx).unwrap_or_else(|| div().into_any_element()), cx));
        let app_id = Self::app_id();
        let digest = cx.new(|cx| crate::digest::Digest::new(&app_id, cx));
        // Something happened while the user was away: the home, where the digest is on top.
        // (at start, only on the default view: a launch that focused an agent keeps it)
        cx.subscribe_in(&digest, window, |a, _, arrived: &crate::digest::Arrived, window, cx| {
            let kept = arrived.at_start && (a.focused.is_some() || a.view != View::Workshop);
            if a.view != View::Overview && !kept {
                a.open_overview(window, cx);
            }
        })
        .detach();
        let mut agents = Agents { sidebar, jobs_panel, todo_panel, notes_panel: None, file_reader, side_agents: Default::default(), side_projects: Default::default(), previous: None, panes: Vec::new(), split: None, focus_handle,
        tray,
        todos,
        files: {
            // The viewer's Edit: the file opened to edit in place of the chat.
            cx.subscribe_in(&files, window, |a, _, crate::files::EditFile(path): &crate::files::EditFile, window, cx| a.open_editor(path.clone(), window, cx)).detach();
            // The Changes tab's Review all: every change, in one view.
            cx.subscribe_in(&files, window, |a, _, _: &crate::files::ReviewAll, window, cx| a.open_review(window, cx)).detach();
            // "Mention in the chat": the file's path, as `@path`, into the shown chat's message box.
            cx.subscribe_in(&files, window, |a, _, crate::files::Mention(path): &crate::files::Mention, window, cx| {
                let project = a.project_folder();
                let rel = project.as_deref().and_then(|p| path.strip_prefix(p).ok()).unwrap_or(path).display().to_string();
                match a.shown.clone() {
                    Some(chat) => chat.update(cx, |c, cx| c.mention(&rel, window, cx)),
                    None => a.show_toast("Open an agent first: the file goes into its message box".into(), cx),
                }
            })
            .detach();
            files
        },
        files_open: false,
        jobs_open: false,
        edited: 0,
        asks_done: std::collections::HashSet::new(),
        snoozed: HashMap::new(),
        pending_folders: Vec::new(),
        view: View::Workshop,
        notes: None,
        overview: None,
        notes_panel_open: true,
        zoomed: false,
        terminals: HashMap::new(),
        terminal_shown: false,
        terminal_folder: None,
        menu: None,
        peek: None,
        dialog: None,
        tooltips: crate::tips::layer(window, cx),
        sidebar_scroll: gpui::ScrollHandle::new(),
        row_bounds: Default::default(),
        side_order: Vec::new(),
        side_cursor: None,
        revealed: None,
        reveal_tries: (None, 0),
        project_icons: HashMap::new(),
        icons_asked: false,
        running_folded: false,
        projects_folded: false,
        sidebar_width: SIDEBAR_WIDTH,
        notes_width: crate::files::PANEL_WIDTH,
        sets: Vec::new(),
        _save_widths: None,
        open_next_new: None,
        sidebar_hidden: false,
        loomd_sign: ("suspended", "loomd…".to_owned(), "Connecting to loomd…".to_owned()),
        restarting: false,
        page: None,
        overlay: None,
        toast: None,
        drawn: false,
        _window_subs: [
            unfocused_tab(window, cx),
            cx.observe_window_appearance(window, |a, window, cx| {
                cx.set_global(crate::themes::SystemDark(appearance_dark(window)));
                a.apply_settings(cx);
            }),
            // Left and back: the digest's clock.
            cx.observe_window_activation(window, |a, window, cx| {
                let active = window.is_window_active();
                a.digest.update(cx, |d, cx| if active { d.back(cx) } else { d.left(Self::app_id(), cx) });
            }),
        ],
        digest,
        feeds, focused: None, running: Vec::new(), chats: HashMap::new(), shown: None, renaming: None, _follow: follow };
        cx.set_global(crate::themes::SystemDark(appearance_dark(window)));
        // The tooltips in the theme's colours, as it changes.
        cx.observe_global::<Theme>(|_, cx| crate::tips::restyle(cx)).detach();
        // The feeds took their first snapshots when made: settings applied from them now.
        agents.apply_settings(cx);
        agents.update(cx);
        agents.load_widths(cx);
        agents.ensure_overview(window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let alive = this.update(cx, |a, cx| {
                    let sign = a.loomd_state();
                    if !a.restarting && sign != a.loomd_sign {
                        a.loomd_sign = sign;
                        cx.notify();
                    }
                    // Away mode's end: its banner goes (nothing else redraws then).
                    let until = a.settings()["away_until"].as_u64().unwrap_or(0);
                    if until != 0 && until <= loom_core::state::now() && until + 2 > loom_core::state::now() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        agents
    }

    /// Applies what loomd sent: the Running list follows the agents, closed agents' chats go.
    fn update(&mut self, cx: &mut Context<Self>) {
        use loom_core::window::feed::Changed;
        for f in [&self.feeds.schedules, &self.feeds.scribe, &self.feeds.overview].into_iter().flatten() {
            f.update();
        }
        let changed = |f: &Option<Feed>| f.as_ref().is_some_and(|f| f.update() != Changed::Nothing);
        let (agents_changed, projects_changed) = (changed(&self.feeds.agents), changed(&self.feeds.projects));
        let (closed_changed, asks_changed, settings_changed) = (changed(&self.feeds.closed), changed(&self.feeds.asks), changed(&self.feeds.settings));
        if !(agents_changed || projects_changed || closed_changed || asks_changed || settings_changed) && !self.side_agents.is_empty() {
            return;
        }
        if agents_changed {
            // Checked on every change, not only when the inbox opens: a question answered and
            // a new one asked would leave the same count behind.
            let agents = self.inbox_agents();
            keep_snoozed(&mut self.snoozed, &agents);
        }
        if agents_changed || self.side_agents.is_empty() {
            self.side_agents = std::rc::Rc::new(self.feeds.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).collect()).unwrap_or_default());
        }
        if projects_changed || self.side_projects.is_empty() {
            self.side_projects = std::rc::Rc::new(self.feeds.projects.as_ref().map(|f| f.items().iter().filter_map(SideProject::from).collect()).unwrap_or_default());
        }
        if settings_changed {
            self.apply_settings(cx);
        }
        self.handle_asks(cx);
        let agents = self.agents();
        // An agent opened before loomd listed it (just made): its project's panels once it is.
        if agents_changed
            && let Some(agent) = self.focused.and_then(|id| agents.iter().find(|a| a.id == id))
            && self.files.read(cx).project_dir() != Some(&agent.project)
        {
            let id = agent.id;
            self.follow_project(id, cx);
        }
        if let Some(edited) = self.focused.and_then(|id| agents.iter().find(|a| a.id == id)).map(|a| a.edited)
            && edited != self.edited
        {
            self.edited = edited;
            self.files.update(cx, |f, cx| f.refresh(cx));
        }
        let live: Vec<u32> = agents.iter().filter(|a| a.status != Status::Suspended).map(|a| a.id).collect();
        self.running.retain(|id| live.contains(id));
        for id in live {
            if !self.running.contains(&id) {
                self.running.push(id);
            }
        }
        // A project taken out of the sidebar: its scratch shell ends with it (once the project
        // list is known, never on an empty first answer).
        if self.feeds.projects.as_ref().is_some_and(Feed::synced) {
            let projects: Vec<PathBuf> = self.projects().iter().cloned().map(|p| p.path).collect();
            self.terminals.retain(|folder, _| projects.contains(folder));
            if self.terminal_folder.as_ref().is_some_and(|f| !projects.contains(f)) {
                self.terminal_shown = false;
            }
        }
        // Chats of agents gone go; the focused one stays (just made, it may not be listed yet).
        let focused = self.focused;
        self.chats.retain(|id, _| Some(*id) == focused || agents.iter().any(|a| a.id == *id));
        let shown = self.panes.len();
        self.panes.retain(|id| Some(*id) == focused || agents.iter().any(|a| a.id == *id));
        if self.panes.len() != shown {
            if self.panes.len() < 2 {
                self.panes.clear();
            }
            self.lay_out_split(cx);
        }
        // A rewind's copy, just made: opened.
        if let Some(known) = &self.open_next_new
            && let Some(new) = agents.iter().map(|a| a.id).find(|id| !known.contains(id))
        {
            self.open_next_new = None;
            cx.emit(OpenAgent(new));
        }
        // Folders a launch asked for before the agents were known.
        if !self.pending_folders.is_empty() && self.feeds.agents.as_ref().is_some_and(Feed::synced) {
            cx.emit(FoldersReady);
        }
        cx.notify();
    }

    /// What quitting would stop, said for a question: the agents working or waiting on one,
    /// and the jobs running in any project.
    pub fn busy(&self, cx: &App) -> Vec<String> {
        let mut busy: Vec<String> = self.agents().iter().filter(|a| matches!(a.status, Status::Working | Status::Blocked)).map(|a| a.title.clone()).collect();
        let jobs = self.tray.read(cx).running_all();
        if jobs > 0 {
            busy.push(if jobs == 1 { "a job".to_owned() } else { format!("{jobs} jobs") });
        }
        busy
    }

    /// Whether the file open to edit has changes not yet saved.
    pub fn unsaved(&self, cx: &App) -> bool {
        self.page.clone().and_then(|p| p.downcast::<crate::editor::EditorPage>().ok()).is_some_and(|p| p.read(cx).is_modified(cx))
    }

    pub(crate) fn agents(&self) -> std::rc::Rc<Vec<SideAgent>> {
        self.side_agents.clone()
    }

    pub(crate) fn projects(&self) -> std::rc::Rc<Vec<SideProject>> {
        self.side_projects.clone()
    }

    /// Every agent in the sidebar's order: the Running list, then each unfolded project's.
    fn order(&self) -> Vec<u32> {
        let agents = self.agents();
        let mut out = self.running.clone();
        for p in self.projects().iter().filter(|p| !p.collapsed) {
            for a in agents.iter().filter(|a| a.project == p.path) {
                if !out.contains(&a.id) {
                    out.push(a.id);
                }
            }
        }
        out
    }

    /// The agent in focus, if it is still there.
    pub fn focused(&self) -> Option<u32> {
        self.focused.filter(|id| self.agents().iter().any(|a| a.id == *id))
    }

    /// Focuses the agent at place `n` (from 0) in loomd's list.
    pub fn focus_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let agent = self.agents().get(n).map(|a| a.id).ok_or("no such agent")?;
        self.focus(agent, window, cx);
        Ok(())
    }

    /// Focuses `agent`, showing its conversation (made the first time, kept after).
    pub(crate) fn focus(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        // (made through chat_of: its events — files to open, subagents — reach the shell)
        let chat = self.chat_of(agent, window, cx);
        chat.update(cx, |chat, cx| chat.focus(window, cx));
        self.bring_forward(agent, window, cx);
    }

    /// `agent` the one in front (the panels follow it, split view marks its pane), the
    /// keyboard focus left where it is: a click in its pane goes on to what it pressed.
    fn bring_forward(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.focused;
        self.shown = Some(self.chat_of(agent, window, cx));
        if self.focused != Some(agent) {
            self.previous = self.focused;
        }
        self.focused = Some(agent);
        self.renaming = None;
        self.page = None;
        self.view = View::Workshop;
        grid::focus(&mut self.panes, before, agent);
        self.lay_out_split(cx);
        self.follow_project(agent, cx);
        conn::command("loom window", "mark_seen", json!({ "agent": agent.to_string() }));
        cx.notify();
    }

    /// The panels (files, todo, jobs) on agent `agent`'s project: none while loomd hasn't
    /// listed it yet (just made), then again once it has.
    fn follow_project(&mut self, agent: u32, cx: &mut Context<Self>) {
        let listed = self.agents().iter().find(|a| a.id == agent).cloned();
        let project_dir = listed.as_ref().map(|a| a.project.clone());
        self.files.update(cx, |f, cx| {
            f.set_agent(Some(agent), cx);
            f.set_project(project_dir.clone(), cx);
        });
        self.todos.update(cx, |t, cx| t.set_project(project_dir, Some(agent), cx));
        self.edited = listed.as_ref().map_or(0, |a| a.edited);
        self.tray.update(cx, |tray, cx| match listed {
            Some(a) => tray.set_project(Some(a.project), a.project_name, cx),
            None => tray.set_project(None, String::new(), cx),
        });
    }

    /// `loom <folder>`: that folder's first agent, or a new one there.
    /// shortcut: no project page to show yet (ticket 23).
    pub fn open_folder(&mut self, folder: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        // loomd's agents not known yet (a cold start): it waits for them, or it would start a
        // second agent in a folder that has one.
        if !self.feeds.agents.as_ref().is_some_and(Feed::synced) {
            self.pending_folders.push(folder.to_owned());
            return;
        }
        match self.agents().iter().find(|&a| folder.starts_with(&a.project)).cloned() {
            Some(agent) => self.focus(agent.id, window, cx),
            None => self.run_then_focus("new_agent", json!({ "folder": folder }), window, cx),
        }
    }

    /// Files agents opened for the user (`loom_open`): shown in the files panel, the ask done.
    fn handle_asks(&mut self, cx: &mut Context<Self>) {
        let items: Vec<Value> = self.feeds.asks.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        for item in items {
            let id = item["id"].as_str().unwrap_or_default().to_owned();
            if item["kind"] != "open" || !self.asks_done.insert(id.clone()) {
                continue;
            }
            if let Some(path) = item["path"].as_str() {
                let fg = Theme::of(cx).fg.to_rgb();
                let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                self.files.update(cx, |f, cx| f.show(std::path::Path::new(path), fg, cx));
                self.files_open = true;
                self.jobs_open = false;
            }
            conn::command("loom window", "ask_done", json!({ "id": id }));
        }
    }

    /// A toast saying `text`, gone after a few seconds.
    pub fn show_toast(&mut self, text: String, cx: &mut Context<Self>) {
        let toast = cx.new(|cx| loom_ui::toast::Toast::new(text, cx));
        self.put_toast(toast, cx);
    }

    /// A toast saying the error `text`, kept until it is closed.
    pub fn show_error(&mut self, text: String, cx: &mut Context<Self>) {
        let toast = cx.new(|_| loom_ui::toast::Toast::error(text));
        self.put_toast(toast, cx);
    }

    fn put_toast(&mut self, toast: Entity<loom_ui::toast::Toast>, cx: &mut Context<Self>) {
        // (an error stays until closed: a passing notice doesn't hide it)
        if self.toast.as_ref().is_some_and(|t| t.read(cx).is_error()) && !toast.read(cx).is_error() {
            return;
        }
        cx.subscribe(&toast, |a, _, _: &gpui::DismissEvent, cx| {
            a.toast = None;
            cx.notify();
        })
        .detach();
        self.toast = Some(toast);
        cx.notify();
    }

    /// Something floating over the window, dropped (and the focus back) when it is done.
    fn show_overlay<V: gpui::EventEmitter<gpui::DismissEvent> + Render>(&mut self, view: Entity<V>, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog open is modal: nothing opens under it.
        if self.dialog.is_some() {
            return;
        }
        cx.subscribe_in(&view, window, |a, _, _: &gpui::DismissEvent, window, cx| a.close_overlay(window, cx)).detach();
        self.overlay = Some(view.into());
        cx.notify();
    }

    /// A dialog over the window: it draws its own scrim and gives the focus back itself.
    fn show_dialog(&mut self, dialog: Entity<loom_ui::dialog::Dialog>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(&dialog, window, |a, _, _: &gpui::DismissEvent, window, cx| {
            a.dialog = None;
            // It gave the focus back where it was; with nowhere to give it, the chat takes it.
            if window.focused(cx).is_none() {
                match &a.shown {
                    Some(chat) => chat.update(cx, |chat, cx| chat.focus(window, cx)),
                    None => a.focus_handle.focus(window, cx),
                }
            }
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        // The chat only when drawn: focus on one hidden behind a page takes the window's keys.
        match &self.shown {
            Some(chat) if self.page.is_none() && self.view == View::Workshop => chat.update(cx, |chat, cx| chat.focus(window, cx)),
            _ => match self.notes.clone().filter(|_| self.view == View::Notes && self.page.is_none()) {
                Some(notes) => notes.read(cx).focus_handle.clone().focus(window, cx),
                None => self.focus_handle.focus(window, cx),
            },
        }
        cx.notify();
    }

    fn cheatsheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return self.close_overlay(window, cx);
        }
        let sheet = cx.new(|cx| Cheatsheet::new(window, cx));
        self.show_overlay(sheet, window, cx);
    }

    /// What the agents' turns used, by day, project and model.
    fn usage_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let history = cx.new(|cx| crate::usage::UsageHistory::new(window, cx));
        self.show_overlay(history, window, cx);
    }

    /// Ctrl+K: go to an agent by typing part of its name or project.
    fn go_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.agents().iter().map(|a| (a.id.to_string(), format!("{} · {}", a.title, a.project_name))).collect();
        let picker = cx.new(|cx| Picker::new("Go to an agent", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Ok(id) = id.parse() {
                a.focus(id, window, cx);
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// The project in front: the open project page's, else the shown agent's (none in the
    /// overview, the Notes, or with no agent open).
    fn project_in_front(&self, cx: &App) -> Option<PathBuf> {
        if let Some(board) = self.page.clone().and_then(|p| p.downcast::<Board>().ok()) {
            return Some(board.read(cx).project().to_path_buf());
        }
        if self.view != View::Workshop || self.page.is_some() || self.shown.is_none() {
            return None;
        }
        self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project)
    }

    /// Ctrl+N: a new agent in the project in front at once; with none, its project picked.
    fn new_agent_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.project_in_front(cx) {
            Some(folder) => self.run_then_focus("new_agent", json!({ "folder": folder }), window, cx),
            None => self.new_agent(window, cx),
        }
    }

    /// A new agent in a project picked (the one in front first, then the most recently used),
    /// or a past conversation picked up again (they come in as loomd finds them).
    fn new_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agents = self.agents();
        let focused_project = self.project_in_front(cx).or_else(|| self.focused.and_then(|id| agents.iter().find(|a| a.id == id)).map(|a| a.project.clone()));
        let mut projects = (*self.projects()).clone();
        projects.sort_by_key(|p| likelihood(&p.path, focused_project.as_deref(), &agents));
        let items = projects.iter().map(|p| (format!("new\u{1f}{}", p.path.display()), format!("New agent in {}", p.name))).collect();
        let picker = cx.new(|cx| Picker::new("New agent, or a past conversation", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            let parts: Vec<&str> = id.split('\u{1f}').collect();
            let (method, params) = match parts.as_slice() {
                ["new", folder] => ("new_agent", json!({ "folder": folder })),
                ["resume", session, folder, title] => ("resume", json!({ "session": session, "folder": folder, "title": title })),
                _ => return,
            };
            a.run_then_focus(method, params, window, cx);
        })
        .detach();
        // The focused project's past conversations, added when loomd has read them.
        if let Some(folder) = focused_project {
            let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
            conn::command_then("loom window", "past_conversations", json!({ "folder": folder }), move |result| {
                let _ = done.try_send(result.and_then(|r| r["conversations"].as_array().cloned()).unwrap_or_default());
            });
            let picker = picker.downgrade();
            cx.spawn(async move |_, cx| {
                if let Ok(past) = answer.recv().await {
                    let more = past
                        .iter()
                        .take(50)
                        .filter_map(|c| {
                            let (session, folder) = (c["session"].as_str()?, c["folder"].as_str()?);
                            let title = c["title"].as_str().unwrap_or("A past conversation");
                            Some((format!("resume\u{1f}{session}\u{1f}{folder}\u{1f}{title}"), format!("Resume: {title}")))
                        })
                        .collect();
                    picker.update(cx, |p, cx| p.extend(more, cx)).ok();
                }
            })
            .detach();
        }
        self.show_overlay(picker, window, cx);
    }

    /// Ctrl+Shift+N: a folder picked in the system's dialog, a new agent in it.
    fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(folder) = paths.into_iter().next()
            {
                this.update_in(cx, |a, window, cx| a.run_then_focus("new_agent", json!({ "folder": folder }), window, cx)).ok();
            }
        })
        .detach();
    }

    /// Runs `method` (new_agent, resume), then focuses the agent it answers with.
    pub(crate) fn run_then_focus(&mut self, method: &str, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Option<u32>>(1);
        conn::command_then("loom window", method, params, move |result| {
            let _ = done.try_send(result.and_then(|r| r["agent"].as_str().and_then(|a| a.parse().ok())));
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(agent)) = answer.recv().await {
                this.update_in(cx, |a, window, cx| a.focus(agent, window, cx)).ok();
            }
        })
        .detach();
    }

    /// A branch's name asked for, then an agent in a worktree of its own on it (a new branch
    /// from what `project` has checked out, in a folder beside it), focused.
    pub(super) fn new_worktree_agent(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("New agent in a worktree of its own", "The new branch's name, then Enter", window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(branch): &Picked, window, cx| {
            let branch = branch.trim();
            if branch.is_empty() {
                return;
            }
            a.close_overlay(window, cx);
            a.show_toast(format!("Making the worktree for {branch}…"), cx);
            a.run_then_focus("new_worktree_agent", json!({ "project": project, "branch": branch }), window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// The project at `root` trusted, asked first with what it will run: its own Claude
    /// settings (hooks, env, .mcp.json servers) run for its agents from their next start.
    fn trust_project(&mut self, project: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        // what its folder runs (a subfolder of its repository reads its own files too)
        let found = loom_core::trust::risky(project);
        let root = loom_core::trust::root(project);
        let root = root.as_path();
        let root = root.to_string_lossy().into_owned();
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(
                "Trust this project's Claude settings?",
                format!("Its agents will run what its files set up: {}. These run as you, on this machine. Trust only a project whose .claude folder and .mcp.json you know.", found.join(", ")),
                cx,
            )
            .button("Not now", |_, _| {}, cx)
            .button("Trust it", move |_, cx| {
                this.update(cx, |a, cx| {
                    // (read now: another change made while this was open stays)
                    let mut all: Vec<Value> = a.settings()["trusted_projects"].as_array().cloned().unwrap_or_default();
                    if !all.iter().any(|p| p.as_str() == Some(&root)) {
                        all.push(json!(root));
                    }
                    crate::settings::Settings::save("trusted_projects", Value::Array(all));
                    a.show_toast("Trusted: its hooks, env and servers load when its agents start again (Retry a refused one, Restart a running one).".into(), cx);
                })
                .ok();
            }, cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// The shell command each new worktree of `project` runs first (a job of its agent's),
    /// asked for; `-` clears it.
    pub(super) fn worktree_setup(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = match self.settings()["worktree_setup"][&project].as_str() {
            Some(now) => format!("Worktree setup (now: {now})"),
            None => "Worktree setup".to_owned(),
        };
        let picker = cx.new(|cx| Picker::ask(title, "A command each new worktree runs first (npm ci, cargo fetch…; $LOOM_PORT is its own port); - clears it", window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(command): &Picked, window, cx| {
            let command = command.trim();
            a.close_overlay(window, cx);
            if command.is_empty() {
                return;
            }
            let mut all = a.settings()["worktree_setup"].as_object().cloned().unwrap_or_default();
            if command == "-" {
                all.remove(&project);
            } else {
                all.insert(project.clone(), json!(command));
            }
            crate::settings::Settings::save("worktree_setup", Value::Object(all));
            a.show_toast(if command == "-" { "No setup for new worktrees.".to_owned() } else { format!("New worktrees run {command} first, in the tray.") }, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// `worktree_merge` or `worktree_remove` on agent `id`: what git said, in a toast. A merge
    /// that conflicts (loomd undid it) is handed to the agent: a message drafted in its box.
    pub(super) fn worktree_git(&mut self, id: u32, method: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // Removing closes the agent and deletes its folder (its ignored files too): asked first.
        if method == "worktree_remove" {
            let this = cx.entity().downgrade();
            let dialog = cx.new(|cx| {
                loom_ui::dialog::Dialog::new("Remove its worktree?", "The agent closes and its folder is deleted, files git ignores (an installed node_modules, a copied .env) too. Its branch stays unless it was merged.", cx)
                    .button("Keep it", |_, _| {}, cx)
                    .button("Remove it", move |window, cx| {
                        this.update(cx, |a, cx| a.worktree_git_now(id, "worktree_remove", window, cx)).ok();
                    }, cx)
            });
            return self.show_dialog(dialog, window, cx);
        }
        self.worktree_git_now(id, method, window, cx);
    }

    fn worktree_git_now(&mut self, id: u32, method: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
        conn::command_result("loom window", method, json!({ "agent": id.to_string() }), move |result| {
            let _ = done.try_send(result.map_err(|e| e.to_string()));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update_in(cx, |a, window, cx| match result {
                Ok(answer) => a.show_toast(answer["said"].as_str().unwrap_or("Done.").to_owned(), cx),
                Err(said) => {
                    a.show_error(said.clone(), cx);
                    let Some(base) = conflict_base(&said) else { return };
                    a.focus(id, window, cx);
                    if let Some(chat) = a.shown.clone() {
                        let text = format!("Merging your branch back into {base} conflicts (loom undid the merge). Here in your worktree, merge {base} into your branch, resolve the conflicts, check it builds and its tests pass, and commit. Then tell me it is ready to merge back.");
                        chat.update(cx, |c, cx| c.add_to_composer(&text, window, cx));
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Pairing (worktrees.rs), asked first: agent `id`'s branch checked out in its project's
    /// main checkout, detached, for the user to run and try.
    pub(super) fn pair(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).and_then(|a| a["cwd"].as_str().map(PathBuf::from)));
        let Some((dir, project)) = cwd.and_then(|dir| loom_core::worktrees::made_from(&dir).map(|project| (dir, project))) else { return };
        let name = project.file_name().map_or_else(|| project.display().to_string(), |n| n.to_string_lossy().into_owned());
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(
                format!("Check out its branch in {name}?"),
                format!("{name}'s folder goes to the branch's latest commit, detached: git won't check out a branch its worktree has. Run and try it there; commits made there land on no branch. Stop pairing puts {name} back on what it has now. Refused while {name} has changes not committed."),
                cx,
            )
            .button("Not now", |_, _| {}, cx)
            .button("Pair", move |_, cx| {
                let dir = dir.clone();
                // (asked at the click: an agent may have started a turn while the dialog was up)
                let canonical = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
                let project = canonical(&project);
                this.update(cx, |a, cx| {
                    let main_busy = a.feeds.agents.as_ref().is_some_and(|f| f.items().iter().any(|a| a["busy"] == true && a["cwd"].as_str().is_some_and(|cwd| canonical(std::path::Path::new(cwd)).starts_with(&project))));
                    a.git_toast(move || loom_core::worktrees::pair(&dir, main_busy), cx)
                })
                .ok();
            }, cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// Pairing stopped: the main checkout of agent `id`'s project back on what it had before.
    pub(super) fn unpair(&mut self, id: u32, cx: &mut Context<Self>) {
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).and_then(|a| a["cwd"].as_str().map(PathBuf::from)));
        if let Some(project) = cwd.and_then(|dir| loom_core::worktrees::made_from(&dir)) {
            self.git_toast(move || loom_core::worktrees::unpair(&project), cx);
        }
    }

    /// `git` run off the UI's thread; what it said, in a toast (a refusal's stays until closed).
    fn git_toast(&mut self, git: impl FnOnce() -> Result<String, String> + Send + 'static, cx: &mut Context<Self>) {
        let done = cx.background_spawn(async move { git() });
        cx.spawn(async move |this, cx| {
            let said = done.await;
            this.update(cx, |a, cx| {
                if let Some(board) = a.page.clone().and_then(|p| p.downcast::<Board>().ok()) {
                    board.update(cx, |b, cx| b.reread_paired(cx));
                }
                match said {
                    Ok(said) => a.show_toast(said, cx),
                    Err(why) => a.show_error(why, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// A new agent in agent `id`'s folder, started in plan mode (it can't edit), asked to
    /// review `id`'s uncommitted changes; focused once loomd has made it.
    pub(super) fn review_agent(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).cloned()) else { return };
        let title = item["title"].as_str().unwrap_or("the agent").to_owned();
        let folder = item["cwd"].as_str().or(item["project_id"].as_str()).unwrap_or_default().to_owned();
        // The files it changed (loomd keeps them), named in the brief beside what git says.
        let (done, answer) = async_channel::bounded::<Vec<String>>(1);
        conn::command_then("loom window", "changes", json!({ "agent": id.to_string() }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f["path"].as_str().map(str::to_owned)).collect();
            let _ = done.try_send(files);
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = answer.recv().await.unwrap_or_default();
            let params = json!({ "folder": folder, "title": format!("Review of {title}"), "mode": "plan", "brief": review_brief(&title, &files) });
            this.update_in(cx, |a, window, cx| a.run_then_focus("new_agent", params, window, cx)).ok();
        })
        .detach();
    }

    /// A recipe run on the agent in view: its steps sent one per turn (loomd's `run_recipe`).
    pub(super) fn choose_recipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.focused() else {
            return self.show_toast("Open an agent first: a recipe runs on the agent in view".into(), cx);
        };
        let recipes = loom_core::recipes::list();
        let mut items: Vec<crate::picker::Item> = recipes
            .iter()
            .enumerate()
            .map(|(i, (name, bounds, steps))| {
                let label = match bounds.describe() {
                    settled if settled.is_empty() => format!("{name} · {} steps", steps.len()),
                    settled => format!("{name} · {} steps · {settled}", steps.len()),
                };
                crate::picker::Item::new(format!("{i}"), label).keywords(steps.first().cloned().unwrap_or_default())
            })
            .collect();
        items.push(crate::picker::Item::new("edit", "Edit recipes… (a Markdown file each, steps between --- lines; verify:, max-turns:, quiet: lines as front matter, between a first --- line and the next)").keywords("folder new change"));
        let picker = cx.new(|cx| Picker::new("Run which recipe? Each step goes when the turn before it ends.", items, window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if id == "edit" {
                return cx.open_with_system(&loom_core::recipes::folder());
            }
            let Some((_, bounds, steps)) = id.parse::<usize>().ok().and_then(|i| recipes.get(i)) else { return };
            let count = steps.len();
            let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
            let mut params = bounds.to_params();
            params["agent"] = json!(agent.to_string());
            params["steps"] = json!(steps);
            conn::command_result("loom window", "run_recipe", params, move |result| {
                let _ = done.try_send(result.map(|_| ()).map_err(|e| e.to_string()));
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(result) = answer.recv().await else { return };
                this.update(cx, |a, cx| match result {
                    Ok(()) => a.show_toast(format!("Recipe started: {count} steps, one per turn. Esc ends it."), cx),
                    Err(err) => a.show_error(err, cx),
                })
                .ok();
            })
            .detach();
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// A project's page (its board, its past conversations) in place of the chat.
    pub fn open_board(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.projects().iter().find(|&p| p.path == project).cloned().map_or_else(|| project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), |p| p.name);
        // The session settings an agent offers (its project's first): what tries can pick from.
        let here = project.to_string_lossy().into_owned();
        let options = self.feeds.agents.as_ref().and_then(|f| f.items().iter().filter(|a| a["options"].as_array().is_some_and(|o| o.iter().any(|o| o["id"] == "model"))).min_by_key(|a| a["project_id"].as_str() != Some(here.as_str())).map(|a| a["options"].clone())).unwrap_or_default();
        let board = cx.new(|cx| Board::new(project, name, options, cx));
        cx.subscribe_in(&board, window, |a, _, Resume(session, folder, title), window, cx| {
            a.run_then_focus("resume", json!({ "session": session, "folder": folder, "title": title }), window, cx);
        })
        .detach();
        cx.subscribe_in(&board, window, |a, _, KeepTry(agent, method), window, cx| a.worktree_git(*agent, method, window, cx)).detach();
        self.page = Some(board.into());
        // (Overview would stay drawn over it; focus left on a chat no longer drawn would swallow
        // the window's keys)
        self.view = View::Workshop;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Home (the overview: today, usage, who is on what), in place of the chat.
    pub fn open_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overview = None;
        self.ensure_overview(window, cx);
        self.view = View::Overview;
        // A file left open in the workshop isn't the overview's.
        self.files.update(cx, |f, _| f.drop_file());
        // The view's keys work at once (what had the keyboard may have gone with the old view).
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Where the window keeps its sides' widths (its own file, beside loom's state; a test
    /// instance's apart).
    fn widths_path() -> PathBuf {
        let id = Self::app_id();
        loom_core::state::dir().join(match loom_core::state::suffix(&id) {
            None => "gpui-widths.json".to_owned(),
            Some(suffix) => format!("gpui-widths-{suffix}.json"),
        })
    }

    /// The widths saved last time (the defaults when none were).
    fn load_widths(&mut self, cx: &mut Context<Self>) {
        let Ok(text) = std::fs::read_to_string(Self::widths_path()) else { return };
        let Ok(saved) = serde_json::from_str::<Value>(&text) else { return };
        let (sidebar, panel, notes) = saved_widths(&saved);
        (self.sidebar_width, self.notes_width) = (sidebar, notes);
        self.files.update(cx, |f, _| f.width = panel);
        self.sets = saved["sets"].as_array().cloned().unwrap_or_default();
    }

    /// The widths saved, 300 ms after the last change (a drag moves many times a second).
    fn save_widths(&mut self, cx: &mut Context<Self>) {
        let saved = self.saved_widths(cx);
        let executor = cx.background_executor().clone();
        self._save_widths = Some(cx.background_executor().spawn(async move {
            executor.timer(std::time::Duration::from_millis(300)).await;
            if let Err(why) = Agents::write_widths(&saved) {
                loom_core::log::write("window", &format!("the sides' widths not saved to {}: {why}", Agents::widths_path().display()));
            }
        }));
    }

    /// What `widths_path` keeps: the sides' widths and the split sets.
    fn saved_widths(&self, cx: &App) -> Value {
        json!({ "sidebar": self.sidebar_width, "workshop_panel": self.files.read(cx).width, "notes_panel": self.notes_width, "sets": self.sets })
    }

    fn write_widths(saved: &Value) -> std::io::Result<()> {
        let path = Agents::widths_path();
        path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, saved.to_string()))
    }

    /// The workshop: the agents' sidebar and the shown chat, which takes the keyboard.
    fn show_workshop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Workshop;
        self.ensure_overview(window, cx);
        match self.shown.clone() {
            Some(chat) if self.page.is_none() => chat.update(cx, |c, cx| c.focus(window, cx)),
            _ => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// The overview made (once; the workshop shows it when no agent is open).
    fn ensure_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overview.is_none() {
            let digest = self.digest.clone();
            let overview = cx.new(|cx| Overview::new(digest, cx));
            cx.subscribe_in(&overview, window, |a, _, Open(id), window, cx| a.focus(*id, window, cx)).detach();
            self.overview = Some(overview);
        }
    }

    /// The Notes view: its chats on the left, the chat, its tools on the right.
    fn show_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notes.is_none() {
            let notes = cx.new(|cx| crate::notes::Notes::new(window, cx));
            self.notes_panel = Some(cx.new(|cx| crate::part::Part::new(&notes, |n, _, cx| n.panel(cx), cx)));
            // Its side list and panel are drawn here: redrawn as it changes, while it shows.
            cx.observe(&notes, |a, _, cx| {
                if a.view == View::Notes {
                    cx.notify();
                }
            })
            .detach();
            self.notes = Some(notes);
        }
        self.view = View::Notes;
        // Its keys from now (Ctrl+N a new Notes chat, not a new agent).
        if let Some(notes) = &self.notes {
            notes.read(cx).focus_handle.clone().focus(window, cx);
        }
        cx.notify();
    }

    /// The jobs in the right panel, or the panel back to the view's tool (closed if it was).
    fn toggle_jobs(&mut self, cx: &mut Context<Self>) {
        self.jobs_open = !self.jobs_open;
        cx.notify();
    }

    /// Tool `n` (from 0) of the shown view's right strip shown; the shown one again hides the
    /// panel.
    fn pick_tool(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        // (calm freezes the layout: leaving calm, it is as it was)
        if self.calm() {
            return;
        }
        // From the jobs, a tool shows (even the one under them).
        let from_jobs = std::mem::take(&mut self.jobs_open);
        match self.view {
            View::Notes => {
                let Some(notes) = self.notes.clone() else { return };
                let Some(&(tool, ..)) = NOTES_TOOLS.get(n) else { return };
                let same = notes.read(cx).tool == tool;
                if same && self.notes_panel_open && !from_jobs {
                    self.notes_panel_open = false;
                } else {
                    notes.update(cx, |n, cx| n.pick(tool, window, cx));
                    self.notes_panel_open = true;
                }
            }
            View::Workshop | View::Overview => {
                let Some(&(tab, ..)) = WORKSHOP_TOOLS.get(n) else { return };
                let same = self.files.read(cx).tab == tab;
                if same && self.files_open && !from_jobs {
                    self.files_open = false;
                } else {
                    let opening = !self.files_open;
                    self.files.update(cx, |f, cx| f.pick_tab(tab, cx));
                    self.files_open = true;
                    self.jobs_open = false;
                    if opening {
                        self.files.update(cx, |f, cx| f.refresh(cx));
                        let files = self.files.clone();
                        files.update(cx, |f, cx| f.focus_panel(window, cx));
                    }
                }
            }
        }
        cx.notify();
    }

    /// The agents as the inbox weighs them (`with_asks`).
    fn inbox_agents(&self) -> Vec<Value> {
        let agents = self.feeds.agents.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        with_asks(agents, &self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default())
    }

    /// Ctrl+I: every agent that needs the user, to go to one: its questions first, then
    /// failed, then finished with something not seen yet, in three tabs (Tab, Shift+Tab: needs
    /// you, finished, all). 1–9 go to a row's agent; Ctrl+Enter marks the selected one seen;
    /// Alt+S snoozes it until it has news; Ctrl+K on one: go, mark it seen or snooze it.
    fn inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.inbox_agents();
        keep_snoozed(&mut self.snoozed, &raw);
        let (items, counts) = inbox_items(&raw, &self.snoozed, INBOX_ALL);
        if items.is_empty() {
            return self.show_toast("Nothing needs you: no questions, failures or unseen replies".into(), cx);
        }
        // The first tab with something on it; only snoozed ones: All, with its row to show them.
        let tab = (0..INBOX_ALL).find(|t| counts[*t] > 0).unwrap_or(INBOX_ALL);
        let (items, counts) = inbox_items(&raw, &self.snoozed, tab);
        let picker = cx.new(|cx| {
            let mut picker = Picker::new("What needs you", items, window, cx);
            picker.set_placeholder("Type to filter, 1–9 to go, Ctrl+Enter marks it seen, Alt+S snoozes, Tab switches", cx);
            picker.set_tabs(inbox_tabs(counts), tab, cx);
            picker
        });
        // The rows marked seen while it is open, each with its activity then (loomd's word on
        // them comes a moment later; news before it brings the row back).
        let done: std::rc::Rc<std::cell::RefCell<HashMap<String, Value>>> = Default::default();
        // Listed again after each change; nothing left anywhere, not even snoozed, it closes.
        let relist = {
            let done = done.clone();
            move |a: &mut Agents, picker: &Entity<Picker>, window: &mut Window, cx: &mut Context<Agents>| {
                let mut raw = a.inbox_agents();
                drop_marked(&mut raw, &done.borrow());
                let tab = picker.read(cx).tab();
                let (items, counts) = inbox_items(&raw, &a.snoozed, tab);
                if counts[INBOX_ALL] == 0 && items.is_empty() {
                    return a.close_overlay(window, cx);
                }
                picker.update(cx, |p, cx| {
                    p.set_items(items, cx);
                    p.set_tabs(inbox_tabs(counts), tab, cx);
                });
            }
        };
        let snooze = |a: &mut Agents, agent: &str| {
            if let Some(item) = a.inbox_agents().into_iter().find(|i| i["id"].as_str() == Some(agent)) {
                a.snoozed.insert(agent.to_owned(), activity(&item));
            }
        };
        cx.subscribe_in(&picker, window, {
            let (done, relist) = (done.clone(), relist.clone());
            move |a, picker, crate::picker::SecondOf(id): &crate::picker::SecondOf, window, cx| {
                let Some(agent) = id.strip_prefix("go:") else { return };
                conn::command("loom window", "mark_seen", json!({ "agent": agent }));
                if let Some(item) = a.inbox_agents().into_iter().find(|i| i["id"].as_str() == Some(agent)) {
                    done.borrow_mut().insert(agent.to_owned(), activity(&item));
                }
                // From the agent's own page (Ctrl+K): done with it, back to the list.
                picker.update(cx, |p, cx| p.to_first(cx));
                relist(a, picker, window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&picker, window, {
            let relist = relist.clone();
            move |a, picker, crate::picker::SnoozeOf(id): &crate::picker::SnoozeOf, window, cx| {
                // A row of the list (`go:<id>`) or of an agent's own page (`<verb>:<id>`), which
                // goes back to the list after.
                let Some((_, agent)) = id.split_once(':') else { return };
                snooze(a, agent);
                picker.update(cx, |p, cx| p.to_first(cx));
                relist(a, picker, window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&picker, window, {
            let relist = relist.clone();
            move |a, picker, _: &crate::picker::Tabbed, window, cx| relist(a, picker, window, cx)
        })
        .detach();
        cx.subscribe_in(&picker, window, move |a, picker, Picked(id): &Picked, window, cx| {
            let (verb, agent) = id.split_once(':').unwrap_or((id, ""));
            match verb {
                "seen" => conn::command("loom window", "mark_seen", json!({ "agent": agent })),
                "all-seen" => conn::command("loom window", "mark_seen", json!({ "all": true })),
                "snooze" => snooze(a, agent),
                "unsnooze" => {
                    a.snoozed.clear();
                    return relist(a, picker, window, cx);
                }
                _ => {
                    if let Ok(id) = agent.parse() {
                        a.close_overlay(window, cx);
                        a.focus(id, window, cx);
                    }
                    return;
                }
            }
            a.close_overlay(window, cx);
        })
        .detach();
        cx.subscribe_in(&picker, window, |_, picker, crate::picker::MoreOf(id): &crate::picker::MoreOf, _, cx| {
            let Some(agent) = id.strip_prefix("go:") else { return };
            let items = vec![
                crate::picker::Item::new(format!("go:{agent}"), "Go to it"),
                crate::picker::Item::new(format!("seen:{agent}"), "Mark it seen"),
                crate::picker::Item::new(format!("snooze:{agent}"), "Snooze it until it has news").key(Some("Alt+S".into())),
            ];
            picker.update(cx, |p, cx| p.push("The agent", items, cx));
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// loomd's settings, as last said (empty before the feed syncs).
    fn settings(&self) -> Value {
        self.feeds.settings.as_ref().and_then(|f| f.items().first().cloned()).unwrap_or_default()
    }

    /// The theme and the text zoom follow the settings, whoever changed them.
    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let s = self.settings();
        if s.is_null() {
            return;
        }
        // This process's own copy (speech to text and Scribe read it).
        let before = loom_core::settings::get();
        let now = loom_core::settings::from_item(&s, &before);
        // The composer's "Working" line names Esc only without the hint bar (cached chats redrawn).
        let hints_changed = (now.hint_bar, now.calm) != (before.hint_bar, before.calm);
        loom_core::settings::adopt(now);
        if hints_changed {
            cx.refresh_windows();
        }
        let terminal_font = s["terminal_font"].as_str().unwrap_or(loom_core::settings::TERMINAL_FONT);
        if cx.try_global::<crate::terminal::TerminalFont>().is_none_or(|f| f.0 != terminal_font) {
            cx.set_global(crate::terminal::TerminalFont(terminal_font.to_owned()));
            cx.refresh_windows();
        }
        let theme = crate::themes::theme(s["theme"].as_str().unwrap_or("nocturne"), crate::themes::is_dark(s["theme_mode"].as_str().unwrap_or(""), cx));
        let scale = s["text_scale"].as_f64().unwrap_or(1.0) as f32;
        let old = cx.try_global::<TextScale>().map_or(1.0, |t| t.0);
        if theme != Theme::of(cx) || scale != old {
            cx.set_global(theme);
            cx.set_global(TextScale(scale));
            cx.refresh_windows();
        }
    }

    /// What loomd is to this window: connected as the same version, older or newer (its
    /// version, or commands this window uses that it lacks), refusing it, or not reachable.
    fn loomd_state(&self) -> (&'static str, String, String) {
        conn::loomd_state(env!("CARGO_PKG_VERSION")).unwrap_or_else(|| ("suspended", "loomd…".to_owned(), "Connecting to loomd…".to_owned()))
    }

    fn app_id() -> String {
        std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned())
    }

    /// The footer clicked: an older or newer loomd restarted as this window's version (after
    /// asking: its working agents stop), a newer loom installed restarted into, a refusing one
    /// explained, a gone one started again.
    fn loomd_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restarting {
            return;
        }
        let (state, _, tip) = self.loomd_state();
        let socket = loom_core::api::socket::socket_path(&Self::app_id());
        let busy: Vec<String> = self.agents().iter().filter(|a| a.status == Status::Working).map(|a| a.title.clone()).collect();
        let stops = if busy.is_empty() { String::new() } else { format!(" Working now, they stop (their conversations are kept and go on): {}.", busy.join(", ")) };
        let this = cx.entity().downgrade();
        let dialog = match state {
            // Not reachable: asked off the window's thread (a hung socket waits seconds); none
            // answers, so one is started (nothing runs to stop).
            "suspended" => {
                let gone = cx.background_executor().spawn(async move { loom_core::api::socket::running(&socket).is_none() });
                cx.spawn(async move |this, cx| {
                    if gone.await {
                        this.update(cx, |a, cx| a.restart_loomd(cx)).ok();
                    }
                })
                .detach();
                return;
            }
            "blocked" if conn::update_installed() => cx.new(|cx| {
                // shortcut: restarts now only; add "when quiet" (once no agent works) if asked for.
                loom_ui::dialog::Dialog::new("Restart into the new loom?", format!("Restarting stops loomd and this window and starts the new ones; conversations are kept.{stops}"), cx)
                    .button("Later", |_, _| {}, cx)
                    .button("Restart now", move |_, cx| relaunch(cx), cx)
            }),
            "blocked" => cx.new(|cx| {
                loom_ui::dialog::Dialog::new("Restart loomd?", format!("{tip}{stops}"), cx).button("Cancel", |_, _| {}, cx).button("Restart", move |_, cx| {
                    this.update(cx, |a, cx| a.restart_loomd(cx)).ok();
                }, cx)
            }),
            "failed" => cx.new(|cx| loom_ui::dialog::Dialog::new("loomd refuses this window", tip, cx).button("Close", |_, _| {}, cx)),
            _ => return,
        };
        self.show_dialog(dialog, window, cx);
    }

    /// loomd stopped, then started again as this window's version; the connection follows.
    pub fn restart_loomd(&mut self, cx: &mut Context<Self>) {
        self.restarting = true;
        self.loomd_sign = ("suspended", "loomd…".to_owned(), "loomd is starting as this window's version.".to_owned());
        cx.notify();
        // Asked to stop; one older than loomd_stop is sent SIGTERM (as `systemctl stop` would).
        let hello = conn::loomd().map(|r| r.hello()).unwrap_or_default();
        let asked = hello["capabilities"]["commands"].as_array().is_some_and(|c| c.iter().any(|c| c == "loomd_stop"));
        if asked {
            conn::command("loom window", "loomd_stop", json!({}));
        }
        let app_id = Self::app_id();
        let socket = loom_core::api::socket::socket_path(&app_id);
        let work = cx.background_executor().spawn(async move { conn::restart_loomd(&socket, &app_id, asked) });
        cx.spawn(async move |this, cx| {
            let started = work.await;
            this.update(cx, |a, cx| {
                a.restarting = false;
                a.loomd_sign = match started {
                    Ok(()) => a.loomd_state(),
                    Err(err) => ("failed", "loomd: failed".to_owned(), err),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Away mode: for how long (or ended). While on, Claude's own questions are answered
    /// "decide yourself, note it on the board"; permissions still wait.
    fn choose_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = loom_core::state::now();
        let mut choices: Vec<(u64, String)> = vec![(now + 3600, "For 1 hour".into()), (now + 3 * 3600, "For 3 hours".into())];
        for hour in [7, 9] {
            if let Some(at) = loom_core::settings::next_clock(hour) {
                choices.push((at, format!("Until {hour}:00")));
            }
        }
        if self.settings()["away_until"].as_u64().unwrap_or(0) > now {
            choices.insert(0, (0, "I'm back: end away mode".into()));
        }
        let items = choices.into_iter().map(|(until, label)| (until.to_string(), label)).collect();
        let picker = cx.new(|cx| Picker::new("Away: agents decide their own questions (permissions still wait). Until…", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(until): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Ok(until) = until.parse::<u64>() {
                conn::command("loom window", "set_settings", json!({ "changes": { "away_until": until } }));
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }


    /// The chat of `agent`, made if it isn't yet.
    fn chat_of(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) -> Entity<Chat> {
        if let Some(chat) = self.chats.get(&agent) {
            return chat.clone();
        }
        let chat = cx.new(|cx| Chat::follow(agent, window, cx));
        // Edit from here, under one of the user's messages: how, asked.
        cx.subscribe_in(&chat, window, |a, _, crate::chat::Rewind(agent, entry): &crate::chat::Rewind, window, cx| a.ask_rewind(*agent, entry.clone(), window, cx)).detach();
        // A press in a pane of split view: its agent in front. The keyboard follows (its
        // composer) unless the press put it in the pane already (a form's box, the find box).
        cx.subscribe_in(&chat, window, move |a, chat, _: &crate::chat::Pressed, window, cx| {
            if a.panes.contains(&agent) && a.focused != Some(agent) {
                if chat.read(cx).holds_focus(window, cx) {
                    a.bring_forward(agent, window, cx);
                } else {
                    a.focus(agent, window, cx);
                }
            }
        })
        .detach();
        // Review all, above the composer: every change in one view.
        // A file a call worked on: shown in the files panel.
        cx.subscribe(&chat, |a, _, crate::chat::OpenFile(path): &crate::chat::OpenFile, cx| {
            let fg = Theme::of(cx).fg.to_rgb();
            let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
            let path = PathBuf::from(path);
            a.files.update(cx, |f, cx| f.show(&path, fg, cx));
            a.files_open = true;
            a.jobs_open = false;
            cx.notify();
        })
        .detach();
        // A subagent's conversation, opened from the crew strip: shown in place of the chat.
        // Back (or Esc) returns to the agent's chat.
        cx.subscribe_in(&chat, window, |a, _, crate::chat::OpenSubagent(agent, id, name): &crate::chat::OpenSubagent, window, cx| {
            let page = cx.new(|cx| crate::subagent::SubagentPage::new(*agent, id, name, window, cx));
            cx.subscribe_in(&page, window, |a, _, _: &crate::subagent::Close, window, cx| {
                a.page = None;
                a.close_overlay(window, cx);
            })
            .detach();
            a.page = Some(page.into());
            a.view = View::Workshop;
            cx.notify();
        })
        .detach();
        self.chats.insert(agent, chat.clone());
        chat
    }

    /// Two panes' divider made again if they show other agents now (none otherwise: three or
    /// four are laid out in a grid as drawn). Every pane's chat is made already.
    fn lay_out_split(&mut self, cx: &mut Context<Self>) {
        let pair = match self.panes[..] {
            [left, right] => Some([left, right]),
            _ => None,
        };
        if self.split.as_ref().map(|(shown, _)| *shown) != pair {
            self.split = pair.and_then(|[left, right]| {
                let (left, right) = (self.chats.get(&left)?.clone(), self.chats.get(&right)?.clone());
                Some((pair?, cx.new(|cx| loom_ui::split::Split::new(left.into(), right.into(), cx))))
            });
        }
        cx.notify();
    }

    /// Split view as drawn (none when not split): two panes with their divider, or three or
    /// four in a grid, two to a row (a row of one is the width's).
    fn panes_view(&self, theme: &Theme) -> Option<gpui::AnyElement> {
        if let Some((_, split)) = &self.split {
            return Some(split.clone().into_any_element());
        }
        if self.panes.len() < 3 {
            return None;
        }
        let pane = |id: &u32| div().flex_1().min_w_0().h_full().children(self.chats.get(id).map(|c| c.clone().cached(full())));
        let line = |d: gpui::Div| d.flex_shrink_0().bg(theme.line);
        let rows = self.panes.chunks(2).enumerate().flat_map(|(i, row)| {
            let mut cells = div().flex().flex_1().min_h_0().w_full();
            for (j, id) in row.iter().enumerate() {
                if j > 0 {
                    cells = cells.child(line(div().w(px(1.)).h_full()));
                }
                cells = cells.child(pane(id));
            }
            [(i > 0).then(|| line(div().h(px(1.)).w_full())), Some(cells)]
        });
        Some(div().size_full().flex().flex_col().children(rows.flatten()).into_any_element())
    }

    /// Ctrl+\\: the previous agent beside this one, or back to one.
    fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let split = !self.panes.is_empty();
        self.panes.clear();
        if !split
            && let (Some(focused), Some(previous)) = (self.focused, self.previous)
            && focused != previous
            && self.agents().iter().any(|a| a.id == previous)
        {
            self.chat_of(previous, window, cx);
            self.panes = vec![focused, previous];
        }
        self.lay_out_split(cx);
    }

    /// Ctrl+B A: the next agent in a pane of its own (up to four), focused.
    fn add_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = self.focused() else { return };
        if self.panes.len() >= grid::MOST {
            return self.show_toast(format!("{} agents side by side at most: Ctrl+B Q closes a pane", grid::MOST), cx);
        }
        let mut panes = if self.panes.is_empty() { vec![focused] } else { self.panes.clone() };
        let previous = self.previous.filter(|p| self.agents().iter().any(|a| a.id == *p));
        let Some(agent) = grid::next_to_add(&panes, previous, &self.order()) else {
            return self.show_toast("No other agent to show beside this one".into(), cx);
        };
        panes.push(agent);
        self.panes = panes;
        self.focus(agent, window, cx);
    }

    /// Ctrl+B Q: the focused pane closed (its agent goes on, in the sidebar); the one in its
    /// place focused.
    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = self.focused else { return };
        if let Some(next) = grid::remove(&mut self.panes, focused) {
            self.focus(next, window, cx);
        }
    }

    /// The split shown saved as set `name` (one of that name replaced), written at once.
    fn save_set(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.calm() {
            return;
        }
        let agents = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let panes = grid::to_set(&self.panes, &agents);
        if panes.is_empty() {
            return self.show_error("Not saved: none of these agents has a conversation yet".into(), cx);
        }
        let skipped = self.panes.len() - panes.len();
        self.sets.retain(|s| s["name"].as_str() != Some(name));
        self.sets.push(json!({ "name": name, "panes": panes }));
        // (now, not debounced: a save still waiting would write the sets as they were)
        self._save_widths = None;
        if let Err(err) = Agents::write_widths(&self.saved_widths(cx)) {
            return self.show_error(format!("The set couldn't be saved: {err}"), cx);
        }
        let left = if skipped > 0 { format!(" ({skipped} left out: no conversation yet)") } else { String::new() };
        self.show_toast(format!("Split saved{left}: \"Open set: {name}\" in the palette brings it back"), cx);
    }

    /// Set `name` shown side by side: those of its agents still open, the first focused.
    fn open_set(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // (calm freezes the layout: leaving calm, it is as it was)
        if self.calm() {
            return;
        }
        let agents = self.feeds.overview.as_ref().map(|f| f.items().clone()).unwrap_or_default();
        let set = self.sets.iter().find(|s| s["name"].as_str() == Some(name)).and_then(|s| s["panes"].as_array().cloned()).unwrap_or_default();
        let panes = grid::from_set(&set, &agents);
        let Some(&first) = panes.first() else {
            return self.show_toast(format!("None of {name}'s agents is open now"), cx);
        };
        for &agent in &panes {
            self.chat_of(agent, window, cx);
        }
        // (one left is no split: shown alone)
        self.panes = if panes.len() < 2 { Vec::new() } else { panes };
        self.focus(first, window, cx);
    }

    /// Alt+← / Alt+→: the focus to the pane `by` places on, round the grid.
    fn step_pane(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = grid::step(&self.panes, self.focused, by) {
            self.focus(agent, window, cx);
        }
    }

    /// Ctrl+P: a file of the focused agent's project, found by name, shown in the files panel.
    fn find_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project) else {
            return self.show_toast("Focus an agent first: Ctrl+P finds in its project".into(), cx);
        };
        let picker = cx.new(|cx| Picker::new("Find a file", Vec::<crate::picker::Item>::new(), window, cx));
        let root = project.clone();
        cx.subscribe_in(&picker, window, move |a, _, Picked(path): &Picked, window, cx| {
            a.close_overlay(window, cx);
            let fg = Theme::of(cx).fg.to_rgb();
            let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
            let full = root.join(path);
            a.files.update(cx, |f, cx| f.show(&full, fg, cx));
            a.files_open = true;
            a.jobs_open = false;
            cx.notify();
        })
        .detach();
        // Every file loomd finds (up to 500), filtered as the user types.
        let (done, answer) = async_channel::bounded::<Vec<String>>(1);
        conn::command_then("loom window", "files_find", json!({ "project": project, "query": "", "limit": 500 }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f.as_str().map(str::to_owned)).collect();
            let _ = done.try_send(files);
        });
        let weak = picker.downgrade();
        cx.spawn(async move |_, cx| {
            if let Ok(files) = answer.recv().await {
                weak.update(cx, |p, cx| p.extend(files.into_iter().map(|f| (f.clone(), f)).collect(), cx)).ok();
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// Meaning search for the user, what loom_find answers agents: asked in words, searched by
    /// loomd (by meaning when Settings has it on for code, else by words), the places found
    /// picked from and opened at their line.
    fn find_by_meaning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("Find code by meaning", "Describe what you're looking for, then Enter", window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(query): &Picked, window, cx| {
            a.close_overlay(window, cx);
            a.search_code(query.clone(), window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// Words asked for, then the past conversations of the sidebar's projects with a message
    /// holding them all (searched by loomd), the one picked resumed as the Board resumes one.
    fn search_past(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("Search past conversations", "Words said in it (yours or Claude's), then Enter", window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(query): &Picked, window, cx| {
            a.close_overlay(window, cx);
            a.show_toast("Searching…".into(), cx);
            let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
            conn::command_result("loom window", "search_conversations", json!({ "query": query }), move |result| {
                let _ = done.try_send(result.map_err(|e| e.to_string()));
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(result) = answer.recv().await else { return };
                this.update_in(cx, |a, window, cx| {
                    let found = match result {
                        Ok(answer) => answer["found"].as_array().cloned().unwrap_or_default(),
                        Err(err) => return a.show_error(err, cx),
                    };
                    if found.is_empty() {
                        return a.show_toast("No past conversation says all of those words.".into(), cx);
                    }
                    let projects = a.projects();
                    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
                    let resumes: Vec<Value> = found.iter().map(|f| json!({ "session": f["session"], "folder": f["folder"], "title": f["title"] })).collect();
                    // Each one's title, project and time as its heading, the words found under it.
                    let items = found
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            let folder = text(&f["folder"]);
                            let project = projects.iter().filter(|p| std::path::Path::new(&folder).starts_with(&p.path)).max_by_key(|p| p.path.as_os_str().len()).map_or_else(String::new, |p| p.name.clone());
                            let title = f["title"].as_str().unwrap_or("A past conversation");
                            let heading = format!("{title} · {project} · {}", loom_core::history::ago(&text(&f["updated"])));
                            crate::picker::Item::new(i.to_string(), text(&f["snippet"])).group(heading)
                        })
                        .collect();
                    let picker = cx.new(|cx| Picker::new("Past conversations, newest first", items, window, cx));
                    cx.subscribe_in(&picker, window, move |a, _, Picked(i): &Picked, window, cx| {
                        a.close_overlay(window, cx);
                        if let Some(params) = i.parse::<usize>().ok().and_then(|i| resumes.get(i)).cloned() {
                            a.run_then_focus("resume", params, window, cx);
                        }
                    })
                    .detach();
                    a.show_overlay(picker, window, cx);
                })
                .ok();
            })
            .detach();
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// `query` searched for where the focused agent works (else its project).
    pub fn search_code(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project) else {
            return self.show_toast("Focus an agent first: the search is in its project".into(), cx);
        };
        let focused = self.focused.map(|id| id.to_string());
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|i| i["id"].as_str().map(str::to_owned) == focused).and_then(|i| i["cwd"].as_str().map(PathBuf::from)));
        let root = cwd.unwrap_or_else(|| project.clone());
        self.show_toast("Searching…".into(), cx);
        let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
        // loomd's index of the folder, the one agents' loom_find shares.
        conn::command_result("loom window", "find_code", json!({ "query": query, "root": root, "project": project, "limit": 20 }), move |result| {
            let _ = done.try_send(result.map_err(|e| e.to_string()));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update_in(cx, |a, window, cx| {
                let found = match result {
                    Ok(answer) => answer["found"].as_array().cloned().unwrap_or_default(),
                    Err(err) => return a.show_error(err, cx),
                };
                if found.is_empty() {
                    return a.show_toast("Nothing found: try other words (what the code would call it).".into(), cx);
                }
                let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_owned();
                let places: Vec<(PathBuf, usize)> = found.iter().map(|f| (root.join(text(&f["path"])), f["line"].as_u64().unwrap_or(1) as usize)).collect();
                let items = found.iter().enumerate().map(|(i, f)| (i.to_string(), format!("{}:{}  {}", text(&f["path"]), f["line"].as_u64().unwrap_or(1), text(&f["head"])))).collect();
                let picker = cx.new(|cx| Picker::new("Where it is, best first", items, window, cx));
                cx.subscribe_in(&picker, window, move |a, _, Picked(i): &Picked, window, cx| {
                    a.close_overlay(window, cx);
                    let Some((path, line)) = i.parse::<usize>().ok().and_then(|i| places.get(i)).cloned() else { return };
                    let fg = Theme::of(cx).fg.to_rgb();
                    let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                    a.files.update(cx, |f, cx| f.show_at(&path, line, fg, cx));
                    a.files_open = true;
                    a.jobs_open = false;
                    cx.notify();
                })
                .detach();
                a.show_overlay(picker, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The conversation shown, as markdown, saved where the system's dialog says.
    fn export_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.shown.clone() else {
            return self.show_toast("Open an agent first: its conversation is exported".into(), cx);
        };
        let text = chat.read(cx).markdown();
        let folder = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project).unwrap_or_else(loom_core::paths::home);
        let path = cx.prompt_for_new_path(&folder, Some("conversation.md"));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = path.await {
                let saved = std::fs::write(&path, text);
                this.update(cx, |a, cx| match saved {
                    Ok(()) => a.show_toast(format!("Saved {}", path.display()), cx),
                    Err(err) => a.show_error(format!("Not saved: {err}"), cx),
                })
                .ok();
            }
        })
        .detach();
    }

    /// Editing one of the user's messages: a copy of the conversation from before it, the
    /// message in its box to change; the files Claude changed since put back too, or not.
    fn ask_rewind(&mut self, agent: u32, entry: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let rewind = move |files: bool| {
            let (entry, this) = (entry.clone(), this.clone());
            move |_: &mut Window, cx: &mut gpui::App| {
                // The copy, once it shows among the agents, opened (the agents there now are known).
                this.update(cx, |a, _| a.open_next_new = Some(a.agents().iter().map(|a| a.id).collect())).ok();
                conn::command("loom window", "rewind", json!({ "agent": agent.to_string(), "entry": entry, "files": files }));
            }
        };
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new("Edit from this message?", "A copy of the conversation from just before it opens beside this one, with the message in its box to change (or send as it is, to try again). This conversation is kept.", cx)
                .button("Cancel", |_, _| {}, cx)
                .button("Copy, files as they are", rewind(false), cx)
                .button("Copy, files back too", rewind(true), cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// Ctrl+`: the project's scratch terminal shown (made the first time, or again once its
    /// shell ended) and focused, or hidden (its shell goes on).
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_shown {
            self.terminal_shown = false;
            self.close_overlay(window, cx);
            return;
        }
        let Some(folder) = self.project_folder() else {
            return self.show_toast("Open a project first: the terminal starts in its folder".into(), cx);
        };
        self.show_terminal(folder, window, cx);
    }

    /// `folder`'s scratch terminal shown and focused (made the first time, or again once its
    /// shell ended).
    fn show_terminal(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.terminals.get(&folder).is_none_or(|t| t.read(cx).exited);
        if gone {
            match crate::terminal::start(&folder) {
                Ok(started) => {
                    // (no observe: shown, it is a child view, so its redraws reach this one)
                    let term = cx.new(|cx| crate::terminal::Terminal::new(started, cx));
                    self.terminals.insert(folder.clone(), term);
                }
                Err(err) => return self.show_error(format!("No terminal: {err}"), cx),
            }
        }
        if let Some(term) = self.terminals.get(&folder) {
            term.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.terminal_shown = true;
        self.terminal_folder = Some(folder);
        cx.notify();
    }

    /// Every change the focused agent made, in one view in place of the chat.
    fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.focused else {
            return self.show_toast("Open an agent first: its changes are reviewed".into(), cx);
        };
        let page = cx.new(|cx| crate::review::ReviewPage::new(agent, window, cx));
        cx.subscribe_in(&page, window, |a, _, _: &crate::review::Close, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
        })
        .detach();
        // the comments drafted in its box, the review closed: read over, then sent
        cx.subscribe_in(&page, window, |a, _, crate::review::Send(text): &crate::review::Send, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
            if let Some(chat) = a.shown.clone() {
                chat.update(cx, |c, cx| c.add_to_composer(text, window, cx));
            }
        })
        .detach();
        self.page = Some(page.into());
        self.view = View::Workshop;
        cx.notify();
    }

    /// `path` opened to edit, in place of the chat (Close, or picking an agent, leaves it).
    pub fn open_editor(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // The file read beside the chat gives way to its editor.
        self.files.update(cx, |f, _| f.drop_file());
        let this = cx.entity().downgrade();
        crate::editor::EditorPage::open(path, window, cx, move |page, window, cx| {
            this.update(cx, |a, cx| {
                cx.subscribe_in(&page, window, |a, _, _: &crate::editor::Close, window, cx| {
                    a.page = None;
                    a.close_overlay(window, cx);
                })
                .detach();
                cx.subscribe(&page, |a, _, crate::editor::Saved(path): &crate::editor::Saved, cx| {
                    if a.files.read(cx).shown_path().as_ref() == Some(path) {
                        let fg = Theme::of(cx).fg.to_rgb();
                        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                        let path = path.clone();
                        a.files.update(cx, |f, cx| f.show(&path, fg, cx));
                    }
                })
                .detach();
                a.page = Some(page.into());
                a.view = View::Workshop;
                cx.notify();
            })
            .ok();
        });
    }

    /// Ctrl+O: a file picked in the system's dialog, shown in the files panel.
    fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |a, cx| {
                    let fg = Theme::of(cx).fg.to_rgb();
                    let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                    a.files.update(cx, |f, cx| f.show(&path, fg, cx));
                    a.files_open = true;
                    a.jobs_open = false;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Files dropped on a folder of the files panel's tree (debug: the test hook's way in).
    pub fn drop_on_tree(&mut self, folder: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.files.update(cx, |f, cx| f.drop_into(folder, paths, cx));
    }

    /// Files dropped on the chat shown (debug: the test hook's way in).
    pub fn drop_on_chat(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.shown.clone() {
            chat.update(cx, |c, cx| c.dropped(paths, window, cx));
        }
    }

    /// The browser running on `port`, live, in place of the chat (its Close goes back).
    pub fn show_browser(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        // shown already (an agent asking again): kept, its page and address as they are
        if self.page.clone().and_then(|p| p.downcast::<crate::browser::BrowserView>().ok()).is_some_and(|b| b.read(cx).port == port) {
            self.view = View::Workshop;
            return cx.notify();
        }
        let view = cx.new(|cx| crate::browser::BrowserView::new(port, window, cx));
        cx.subscribe_in(&view, window, |a, _, _: &crate::browser::Close, window, cx| {
            a.page = None;
            a.close_overlay(window, cx);
        })
        .detach();
        self.page = Some(view.into());
        self.view = View::Workshop;
        cx.notify();
    }

    /// The focused agent's project's browser: started if it isn't running, then shown.
    fn open_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.focused.and_then(|id| self.agents().iter().find(|a| a.id == id).map(|a| a.project.clone())) else {
            return self.show_toast("Open an agent first: the browser is its project's".into(), cx);
        };
        // (started: loom waits for it to listen; its port is the project's, always the same)
        let (done, answer) = async_channel::bounded::<bool>(1);
        let started = project.clone();
        conn::command_then("loom window", "browser_open", json!({ "project": started.to_string_lossy() }), move |result| {
            let _ = done.try_send(result.is_some());
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(true) = answer.recv().await {
                this.update_in(cx, |a, window, cx| a.show_browser(loom_core::browser::port_of(&project), window, cx)).ok();
            }
        })
        .detach();
    }

    /// The folders that waited for loomd's agents, opened now.
    fn open_pending_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for folder in std::mem::take(&mut self.pending_folders) {
            self.open_folder(&folder, window, cx);
        }
    }

    /// Shows a fixed conversation instead of an agent's (debug: a fixture).
    pub fn show_chat(&mut self, items: Vec<serde_json::Value>, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.new(|cx| Chat::fixed(items, cx));
        // What had the focus went with the chat shown before: the new one takes it.
        // Not one of the agents' chats, so render() doesn't mark it as on screen: marked here
        // (and a fixed one it replaces, unmarked).
        chat.update(cx, |chat, cx| {
            chat.set_visible(true);
            chat.focus(window, cx);
        });
        if let Some(old) = self.shown.replace(chat)
            && !self.chats.values().any(|c| *c == old)
        {
            old.update(cx, |c, _| c.set_visible(false));
        }
        cx.notify();
    }

    /// Shows `chat` (debug: the switch test).
    pub fn show(&mut self, chat: Entity<Chat>, cx: &mut Context<Self>) {
        self.shown = Some(chat);
        cx.notify();
    }

    /// The conversation shown.
    pub fn chat(&self) -> Option<Entity<Chat>> {
        self.shown.clone()
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.order();
        if order.is_empty() {
            return;
        }
        let at = self.focused.and_then(|id| order.iter().position(|o| *o == id));
        let next = match at {
            Some(at) => (at as isize + by).rem_euclid(order.len() as isize) as usize,
            None => 0,
        };
        self.focus(order[next], window, cx);
    }

    fn running_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&id) = self.running.get(n) {
            self.focus(id, window, cx);
        }
    }

    fn close(&mut self, _: &CloseAgent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.focused() {
            self.close_agent(agent, window, cx);
        }
    }

    fn close_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        conn::command("loom window", "close_agent", json!({ "agent": agent.to_string() }));
        // Split view: its pane goes, the one in its place focused if it was.
        let next = grid::remove(&mut self.panes, agent);
        self.chats.remove(&agent);
        self.lay_out_split(cx);
        if self.focused == Some(agent) {
            self.shown = None;
            self.focused = None;
            match next {
                Some(next) => self.focus(next, window, cx),
                // The chat's composer had the focus: the shell takes it back, so keys still work.
                None => self.focus_handle.focus(window, cx),
            }
        }
        cx.notify();
    }

    fn reopen(&mut self, _: &ReopenClosed, _: &mut Window, _: &mut Context<Self>) {
        let newest = self.feeds.closed.as_ref().and_then(|f| f.items().first().and_then(|c| c["id"].as_str().map(str::to_owned)));
        if let Some(session) = newest {
            conn::command("loom window", "reopen", json!({ "session": session }));
        }
    }

    fn rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agent) = self.side_agent(window, cx).or(self.focused()) {
            self.rename_agent(agent, window, cx);
        }
    }

    fn rename_agent(&mut self, agent: u32, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.agents().iter().find(|a| a.id == agent).cloned().map(|a| a.title).unwrap_or_default();
        let input = crate::field::new("New name", "A name for the agent", cx);
        input.update(cx, |i, cx| {
            i.set_text(&title, cx);
            i.select_all(cx);
        });
        cx.subscribe_in(&input, window, move |agents, _, e: &InputEvent, window, cx| {
            let InputEvent::Submit(name) = e else { return };
            conn::command("loom window", "rename", json!({ "agent": agent.to_string(), "title": name.trim() }));
            agents.renaming = None;
            agents.focus_handle.focus(window, cx);
            cx.notify();
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.renaming = Some((agent, input));
        cx.notify();
    }

    fn cancel_rename(&mut self, _: &CancelRename, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// `dragged` dropped on agent `onto`: moved to its place, if both are of one project.
    fn drop_agent(&mut self, dragged: &DraggedAgent, onto: u32) {
        let mine: Vec<u32> = self.agents().iter().filter(|a| a.project == dragged.project).map(|a| a.id).collect();
        if let (Some(from), Some(to)) = (mine.iter().position(|a| *a == dragged.id), mine.iter().position(|a| *a == onto)) {
            let by = to as i64 - from as i64;
            if by != 0 {
                conn::command("loom window", "move_agent", json!({ "agent": dragged.id.to_string(), "by": by }));
            }
        }
    }

    fn move_by(&mut self, by: i64) {
        if let Some(agent) = self.focused() {
            conn::command("loom window", "move_agent", json!({ "agent": agent.to_string(), "by": by }));
        }
    }

}

/// The window's views, switched from the left strip.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Workshop,
    Notes,
    Overview,
}

/// The workshop's tools on the right strip: the panel's tab, its icon and name.
const WORKSHOP_TOOLS: [(crate::files::Tab, &str, &str); 4] = [
    (crate::files::Tab::Changes, crate::icons::CHANGES, "Changes"),
    (crate::files::Tab::Files, crate::icons::FILES, "Files"),
    (crate::files::Tab::Graph, crate::icons::GRAPH, "Graph"),
    (crate::files::Tab::Widgets, crate::icons::WIDGETS, "Widgets"),
];

/// The tools' keys, by their place on the strip.
const TOOL_KEYS: [&str; 4] = ["Alt+1", "Alt+2", "Alt+3", "Alt+4"];

/// The Notes view's tools on the right strip.
const NOTES_TOOLS: [(crate::notes::Tool, &str, &str); 4] = [
    (crate::notes::Tool::Scribe, crate::icons::SCRIBE, "Scribe"),
    (crate::notes::Tool::Vault, crate::icons::VAULT, "Vault"),
    (crate::notes::Tool::Topics, crate::icons::TOPICS, "Topics"),
    (crate::notes::Tool::History, crate::icons::HISTORY, "History"),
];

/// A strip's button: its icon, shown (a fill, and an accent bar on the window's edge side), a
/// count on its corner when given; its name and key in its tooltip.
/// How likely `project` is to get the next agent (lower first): the one in front, then by
/// when an agent of it was last used, then the never used in the sidebar's order.
fn likelihood(project: &std::path::Path, in_front: Option<&std::path::Path>, agents: &[SideAgent]) -> (bool, std::cmp::Reverse<u64>) {
    let used = agents.iter().filter(|a| a.project == project).map(|a| a.used).max().unwrap_or(0);
    (in_front != Some(project), std::cmp::Reverse(used))
}

/// A row of the sidebar's own (Overview, New agent…): its label, its keys at the right.
fn side_row(id: &'static str, label: &'static str, keys: &'static str, on: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    loom_ui::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_keyshortcuts(keys)
        .aria_selected(on)
        .flex()
        .items_center()
        .gap(px(8.))
        .mx(px(8.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .relative()
        .when(on, |d| d.bg(theme.fg.opacity(0.09)).child(div().absolute().left(px(2.)).top(px(7.)).bottom(px(7.)).w(px(3.)).rounded_full().bg(theme.accent)))
        .when(!on, |d| d.hover(|d| d.bg(theme.fg.opacity(0.05))))
        .active(|d| d.bg(theme.fg.opacity(0.1)))
        .child(div().flex_1().child(label))
        .child(div().text_size(px(12.)).text_color(theme.quiet).child(keys))
}

#[allow(clippy::too_many_arguments)]
fn strip_button(id: SharedString, icon: &'static str, label: String, keys: &'static str, on: bool, bar_left: bool, badge: Option<usize>, theme: &Theme, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    let accent = theme.accent;
    loom_ui::focus::ring(div(), theme)
        .id(id.clone())
        .role(Role::Tab)
        .aria_selected(on)
        .tab_index(0)
        .relative()
        .size(px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .when(on, |d| d.bg(theme.fg.opacity(0.09)))
        .when(!on, |d| d.hover(|d| d.bg(theme.fg.opacity(0.06))))
        .active(|d| d.bg(theme.fg.opacity(0.12)))
        .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(id, cx), label.clone(), Some(keys)))
        .child(crate::icons::icon(icon, if on { theme.fg } else { theme.quiet }, 18.))
        .when(on, |d| {
            let bar = div().absolute().top(px(8.)).bottom(px(8.)).w(px(2.)).rounded_full().bg(accent);
            d.child(if bar_left { bar.left(px(-4.)) } else { bar.right(px(-4.)) })
        })
        .children(badge.map(|n| {
            div().absolute().right(px(1.)).bottom(px(1.)).px(px(3.)).rounded(px(6.)).bg(theme.sidebar).text_size(px(10.)).text_color(theme.fg.opacity(0.85)).child(if n > 99 { "99+".to_owned() } else { n.to_string() })
        }))
}

impl Agents {
    /// The left strip: the views (the workshop, the Notes, the overview); settings and every key
    /// at its foot.
    fn left_strip(&self, theme: &Theme, logo: gpui::AnyElement, cx: &mut App) -> impl IntoElement + use<> {
        let view_button = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, view: View, action: fn() -> Box<dyn gpui::Action>| {
            // The overview is part of the workshop: its button stays lit there.
            let on = self.view == view || (view == View::Workshop && self.view == View::Overview);
            strip_button(id.into(), icon, label.to_owned(), keys, on, true, None, theme, cx).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        let foot = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, action: fn() -> Box<dyn gpui::Action>| {
            strip_button(id.into(), icon, label.to_owned(), keys, false, true, None, theme, cx).role(Role::Button).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        div()
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(10.))
            .pb(px(8.))
            .child(logo)
            // The views are tabs (one shows); settings and the keys, at the foot, are buttons.
            .child(
                div()
                    .id("views")
                    .role(Role::TabList)
                    .aria_label("Views")
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(view_button(cx, "view-workshop", crate::icons::WORKSHOP, "Workshop", "Ctrl+Alt+1", View::Workshop, || Box::new(ShowWorkshop)))
                    .child({
                        // Scribe waiting on an answer: its count on the Notes button, in gold until
                        // it is answered (still: an animation here would draw the whole window
                        // every frame for as long as a question waits).
                        let asks = self.feeds.scribe.as_ref().map_or(0, |f| f.items().iter().filter(|i| i["list"] == "question").count());
                        let label = if asks == 0 { "Notes".to_owned() } else { format!("Notes, Scribe asks {asks}") };
                        strip_button("view-notes".into(), crate::icons::NOTES, label, "Ctrl+Alt+2", self.view == View::Notes, true, None, theme, cx)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowNotes), cx))
                            .when(asks > 0, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .right(px(1.))
                                        .top(px(1.))
                                        .min_w(px(15.))
                                        .h(px(15.))
                                        .px(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(theme.wait)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.window)
                                        .child(if asks > 99 { "99+".to_owned() } else { asks.to_string() }),
                                )
                            })
                    }),
            )
            .child(div().flex_1())
            .child(foot(cx, "strip-settings", crate::icons::GEAR, "Settings", "Ctrl+,", || Box::new(OpenSettings)))
            .child(foot(cx, "strip-help", crate::icons::HELP, "Every key", "Ctrl+/", || Box::new(ShowCheatsheet)))
    }

    /// The right strip: the shown view's tools (Alt+1 to 4); the shown one again hides the
    /// panel.
    fn right_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut strip = div()
            .id("tools")
            .role(Role::TabList)
            .aria_label("Tools")
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(10.))
            .pb(px(8.));
        match (self.view, self.notes.clone()) {
            (View::Notes, Some(notes)) => {
                let tool = notes.read(cx).tool;
                for (i, &(t, icon, name)) in NOTES_TOOLS.iter().enumerate() {
                    let on = !self.jobs_open && self.notes_panel_open && tool == t;
                    strip = strip.child(strip_button(SharedString::from(format!("tool-{i}")), icon, name.to_owned(), TOOL_KEYS[i], on, false, None, theme, cx).on_click(cx.listener(move |a, _, w, cx| a.pick_tool(i, w, cx))));
                }
            }
            _ => {
                let files = self.files.read(cx);
                let (tab, count) = (files.tab, files.change_count());
                for (i, &(t, icon, name)) in WORKSHOP_TOOLS.iter().enumerate() {
                    let on = !self.jobs_open && self.files_open && tab == t;
                    let badge = (t == crate::files::Tab::Changes && count > 0).then_some(count);
                    strip = strip.child(strip_button(SharedString::from(format!("tool-{i}")), icon, name.to_owned(), TOOL_KEYS[i], on, false, badge, theme, cx).on_click(cx.listener(move |a, _, w, cx| a.pick_tool(i, w, cx))));
                }
            }
        }
        // At its foot, what runs beside the chat: the scratch terminal, a command (buttons).
        let foot = |cx: &mut App, id: &'static str, icon: &'static str, label: &str, keys: &'static str, action: fn() -> Box<dyn gpui::Action>| {
            strip_button(id.into(), icon, label.to_owned(), keys, false, false, None, theme, cx).role(Role::Button).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        strip
            .child(div().flex_1())
            .child(
                strip_button("strip-browser".into(), crate::icons::GLOBE, "The project's browser".to_owned(), "", false, false, None, theme, cx)
                    .role(Role::Button)
                    .on_click(cx.listener(|a, _, window, cx| a.open_browser(window, cx))),
            )
            .child(foot(cx, "strip-terminal", crate::icons::TERMINAL, "Scratch terminal", "Ctrl+`", || Box::new(ToggleTerminal)))
            .child(foot(cx, "strip-run", crate::icons::RUN, "Run a command", "Ctrl+J", || Box::new(jobs::RunCommand)))
            .child({
                // The project's jobs, their count on it while there are some: a tool, their cards
                // in the panel.
                let count = self.tray.read(cx).count();
                strip_button("strip-jobs".into(), crate::icons::JOBS, format!("Jobs, {count}"), "Ctrl+Shift+J", self.jobs_open, false, Some(count).filter(|n| *n > 0), theme, cx)
                    .on_click(cx.listener(|a, _, _, cx| a.toggle_jobs(cx)))
            })
    }
}

/// The saved widths (sidebar, workshop panel, Notes panel), each kept within what a drag
/// allows (the defaults for any missing or not a number).
fn saved_widths(saved: &Value) -> (f32, f32, f32) {
    let get = |key: &str, default: f32, (low, high): (f32, f32)| saved[key].as_f64().map_or(default, |w| (w as f32).clamp(low, high));
    (get("sidebar", SIDEBAR_WIDTH, (220., 480.)), get("workshop_panel", crate::files::PANEL_WIDTH, (300., 1200.)), get("notes_panel", crate::files::PANEL_WIDTH, (300., 1200.)))
}

/// The inbox's tabs (Tab, Shift+Tab): the agents asking or failed, those finished with
/// something unseen, and all of them.
const INBOX_TABS: [&str; 3] = ["Needs you", "Finished", "All"];
const INBOX_ALL: usize = 2;

/// What an agent needs from the user, as the inbox sorts it: 0 it asks (and how many
/// questions), 1 it failed, 2 it finished with something unseen; None: nothing.
fn inbox_kind(a: &Value) -> Option<(usize, u64)> {
    let n = a["questions"].as_u64().unwrap_or(0);
    if n > 0 || a["status"] == "blocked" {
        Some((0, n.max(1)))
    } else if a["status"] == "failed" {
        Some((1, 0))
    } else if a["unseen"] == true && !matches!(a["status"].as_str(), Some("working" | "starting")) {
        Some((2, 0))
    } else {
        None
    }
}

/// Whether a row of `kind` (`inbox_kind`) is on inbox tab `tab`.
fn on_tab((kind, _): (usize, u64), tab: usize) -> bool {
    match tab {
        0 => kind < 2,
        1 => kind == 2,
        _ => true,
    }
}

/// What changes when an agent has news (a question asked or answered, a turn started or
/// ended, a failure): a snooze lasts while it stays the same.
fn activity(a: &Value) -> Value {
    json!([a["asking"], a["questions"], a["status"] == "blocked", a["status"] == "failed", a["busy"], a["last_turn"]["turns"], a["failed"]["times"]])
}

/// `agents` (`agents` items), each with `asking`: its questions' entries, from `overview`.
/// An entry is new with every question, so one answered and another asked is news even
/// though the count stays the same.
fn with_asks(mut agents: Vec<Value>, overview: &[Value]) -> Vec<Value> {
    for a in &mut agents {
        let card = overview.iter().find(|o| o["id"] == a["id"]);
        a["asking"] = card.and_then(|o| o["questions"].as_array()).into_iter().flatten().map(|q| q["entry"].clone()).collect();
    }
    agents
}

/// `agents` without those marked seen (`marked`: each with its activity then) that have had
/// no news since.
fn drop_marked(agents: &mut Vec<Value>, marked: &HashMap<String, Value>) {
    agents.retain(|a| a["id"].as_str().and_then(|id| marked.get(id)) != Some(&activity(a)));
}

/// The snoozes still holding among `agents` (`agents` items): their agent still there, still
/// needing the user and with no news since.
fn keep_snoozed(snoozed: &mut HashMap<String, Value>, agents: &[Value]) {
    snoozed.retain(|id, then| agents.iter().any(|a| a["id"].as_str() == Some(id) && inbox_kind(a).is_some() && activity(a) == *then));
}

/// The inbox's tab labels, each with its count.
fn inbox_tabs(counts: [usize; 3]) -> Vec<SharedString> {
    INBOX_TABS.iter().zip(counts).map(|(tab, n)| format!("{tab} {n}").into()).collect()
}

/// The inbox's rows on `tab` (`INBOX_TABS`) and each tab's count, from `agents` (`agents`
/// items): agents asking, then failed, then finished with something unseen; each goes to its
/// agent (`go:<id>`), the first nine keyed 1–9. Those `snoozed` with no news since are left
/// out, a last row on every tab showing them again (all of them: one tab's being empty
/// mustn't hide the way back); with finished ones listed, a row marks all seen.
fn inbox_items(agents: &[Value], snoozed: &HashMap<String, Value>, tab: usize) -> (Vec<crate::picker::Item>, [usize; 3]) {
    let name = |a: &Value| format!("{} · {}", a["title"].as_str().unwrap_or_default(), a["project"].as_str().unwrap_or_default());
    let mut rows: [Vec<crate::picker::Item>; 3] = Default::default();
    let mut counts = [0; 3];
    let mut hidden = 0;
    for a in agents {
        let (Some(id), Some(need)) = (a["id"].as_str(), inbox_kind(a)) else { continue };
        if snoozed.get(id) == Some(&activity(a)) {
            hidden += 1;
            continue;
        }
        for (t, count) in counts.iter_mut().enumerate() {
            *count += usize::from(on_tab(need, t));
        }
        if !on_tab(need, tab) {
            continue;
        }
        let (label, group) = match need {
            (0, n) => (format!("{} · {n} question{}", name(a), if n == 1 { "" } else { "s" }), "Asking you"),
            (1, _) => (name(a), "Failed"),
            _ => (name(a), "Finished, not seen"),
        };
        rows[need.0].push(crate::picker::Item::new(format!("go:{id}"), label).group(group).more());
    }
    let any_unseen = !rows[2].is_empty();
    let mut items: Vec<crate::picker::Item> = rows.into_iter().flatten().collect();
    for (n, item) in items.iter_mut().take(9).enumerate() {
        item.key = Some((n + 1).to_string());
    }
    if any_unseen {
        items.push(crate::picker::Item::new("all-seen", "Mark every agent seen").group("Finished, not seen"));
    }
    if hidden > 0 {
        items.push(crate::picker::Item::new("unsnooze", format!("{hidden} snoozed: show {}", if hidden == 1 { "it" } else { "them" })).group("Snoozed"));
    }
    (items, counts)
}

/// The branch a worktree's merge conflicted with, from what loomd said ("<branch> didn't
/// merge into <base> (nothing changed): …"; worktrees::merge).
fn conflict_base(said: &str) -> Option<&str> {
    // (only a conflict: a dirty checkout, say, is nothing for the agent to resolve)
    if !said.contains("CONFLICT") {
        return None;
    }
    said.split(" didn't merge into ").nth(1).and_then(|rest| rest.split(" (nothing changed)").next())
}

/// The first message of a review of agent `title`'s uncommitted changes (`files`: the ones it
/// created or changed, as loomd kept them).
fn review_brief(title: &str, files: &[String]) -> String {
    let listed = if files.is_empty() { "It listed no files of its own: go by git.".to_owned() } else { format!("The files it created or changed: {}.", files.join(", ")) };
    format!(
        "Review the uncommitted changes another agent, \"{title}\", made in this folder. You only read: don't edit, write, revert or commit anything. Start with git status, git diff and git diff --staged. {listed} Look for bugs and risks: wrong logic, missed edge cases, errors swallowed, data that could be lost, security holes, missing tests. Skip style and naming. For each finding give the evidence: file:line, and the command you ran with its output. End with the findings ranked, the worst first; if you find nothing, say so plainly."
    )
}

#[cfg(test)]
mod width_tests {
    #[test]
    fn a_quick_second_calm_press_flips_it_back() {
        let before = loom_core::settings::get().calm;
        assert_eq!((super::flip_calm(), super::flip_calm()), (!before, before), "each press flips this window's copy at once");
        assert_eq!(loom_core::settings::get().calm, before);
    }

    #[test]
    fn the_hint_bar_follows_the_innermost_pane() {
        use super::{Pane, pane_of};
        let stack = |names: &[&str]| names.iter().map(|n| gpui::KeyContext::parse(n).unwrap()).collect::<Vec<_>>();
        assert_eq!(pane_of(&stack(&["Window", "Agents", "Chat", "Input"])), Some(Pane::Chat));
        assert_eq!(pane_of(&stack(&["Agents Window", "Files", "FileTree"])), Some(Pane::Files));
        assert_eq!(pane_of(&stack(&["Agents Window", "SideList"])), Some(Pane::Sidebar));
        assert_eq!(pane_of(&stack(&["Agents Window", "Chat", "Review"])), Some(Pane::Review));
        assert_eq!(pane_of(&stack(&["Agents Window"])), None);
        assert!(super::hints(Some(Pane::Chat), true).len() <= 5 && super::hints(None, false).len() <= 5);
        let said = |busy| super::hints(Some(Pane::Chat), busy).into_iter().map(|(what, _)| what).collect::<Vec<_>>();
        assert!(said(true).contains(&"stop"), "a turn under way stops");
        assert!(!said(false).contains(&"stop") && !said(false).contains(&"send into the turn"), "idle: nothing to stop");
    }

    #[test]
    fn the_open_count_says_how_many_work() {
        use loom_core::{agent::Status, window::feed::SideAgent};
        let agent = |status| SideAgent { id: 0, title: String::new(), project: Default::default(), project_name: String::new(), status, unseen: false, used: 0, place: String::new(), edited: 0, awake: false, failed: String::new() };
        let (done, working, waiting, resting) = (agent(Status::Idle), agent(Status::Working), agent(Status::Blocked), agent(Status::Suspended));
        assert_eq!(super::open_count(&[&done, &resting]), "2");
        assert_eq!(super::open_count(&[&done, &working, &waiting]), "3 · 1 working · 1 waiting", "waiting on the user isn't working");
        assert_eq!(super::open_count(&[]), "0");
    }

    #[test]
    fn a_review_brief_names_the_agent_and_its_files() {
        let brief = super::review_brief("Fix login", &["/p/a.rs".to_owned(), "/p/b.rs".to_owned()]);
        assert!(brief.contains("\"Fix login\"") && brief.contains("/p/a.rs, /p/b.rs") && brief.contains("git diff"));
        assert!(super::review_brief("x", &[]).contains("go by git"));
    }

    #[test]
    fn the_inbox_lists_who_needs_you_asking_first() {
        let agents = serde_json::json!([
            { "id": "1", "title": "done", "project": "p", "status": "idle", "unseen": true },
            { "id": "2", "title": "broke", "project": "p", "status": "failed" },
            { "id": "3", "title": "asks", "project": "p", "status": "blocked", "questions": 2 },
            { "id": "4", "title": "busy", "project": "p", "status": "working", "unseen": true },
            { "id": "5", "title": "quiet", "project": "p", "status": "idle" },
        ]);
        let none = std::collections::HashMap::new();
        let ids = |tab| super::inbox_items(agents.as_array().unwrap(), &none, tab).0.into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(super::INBOX_ALL), ["go:3", "go:2", "go:1", "all-seen"]);
        assert_eq!(ids(0), ["go:3", "go:2"], "Needs you: asking and failed");
        assert_eq!(ids(1), ["go:1", "all-seen"], "Finished: done, not seen");
        let (items, counts) = super::inbox_items(agents.as_array().unwrap(), &none, super::INBOX_ALL);
        assert_eq!(counts, [2, 1, 3]);
        let keys: Vec<Option<&str>> = items.iter().map(|i| i.key.as_deref()).collect();
        assert_eq!(keys, [Some("1"), Some("2"), Some("3"), None], "the rows keyed 1–9, not Mark every agent seen");
        assert!(super::inbox_items(&[], &none, 0).0.is_empty());
        assert_eq!(super::inbox_tabs(counts), ["Needs you 2", "Finished 1", "All 3"]);
    }

    #[test]
    fn a_snoozed_agent_comes_back_with_news() {
        let agent = |status: &str, questions: u64, turns: u64| serde_json::json!({ "id": "3", "title": "asks", "project": "p", "status": status, "questions": questions, "busy": true, "last_turn": { "turns": turns }, "failed": { "times": 0 } });
        let done = serde_json::json!({ "id": "1", "title": "done", "project": "p", "status": "idle", "unseen": true });
        let before = [agent("blocked", 1, 4), done.clone()];
        let mut snoozed = std::collections::HashMap::from([("3".to_owned(), super::activity(&before[0]))]);
        let (items, counts) = super::inbox_items(&before, &snoozed, super::INBOX_ALL);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["go:1", "all-seen", "unsnooze"], "snoozed: out of the list, a row to show it");
        assert_eq!(counts, [0, 1, 1], "nor counted");
        let finished = super::inbox_items(&before, &snoozed, 1).0;
        assert_eq!(finished.last().map(|i| (i.id.as_str(), i.label.as_str())), Some(("unsnooze", "1 snoozed: show it")), "the snoozed row on every tab, counting all");
        let alone = super::inbox_items(&before[..1], &snoozed, 1);
        assert_eq!((alone.1[super::INBOX_ALL], alone.0.len()), (0, 1), "nothing else anywhere: the inbox stays open for its row");
        super::keep_snoozed(&mut snoozed, &before);
        assert!(snoozed.contains_key("3"), "no news: it holds");
        let news = |now: serde_json::Value| {
            let mut kept = snoozed.clone();
            super::keep_snoozed(&mut kept, &[now]);
            kept.is_empty()
        };
        assert!(news(agent("blocked", 2, 4)), "a second question");
        assert_eq!(super::inbox_items(&[agent("blocked", 2, 4)], &snoozed, 0).0[0].id, "go:3", "a new question is never hidden, even before the snooze is dropped");
        assert!(news(agent("working", 0, 4)), "the question answered: dropped then, so the next one (the same count again) shows");
        assert!(news(agent("blocked", 1, 5)), "a turn ended");
        let asking = |entries: serde_json::Value| super::with_asks(vec![agent("blocked", 1, 4)], &[serde_json::json!({ "id": "3", "questions": entries })]).remove(0);
        let mut by_entry = std::collections::HashMap::from([("3".to_owned(), super::activity(&asking(serde_json::json!([{ "entry": "e5" }]))))]);
        super::keep_snoozed(&mut by_entry, &[asking(serde_json::json!([{ "entry": "e9" }]))]);
        assert!(by_entry.is_empty(), "one answered and another asked in one go: the same count, still news");
        assert!(news(done), "the agent gone: its snooze too");
    }

    #[test]
    fn an_agent_marked_seen_comes_back_with_news() {
        let agent = |questions: u64| serde_json::json!({ "id": "1", "status": "idle", "unseen": true, "questions": questions });
        let marked = std::collections::HashMap::from([("1".to_owned(), super::activity(&agent(0)))]);
        let mut agents = vec![agent(0)];
        super::drop_marked(&mut agents, &marked);
        assert!(agents.is_empty(), "no news: it stays out until loomd says it is seen");
        let mut agents = vec![agent(1)];
        super::drop_marked(&mut agents, &marked);
        assert_eq!(agents.len(), 1, "a question since: back in the list");
    }

    #[test]
    fn a_conflicting_merge_names_its_base() {
        assert_eq!(super::conflict_base("fix didn't merge into main (nothing changed): CONFLICT (content): Merge conflict in a.rs"), Some("main"));
        assert_eq!(super::conflict_base("fix didn't merge into main (nothing changed): error: Your local changes would be overwritten"), None);
        assert_eq!(super::conflict_base("fix has changes not committed yet: commit them first"), None);
    }

    #[test]
    fn the_new_agents_project_is_the_one_in_front_then_the_last_used() {
        use loom_core::window::feed::SideAgent;
        use std::path::{Path, PathBuf};
        let agent = |project: &str, used: u64| SideAgent { id: 0, title: String::new(), project: PathBuf::from(project), project_name: String::new(), status: loom_core::agent::Status::Idle, unseen: false, used, place: String::new(), edited: 0, awake: false, failed: String::new() };
        let agents = [agent("/a", 10), agent("/b", 50), agent("/c", 30)];
        let mut projects = ["/a", "/b", "/c", "/d"].map(Path::new);
        projects.sort_by_key(|p| super::likelihood(p, None, &agents));
        assert_eq!(projects, ["/b", "/c", "/a", "/d"].map(Path::new));
        projects.sort_by_key(|p| super::likelihood(p, Some(Path::new("/a")), &agents));
        assert_eq!(projects[0], Path::new("/a"));
    }

    #[test]
    fn saved_widths_stay_in_bounds() {
        let (s, p, n) = super::saved_widths(&serde_json::json!({ "sidebar": 9000, "workshop_panel": 10, "notes_panel": "wide" }));
        assert_eq!((s, p, n), (480., 300., crate::files::PANEL_WIDTH));
        assert_eq!(super::saved_widths(&serde_json::json!({})).0, super::SIDEBAR_WIDTH);
    }
}

/// The sidebar's width at first, and after a double click on its edge.
const SIDEBAR_WIDTH: f32 = 300.;

/// A side's edge being dragged to resize it.
#[derive(Clone, Copy, PartialEq)]
enum Resize {
    Sidebar,
    Files,
}

impl Render for Resize {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Agents {
    /// A side's edge: 6 px to grab (a resize cursor, a line in the accent while hovered or
    /// dragged); a double click puts the width back.
    fn edge(&self, side: Resize, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let accent = theme.accent;
        div()
            .id(match side {
                Resize::Sidebar => "sidebar-edge",
                Resize::Files => "files-edge",
            })
            .flex_shrink_0()
            .w(px(6.))
            .h_full()
            .flex()
            .justify_center()
            .cursor(gpui::CursorStyle::ResizeColumn)
            .group("edge")
            .child(div().w(px(2.)).h_full().rounded_full().group_hover("edge", move |d| d.bg(accent.opacity(0.5))))
            .on_drag(side, |side, _, _, cx| cx.new(|_| *side))
            .on_click(cx.listener(move |a, e: &gpui::ClickEvent, _, cx| {
                if e.click_count() >= 2 {
                    match side {
                        Resize::Sidebar => a.sidebar_width = SIDEBAR_WIDTH,
                        Resize::Files if a.view == View::Notes => a.notes_width = crate::files::PANEL_WIDTH,
                        Resize::Files => a.files.update(cx, |f, _| f.width = crate::files::PANEL_WIDTH),
                    }
                    a.save_widths(cx);
                    cx.notify();
                }
            }))
    }
}

/// An agent being dragged to another place in its project: its id, its project, and its title
/// (drawn under the pointer).
#[derive(Clone)]
struct DraggedAgent {
    id: u32,
    project: PathBuf,
    title: String,
    /// Its place among its project's agents as the drag began.
    at: usize,
}

impl Render for DraggedAgent {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div().w(px(260.)).px(px(10.)).py(px(6.)).rounded(px(8.)).bg(theme.bubble).border_1().border_color(theme.accent).text_color(theme.fg).opacity(0.9).child(self.title.clone())
    }
}

impl Agents {
    /// Under the island: the pinned job's output, when one is.
    fn dock(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(self.tray.clone())
            .children(self.hint_bar(window, cx))
            .children(self.calm_line(cx))
    }

    /// Calm mode is on (Settings' `calm`).
    fn calm(&self) -> bool {
        self.settings()["calm"] == true
    }

    /// The agent drawn in the middle: the focused one, unless a page or the home covers it.
    fn shown_agent(&self) -> Option<u32> {
        self.focused().filter(|_| self.page.is_none() && self.view == View::Workshop)
    }

    /// Calm mode's rail, in place of the left strip and the sidebar: a mark for each agent
    /// that needs the user (calm.rs), its project's icon with its state on it; a click goes
    /// to it.
    fn calm_rail(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let dark = theme.window.l < 0.5;
        let agents = self.agents();
        // (the agent in the middle, if one is: a page or the home hides it, and then it counts)
        let marks = crate::calm::marks(&agents, self.shown_agent());
        let reduce = cx.reduce_motion();
        div()
            .id("calm-rail")
            .role(Role::List)
            .aria_label("Agents that need you")
            .w(px(48.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .pt(px(14.))
            .children(marks.into_iter().map(|a| {
                let id = a.id;
                let icon = self.project_icons.get(&(a.project.clone(), dark)).cloned().flatten();
                let label = format!("{}, {}: {}", a.title, a.project_name, Self::doing(a));
                loom_ui::focus::ring(div(), theme)
                    .id(("calm-mark", id as usize))
                    .role(Role::ListItem)
                    .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(format!("calm-mark-{id}"), cx), label, None))
                    .p(px(3.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.fg.opacity(0.06)))
                    .on_click(cx.listener(move |agents, _, window, cx| agents.focus(id, window, cx)))
                    .child(Self::project_icon(&a.project_name, icon, 28., Some(status_mark(a.status, theme, reduce)), theme))
            }))
    }

    /// Calm mode's one line at the foot (calm.rs); a click on it leaves calm mode.
    fn calm_line(&self, cx: &App) -> Option<gpui::Stateful<gpui::Div>> {
        if !self.calm() || !self.drawn {
            return None;
        }
        let theme = Theme::of(cx);
        let line = crate::calm::line(&self.agents(), self.shown_agent());
        Some(
            div()
                .id("calm-line")
                // (a line to read; Ctrl+B . leaves, the click is a shortcut for the mouse)
                .role(Role::Label)
                .aria_label(line.clone())
                .px(px(12.))
                .pt(px(6.))
                .text_size(px(12.))
                .text_color(theme.quiet)
                .cursor_pointer()
                .hover(|d| d.text_color(theme.fg))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleCalm), cx))
                .child(line),
        )
    }

    /// A slim bar under the tray: the keys that matter where the focus is, as bound now (the
    /// window's own where the focus has none, a dialog's); always there at one height, so it
    /// never comes and goes; none when Settings hide it.
    fn hint_bar(&self, window: &Window, cx: &App) -> Option<gpui::Stateful<gpui::Div>> {
        if self.settings()["hint_bar"] == false || self.settings()["calm"] == true {
            return None;
        }
        let theme = Theme::of(cx);
        let focus = window.focused(cx);
        // Its turn under way (a question waits inside one too): Esc stops it.
        let busy = self.focused().and_then(|id| self.agents().iter().find(|a| a.id == id).map(|a| matches!(a.status, Status::Working | Status::Starting | Status::Blocked))).unwrap_or(false);
        let bound = |pane: Option<Pane>, focus: Option<&gpui::FocusHandle>| -> Vec<(String, &'static str)> {
            hints(pane, busy)
                .into_iter()
                .filter_map(|(what, action)| {
                    let key = match focus {
                        Some(focus) => loom_ui::kbd::binding_in(&*action, focus, window),
                        // (the root's: GPUI's own lookup goes by the last drawn context, empty after a frame)
                    None => loom_ui::kbd::binding_in(&*action, &self.focus_handle, window),
                    };
                    Some((key?, what))
                })
                .take(5)
                .collect()
        };
        // (not on the first frame: the keys are looked up from what was drawn last)
        let mut keys = if self.drawn { bound(pane_of(&window.context_stack()), focus.as_ref()) } else { Vec::new() };
        if keys.is_empty() && self.drawn {
            keys = bound(None, None);
        }
        Some(
            div()
                .id("hint-bar")
                .role(Role::List)
                .aria_label("Keys for where you are")
                .flex()
                .flex_wrap()
                .h(px(24.))
                .overflow_hidden()
                .gap(px(16.))
                .px(px(12.))
                .pt(px(6.))
                .text_size(px(12.))
                .text_color(theme.quiet)
                .children(keys.into_iter().enumerate().map(|(i, (key, what))| {
                    div()
                        .id(("hint", i))
                        .role(Role::ListItem)
                        .aria_label(format!("{key}: {what}"))
                        .flex()
                        .gap(px(6.))
                        .child(div().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_color(theme.fg.opacity(0.8)).child(key))
                        .child(what)
                })),
        )
    }
}

/// The Open section's count: how many, how many of them work, and how many wait for the
/// user ("3 · 1 working · 1 waiting"); done ones aren't counted apart (a resting one isn't
/// in the section at all).
fn open_count(open: &[&SideAgent]) -> String {
    let working = open.iter().filter(|a| matches!(a.status, Status::Working | Status::Starting)).count();
    let waiting = open.iter().filter(|a| a.status == Status::Blocked).count();
    let mut said = open.len().to_string();
    if working > 0 {
        said.push_str(&format!(" · {working} working"));
    }
    if waiting > 0 {
        said.push_str(&format!(" · {waiting} waiting"));
    }
    said
}

/// The panes the hint bar knows, by where the focus is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pane {
    Chat,
    Sidebar,
    Files,
    Review,
}

/// The pane holding the focus, from the key contexts on its path (the innermost known one).
fn pane_of(stack: &[gpui::KeyContext]) -> Option<Pane> {
    const PANES: [(&str, Pane); 5] = [("Review", Pane::Review), ("FileTree", Pane::Files), ("Files", Pane::Files), ("SideList", Pane::Sidebar), ("Chat", Pane::Chat)];
    stack.iter().rev().find_map(|context| PANES.iter().find(|(name, _)| context.contains(name)).map(|(_, pane)| *pane))
}

/// What the hint bar offers in `pane` (none: wherever else the focus is), most used first;
/// those with no key there are left out. Stopping and sending into the turn only while the
/// agent in view is `busy`.
fn hints(pane: Option<Pane>, busy: bool) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    match pane {
        Some(Pane::Chat) if busy => vec![("stop", Box::new(crate::chat::Stop)), ("send into the turn", Box::new(crate::chat::SendNow)), ("next mode", Box::new(crate::chat::NextMode)), ("find", Box::new(crate::chat::Find)), ("every action", Box::new(Palette))],
        Some(Pane::Chat) => vec![("next mode", Box::new(crate::chat::NextMode)), ("find", Box::new(crate::chat::Find)), ("every action", Box::new(Palette))],
        Some(Pane::Sidebar) => vec![("next", Box::new(SideDown)), ("previous", Box::new(SideUp)), ("rename", Box::new(Rename)), ("its menu", Box::new(RowMenu)), ("close", Box::new(CloseAgent))],
        Some(Pane::Files) => vec![("open", Box::new(crate::files::TreeOpen)), ("unfold", Box::new(crate::files::TreeIn)), ("rename", Box::new(crate::files::TreeRename)), ("trash", Box::new(crate::files::TreeTrash)), ("find a file", Box::new(FindFile))],
        Some(Pane::Review) => vec![("next", Box::new(crate::review::NextHunk)), ("previous", Box::new(crate::review::PreviousHunk)), ("viewed", Box::new(crate::review::ViewedFile)), ("revert", Box::new(crate::review::RevertHunk)), ("comment", Box::new(crate::review::CommentHere)), ("send comments", Box::new(crate::review::SendComments)), ("close", Box::new(crate::review::CloseReview))],
        None => vec![("every action", Box::new(Palette)), ("go to an agent", Box::new(GoToAgent)), ("new agent", Box::new(NewAgent)), ("every key", Box::new(ShowCheatsheet))],
    }
}

/// Whether the window's appearance (the desktop's) is dark.
fn appearance_dark(window: &Window) -> bool {
    matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)
}

/// Keys with nothing focused: GPUI dispatches them from the window's root, above the `Window`
/// and `Agents` key contexts, so their bindings match nothing there. The same with the focus on
/// something not drawn (a chat hidden behind a page, the board, the overview): treated as none. As gpui-base's Root does
/// for Tab: a key no binding took, with nothing focused, moves the focus (Tab, Shift+Tab), or
/// gives it to the window's root and runs the key again there (Ctrl+Shift+P and the rest).
fn unfocused_tab(window: &Window, cx: &mut Context<Agents>) -> gpui::Subscription {
    let handle = window.window_handle();
    cx.observe_keystrokes(move |agents, event, window, cx| {
        if event.action.is_some() || window.window_handle() != handle || agents.focus_handle.contains_focused(window, cx) {
            return;
        }
        let bound_to = |action: &dyn gpui::Action, cx: &App| {
            cx.key_bindings().borrow().bindings_for_action(action).any(|b| b.match_keystrokes(std::slice::from_ref(&event.keystroke)) == Some(false))
        };
        if bound_to(&loom_ui::focus::Next, cx) {
            window.focus_next(cx);
        } else if bound_to(&loom_ui::focus::Previous, cx) {
            window.focus_prev(cx);
        } else if event.keystroke.modifiers.modified() || event.keystroke.key.starts_with('f') && event.keystroke.key.len() > 1 {
            // (only shortcuts: a letter typed with nothing focused is no command)
            agents.focus_handle.focus(window, cx);
            let keystroke = event.keystroke.clone();
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            });
        }
    })
}

/// `status` as the sidebar draws it: a ring while starting, working or resting (in the
/// accent while it works), a small dot when done, a diamond while it waits for you, a square
/// when it failed.
fn status_mark(status: Status, theme: &Theme, reduce: bool) -> gpui::AnyElement {
    // What works breathes (every working agent in step, on the GPU); the rest stays still.
    if matches!(status, Status::Working | Status::Starting) {
        return div().flex_shrink_0().size(px(9.)).child(loom_ui::motion::breathing(crate::icons::MARK_RING, theme.accent, 9., reduce)).into_any_element();
    }
    status_shape(status, theme).into_any_element()
}

fn status_shape(status: Status, theme: &Theme) -> gpui::Div {
    let base = div().flex_shrink_0().size(px(9.)).flex().items_center().justify_center();
    match status {
        Status::Working | Status::Starting => base.child(div().size(px(9.)).rounded_full().border_2().border_color(theme.accent)),
        Status::Suspended => base.child(div().size(px(9.)).rounded_full().border_1().border_color(theme.fg.opacity(0.45))),
        Status::Idle => base.child(div().size(px(6.)).rounded_full().bg(theme.ok)),
        // shortcut: a square, not a 45° diamond (GPUI turns no boxes); the colour tells it.
        Status::Blocked => base.child(div().size(px(8.)).rounded(px(2.)).bg(theme.wait)),
        Status::Failed => base.child(div().size(px(8.)).rounded(px(1.)).bg(theme.err)),
    }
}

impl Render for Agents {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        if !self.drawn {
            cx.on_next_frame(window, |a, _, cx| {
                a.drawn = true;
                cx.notify();
            });
        }
        // Calm mode (calm.rs): drawn differently only, so leaving it the layout is as it was.
        let calm_mode = self.settings()["calm"] == true;
        // Only chats on screen pace their replies in (the shown one, the panes beside it); in
        // split view the focused one is marked.
        let shown = self.shown.as_ref().map(|c| c.entity_id());
        let split = !calm_mode && !self.panes.is_empty();
        for (id, chat) in &self.chats {
            let visible = (shown == Some(chat.entity_id()) || split && self.panes.contains(id)) && self.page.is_none() && self.view != View::Overview;
            let marked = visible && split && self.focused == Some(*id);
            if chat.read(cx).is_visible() != visible || chat.read(cx).is_marked() != marked {
                chat.update(cx, |c, cx| {
                    c.set_visible(visible);
                    c.set_marked(marked, cx);
                });
            }
        }
        // A narrow window (half a tiling WM's screen): the chat keeps 400 px, and the files
        // panel, opened on purpose, wins over the sidebar (it comes back as the window widens).
        // The right panel of the shown view: the Notes' tools, or the workshop's files panel.
        let files_shown = !calm_mode && !self.zoomed && (self.jobs_open || match self.view {
            View::Notes => self.notes_panel_open && self.notes.is_some(),
            _ => self.files_open,
        });
        let room = f32::from(window.viewport_size().width);
        // A panel never past half the window (a width saved on a bigger screen).
        // At most half the window, and the chat keeps 480 px beside it (300 at least).
        let files_width = if self.view == View::Notes { self.notes_width } else { self.files.read(cx).width }.min((room * 0.5).min(room - 96. - 480.).max(300.));
        // The sidebar gives up width before it goes (the chat keeps 400 px): it hides only when
        // even its narrowest doesn't fit.
        let sidebar_width = self.sidebar_width.min(room - 400. - 96. - if files_shown { files_width } else { 0. });
        let fits_sidebar = sidebar_width >= 220.;
        let sidebar_drawn = fits_sidebar && !self.zoomed && !self.sidebar_hidden && !calm_mode;
        // The middle's width (the window less the strips, the sidebar, the panel and gaps).
        let centre_room = room - if calm_mode { 48. } else { 96. } - if sidebar_drawn { sidebar_width + 6. } else { 0. } - if files_shown { files_width + 6. } else { 0. } - 8.;
        let dark = theme.window.l < 0.5;
        let terminal = self.terminal_shown.then(|| self.terminal_folder.clone()).flatten().and_then(|f| self.terminals.get(&f).cloned());
        // loom's mark at the top of the left strip, opening About; loomd's state a dot on its
        // corner (the story in its tooltip), and its words at the sidebar's top when it failed,
        // waits or stopped (a click there restarts it).
        let (state, words, tip) = self.loomd_sign.clone();
        // (a stopped loomd too: its line is the way to start it again)
        let calm = !matches!(state, "failed" | "blocked" | "suspended");
        let sign = match state {
            "done" => theme.ok,
            "failed" => theme.err,
            "blocked" => theme.wait,
            _ => theme.quiet,
        };
        let working = self.agents().iter().any(|a| matches!(a.status, Status::Working | Status::Starting));
        let logo = loom_ui::focus::ring(div(), &theme)
            .id("loomd")
            .role(Role::Button)
            .aria_label("About loom")
            .tab_index(0)
            // (it opens About; loomd's state is its description, as the tooltip tells it)
            .map(|d| crate::tips::tip_focus(d, &crate::tips::handle("loomd", cx), if tip.is_empty() { words.clone() } else { tip }, None))
            .relative()
            .size(px(36.))
            .mb(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|d| d.bg(theme.fg.opacity(0.06)))
            .on_click(cx.listener(|a, _, window, cx| a.about(window, cx)))
            .child(gpui::img(mark(dark)).size(px(24.)).object_fit(gpui::ObjectFit::Contain))
            // Agents at work: a gold dot breathing on its corner (GPU-faded, still with less
            // motion); loomd's own trouble takes the corner instead.
            .when(state == "done" && working, |d| d.child(div().absolute().right(px(3.)).bottom(px(3.)).child(loom_ui::motion::breathing(crate::icons::MARK_DOT, theme.wait, 9., cx.reduce_motion()))))
            // (all well: no dot, the tooltip says so)
            .when(state != "done", |d| d.child(div().absolute().right(px(3.)).bottom(px(3.)).size(px(9.)).rounded_full().border_2().border_color(theme.sidebar).bg(sign)));
        let trouble = (!calm).then(|| {
            loom_ui::focus::ring(div(), &theme)
                .id("loomd-trouble")
                .role(Role::Button)
                .aria_label(words.clone())
                .tab_index(0)
                .mx(px(8.))
                .mt(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(sign)
                .bg(sign.opacity(0.12))
                .cursor_pointer()
                .hover(|d| d.bg(sign.opacity(0.2)))
                .on_click(cx.listener(|a, _, window, cx| a.loomd_clicked(window, cx)))
                .child(words)
        });
        // In calm mode loomd's trouble shows over the island (no sidebar to hold it), and the
        // rail takes the left strip's place.
        let (trouble, calm_trouble) = if calm_mode { (None, trouble) } else { (trouble, None) };
        let left = if calm_mode { self.calm_rail(&theme, cx).into_any_element() } else { self.left_strip(&theme, logo.into_any_element(), cx).into_any_element() };
        let root = div()
            .id("loom")
            .relative()
            .role(Role::Application)
            .aria_label("loom")
            .key_context("Agents Window")
            .track_focus(&self.focus_handle)
            .on_action(loom_ui::focus::next)
            .on_action(loom_ui::focus::previous)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::reopen))
            .on_action(cx.listener(Self::rename))
            // Shift+F10: the focused agent's menu (the sidebar's, with none), near the sidebar's top.
            .on_action(cx.listener(|a, _: &RowMenu, window, cx| {
                // From the focused agent's row, where it was last drawn (above it with no room below).
                // The agent of the row the keyboard is on, else the shown one.
                let agent = a.side_agent(window, cx).or(a.focused());
                let row = agent.and_then(|id| a.row_bounds.borrow().get(&id).copied());
                let top = gpui::point(px(24.), px(96.));
                // On a project's name: its menu (its board and a new agent in it are there).
                // (found by its key, not parsed back from it: a path needn't be UTF-8)
                let key = a.side_focused(window, cx);
                if let Some(path) = a.projects().iter().map(|p| p.path.clone()).find(|path| key.as_deref() == Some(format!("side-project-{}", path.display()).as_str())) {
                    return a.project_menu(path, top, window, cx);
                }
                match (agent, row) {
                    (Some(id), Some(row)) => a.agent_menu(id, row, window, cx),
                    (Some(id), None) => a.agent_menu(id, top, window, cx),
                    (None, _) => a.sidebar_menu(top, window, cx),
                }
            }))
            .on_action(cx.listener(Self::cancel_rename))
            .on_action(cx.listener(|a, _: &jobs::RunCommand, w, cx| {
                a.jobs_open = true;
                a.tray.update(cx, |t, cx| t.ask_command(w, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &jobs::PeekNewest, _, cx| a.toggle_jobs(cx)))
            .on_action(cx.listener(|a, _: &jobs::ClearFinished, _, cx| a.tray.update(cx, |t, _| t.clear_finished())))
            .on_action(cx.listener(|a, _: &ShowCheatsheet, w, cx| a.cheatsheet(w, cx)))
            .on_action(cx.listener(|a, _: &ShowUsageHistory, w, cx| a.usage_history(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleFiles, window, cx| {
                if a.calm() {
                    return;
                }
                if std::mem::take(&mut a.jobs_open) {
                    return cx.notify();
                }
                if a.view == View::Notes {
                    a.notes_panel_open = !a.notes_panel_open;
                    return cx.notify();
                }
                a.files_open = !a.files_open;
                if a.files_open {
                    a.files.update(cx, |f, cx| f.refresh(cx));
                    let files = a.files.clone();
                    files.update(cx, |f, cx| f.focus_panel(window, cx));
                } else {
                    // Closed: only the keyboard moves (an open page, an editor with edits, stays):
                    // to the shown chat, else the window.
                    match (a.page.is_none(), a.shown.clone()) {
                        (true, Some(chat)) => chat.update(cx, |c, cx| c.focus(window, cx)),
                        _ => a.focus_handle.focus(window, cx),
                    }
                }
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &GoToAgent, w, cx| a.go_to_agent(w, cx)))
            .on_action(cx.listener(|a, _: &NewAgent, w, cx| a.new_agent_here(w, cx)))
            .on_action(cx.listener(|a, _: &PickNewAgent, w, cx| a.new_agent(w, cx)))
            .on_action(cx.listener(|a, _: &Inbox, w, cx| a.inbox(w, cx)))
            .on_action(cx.listener(|a, _: &Palette, w, cx| a.palette(w, cx)))
            .on_action(cx.listener(|a, _: &ShowOverview, w, cx| a.open_overview(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleSplit, w, cx| if !a.calm() { a.toggle_split(w, cx) }))
            .on_action(cx.listener(|a, _: &FindFile, w, cx| a.find_file(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleNotes, w, cx| {
                // The Notes view, or back to the workshop.
                if a.view == View::Notes {
                    a.show_workshop(w, cx);
                } else {
                    a.show_notes(w, cx);
                }
            }))
            .on_action(cx.listener(|a, _: &ShowWorkshop, w, cx| a.show_workshop(w, cx)))
            .on_action(cx.listener(|a, _: &ShowNotes, w, cx| a.show_notes(w, cx)))
            .on_action(cx.listener(|a, Tool(n): &Tool, w, cx| a.pick_tool(*n, w, cx)))
            .on_action(cx.listener(|a, _: &PreviousPane, w, cx| if !a.calm() { a.step_pane(-1, w, cx) }))
            .on_action(cx.listener(|a, _: &NextPane, w, cx| if !a.calm() { a.step_pane(1, w, cx) }))
            .on_action(cx.listener(|a, _: &AddPane, w, cx| if !a.calm() { a.add_pane(w, cx) }))
            .on_action(cx.listener(|a, _: &ClosePane, w, cx| if !a.calm() { a.close_pane(w, cx) }))
            .on_action(cx.listener(|a, _: &Zoom, _, cx| {
                // (calm freezes the layout: leaving calm, it is as it was)
                if a.calm() {
                    return;
                }
                a.zoomed = !a.zoomed;
                a.sidebar_hidden = false;
                cx.notify();
            }))
            .on_action(cx.listener(|a, _: &ToggleSidebar, _, cx| {
                // (calm hides it anyway: leaving calm, the layout is as it was)
                if a.calm() {
                    return;
                }
                a.sidebar_hidden = !a.sidebar_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ToggleCalm, _, cx| toggle_calm(cx)))
            .on_action(cx.listener(|a, _: &ToggleHints, _, _| {
                conn::command("loom window", "set_settings", json!({ "changes": { "hint_bar": a.settings()["hint_bar"] == false } }));
            }))
            .on_action(cx.listener(|a, _: &TextBigger, _, _| zoom_text(0.1, a.settings()["text_scale"].as_f64().unwrap_or(1.0))))
            .on_action(cx.listener(|a, _: &TextSmaller, _, _| zoom_text(-0.1, a.settings()["text_scale"].as_f64().unwrap_or(1.0))))
            .on_action(cx.listener(|_, _: &TextReset, _, _| zoom_text(0.0, 1.0)))
            .on_action(cx.listener(|a, _: &ChooseAway, w, cx| a.choose_away(w, cx)))
            .on_action(cx.listener(|a, _: &FindByMeaning, w, cx| a.find_by_meaning(w, cx)))
            .on_action(cx.listener(|a, _: &SearchPast, w, cx| a.search_past(w, cx)))
            .on_action(cx.listener(|a, _: &ClearConversation, _, _| {
                // As typing /clear: loomd starts a fresh conversation in this place.
                if let Some(agent) = a.focused() {
                    conn::command("loom window", "send", json!({ "agent": agent.to_string(), "text": "/clear" }));
                }
            }))
            .on_action(cx.listener(|a, _: &OpenFile, w, cx| a.open_file_dialog(w, cx)))
            .on_action(cx.listener(|a, _: &ExportConversation, w, cx| a.export_conversation(w, cx)))
            .on_action(cx.listener(|a, _: &ReviewChanges, w, cx| a.open_review(w, cx)))
            .on_action(cx.listener(|a, _: &ToggleTerminal, w, cx| a.toggle_terminal(w, cx)))
            .on_action(cx.listener(|a, _: &EditLastMessage, w, cx| {
                let last = a.shown.as_ref().and_then(|c| c.read(cx).last_user_entry());
                match (a.focused, last) {
                    (Some(agent), Some(entry)) => a.ask_rewind(agent, entry, w, cx),
                    _ => a.show_toast("No message of yours here yet".into(), cx),
                }
            }))
            .on_action(cx.listener(|a, _: &OpenElsewhere, _, cx| match a.files.read(cx).shown_path() {
                Some(path) => conn::command("loom window", "edit_file", json!({ "path": path })),
                None => a.show_toast("Open a file first (Ctrl+O, Ctrl+P or the files panel)".into(), cx),
            }))
            .on_action(cx.listener(|a, _: &SendToBackground, _, _| {
                if let Some(agent) = a.focused() {
                    conn::command("loom window", "background", json!({ "agent": agent.to_string() }));
                }
            }))
            .on_action(cx.listener(|a, _: &OpenSettings, w, cx| {
                let settings = cx.new(|cx| crate::settings::Settings::new(w, cx));
                a.show_overlay(settings, w, cx);
            }))
            .on_action(cx.listener(|a, _: &OpenFolder, w, cx| a.open_folder_dialog(w, cx)))
            .on_action(cx.listener(|a, _: &MoveUp, _, _| a.move_by(-1)))
            .on_action(cx.listener(|a, _: &MoveDown, _, _| a.move_by(1)))
            .on_action(cx.listener(|a, _: &NextAgent, w, cx| a.step(1, w, cx)))
            .on_action(cx.listener(|a, _: &PreviousAgent, w, cx| a.step(-1, w, cx)))
            .on_action(cx.listener(|a, _: &Agent1, w, cx| a.running_nth(0, w, cx)))
            .on_action(cx.listener(|a, _: &Agent2, w, cx| a.running_nth(1, w, cx)))
            .on_action(cx.listener(|a, _: &Agent3, w, cx| a.running_nth(2, w, cx)))
            .on_action(cx.listener(|a, _: &Agent4, w, cx| a.running_nth(3, w, cx)))
            .on_action(cx.listener(|a, _: &Agent5, w, cx| a.running_nth(4, w, cx)))
            .on_action(cx.listener(|a, _: &Agent6, w, cx| a.running_nth(5, w, cx)))
            .on_action(cx.listener(|a, _: &Agent7, w, cx| a.running_nth(6, w, cx)))
            .on_action(cx.listener(|a, _: &Agent8, w, cx| a.running_nth(7, w, cx)))
            .on_action(cx.listener(|a, _: &Agent9, w, cx| a.running_nth(8, w, cx)))
            .size_full()
            .flex()
            .bg(theme.sidebar)
            // An edge dragged: its side's width follows the pointer, within bounds.
            .on_drag_move(cx.listener(|a, e: &gpui::DragMoveEvent<Resize>, window, cx| {
                let x = f32::from(e.event.position.x);
                match *e.drag(cx) {
                    Resize::Sidebar => a.sidebar_width = (x - 48.).clamp(220., 480.),
                    Resize::Files => {
                        let room = f32::from(window.viewport_size().width);
                        let width = (room - x - 56.).clamp(300., (room * 0.5).max(300.));
                        if a.view == View::Notes { a.notes_width = width } else { a.files.update(cx, |f, _| f.width = width) }
                    }
                }
                a.save_widths(cx);
                cx.notify();
            }))
            .text_color(theme.fg)
            .font(fonts::font(fonts::SANS, FontWeight::NORMAL))
            .text_size(px(14.))
            .child(left)
            .when(sidebar_drawn, |d| d.child(
                div()
                    .w(px(sidebar_width))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(theme.sidebar)
                    .pt(px(8.))
                    .children(trouble)
                    // Its list: a view of its own, drawn again only when this one notifies
                    // (not on every chat delta that redraws the window).
                    .child(div().flex_1().min_h_0().child(self.sidebar.clone().cached(gpui::StyleRefinement::default().size_full())))
                    // At the foot, what makes something new: the view's own.
                    .child(div().flex_shrink_0().flex().flex_col().gap(px(2.)).pt(px(6.)).pb(px(10.)).border_t_1().border_color(theme.line).map(|d| match (self.view, self.notes.clone()) {
                        (View::Notes, Some(notes)) => d.child(side_row("new-chat", "New chat", "Ctrl+N", false, &theme).tab_index(0).on_click(move |_, window, cx| notes.update(cx, |n, cx| n.open(None, window, cx)))),
                        _ => d
                            .child(side_row("new-agent", "New agent", "Ctrl+N", false, &theme).tab_index(0).on_click(|_, window, cx| window.dispatch_action(Box::new(NewAgent), cx)))
                            .child(side_row("new-project", "New project", "Ctrl+Shift+N", false, &theme).tab_index(0).on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx))),
                    }))

            ).child(self.edge(Resize::Sidebar, &theme, cx)))
            .child(
                // The island: the page or chat on a raised card over the sidebar's
                // colour; under it the dock, the scratch terminal and the job tray.
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .pt(px(8.))
                    .pb(px(8.))
                    .pr(px(8.))
                    .children(calm_trouble)
                    // The chat's island and the files panel's side by side, ending on one line
                    // above the tray (which runs under both).
                    .child(div().flex_1().min_h_0().flex().child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size_full()
                                    .rounded(px(12.))
                                    .bg(theme.pane)
                                    .shadow_md()
                                    .overflow_hidden()
                                    .map(|d| match (self.view, self.page.clone(), if calm_mode { None } else { self.panes_view(&theme) }) {
                                        // The sidebar hidden (narrow, zoomed): the Notes chats beside the chat.
                                        (View::Notes, ..) if !sidebar_drawn => match self.notes.clone() {
                                            Some(notes) => d.flex().child(div().w(px(240.)).flex_shrink_0().h_full().py(px(8.)).border_r_1().border_color(theme.line).overflow_hidden().child(notes.update(cx, |n, cx| n.side(cx)))).child(div().flex_1().min_w_0().h_full().child(notes)),
                                            None => d,
                                        },
                                        (View::Notes, ..) => d.children(self.notes.clone().map(|n| n.cached(full()))),
                                        // Overview has the workshop's tools: a file opened from them reads here.
                                        (View::Overview, ..) => match self.files.read(cx).shown_path() {
                                            Some(_) => d.child(self.file_reader.clone().cached(full())),
                                            None => d.children(self.overview.clone().map(|o| o.cached(full()))),
                                        },
                                        (_, page, split) => {
                                            let main = match (page, split) {
                                                (Some(page), _) => page.cached(full()).into_any_element(),
                                                (None, Some(panes)) => panes,
                                                (None, None) => match (self.shown.clone(), self.overview.clone()) {
                                                    (Some(chat), _) => chat.cached(full()).into_any_element(),
                                                    // No agent open: the overview is the workshop's empty state.
                                                    (None, overview) => div().size_full().children(overview.map(|o| o.cached(full()))).into_any_element(),
                                                },
                                            };
                                            // A file opened to read: beside the chat, half and half (the
                                            // chat keeps 420 px); in a narrow middle, in its place.
                                            // A page (the editor, the review…) is the middle's alone.
                                            let file = (self.page.is_none() && self.files.read(cx).shown_path().is_some()).then(|| self.file_reader.clone().cached(full()).into_any_element());
                                            match file {
                                                Some(file) if centre_room >= 800. => d.flex().child(div().flex_1().min_w(px(420.)).h_full().child(main)).child(div().w(px(1.)).h_full().bg(theme.line)).child(div().flex_1().min_w_0().h_full().child(file)),
                                                Some(file) => d.child(file),
                                                None => d.child(main),
                                            }
                                        }
                                    }),
                            )
                            // The scratch terminal slides down over the island's top-right
                            // corner: nothing under it moves.
                            .children(terminal.map(|t| {
                                let folder = self.terminal_folder.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                // Opened by a key, often: a fade only (a moving margin would lay the
                                // terminal out again every frame).
                                loom_ui::motion::fade_in(
                                    div()
                                        .absolute()
                                        .top(px(52.))
                                        .right(px(12.))
                                        .w(gpui::relative(0.55))
                                        .min_w(px(420.))
                                        .h(px(340.))
                                        .flex()
                                        .flex_col()
                                        // Work, as the chat: its colour, raised by a shadow, no edge.
                                        .rounded(px(8.))
                                        .bg(theme.pane)
                                        .shadow_lg()
                                        .overflow_hidden()
                                        .occlude()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .px(px(12.))
                                                .py(px(6.))
                                                .border_b_1()
                                                .border_color(theme.fg.opacity(0.08))
                                                .text_size(px(12.))
                                                .child(crate::icons::icon(crate::icons::TERMINAL, theme.quiet, 14.))
                                                .child(div().text_color(theme.fg.opacity(0.85)).child(format!("Scratch · {folder}")))
                                                .child(div().flex_1())
                                                .child(div().text_color(theme.quiet).child("Ctrl+` hides it")),
                                        )
                                        .child(div().flex_1().min_h_0().child(t.cached(full()))),
                                    "scratch-in",
                                    120,
                                )
                            })),
                    ).when(files_shown, |d| {
                        let card = |body: gpui::AnyElement| div().w(px(files_width)).h_full().flex_shrink_0().pl(px(2.)).child(div().size_full().rounded(px(12.)).bg(theme.window).shadow_md().overflow_hidden().child(body)).into_any_element();
                        let panel = match (self.view, self.notes.clone()) {
                            _ if self.jobs_open => card(self.jobs_panel.clone().cached(full()).into_any_element()),
                            (View::Notes, Some(_)) => card(self.notes_panel.clone().map(|p| p.cached(full()).into_any_element()).unwrap_or_else(|| div().into_any_element())),
                            _ if self.files.read(cx).tab == crate::files::Tab::Widgets => card(self.todo_panel.clone().cached(full()).into_any_element()),
                            // (it sizes itself: its cache box is the same width)
                            _ => self.files.clone().cached(gpui::StyleRefinement::default().w(px(files_width)).h_full().flex_shrink_0()).into_any_element(),
                        };
                        d.child(self.edge(Resize::Files, &theme, cx)).child(panel)
                    }))
                    .child(self.dock(window, cx)),
            )
            .when(!calm_mode, |d| d.child(self.right_strip(&theme, cx)))
            .children(self.overlay.clone().map(|view| {
                // (no fade: the palette opens by key many times a day)
                div().id("overlay").absolute().inset_0().flex().justify_center().pt(px(80.)).bg(gpui::hsla(0., 0., 0., 0.3)).occlude().child(view)
            }))
            .children(self.dialog.clone())
            .children(self.toast.clone())
            .child(self.tooltips.clone())
            .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
            .children(self.peek.as_ref().map(|(peek, at)| loom_ui::popover::place(*at, peek.clone())));
        crate::frame::wrap(root, window, cx)
    }
}

/// A cached view's box: the whole of the room it is given.
fn full() -> gpui::StyleRefinement {
    gpui::StyleRefinement::default().size_full()
}

/// What loom is, in a line.
const TAGLINE: &str = "Your Claude Code agents, side by side";

/// loom's wordmark for a dark or light window (decoded once): a PNG at twice the size About
/// draws it.
fn wordmark(dark: bool) -> std::sync::Arc<gpui::Image> {
    static DARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    static LIGHT: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let (cell, bytes): (_, &'static [u8]) = if dark { (&DARK, include_bytes!("../../data/logo/wordmark-small-dark.png")) } else { (&LIGHT, include_bytes!("../../data/logo/wordmark-small-light.png")) };
    cell.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))).clone()
}

/// loom's mark (the fox, its small cut: thicker lines for 16 to 32 px) for a dark or light
/// window (decoded once): a PNG at twice the size it is drawn (GPUI rasterises an SVG image at
/// its viewBox size, ~740 px here, then shrinks it unfiltered).
fn mark(dark: bool) -> std::sync::Arc<gpui::Image> {
    static DARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    static LIGHT: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let (cell, bytes): (_, &'static [u8]) = if dark { (&DARK, include_bytes!("../../data/logo/agile-l-small-dark.png")) } else { (&LIGHT, include_bytes!("../../data/logo/agile-l-small-light.png")) };
    cell.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))).clone()
}
