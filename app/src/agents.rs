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
mod chrome;
mod create;
mod grid;
mod inbox;
mod keys;
mod loomd;
mod menus;
mod open;
mod order;
mod overlays;
pub(crate) mod palette;
mod panes;
mod render;
mod search;
mod sidebar;
#[cfg(test)]
mod tests;
mod views;
mod working;

pub use keys::bind_keys;
use chrome::{DraggedAgent, Resize, appearance_dark, open_count, overlap_badge, overlap_words, side_row, unfocused_tab};
pub(crate) use chrome::{Mark, status_mark, still_mark};
use inbox::keep_snoozed;
pub(crate) use overlays::go_to_labels;
pub(crate) use render::{TAGLINE, mark};
use render::{full, wordmark};

actions!(
    agents,
    [
        /// The agent stopped and removed: out of its project's list, into the closed
        /// conversations (Ctrl+Shift+W).
        CloseAgent,
        /// The agent rests (its process stopped) and leaves Open; it stays in its project's
        /// list (Ctrl+W).
        RestAgent,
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
        /// Desktop notices held for a while, then summed up in one.
        HoldNotices,
        FindByMeaning,
        /// Past conversations searched as the user types, the one picked resumed at its match.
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

/// How big loom's windows draw everything (the `text_scale` setting): 1.0 as the desktop asks.
pub struct TextScale(f32);

impl gpui::Global for TextScale {}

impl TextScale {
    pub fn of(cx: &App) -> f32 {
        cx.try_global::<TextScale>().map_or(1.0, |t| t.0)
    }

    /// Every window drawn at `scale` from now on: text, rows and icons alike.
    fn set(scale: f32, cx: &mut App) {
        cx.set_global(TextScale(scale));
        // (once the window this is called from is free again)
        cx.defer(move |cx| {
            for window in cx.windows() {
                window.update(cx, |_, window, cx| window.set_zoom(scale, cx)).ok();
            }
        });
    }
}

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
    crate::chat::keep_drafts();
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

/// Ctrl+= / Ctrl+- / Ctrl+0: the text size one step up, down (70 % to 160 %), or back.
fn zoom_text(step: f64, current: f64) {
    let scale = if step == 0.0 { 1.0 } else { ((current + step) * 10.0).round().clamp(7.0, 16.0) / 10.0 };
    conn::command("loom window", "set_settings", json!({ "changes": { "text_scale": scale } }));
}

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
    /// loomd's settings: the theme, the text size and away mode follow them live.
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
    /// The sidebar's order as last drawn (project paths, agent ids), held while the pointer is
    /// over it (`side_hovered`) or a row has the focus (sidebar.rs).
    side_drawn: (Vec<PathBuf>, Vec<u32>),
    side_hovered: bool,
    /// The agent in focus (its id), and the one focused before it.
    focused: Option<u32>,
    previous: Option<u32>,
    /// Split view (Ctrl+\\, Ctrl+B A): the agents shown side by side, in reading order (two
    /// to four; none when not split), the focused one among them; and two panes' divider,
    /// with the agents it was made for (made again only when they change: it keeps its place).
    panes: Vec<u32>,
    split: Option<([u32; 2], Entity<loom_ui::split::Split>)>,
    /// The Open list (working.rs): the user's working set, in order; resting agents too.
    running: Vec<u32>,
    /// The agents that had a process when loomd last said (one that wakes joins Open), and
    /// each Open agent's session as last seen (a loomd restart numbers agents again).
    awake_seen: Vec<u32>,
    open_sessions: HashMap<u32, String>,
    /// Open was restored (from `open_saved`, what the window's file kept), and Open as last
    /// written there.
    open_restored: bool,
    open_saved: Option<Value>,
    open_kept: Value,
    /// After a start: the agent that was in view, and the split it was in (brought back when
    /// the workshop shows or the first agent opens).
    resume: Option<(u32, Vec<u32>)>,
    /// Each opened agent's conversation, kept while the agent lives (switching back is
    /// instant); `shown` is the one in view.
    chats: HashMap<u32, Entity<Chat>>,
    shown: Option<Entity<Chat>>,
    /// The focused project's jobs.
    tray: Entity<Tray>,
    /// The Widgets panel (the Widgets tool): what the agents of the project in front keep for the user.
    todos: Entity<crate::widgets::Todos>,
    /// Whether the Widgets panel showed at the last frame.
    widgets_shown: bool,
    /// Pieces drawn as views of their own, cached (redrawn only when their entity notifies):
    /// the sidebar's list, the right panel's jobs, todos and Notes tools, the file read.
    sidebar: Entity<crate::part::Part<Agents>>,
    jobs_panel: Entity<crate::part::Part<Tray>>,
    todo_panel: Entity<crate::part::Part<crate::widgets::Todos>>,
    notes_panel: Option<Entity<crate::part::Part<crate::notes::Notes>>>,
    /// Home's catalog, beside it while editing Home (made with the overview).
    catalog: Option<Entity<crate::part::Part<Overview>>>,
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
    /// The scratch terminal was shown by a key: no fade in.
    terminal_keyed: bool,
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
    /// What had the focus when the overlay opened, for it to go back there.
    overlay_opener: Option<gpui::WeakFocusHandle>,
    /// The overlay's own focus (its input), to tell whether its action moved the focus on.
    overlay_focus: Option<gpui::WeakFocusHandle>,
    /// A notice at the bottom (a refusal from loomd).
    toast: Option<Entity<loom_ui::toast::Toast>>,
    /// Notices held until the one shown is over (`put_toast`).
    toasts_waiting: std::collections::VecDeque<Entity<loom_ui::toast::Toast>>,
    /// A key or a click came since the window was last in front (or opened).
    touched: bool,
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
    _window_subs: [gpui::Subscription; 4],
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
        // The jobs' count is drawn here (their panel is its own view): redrawn as it changes,
        // not each second a running job's time ticks.
        let mut jobs_count = None;
        cx.observe(&tray, move |_, tray, cx| {
            let count = tray.read(cx).count();
            if jobs_count.replace(count) != Some(count) {
                cx.notify();
            }
        })
        .detach();
        let todos = cx.new(|cx| crate::widgets::Todos::new(tray.clone(), cx));
        // Its panel is drawn here: redrawn as it changes, while the Widgets panel shows.
        cx.observe(&todos, |a, _, cx| {
            if a.files_open && !a.jobs_open && a.files.read(cx).tab == crate::files::Tab::Widgets {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&todos, |a, _, crate::widgets::OpenFile(path), cx| a.show_file(path, cx)).detach();
        cx.subscribe_in(&todos, window, |a, _, crate::widgets::GoTo(id), window, cx| a.focus(*id, window, cx)).detach();
        cx.subscribe_in(&tray, window, |a, _, jobs::OpenBrowser(port), window, cx| a.browser_asked(*port, window, cx)).detach();
        cx.subscribe_in(&cx.entity(), window, |a, _, _: &FoldersReady, window, cx| a.open_pending_folders(window, cx)).detach();
        cx.subscribe_in(&cx.entity(), window, |a, _, OpenAgent(id): &OpenAgent, window, cx| a.focus(*id, window, cx)).detach();
        let me = cx.entity();
        let sidebar = cx.new(|cx| crate::part::Part::new(&me, Agents::side_list, cx));
        let jobs_panel = cx.new(|cx| crate::part::Part::new(&tray, |t, _, cx| t.panel(cx).into_any_element(), cx));
        tray.update(cx, |t, _| t.panel_view = Some(jobs_panel.entity_id()));
        let todo_panel = cx.new(|cx| crate::part::Part::new(&todos, |t, window, cx| t.panel(window, cx).into_any_element(), cx));
        let files = cx.new(Files::new);
        let file_reader = cx.new(|cx| crate::part::Part::new(&files, |f, window, cx| f.file_reader(&Theme::of(cx), window, cx).unwrap_or_else(|| div().into_any_element()), cx));
        let app_id = Self::app_id();
        let digest = cx.new(|cx| crate::digest::Digest::new(&app_id, cx));
        // Something happened while the user was away: the home, where the digest is on top.
        // (at start, only on the default view: a launch that focused an agent keeps it)
        cx.subscribe_in(&digest, window, |a, _, arrived: &crate::digest::Arrived, window, cx| {
            let kept = arrived.at_start && (a.focused.is_some() || a.view != View::Workshop);
            if a.view == View::Overview || kept {
                return;
            }
            // The user is at something already: said, not switched under their hands.
            if a.touched {
                return a.toast_with("Home has what happened while you were away.".into(), "See Home", cx, |a, window, cx| a.open_overview(window, cx));
            }
            a.open_overview(window, cx);
        })
        .detach();
        let mut agents = Agents { sidebar, jobs_panel, todo_panel, notes_panel: None, catalog: None, file_reader, side_agents: Default::default(), side_projects: Default::default(), side_drawn: Default::default(), side_hovered: false, previous: None, panes: Vec::new(), split: None, focus_handle,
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
                    None => a.show_toast("Open an agent to mention the file in its message.".into(), cx),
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
        terminal_keyed: false,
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
        widgets_shown: false,
        projects_folded: false,
        sidebar_width: SIDEBAR_WIDTH,
        notes_width: crate::files::PANEL_WIDTH,
        sets: Vec::new(),
        _save_widths: None,
        open_next_new: None,
        sidebar_hidden: false,
        loomd_sign: ("suspended", "Starting…".to_owned(), "Starting loom's background service…".to_owned()),
        restarting: false,
        page: None,
        overlay: None,
        overlay_opener: None,
        overlay_focus: None,
        toast: None,
        toasts_waiting: Default::default(),
        touched: false,
        drawn: false,
        _window_subs: [
            // Open's last change written before the window goes (the save waits 300 ms).
            cx.on_app_quit(|a, cx| {
                a._save_widths = None;
                if let Err(why) = Agents::write_widths(&a.saved_widths(cx)) {
                    loom_core::log::error("window", &format!("Open not saved to {}: {why}", Agents::widths_path().display()));
                }
                async {}
            }),
            unfocused_tab(window, cx),
            cx.observe_window_appearance(window, |a, window, cx| {
                cx.set_global(crate::themes::SystemDark(appearance_dark(window)));
                a.apply_settings(cx);
            }),
            // Left and back: the digest's clock.
            cx.observe_window_activation(window, |a, window, cx| {
                let active = window.is_window_active();
                a.touched = false;
                a.digest.update(cx, |d, cx| if active { d.back(cx) } else { d.left(Self::app_id(), cx) });
            }),
        ],
        digest,
        feeds, focused: None, running: Vec::new(), awake_seen: Vec::new(), open_sessions: HashMap::new(), open_restored: false, open_saved: None, open_kept: Value::Null, resume: None, chats: HashMap::new(), shown: None, renaming: None, _follow: follow };
        // The tooltips in the theme's colours, as it changes.
        cx.observe_global::<Theme>(|_, cx| crate::tips::restyle(cx)).detach();
        // The feeds took their first snapshots when made: settings applied from them now.
        agents.apply_settings(cx);
        // (before the first update: Open is restored from it)
        agents.load_widths(cx);
        agents.update(cx);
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
                    // A stall begins (or Keep waiting ends one) between loomd's updates: the
                    // agents that can stall looked at, the rows made again only when one turned.
                    let turned = a.side_agents.iter().any(|s| s.can_stall) && a.feeds.agents.as_ref().is_some_and(|f| loom_core::window::feed::stalls_turned(&a.side_agents, &f.items()));
                    if turned {
                        a.side_agents = std::rc::Rc::new(a.read_side_agents());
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
        for f in [&self.feeds.schedules, &self.feeds.scribe].into_iter().flatten() {
            f.update();
        }
        let changed = |f: &Option<Feed>| f.as_ref().is_some_and(|f| f.update() != Changed::Nothing);
        let (agents_changed, projects_changed) = (changed(&self.feeds.agents), changed(&self.feeds.projects));
        let (closed_changed, asks_changed, settings_changed) = (changed(&self.feeds.closed), changed(&self.feeds.asks), changed(&self.feeds.settings));
        // The rows' overlap badges come from it; a card's other changes (a reply) redraw nothing.
        let overview_changed = changed(&self.feeds.overview) && self.feeds.overview.as_ref().is_some_and(|f| loom_core::window::feed::overlaps_moved(&self.side_agents, &f.items()));
        if !(agents_changed || projects_changed || closed_changed || asks_changed || settings_changed || overview_changed) && !self.side_agents.is_empty() && self.open_restored {
            return;
        }
        if agents_changed {
            // Checked on every change, not only when the inbox opens: a question answered and
            // a new one asked would leave the same count behind.
            let agents = self.inbox_agents();
            keep_snoozed(&mut self.snoozed, &agents);
        }
        if agents_changed || overview_changed || self.side_agents.is_empty() {
            self.side_agents = std::rc::Rc::new(self.read_side_agents());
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
        self.follow_open(cx);
        self.tell_browser_drivers(cx);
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
        self.keep_open(cx);
        // Folders a launch asked for before the agents were known.
        if !self.pending_folders.is_empty() && self.feeds.agents.as_ref().is_some_and(Feed::synced) {
            cx.emit(FoldersReady);
        }
        cx.notify();
    }

    /// The sidebar's agents as the feeds say now, each with its overlaps.
    fn read_side_agents(&self) -> Vec<SideAgent> {
        let cards = self.feeds.overview.as_ref().map(|f| f.items());
        let cards = cards.as_deref().map(Vec::as_slice).unwrap_or_default();
        self.feeds.agents.as_ref().map(|f| f.items().iter().filter_map(SideAgent::from).map(|a| a.with_overlaps(cards)).collect()).unwrap_or_default()
    }

    /// What quitting would stop, named for a question: the agents working or waiting on one,
    /// and the jobs running in any project.
    pub fn busy(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        let agents = self.agents().iter().filter(|a| matches!(a.status, Status::Working | Status::Blocked)).map(|a| a.title.clone()).collect();
        (agents, self.tray.read(cx).running_all())
    }

    /// Whether the file open to edit, or the note, has changes not yet saved.
    pub fn unsaved(&self, cx: &App) -> bool {
        self.editor_page().is_some_and(|p| p.read(cx).is_modified(cx)) || self.notes.as_ref().is_some_and(|n| n.read(cx).unsaved(cx))
    }

    /// The page shown when it is a file open to edit.
    fn editor_page(&self) -> Option<Entity<crate::editor::EditorPage>> {
        self.page.clone().and_then(|p| p.downcast().ok())
    }

    /// `then` once the page shown may go: at once, or, with unsaved changes in it, after the
    /// editor's question (Cancel: the page stays and `then` is dropped). Everything that
    /// replaces the page goes through here.
    fn leave_page(&mut self, then: impl FnOnce(&mut Agents, &mut Window, &mut Context<Agents>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        crate::editor::leave(self.editor_page(), self, then, window, cx);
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
        self.focus_then(agent, |_, _, _| {}, window, cx);
    }

    /// `agent` focused, then `then` (both after a page with unsaved changes asked).
    fn focus_then(&mut self, agent: u32, then: impl FnOnce(&mut Agents, &mut Window, &mut Context<Agents>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page(
            move |a, window, cx| {
                // (made through chat_of: its events — files to open, subagents — reach the shell)
                let chat = a.chat_of(agent, window, cx);
                chat.update(cx, |chat, cx| chat.focus(window, cx));
                a.bring_forward(agent, window, cx);
                then(a, window, cx);
            },
            window,
            cx,
        );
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
        // Opened: in Open (the working set), at its end.
        if !self.running.contains(&agent) {
            self.running.push(agent);
        }
        self.resume_split(agent, window, cx);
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
                self.file_asked(item["agent"].as_str().and_then(|a| a.parse().ok()), item["title"].as_str().unwrap_or("An agent"), PathBuf::from(path), cx);
            }
            conn::command("loom window", "ask_done", json!({ "id": id }));
        }
    }

    /// Agent `agent` (its `title`) wants the user to see `path`: beside its chat when that is
    /// in view; else said, and shown when the user takes it up (never over what they are at).
    fn file_asked(&mut self, agent: Option<u32>, title: &str, path: PathBuf, cx: &mut Context<Self>) {
        if agent.is_some() && self.shown_agent() == agent {
            return self.show_file(&path, cx);
        }
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let agent = agent.filter(|id| self.agents().iter().any(|a| a.id == *id));
        self.toast_with(format!("{title} wants to show {name}"), "Show", cx, move |a, window, cx| match agent {
            Some(agent) => {
                let path = path.clone();
                a.focus_then(agent, move |a, _, cx| a.show_file(&path, cx), window, cx);
            }
            // (a Notes chat, or one gone since: the file alone)
            None => {
                let path = path.clone();
                a.leave_page(
                    move |a, _, cx| {
                        a.page = None;
                        a.view = View::Workshop;
                        a.show_file(&path, cx);
                    },
                    window,
                    cx,
                );
            }
        });
    }

    /// An agent wants the user to look at the browser on `port` (a login): shown when an agent
    /// of its project is in view (or that browser is), else said, as a file is (`file_asked`).
    fn browser_asked(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        let of_port = |project: &std::path::Path| loom_core::browser::port_of(project) == port;
        let up = self.view == View::Workshop && self.page.clone().and_then(|p| p.downcast::<crate::browser::BrowserView>().ok()).is_some_and(|b| b.read(cx).port == port);
        if up || self.shown_agent().is_some_and(|id| self.agents().iter().any(|a| a.id == id && of_port(&a.project))) {
            return self.show_browser(port, window, cx);
        }
        let name = self.projects().iter().find(|p| of_port(&p.path)).map_or_else(|| "a project".to_owned(), |p| p.name.clone());
        self.toast_with(format!("An agent of {name} wants you to look at its browser"), "Show", cx, move |a, window, cx| a.show_browser(port, window, cx));
    }

    /// `path` in the files panel's viewer, beside the chat.
    fn show_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let fg = Theme::of(cx).fg.to_rgb();
        let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
        self.files.update(cx, |f, cx| f.show(path, fg, cx));
        self.files_open = true;
        self.jobs_open = false;
        cx.notify();
    }
}

/// The window's views, switched from the left strip.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Workshop,
    Notes,
    Overview,
}

/// The sidebar's width at first, and after a double click on its edge.
const SIDEBAR_WIDTH: f32 = 300.;
