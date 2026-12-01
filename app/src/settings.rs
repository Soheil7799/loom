//! Settings (Ctrl+,): loomd's `settings`, page by page, each change saved at once
//! (`set_settings`). Esc closes. The theme follows a change live. A sheet over the dimmed
//! window: the pages on the left (↑/↓ move between them, Enter opens one), the page on the right.

use gpui::{
    App, ClipboardItem, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    KeyBinding, Role, SharedString, Task, Window, actions, div, prelude::*, px,
};
use loom_core::bridges::Link;
use loom_core::plugin::{Item, Kind};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_proto::palette::THEMES;
use loom_ui::button::small;
use loom_ui::choice::{Segmented, Slider};
use loom_ui::focus;
use loom_ui::menu::Menu;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(settings, [Close, PreviousPage, NextPage, FirstPage, LastPage]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("Settings")),
        KeyBinding::new("up", PreviousPage, Some("SettingsPages")),
        KeyBinding::new("down", NextPage, Some("SettingsPages")),
        KeyBinding::new("home", FirstPage, Some("SettingsPages")),
        KeyBinding::new("end", LastPage, Some("SettingsPages")),
    ]);
}

/// The pages: loom's options, then the add-ons' own.
const PAGES: &[&str] = &["General", "Appearance", "Agents", "Claude", "Advanced", "Add-ons", "Notes", "Telegram", "Remote", "Speech to text"];
/// Each page's icon, in `PAGES`' order.
const PAGE_ICONS: &[&str] = &[crate::icons::GEAR, crate::icons::PALETTE, crate::icons::WORKSHOP, crate::icons::TAIL, crate::icons::SLIDERS, crate::icons::PUZZLE, crate::icons::NOTES, crate::icons::SEND, crate::icons::PHONE, crate::icons::MIC];
/// Where the add-ons' own pages start in `PAGES` (under a heading of their own, as
/// Obsidian's plugins).
const ADDON_PAGES: usize = 6;

/// The settings with a control of their own to focus (a choice, a slider, a dropdown).
const CONTROLS: &[&str] = &["theme", "theme_mode", "text_scale", "terminal_font", "default_mode", "scribe_model", "scribe_effort"];

/// The text sizes the slider stops at: Ctrl+= and Ctrl+- go between them.
const SCALES: &[f64] = &[0.9, 1.0, 1.1, 1.25, 1.4];

/// The permission modes new agents start in: (Claude Code's name, what it reads, what it does).
/// Empty: none set, Claude Code's own.
pub(crate) const MODES: &[(&str, &str, &str)] = &[
    ("", "Claude Code's default", "As your Claude Code settings say."),
    ("default", "Ask each time", "Asks before each edit and command."),
    ("acceptEdits", "Accept edits", "Edits files without asking; commands still ask."),
    ("plan", "Plan first", "Reads and plans; asks before changing anything."),
    ("auto", "Auto", "Runs what looks safe; asks about the rest."),
    ("bypassPermissions", "Don't ask", "Runs everything without asking."),
];

/// The theme cards' columns.
const COLUMNS: usize = 3;

/// A choice in a dropdown: the value saved, what it reads, and a line on what it does ("").
type Choice = (String, String, &'static str);

/// A setting shown as a switch: its name in `settings`, and what it says.
type Switch = (&'static str, &'static str);

const GENERAL: &[(&str, &[Switch])] = &[
    ("Notifications", &[("notify_questions", "When an agent asks for permission"), ("notify_done", "When an agent finishes a turn"), ("needs_you_pill", "A pill on top of other windows while an agent waits on you")]),
    ("Sidebar", &[("sort_by_urgency", "Waiting agents first"), ("show_running", "Open section shown"), ("cycle_running", "Ctrl+Tab skips suspended agents")]),
    ("Starting and closing", &[("start_on_overview", "Start on the overview"), ("keep_working", "Keep agents working when the window closes"), ("confirm_quit", "Ask before quitting while agents work")]),
    ("Editor and terminal", &[("scratch_autohide", "Hide the scratch terminal when it loses focus")]),
    ("Keys", &[("hint_bar", "Show the keys for where you are, at the window's foot")]),
    ("Calm mode", &[("calm", "One agent in view; the others show only when they need you (Ctrl+B .)")]),
];

const AGENTS: &[(&str, &[Switch])] = &[
    ("Defaults", &[("mcp_on_demand", "Your tool servers on demand"), ("agent_messages", "Agents of a project can message each other")]),
    ("Conversation", &[("show_thinking", "Show thinking"), ("suggest_prompts", "Suggest your next message"), ("compact_alert", "Remind me to compact")]),
    ("Background", &[("rest_compact", "Compact before suspending"), ("continue_after_limit", "Continue when the usage limit resets")]),
];

/// Each add-on off until switched on here (setting them up: their own pages).
const ADDONS: &[(&str, &[Switch])] = &[("Add-ons", &[("notes_enabled", "Notes"), ("telegram_enabled", "Telegram"), ("remote_enabled", "Remote"), ("stt_enabled", "Speech to text")])];

const ADVANCED: &[(&str, &[Switch])] = &[
    ("Meaning search", &[("embed_code", "Search code by meaning"), ("embed_notes", "Search notes by meaning")]),
    ("Agent tools", &[("browser_devtools", "Use Chrome DevTools MCP"), ("strict_sandbox", "Strict sandbox")]),
    ("Troubleshooting", &[("debug_log", "Debug log")]),
];

/// What the Claude page shows: the allow rules (file, where, rule), and each kind's items.
struct ClaudePage {
    rules: Vec<(std::path::PathBuf, String, String)>,
    items: Vec<(Kind, Vec<Item>)>,
    /// Why making a new one failed (its kind, the reason).
    problem: Option<(Kind, String)>,
}

impl ClaudePage {
    fn read() -> ClaudePage {
        let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned());
        ClaudePage { rules: loom_core::plugin::allow_rules(&app_id), items: Kind::ALL.iter().map(|k| (*k, loom_core::plugin::items(*k))).collect(), problem: None }
    }
}

pub struct Settings {
    /// The Claude page's allow rules unfolded (folded at first: there can be many).
    rules_open: bool,
    /// The user's own themes, read once as the page opens (not on every frame).
    user_themes: Vec<crate::themes::UserTheme>,
    feed: Option<Feed>,
    /// The bridges' states (`bridges`: Telegram's link, Remote's node), and pairing's ticket.
    bridges: Option<Feed>,
    pairing: Option<Feed>,
    /// Telegram: the user's account ID, typed (Enter saves it).
    telegram_user: Entity<Input>,
    /// The ID last saved, as shown in that box.
    telegram_user_saved: String,
    /// Text settings typed in (Enter saves): each one's name, box, and value last saved.
    fields: Vec<(&'static str, Entity<Input>, String)>,
    /// Speech to text's test: what it said.
    stt_test: Option<String>,
    /// The Claude page, as read when it was opened (or after a change made on it).
    claude: Option<ClaudePage>,
    /// Its "New skill / agent / command" names (Enter makes one).
    new_names: Vec<(Kind, Entity<Input>)>,
    /// Each control's place in the Tab order, by its setting's name (`CONTROLS`).
    controls: Vec<(&'static str, FocusHandle)>,
    /// A dropdown's open menu, and whose.
    menu: loom_ui::menu::Open,
    menu_of: &'static str,
    /// The monospaced font families installed (fontconfig's), for the terminal font.
    fonts: Vec<String>,
    page: usize,
    /// The page's scroll, so a setting the palette jumps to is brought into view.
    page_scroll: gpui::ScrollHandle,
    /// Where each control the palette can jump to was drawn (window coordinates), and the one
    /// to bring into view once it is drawn.
    marks: Rc<RefCell<HashMap<&'static str, gpui::Bounds<gpui::Pixels>>>>,
    /// (its name, frames left to wait for it: a control a page hides is never drawn)
    reveal: Option<(&'static str, u8)>,
    /// The tab the arrows last moved to (the list's one tab stop); Enter or Space opens it.
    cursor: usize,
    /// Each page's name in the list on the left.
    tabs: Vec<FocusHandle>,
    focus_handle: FocusHandle,
    _follow: Task<()>,
}

impl EventEmitter<DismissEvent> for Settings {}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Settings {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let follow_feed = |resource: &str| {
            let wake = wake.clone();
            Feed::new(resource, move || {
                let _ = wake.try_send(());
            })
        };
        let (feed, bridges, pairing) = (follow_feed("settings"), follow_feed("bridges"), follow_feed("pairing"));
        let telegram_user = crate::field::kept("Your Telegram account", "Its user ID: linked with the code above, or typed here, then Enter", cx);
        cx.subscribe(&telegram_user, |_, _, e: &InputEvent, _| {
            let InputEvent::Submit(text) = e else { return };
            match text.trim().parse::<i64>() {
                Ok(id) if id > 0 => Settings::set("telegram_user", json!(id)),
                _ if text.trim().is_empty() => Settings::set("telegram_user", json!(0)),
                _ => conn::tell("A Telegram user ID is a number."),
            }
        })
        .detach();
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |s, cx| s.update(cx)).is_err() {
                    break;
                }
            }
        });
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        // Dropped without closing (another overlay took its place): what was typed kept too.
        cx.on_release(|s, cx| s.save_fields(cx)).detach();
        let field = |name: &'static str, label: &'static str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let input = crate::field::kept(label, placeholder, cx);
            cx.subscribe(&input, move |_, _, e: &InputEvent, _| {
                if let InputEvent::Submit(text) = e {
                    Settings::set(name, json!(text.trim()));
                }
            })
            .detach();
            // Saved on leaving it too, as gpui-kit's setting fields save as they change: a
            // value typed and tabbed away from isn't lost.
            let (left, handle) = (input.clone(), input.read(cx).focus_handle(cx));
            cx.on_blur(&handle, window, move |s, _, cx| {
                let text = left.read(cx).text().trim().to_owned();
                if s.values()[name].as_str().unwrap_or_default() != text {
                    Settings::set(name, json!(text));
                }
            })
            .detach();
            (name, input, String::new())
        };
        let fields = vec![
            field("stt_url", "Speech to text: address", "https://api.groq.com/openai/v1  ·  http://127.0.0.1:8000/v1", window, cx),
            field("stt_model", "Speech to text: model", "none", window, cx),
            field("stt_language", "Speech to text: language", "fa, en…", window, cx),
            field("remote_relay", "Remote: relay", "empty: n0's public relays", window, cx),
        ];
        let new_names = Kind::ALL
            .iter()
            .map(|kind| {
                let kind = *kind;
                let input = crate::field::new(format!("New {}: its name", kind.one()), "name, then Enter", cx);
                cx.subscribe(&input, move |s, _, e: &InputEvent, cx| {
                    if let InputEvent::Submit(name) = e {
                        s.create(kind, name.trim(), cx);
                    }
                })
                .detach();
                (kind, input)
            })
            .collect();
        let fonts = cx.background_spawn(async { std::process::Command::new("fc-list").args([":", "family", "spacing"]).output().map(|o| mono_families(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default() });
        cx.spawn(async move |this, cx| {
            let fonts = fonts.await;
            this.update(cx, |s, cx| {
                s.fonts = fonts;
                cx.notify();
            })
            .ok();
        })
        .detach();
        let controls = CONTROLS.iter().map(|name| (*name, cx.focus_handle().tab_stop(true))).collect();
        Settings { rules_open: false, user_themes: crate::themes::user_themes(), feed, bridges, pairing, claude: None, new_names, telegram_user, telegram_user_saved: String::new(), fields, stt_test: None, controls, menu: None, menu_of: "", fonts: Vec::new(), page: 0, cursor: 0, page_scroll: gpui::ScrollHandle::new(), marks: Rc::default(), reveal: None, tabs: PAGES.iter().map(|_| cx.focus_handle().tab_stop(true)).collect(), focus_handle, _follow: follow }
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        for feed in [&self.feed, &self.bridges, &self.pairing].into_iter().flatten() {
            feed.update();
        }
        // The account as linked (by the code, or elsewhere), unless the user is typing another.
        let user = self.values()["telegram_user"].as_i64().unwrap_or(0);
        let saved = if user == 0 { String::new() } else { user.to_string() };
        if saved != self.telegram_user_saved {
            if self.telegram_user.read(cx).text() == self.telegram_user_saved {
                self.telegram_user.update(cx, |t, cx| t.set_text(&saved.clone(), cx));
            }
            self.telegram_user_saved = saved;
        }
        let values = self.values();
        for (name, input, last) in &mut self.fields {
            let saved = values[*name].as_str().unwrap_or_default().to_owned();
            if saved != *last {
                if input.read(cx).text() == last.as_str() {
                    input.update(cx, |t, cx| t.set_text(&saved.clone(), cx));
                }
                *last = saved;
            }
        }
        // The theme follows the settings live.
        let s = self.values();
        let theme = crate::themes::theme(s["theme"].as_str().unwrap_or("nocturne"), crate::themes::is_dark(s["theme_mode"].as_str().unwrap_or(""), cx));
        if theme != Theme::of(cx) {
            cx.set_global(theme);
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// Every setting by name, as loomd last said.
    fn values(&self) -> Value {
        self.feed.as_ref().and_then(|f| f.items().first().cloned()).unwrap_or_default()
    }

    /// Every switch and the page it is on, for the palette: (page, setting, what it says).
    pub fn switches() -> Vec<(&'static str, &'static str, &'static str)> {
        [("General", GENERAL), ("Agents", AGENTS), ("Add-ons", ADDONS), ("Advanced", ADVANCED)]
            .into_iter()
            .flat_map(|(page, groups)| groups.iter().flat_map(move |(_, switches)| switches.iter().map(move |(name, label)| (page, *name, *label))))
            .collect()
    }

    /// The pages, by name (the palette opens one).
    pub fn pages() -> &'static [&'static str] {
        PAGES
    }

    /// The settings with a box or a control of their own, for the palette: (page, setting, what
    /// it is called). Opening one shows its page with the focus on it.
    pub fn fields() -> &'static [(&'static str, &'static str, &'static str)] {
        &[
            ("Appearance", "theme", "Theme"),
            ("Appearance", "theme_mode", "Dark or light"),
            ("Appearance", "text_scale", "Conversation text size"),
            ("Appearance", "terminal_font", "Terminal font"),
            ("Agents", "default_mode", "Permission mode for agents with none of their own"),
            ("Notes", "scribe_model", "Scribe's model"),
            ("Notes", "scribe_effort", "Scribe's effort"),
            ("Speech to text", "stt_url", "Speech to text: address"),
            ("Speech to text", "stt_model", "Speech to text: model"),
            ("Speech to text", "stt_language", "Speech to text: language"),
            ("Remote", "remote_relay", "Remote: relay"),
            ("Telegram", "telegram_user", "Telegram: your account"),
        ]
    }

    /// The page holding setting `name` shown, the focus on its box or control (or, for a
    /// switch, on the page).
    pub fn focus_setting(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal = Self::fields().iter().find(|(_, n, _)| *n == name).map(|(_, n, _)| (*n, 10));
        let page = Self::fields().iter().find(|(_, n, _)| *n == name).map(|(p, ..)| *p).or_else(|| Self::switches().into_iter().find(|(_, n, _)| *n == name).map(|(p, ..)| p));
        if let Some(page) = page {
            self.show_named(page, cx);
        }
        if name == "telegram_user" {
            self.telegram_user.read(cx).focus_handle(cx).focus(window, cx);
        } else if let Some((_, input, _)) = self.fields.iter().find(|(n, ..)| *n == name) {
            input.read(cx).focus_handle(cx).focus(window, cx);
        } else if let Some((_, handle)) = self.controls.iter().find(|(n, _)| *n == name) {
            handle.focus(window, cx);
        }
    }

    /// Shows the page called `name`.
    pub fn show_named(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(page) = PAGES.iter().position(|p| *p == name) {
            self.show_page(page, cx);
        }
    }

    /// Saves one setting (as its page's controls do).
    pub fn save(name: &str, value: Value) {
        Settings::set(name, value);
    }

    fn set(name: &str, value: Value) {
        conn::command("loom window", "set_settings", json!({ "changes": { name: value } }));
    }
}

/// A page as Obsidian's: sections, each a heading over a box of rows parted by hairlines.
/// `section` starts the next; `child` adds a row to the box open (a first one has no heading).
struct Sheet {
    done: Vec<gpui::AnyElement>,
    rows: Vec<gpui::AnyElement>,
    theme: Theme,
}

impl Sheet {
    fn new(theme: &Theme) -> Sheet {
        Sheet { done: Vec::new(), rows: Vec::new(), theme: *theme }
    }

    /// The box open, closed (none when it has no rows).
    fn close_box(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let line = self.theme.fg.opacity(0.07);
        // A page that starts with a box (no heading): the room a heading would leave.
        if self.done.is_empty() {
            self.done.push(div().h(px(16.)).into_any_element());
        }
        let rows = std::mem::take(&mut self.rows).into_iter().enumerate().map(|(i, row)| div().px(px(6.)).py(px(4.)).when(i > 0, |d| d.border_t_1().border_color(line)).child(row));
        self.done.push(div().flex().flex_col().rounded(px(10.)).bg(self.theme.fg.opacity(0.035)).border_1().border_color(line).px(px(8.)).py(px(4.)).children(rows).into_any_element());
    }

    /// A new section: `title` over a box of its own.
    fn section(mut self, title: impl Into<SharedString>) -> Sheet {
        self.close_box();
        let title = title.into();
        self.done.push(div().id(title.clone()).role(Role::Heading).aria_level(3).pl(px(4.)).pt(px(24.)).pb(px(8.)).font_weight(FontWeight::MEDIUM).child(title).into_any_element());
        self
    }

    /// A row in the open box.
    fn child(mut self, row: impl IntoElement) -> Sheet {
        self.rows.push(row.into_any_element());
        self
    }

    fn finish(mut self) -> Div {
        self.close_box();
        div().w_full().max_w(px(680.)).mx_auto().flex().flex_col().children(self.done)
    }
}

/// The scroll offset `y` of a list in `view` once `mark` (window coordinates) is in view: as
/// little moved as will do; a mark taller than the view shows from its top.
fn revealed(y: gpui::Pixels, view: gpui::Bounds<gpui::Pixels>, mark: gpui::Bounds<gpui::Pixels>) -> gpui::Pixels {
    if mark.top() < view.top() {
        y + (view.top() - mark.top())
    } else if mark.bottom() > view.bottom() {
        y - (mark.bottom() - view.bottom()).min(mark.top() - view.top())
    } else {
        y
    }
}

/// A heading over the settings' pages in their list.
fn nav_heading(title: &'static str, theme: &Theme) -> Div {
    div().px(px(8.)).pb(px(4.)).text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme.quiet).child(title)
}

/// A row with a switch for setting `name`.
fn switch_row(name: &'static str, label: &'static str, on: bool, theme: &Theme) -> impl IntoElement {
    let row = div()
        .id(name)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(40.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|d| d.bg(theme.fg.opacity(0.04)))
        .on_click(move |_, _, _| Settings::set(name, json!(!on)))
        .child(div().flex_1().child(label))
        .child(
            div()
                .w(px(34.))
                .h(px(18.))
                .flex_shrink_0()
                .rounded_full()
                .p(px(2.))
                .flex()
                .when(on, |d| d.justify_end())
                .bg(if on { theme.accent } else { theme.fg.opacity(0.16) })
                .child(div().size(px(14.)).rounded_full().bg(if on { theme.on_accent } else { theme.quiet })),
        );
    focus::ring(row, theme)
}

/// A row of the column: what it sets (and a line on it) on the left, its control on the right.
fn control_row(label: &'static str, note: &'static str, control: impl IntoElement, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(40.))
        .px(px(10.))
        .py(px(4.))
        .child(div().flex_1().min_w_0().flex().flex_col().child(label).when(!note.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(note))))
        .child(control)
}

/// A segmented control for setting `name`: (value, label) each, the current one chosen.
fn segmented(name: &'static str, label: &'static str, focus: &FocusHandle, options: &[(&'static str, &'static str)], current: &str) -> Segmented {
    let at = options.iter().position(|(v, _)| *v == current).unwrap_or(0);
    let values: Vec<&'static str> = options.iter().map(|(v, _)| *v).collect();
    Segmented::new(name, label, focus, options.iter().map(|(_, l)| SharedString::from(*l)).collect(), at, move |i, _, _| Settings::set(name, json!(values[i])))
}

/// The theme `id`'s colours, as a little window: the sidebar, a conversation and its box.
fn theme_preview(t: &Theme) -> Div {
    let line = |w: f32, c: gpui::Hsla| div().w(px(w)).h(px(4.)).rounded_full().bg(c);
    div()
        .w_full()
        .h(px(96.))
        .flex()
        .bg(t.window)
        .child(
            div()
                .w(px(44.))
                .h_full()
                .bg(t.sidebar)
                .p(px(6.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().px(px(3.)).py(px(3.)).rounded(px(3.)).bg(t.accent.opacity(0.24)).child(line(22., t.fg)))
                .child(div().px(px(3.)).child(line(26., t.quiet)))
                .child(div().px(px(3.)).child(line(18., t.quiet))),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .bg(t.pane)
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().flex().justify_end().child(div().px(px(6.)).py(px(4.)).rounded(px(4.)).bg(t.bubble).child(line(40., t.fg))))
                .child(line(80., t.fg.opacity(0.8)))
                .child(line(56., t.quiet))
                .child(div().flex_1())
                .child(div().h(px(14.)).rounded(px(4.)).border_1().border_color(t.line).flex().justify_end().p(px(2.)).child(div().w(px(16.)).h_full().rounded(px(2.)).bg(t.accent))),
        )
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_marked(window, cx);
        let theme = Theme::of(cx);
        let values = self.values();
        let on = |name: &str| values[name].as_bool().unwrap_or(false);
        // One column, as wide as reads well: the switches line up at its right edge.
        let mut body = Sheet::new(&theme);
        let switches = |body: Sheet, groups: &[(&'static str, &[Switch])]| {
            let mut body = body;
            for (title, rows) in groups {
                body = body.section(*title);
                for (name, label) in rows.iter() {
                    body = body.child(switch_row(name, label, on(name), &theme));
                }
            }
            body
        };
        match PAGES[self.page] {
            "General" => body = switches(body, GENERAL),
            "Appearance" => {
                let dark = crate::themes::is_dark(values["theme_mode"].as_str().unwrap_or(""), cx);
                // "system" is no palette of loom's: drawn as Nocturne until loom reads the desktop's colours.
                let mut themes: Vec<(String, String, Theme)> = vec![("system".to_owned(), "System".to_owned(), Theme::named("system", dark))];
                themes.extend(THEMES.iter().map(|(id, name, ..)| ((*id).to_owned(), (*name).to_owned(), Theme::named(id, dark))));
                // The user's own (<config>/loom/themes/*.toml).
                themes.extend(self.user_themes.iter().map(|t| (t.id.clone(), format!("{} (yours)", t.name), t.theme(dark))));
                let scale = values["text_scale"].as_f64().unwrap_or(1.0);
                // The stop nearest the size (Ctrl+= may have set one between them).
                let stop = (0..SCALES.len()).min_by(|a, b| (SCALES[*a] - scale).abs().total_cmp(&(SCALES[*b] - scale).abs())).unwrap_or(1);
                let font = values["terminal_font"].as_str().unwrap_or(loom_core::settings::TERMINAL_FONT).to_owned();
                let first = first_family(&font).to_owned();
                let mut families = self.fonts.clone();
                if !families.contains(&first) {
                    families.insert(0, first.clone());
                }
                let fonts: Vec<Choice> = families.into_iter().map(|f| (with_family(&font, &f), f, "")).collect();
                body = body
                    .section("Colours")
                    .child(div().px(px(10.)).pt(px(8.)).pb(px(10.)).child("Theme"))
                    .child(self.mark("theme", self.theme_grid(themes, values["theme"].as_str().unwrap_or("nocturne"), &theme, window)))
                    .child(control_row("Dark or light", "", self.mark("theme_mode", segmented("theme_mode", "Dark or light", self.control("theme_mode"), &[("dark", "Dark"), ("light", "Light"), ("", "System")], values["theme_mode"].as_str().unwrap_or(""))), &theme))
                    .section("Text")
                    .child(control_row(
                        "Conversation text size",
                        "Ctrl+= and Ctrl+- change it too.",
                        self.mark("text_scale", Slider::new("text_scale", "Conversation text size", self.control("text_scale"), SCALES.len(), stop, |i, _, _| Settings::set("text_scale", json!(SCALES[i]))).value(scale, format!("{:.0}%", scale * 100.)).range(SCALES[0], SCALES[SCALES.len() - 1])),
                        &theme,
                    ))
                    .child(control_row("Terminal font", "The scratch terminal and the tray's terminals.", self.dropdown("terminal_font", "Terminal font", fonts, &font, Some(first), &theme, cx), &theme));
            }
            "Agents" => {
                let modes: Vec<Choice> = MODES.iter().map(|(v, l, d)| ((*v).to_owned(), (*l).to_owned(), *d)).collect();
                let mode = values["default_mode"].as_str().unwrap_or("").to_owned();
                // The mode joins the first group (Defaults) rather than a heading of its own.
                body = body.section(AGENTS[0].0).child(control_row("Permission mode", "What agents may do before asking you, unless you picked a mode for one.", self.dropdown("default_mode", "Permission mode", modes, &mode, None, &theme, cx), &theme));
                for (name, label) in AGENTS[0].1 {
                    body = body.child(switch_row(name, label, on(name), &theme));
                }
                body = switches(body, &AGENTS[1..]);
            }
            "Add-ons" => body = switches(body, ADDONS),
            "Notes" => {
                let vault = values["notes_vault"].as_str().unwrap_or_default().to_owned();
                body = body
                    .section("Vault")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .py(px(6.))
                            .child(div().flex_1().truncate().text_color(if vault.is_empty() { theme.quiet } else { theme.fg }).child(if vault.is_empty() { "None chosen".to_owned() } else { vault }))
                            .child(small("choose-vault", "Choose…", &theme, |_, cx| choose_vault(cx)).aria_label("Choose the vault's folder")),
                    )
                    .section("Scribe")
                    .child(control_row("Model", "", self.mark("scribe_model", segmented("scribe_model", "Model", self.control("scribe_model"), &[("haiku", "Haiku"), ("sonnet", "Sonnet"), ("opus", "Opus")], values["scribe_model"].as_str().unwrap_or("haiku"))), &theme))
                    .child({
                        // Calls a day, 20 to 2,000, in steps of 20.
                        let calls = values["notes_daily_calls"].as_u64().unwrap_or(300);
                        let set = move |by: i64| move |_: &mut Window, _: &mut App| Settings::set("notes_daily_calls", json!((calls as i64 + by).clamp(20, 2000)));
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(6.))
                            .child(div().flex_1().child("Daily limit"))
                            .child(small("calls-less", "−", &theme, set(-20)).aria_label("20 calls a day fewer"))
                            .child(div().id("calls").role(Role::Status).aria_label(format!("{calls} calls a day")).child(format!("{calls} calls a day")))
                            .child(small("calls-more", "+", &theme, set(20)).aria_label("20 calls a day more"))
                    })
                    .child({
                        let efforts: Vec<Choice> = [("", "Default"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("max", "Max")].map(|(v, n)| (v.to_owned(), n.to_owned(), "")).to_vec();
                        let effort = values["scribe_effort"].as_str().unwrap_or("").to_owned();
                        control_row("Effort", "", self.dropdown("scribe_effort", "Effort", efforts, &effort, None, &theme, cx), &theme)
                    });
            }
            "Advanced" => {
                body = switches(body, ADVANCED);
                if on("debug_log") {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .py(px(6.))
                            .child(div().flex_1().text_size(px(12.)).text_color(theme.quiet).child("What loom does, in detail, and its memory use every few minutes. Holds parts of conversations; stays on this computer."))
                            .child(small("open-log", "Open folder", &theme, |_, cx| {
                                if let Some(folder) = loom_core::log::path().parent() {
                                    cx.open_with_system(folder);
                                }
                            })),
                    );
                }
            }
            "Speech to text" => body = self.speech(body.child(switch_row("stt_enabled", "Use speech to text", on("stt_enabled"), &theme)), &values, &theme, cx),
            "Claude" => body = self.claude_page(body, &theme, cx),
            "Remote" => body = self.remote(body.child(switch_row("remote_enabled", "Reach your agents from your other devices", on("remote_enabled"), &theme)), &values, &theme),
            "Telegram" => body = self.telegram(body.child(switch_row("telegram_enabled", "Reach your agents from Telegram", on("telegram_enabled"), &theme)), &values, &theme),
            page => body = body.child(div().p(px(10.)).text_color(theme.quiet).child(format!("{page} has no settings to show here yet."))),
        }
        let viewport = window.viewport_size();
        // Left the list: Tab enters it again at the open page's tab.
        if !self.tabs.iter().any(|t| t.is_focused(window)) {
            self.cursor = self.page;
        }
        let (page, cursor) = (self.page, self.cursor);
        // As gpui-base's tabs: the list is one tab stop, the tab last moved to (Tab enters on
        // it and leaves with the next Tab); ↑/↓ go round, Home/End to the ends, and Enter or
        // Space opens the page (manual activation: GPUI clicks a focused tab on their release).
        for (i, handle) in self.tabs.iter_mut().enumerate() {
            if handle.tab_stop != (i == cursor) {
                *handle = handle.clone().tab_stop(i == cursor);
            }
        }
        let tab = |i: usize, name: &'static str| {
            let selected = i == page;
            let row = div()
                .id(("page", i))
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(selected)
                .track_focus(&self.tabs[i])
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_color(if selected { theme.fg } else { theme.quiet })
                .when(selected, |d| d.bg(theme.selected()).font_weight(FontWeight::MEDIUM))
                .when(!selected, |d| d.hover(|d| d.bg(theme.fg.opacity(0.06)).text_color(theme.fg)))
                .on_click(cx.listener(move |s, _, _, cx| s.show_page(i, cx)))
                .child(crate::icons::icon(PAGE_ICONS[i], if selected { theme.fg } else { theme.quiet }, 16.))
                .child(name);
            focus::ring(row, &theme)
        };
        let close = focus::ring(
            div()
                .id("settings-close")
                .role(Role::Button)
                .aria_label("Close settings (Esc)")
                .tab_index(0)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|d| d.bg(theme.fg.opacity(0.08)))
                .on_click(cx.listener(|s, _, _, cx| s.close(cx)))
                .child(crate::icons::icon(crate::icons::CLOSE, theme.quiet, 16.)),
            &theme,
        );
        // The key that closes it, as a keycap beside the cross: loom is run from the keyboard.
        let esc = div().px(px(6.)).rounded(px(4.)).border_1().border_color(theme.fg.opacity(0.12)).font_family(loom_ui::fonts::MONO).text_size(px(11.)).text_color(theme.quiet).child("Esc");
        // The window's overlay holds this: fill it, dim the window a little more, and centre
        // the sheet in what is left.
        div().absolute().inset_0().flex().items_center().justify_center().bg(gpui::hsla(0., 0., 0., 0.25)).child(
            div()
                .id("settings")
                .role(Role::Dialog)
                .aria_label("Settings")
                .key_context("Settings")
                .track_focus(&self.focus_handle)
                .on_action(cx.listener(|s, _: &Close, _, cx| s.close(cx)))
                // A modal: Tab stays inside it.
                .on_action(cx.listener(|s, _: &focus::Next, window, cx| focus::next_within(&s.focus_handle, window, cx)))
                .on_action(cx.listener(|s, _: &focus::Previous, window, cx| focus::previous_within(&s.focus_handle, window, cx)))
                .w((viewport.width - px(64.)).min(px(960.)))
                .h((viewport.height - px(64.)).min(px(720.)))
                .flex()
                .rounded(px(12.))
                .bg(theme.pane)
                .border_1()
                .border_color(theme.fg.opacity(0.12))
                .shadow_lg()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(208.))
                        .flex_shrink_0()
                        .h_full()
                        // The sheet's clip is square: the list keeps its rounded corners itself.
                        .rounded_l(px(11.))
                        .bg(theme.sidebar)
                        .px(px(12.))
                        .pt(px(20.))
                        .flex()
                        .flex_col()
                        .child(div().id("settings-title").role(Role::Heading).aria_level(1).px(px(10.)).pb(px(16.)).text_size(px(17.)).font_weight(FontWeight::MEDIUM).child("Settings"))
                        .child(
                            div()
                                .id("settings-pages")
                                .role(Role::TabList)
                                .aria_label("Pages")
                                .key_context("SettingsPages")
                                .on_action(cx.listener(|s, _: &PreviousPage, window, cx| s.step_page(-1, window, cx)))
                                .on_action(cx.listener(|s, _: &NextPage, window, cx| s.step_page(1, window, cx)))
                                .on_action(cx.listener(|s, _: &FirstPage, window, cx| s.go_page(0, window, cx)))
                                .on_action(cx.listener(|s, _: &LastPage, window, cx| s.go_page(PAGES.len() - 1, window, cx)))
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .pb(px(12.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                // As Obsidian's: loom's own options, then the add-ons' pages under their heading.
                                .child(nav_heading("Options", &theme))
                                .children(PAGES[..ADDON_PAGES].iter().enumerate().map(|(i, name)| tab(i, name)))
                                .child(nav_heading("Add-ons", &theme).pt(px(18.)))
                                .children(PAGES[ADDON_PAGES..].iter().enumerate().map(|(i, name)| tab(ADDON_PAGES + i, name))),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .pl(px(32.))
                                .pr(px(12.))
                                .pt(px(12.))
                                .child(div().id("settings-page-title").flex_1().min_w_0().pt(px(8.)).role(Role::Heading).aria_level(2).text_size(px(17.)).font_weight(FontWeight::MEDIUM).child(PAGES[page]))
                                .child(esc)
                                .child(close),
                        )
                        // One scroll place, set back to the top when another page is shown (show_page).
                        .child(div().id(("settings-page", page)).flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.page_scroll).px(px(32.)).pb(px(32.)).child(body.finish())),
                )
                .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone()))),
        )
    }
}

/// The first family of a Pango font list ("JetBrains Mono, Vazirmatn 10": JetBrains Mono).
fn first_family(font: &str) -> &str {
    let families = font.rsplit_once(' ').filter(|(_, size)| size.parse::<f32>().is_ok()).map_or(font, |(f, _)| f);
    families.split(',').next().unwrap_or_default().trim()
}

/// `font` with `family` first: its fallbacks and size kept.
fn with_family(font: &str, family: &str) -> String {
    let (families, size) = font.rsplit_once(' ').filter(|(_, size)| size.parse::<f32>().is_ok()).map_or((font, None), |(f, s)| (f, Some(s)));
    let rest = families.split_once(',').map(|(_, rest)| format!(",{rest}")).unwrap_or_default();
    match size {
        Some(size) => format!("{family}{rest} {size}"),
        None => format!("{family}{rest}"),
    }
}

/// The monospaced families in `fc-list : family spacing`'s lines (mono and dual width), each
/// by its first name, emoji and symbol fonts left out.
fn mono_families(listed: &str) -> Vec<String> {
    let mut families: Vec<String> = listed
        .lines()
        .filter_map(|line| line.split_once(":spacing="))
        .filter(|(_, spacing)| matches!(spacing.trim(), "90" | "100"))
        // fc-list escapes - , : and \ in names ("Vazir Code FD\-WOL"): the backslashes go.
        .filter_map(|(names, _)| names.split(',').next().map(|n| unescape(n.trim())))
        .filter(|name| !name.is_empty() && !name.contains("Emoji") && !name.contains("Symbol"))
        .collect();
    families.sort_by_key(|f| f.to_lowercase());
    families.dedup();
    families
}

/// A name as fontconfig wrote it, its escaping backslashes taken out.
fn unescape(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

fn str_of_in(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_owned()
}

/// `text` as a QR code `side` pixels wide, dark on light whatever the theme (scanners want
/// that), with two modules of quiet zone.
fn qr_code(text: &str, side: f32) -> impl IntoElement {
    let code = qrcode::QrCode::new(text.as_bytes()).ok();
    let label = if code.is_some() { "The pairing code, to scan" } else { "The pairing code couldn't be drawn: copy the ticket" };
    div().id("qr").role(Role::Image).aria_label(label).size(px(side)).flex_shrink_0().child(
        gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| {
            let Some(code) = &code else { return };
            let modules = code.width();
            let cell = (f32::from(bounds.size.width.min(bounds.size.height)) / (modules + 4) as f32).floor().max(1.0);
            let whole = cell * (modules + 4) as f32;
            let origin = bounds.origin;
            window.paint_quad(gpui::fill(gpui::Bounds::new(origin, gpui::size(px(whole), px(whole))), gpui::white()));
            for (i, color) in code.to_colors().iter().enumerate() {
                if *color == qrcode::Color::Dark {
                    let (x, y) = ((i % modules + 2) as f32 * cell, (i / modules + 2) as f32 * cell);
                    window.paint_quad(gpui::fill(gpui::Bounds::new(gpui::point(origin.x + px(x), origin.y + px(y)), gpui::size(px(cell), px(cell))), gpui::black()));
                }
            }
        })
        .size_full(),
    )
}

/// A bot token as @BotFather gives it: digits, a colon, then letters, digits, `_` and `-`.
fn looks_like_token(text: &str) -> bool {
    text.split_once(':').is_some_and(|(id, secret)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && secret.len() >= 20 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

impl Settings {
    /// Control `name`'s focus handle (one of `CONTROLS`).
    fn control(&self, name: &str) -> &FocusHandle {
        self.controls.iter().find(|(n, _)| *n == name).map(|(_, focus)| focus).expect("a control named in CONTROLS")
    }

    /// The themes as cards, three a row, each drawn in its own colours: a radio group, the
    /// arrows moving between the cards.
    fn theme_grid(&self, themes: Vec<(String, String, Theme)>, current: &str, theme: &Theme, window: &Window) -> impl IntoElement {
        let focus = self.control("theme");
        let ring = loom_ui::choice::ring_shows(focus, window);
        let at = themes.iter().position(|(id, ..)| id == current).unwrap_or(0);
        let count = themes.len();
        let ids: Vec<String> = themes.iter().map(|(id, ..)| id.clone()).collect();
        let pick: loom_ui::choice::OnPick = std::rc::Rc::new(move |i, _, _| Settings::set("theme", json!(ids[i])));
        let grid = div().id("theme").role(Role::RadioGroup).aria_label("Theme").track_focus(focus);
        loom_ui::choice::keys(grid, at, count, COLUMNS as isize, &pick).px(px(8.)).flex().flex_wrap().gap(px(10.)).children(themes.into_iter().enumerate().map(|(i, (_, name, colours))| {
            let chosen = i == at;
            let (pick, focus) = (pick.clone(), focus.clone());
            div()
                .id(i)
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_toggled(if chosen { gpui::Toggled::True } else { gpui::Toggled::False })
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .when(chosen, |d| d.aria_active_descendant())
                .w(px(172.))
                .p(px(2.))
                .rounded(px(12.))
                // The keyboard's ring, outside the chosen card's own.
                .border_2()
                .border_color(if chosen && ring { theme.accent.opacity(0.7) } else { gpui::transparent_black() })
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    focus.focus(window, cx);
                    pick(i, window, cx);
                })
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme_preview(&colours).rounded(px(8.)).overflow_hidden().border_2().border_color(if chosen { theme.accent } else { theme.fg.opacity(0.1) }))
                .child(div().px(px(2.)).pb(px(2.)).text_size(px(13.)).truncate().text_color(if chosen { theme.fg } else { theme.quiet }).when(chosen, |d| d.font_weight(FontWeight::MEDIUM)).child(name))
        }))
    }

    /// A dropdown for setting `name`: the choice made (or `shown`), on a button opening the
    /// menu of `choices` under it.
    #[allow(clippy::too_many_arguments)]
    fn dropdown(&self, name: &'static str, label: &'static str, choices: Vec<Choice>, current: &str, shown: Option<String>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = shown.or_else(|| choices.iter().find(|c| c.0 == current).map(|c| c.1.clone())).unwrap_or_else(|| current.to_owned());
        let open = self.menu.is_some() && self.menu_of == name;
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let placed = bounds.clone();
        let current = current.to_owned();
        let button = div()
            .id(name)
            .role(Role::Button)
            .aria_label(format!("{label}: {shown}"))
            .aria_expanded(open)
            .track_focus(self.control(name))
            .relative()
            .flex_shrink_0()
            .w(px(240.))
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .bg(theme.fg.opacity(0.06))
            .cursor_pointer()
            .hover(|d| d.bg(theme.fg.opacity(0.1)))
            .on_click(cx.listener(move |s, _, window, cx| {
                s.open_menu(name, label, &choices, &current, bounds.get(), window, cx);
            }))
            .child(div().flex_1().min_w_0().truncate().child(shown))
            .child(crate::icons::icon(crate::icons::CHEVRON_DOWN, theme.quiet, 16.))
            // Where it is drawn, for its menu to open under it.
            .child(gpui::canvas(move |b, _, _| placed.set(b), |_, _, _, _| {}).absolute().inset_0());
        self.mark(name, focus::ring(button, theme))
    }

    #[allow(clippy::too_many_arguments)]
    fn open_menu(&mut self, name: &'static str, label: &'static str, choices: &[Choice], current: &str, at: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let menu = cx.new(|cx| {
            choices.iter().fold(Menu::new(label, window, cx).min_width(px(240.)), |menu, (value, text, detail)| {
                let (saved, chosen) = (value.clone(), value == current);
                let menu = menu.item(text.clone(), move |_, _| Settings::set(name, json!(saved))).chosen(chosen);
                if detail.is_empty() { menu } else { menu.detail(*detail) }
            })
        });
        self.menu_of = name;
        loom_ui::menu::show(self, |s| &mut s.menu, menu, at, window, cx, move |s, window, cx| s.control(name).focus(window, cx));
    }

    /// Closes the settings, a text field's unsaved value saved first (closing doesn't blur it).
    fn close(&mut self, cx: &mut Context<Self>) {
        self.save_fields(cx);
        cx.emit(DismissEvent);
    }

    /// Each text field whose text differs from what is saved, saved.
    fn save_fields(&self, cx: &App) {
        let values = self.values();
        for (name, input, _) in &self.fields {
            let text = input.read(cx).text().trim().to_owned();
            if values[*name].as_str().unwrap_or_default() != text {
                Settings::set(name, json!(text));
            }
        }
    }

    /// ↑/↓ in the list of pages: the tab before or after focused (its page opens on Enter).
    fn step_page(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = (self.cursor as isize + by).rem_euclid(PAGES.len() as isize) as usize;
        self.go_page(tab, window, cx);
    }

    /// Moves to tab `tab` without opening its page (Enter or Space opens it).
    fn go_page(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = tab;
        self.tabs[tab].focus(window, cx);
        cx.notify();
    }

    fn show_page(&mut self, page: usize, cx: &mut Context<Self>) {
        if page != self.page {
            // Another page starts at its top; the last page's marks are stale.
            self.page_scroll.set_offset(gpui::Point::default());
            self.marks.borrow_mut().clear();
        }
        self.page = page;
        self.cursor = page;
        // Read when shown: the folder may have changed since (an editor, another window).
        if PAGES[page] == "Claude" {
            self.claude = Some(ClaudePage::read());
        }
        cx.notify();
    }

    /// A new skill, agent or command named `name`, its file opened to write it.
    fn create(&mut self, kind: Kind, name: &str, cx: &mut Context<Self>) {
        match loom_core::plugin::create(kind, name) {
            Ok(file) => {
                loom_core::plugin::changed();
                cx.open_with_system(&file);
                self.claude = Some(ClaudePage::read());
                if let Some((_, input)) = self.new_names.iter().find(|(k, _)| *k == kind) {
                    input.update(cx, |t, cx| t.set_text("", cx));
                }
            }
            Err(why) => {
                if let Some(page) = &mut self.claude {
                    page.problem = Some((kind, why));
                }
            }
        }
        cx.notify();
    }

    /// loom's Claude folder: its skills, agents and commands (on and off, edited, put back,
    /// made), its hooks, and the allow rules kept in its settings. Files open in the
    /// system's editor (the GPUI window has none yet).
    fn claude_page(&self, body: Sheet, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let Some(page) = &self.claude else { return body };
        let this = cx.entity().downgrade();
        let reread = move |cx: &mut App| {
            this.update(cx, |s, cx| {
                s.claude = Some(ClaudePage::read());
                cx.notify();
            })
            .ok();
        };
        let note = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let row = |id: gpui::ElementId, title: String, detail: String| div().id(id).flex().items_center().gap(px(10.)).px(px(10.)).py(px(6.)).child(div().flex_1().min_w_0().flex().flex_col().child(title).when(!detail.is_empty(), |d| d.child(note(detail))));
        let folder = loom_core::plugin::dir();
        let mut body = body
            .section("Folder")
            .child(row("claude-folder".into(), folder.display().to_string(), "Skills, agents, commands and hooks only loom's agents use; claude in a terminal doesn't load them.".into()).child(small("open-claude-folder", "Open folder", theme, move |_, cx| cx.open_with_system(&folder))))
            .child(row("claude-hooks".into(), "Hooks".into(), "Commands run on Claude Code's events (a tool used, a turn ended).".into()).child(small("edit-hooks", "Edit", theme, |_, cx| cx.open_with_system(&loom_core::plugin::hooks_file()))))
            .child(div().px(px(10.)).child(note("Changes reach agents started or woken from now on.".into())));
        for (kind, items) in &page.items {
            body = body.section(kind.title());
            for item in items {
                let key = format!("{}-{}", kind.one(), item.name);
                let mut line = row(SharedString::from(format!("item-{key}")).into(), item.name.clone(), loom_core::plugin::short(&item.description));
                if item.shipped {
                    let (name, reread) = (item.name.clone(), reread.clone());
                    line = line.child(small(SharedString::from(format!("restore-{key}")), "Restore", theme, move |_, cx| match loom_core::plugin::restore(&name) {
                        Ok(()) => {
                            loom_core::plugin::changed();
                            reread(cx);
                        }
                        Err(why) => conn::tell_error(&format!("Not put back: {why}")),
                    }).aria_label(format!("Restore {}: loom's own version", item.name)));
                }
                if item.enabled {
                    let file = item.file.clone();
                    line = line.child(small(SharedString::from(format!("edit-{key}")), "Edit", theme, move |_, cx| cx.open_with_system(&file)).aria_label(format!("Edit {}", item.name)));
                }
                let (switched, reread) = (item.clone(), reread.clone());
                line = line.child(
                    small(SharedString::from(format!("switch-{key}")), if item.enabled { "On" } else { "Off" }, theme, move |_, cx| match loom_core::plugin::set_enabled(&switched, !switched.enabled) {
                        Ok(()) => {
                            loom_core::plugin::changed();
                            reread(cx);
                        }
                        Err(why) => conn::tell_error(&format!("Not switched: {why}")),
                    })
                    .aria_label(format!("{}: {}", item.name, if item.enabled { "on, press to switch off" } else { "off, press to switch on" }))
                    .when(item.enabled, |d| d.text_color(theme.ok)),
                );
                body = body.child(line);
            }
            if let Some((_, input)) = self.new_names.iter().find(|(k, _)| k == kind) {
                let problem = page.problem.as_ref().filter(|(k, _)| k == kind).map(|(_, why)| why.clone());
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(10.))
                        .py(px(6.))
                        .child(format!("New {}", kind.one()))
                        .child(note("Its name, then Enter: its file opens to write it.".into()))
                        .child(input.clone())
                        .children(problem.map(|why| div().text_size(px(12.)).text_color(theme.err).child(why))),
                );
            }
        }
        // Last, folded: the allow rules can run to dozens.
        body = body.section("Allowed without asking");
        let count = page.rules.len();
        if count == 0 {
            return body.child(div().px(px(10.)).child(note("No rules. “Allow for this session” on a question adds none: it ends with the agent.".into())));
        }
        let open = self.rules_open;
        let what = format!("{count} {} Claude may use without asking", if count == 1 { "command or tool" } else { "commands and tools" });
        body = body.child(
            row("rules-fold".into(), what, "Each one: where it's allowed, and Remove to be asked again.".into())
                .child(small("rules-toggle", if open { "Hide" } else { "Show" }, theme, {
                    let this = cx.entity().downgrade();
                    move |_, cx| {
                        this.update(cx, |s, cx| {
                            s.rules_open = !s.rules_open;
                            cx.notify();
                        })
                        .ok();
                    }
                })
                .aria_expanded(open)
                .aria_label(if open { "Hide the rules" } else { "Show the rules" })),
        );
        if !open {
            return body;
        }
        for (i, (file, place, rule)) in page.rules.iter().enumerate() {
            let (file, gone, reread) = (file.clone(), rule.clone(), reread.clone());
            body = body.child(row(("rule", i).into(), rule.clone(), place.clone()).child(
                small(("remove-rule", i), "Remove", theme, move |_, cx| match loom_core::plugin::remove_allow_rule(&file, &gone) {
                    Ok(()) => reread(cx),
                    Err(why) => conn::tell_error(&format!("The rule stays: {why}")),
                })
                .aria_label(format!("Remove the rule {rule}: Claude asks again")),
            ));
        }
        body
    }

    /// The box of the text setting `name`.
    fn field(&self, name: &'static str) -> Div {
        let input = self.fields.iter().find(|(n, ..)| *n == name).map(|(_, input, _)| input.clone()).expect("a field made in Settings::new");
        self.mark(name, input)
    }

    /// `el`, the control of setting `name`, its place recorded as it is drawn (for the palette's
    /// jump to it).
    fn mark(&self, name: &'static str, el: impl IntoElement) -> Div {
        let marks = self.marks.clone();
        div().relative().child(el).child(gpui::canvas(move |b, _, _| { marks.borrow_mut().insert(name, b); }, |_, _, _, _| {}).absolute().inset_0())
    }

    /// The control the palette jumped to, scrolled into view once drawn (tried each frame
    /// until then: a page just shown has no marks yet).
    fn reveal_marked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, left)) = self.reveal else { return };
        let (view, mark) = (self.page_scroll.bounds(), self.marks.borrow().get(name).copied());
        // Marks are the last frame's: this frame's drawing makes them again (a control hidden
        // since is not found).
        self.marks.borrow_mut().clear();
        let Some(mark) = mark.filter(|_| view.size.height > px(0.)) else {
            self.reveal = left.checked_sub(1).map(|left| (name, left));
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        };
        let offset = self.page_scroll.offset();
        self.page_scroll.set_offset(gpui::point(offset.x, revealed(offset.y, view, mark)));
        self.reveal = None;
        cx.notify();
    }

    /// Speech to text: the user's own service (Groq, OpenAI…) or a Whisper server of their
    /// own; its key pasted, never drawn; a test that sends a second of silence.
    fn speech(&self, body: Sheet, values: &Value, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let stacked = || div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(10.));
        let note = |text: &'static str| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let key_set = values["stt_key_set"].as_bool().unwrap_or(false);
        body.child(div().px(px(10.)).pb(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("The microphone in the message box, and voice messages sent to the Telegram bot. What you type is saved on Enter or on leaving the field."))
            .child(stacked().child("Address").child(note("An OpenAI-style transcription API: Groq, OpenAI, or a Whisper server of your own (speaches, LocalAI, whisper.cpp).")).child(self.field("stt_url")))
            .child(
                stacked().child("API key").child(note("Empty for a local server. Copy it from the service, then paste it here.")).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_size(px(12.)).text_color(if key_set { theme.ok } else { theme.quiet }).child(if key_set { "Set" } else { "Not set" }))
                        .child(small("paste-stt-key", "Paste from clipboard", theme, |_, cx| {
                            let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                            let key = text.trim();
                            // An API key is one word; anything else is not saved (and never echoed).
                            if !key.is_empty() && key.len() <= 512 && !key.contains(char::is_whitespace) {
                                Settings::set("stt_key", json!(key));
                                // Secrets aren't in loomd's feed: this window's copy (the test reads it) taken too.
                                loom_core::settings::adopt(loom_core::settings::Settings { stt_key: key.to_owned(), ..loom_core::settings::get() });
                            } else {
                                conn::tell("The clipboard holds no API key (one word, no spaces).");
                            }
                        }))
                        .when(key_set, |d| d.child(small("clear-stt-key", "Clear", theme, |_, _| {
                            Settings::set("stt_key", json!(""));
                            loom_core::settings::adopt(loom_core::settings::Settings { stt_key: String::new(), ..loom_core::settings::get() });
                        }))),
                ),
            )
            .child(stacked().child("Model").child(note("As the service names it (Groq: whisper-large-v3-turbo; OpenAI: whisper-1). A local server may need none.")).child(self.field("stt_model")))
            .child(stacked().child("Language").child(note("Empty: found from the speech. Or a code: fa, en, it…")).child(self.field("stt_language")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child("Test the service")
                            .child(note("Sends a second of silence to the address."))
                            .children(self.stt_test.clone().map(|said| div().id("stt-test").role(Role::Status).aria_label(said.clone()).text_size(px(12.)).child(said))),
                    )
                    .child(small("stt-test-button", "Test", theme, {
                        let this = cx.entity().downgrade();
                        move |_, cx| {
                            this.update(cx, |s, cx| s.test_speech(cx)).ok();
                        }
                    })),
            )
            .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("What you record goes to the address above, and nowhere else."))
    }

    /// The fields as typed saved first (Enter may not have been pressed), then a second of
    /// silence sent; what came back said beside the button.
    fn test_speech(&mut self, cx: &mut Context<Self>) {
        let changes: serde_json::Map<String, Value> = self.fields.iter().filter(|(name, ..)| name.starts_with("stt_")).map(|(name, input, _)| ((*name).to_owned(), json!(input.read(cx).text().trim()))).collect();
        self.stt_test = Some("Sending a second of silence…".into());
        cx.notify();
        let typed = |name: &str| changes[name].as_str().unwrap_or_default().to_owned();
        // This window's copy too (the test reads it), before loomd's feed says so.
        loom_core::settings::adopt(loom_core::settings::Settings { stt_url: typed("stt_url"), stt_model: typed("stt_model"), stt_language: typed("stt_language"), ..loom_core::settings::get() });
        let (done, answer) = async_channel::bounded::<String>(1);
        conn::command_then("loom window", "set_settings", json!({ "changes": changes }), move |_| {
            loom_core::stt::transcribe(loom_core::stt::silence(), "test.wav", "audio/wav", None, move |result| {
                let _ = done.try_send(match result {
                    Ok(_) => "It works.".to_owned(),
                    Err(why) => format!("It doesn't: {why}"),
                });
            });
        });
        cx.spawn(async move |this, cx| {
            if let Ok(said) = answer.recv().await {
                this.update(cx, |s, cx| {
                    s.stt_test = Some(said);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The remote bridge: your agents on your other devices, over iroh. Pairing shows a QR
    /// code (this computer's address and a one-time code); a device that uses it is added only
    /// when the user says yes here.
    fn remote(&self, body: Sheet, values: &Value, theme: &Theme) -> Sheet {
        let mut state = self.bridges.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "remote").cloned()).unwrap_or_else(|| json!({ "state": "off" }));
        if let Some(pairing) = self.pairing.as_ref().and_then(|f| f.items().iter().find(|p| p["id"] == "remote").cloned()) {
            state["ticket"] = pairing["ticket"].clone();
        }
        let str_of = |key: &str| state[key].as_str().unwrap_or("").to_owned();
        let up = state["state"] == "online";
        let (dot, heading, words) = match state["state"].as_str().unwrap_or("off") {
            "off" => (theme.quiet, "Off".to_owned(), "Switch it on to reach your agents from your other devices.".to_owned()),
            "connecting" => (theme.wait, "Starting…".to_owned(), String::new()),
            "online" => {
                let relay = state["relay"].as_str().map_or_else(|| "no relay yet".to_owned(), |r| format!("through {r}"));
                let mut words = format!("This computer is {}…, {relay}.", str_of("node").chars().take(10).collect::<String>());
                if let Some(problem) = state["problem"].as_str() {
                    words.push(' ');
                    words.push_str(problem);
                }
                (theme.ok, "Online".to_owned(), words)
            }
            _ => (theme.err, "Can't start".to_owned(), str_of("why")),
        };
        let note = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let mut card = div()
            .id("remote-state")
            .role(Role::Status)
            .aria_label(format!("{heading}. {words}"))
            // A row of the box its switch is in.
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(10.)).rounded_full().flex_shrink_0().bg(dot))
                    .child(div().flex().flex_col().child(div().font_weight(gpui::FontWeight::BOLD).child(heading)).when(!words.is_empty(), |d| d.child(note(words)))),
            );
        let ticket = str_of("ticket");
        if up && !ticket.is_empty() {
            let copied = ticket.clone();
            card = card.child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(qr_code(&ticket, 220.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(div().text_size(px(13.)).child("Scan this with the loom app, or paste the ticket into: loom-remote pair <ticket>. You confirm the device here before it is added."))
                            .child(div().font_family(loom_ui::fonts::MONO).text_size(px(12.)).text_color(theme.quiet).truncate().child(ticket))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(small("copy-ticket", "Copy ticket", theme, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))))
                                    .child(small("cancel-pairing", "Cancel", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": false })))),
                            ),
                    ),
            );
        }
        if up && state["candidate"].is_object() {
            let (id, name) = (str_of_in(&state["candidate"], "id"), str_of_in(&state["candidate"], "name"));
            let short: String = id.chars().take(10).collect();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(div().flex_1().child(format!("“{name}” ({short}…) used the code. Pair it if it is yours.")))
                    .child(small("pair-it", "Pair it", theme, move |_, _| conn::command("loom window", "pair_confirm", json!({ "id": id }))))
                    .child(small("refuse-device", "Refuse", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": false })))),
            );
        }
        let online: Vec<String> = state["online"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(str::to_owned)).collect();
        let devices: Vec<(String, String)> = values["remote_devices"].as_array().into_iter().flatten().map(|d| (str_of_in(d, "id"), str_of_in(d, "name"))).collect();
        // A ticket without the relay would be good on this network only.
        let can_pair = up && (!state["relay"].is_null() || !state["problem"].is_null());
        let mut body = body.child(card).section("Devices");
        for (i, (id, name)) in devices.iter().enumerate() {
            let short: String = id.chars().take(10).collect();
            let kept: Vec<Value> = devices.iter().filter(|(d, _)| d != id).map(|(id, name)| json!({ "id": id, "name": name })).collect();
            body = body.child(
                div()
                    .id(("device", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(div().flex_1().flex().flex_col().child(name.clone()).child(note(format!("{short}…{}", if online.contains(id) { " · connected now" } else { "" }))))
                    .child(small(("remove-device", i), "Remove", theme, move |_, _| Settings::set("remote_devices", json!(kept))).aria_label(format!("Remove {name}"))),
            );
        }
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(6.))
                .child(div().flex_1().flex().flex_col().child("Pair a device").child(note(if can_pair { "The code works for ten minutes.".into() } else { "Once Remote is online, with a relay.".into() })))
                .when(can_pair, |d| d.child(small("show-code", "Show code", theme, |_, _| conn::command("loom window", "pairing", json!({ "open": true }))))),
        )
        .child(div().px(px(10.)).text_size(px(12.)).text_color(theme.quiet).child("A paired device can do what the Telegram bot can: read replies, send messages, answer questions. “Allow for this session” and ! commands stay in loom."))
        .section("Connection")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .child("Relay")
                .child(note("Helps your devices find each other, and passes their traffic when they can't connect directly. Your own (iroh-relay) or, empty, the public ones of n0, who make iroh. Enter saves it.".into()))
                .child(self.field("remote_relay")),
        )
        .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("Everything is end-to-end encrypted between your devices: a relay passes it on but can't read it. On the same network, devices connect directly."))
    }

    /// The Telegram page: the bot's state (and linking an account by a code), its token and
    /// the one account it answers. The token is never drawn: pasted from the clipboard, or
    /// cleared.
    fn telegram(&self, body: Sheet, values: &Value, theme: &Theme) -> Sheet {
        let state = self.bridges.as_ref().and_then(|f| f.items().iter().find(|i| i["id"] == "telegram").cloned()).unwrap_or_else(|| json!({ "state": "off" }));
        let link = Link::from_json(&state);
        let (dot, heading, words, code, candidate, bot) = match &link {
            Link::Off => (theme.quiet, "Off".to_owned(), "Switch it on to reach your agents from Telegram.".to_owned(), None, None, String::new()),
            Link::NeedsToken => (theme.quiet, "Needs a bot token".to_owned(), "Paste it below.".to_owned(), None, None, String::new()),
            Link::Connecting => (theme.wait, "Connecting…".to_owned(), String::new(), None, None, String::new()),
            Link::Connected { bot, user, code, candidate, problem } => {
                let mut words = if *user != 0 { format!("Linked to account {user}.") } else { "No account linked yet.".to_owned() };
                if let Some(problem) = problem {
                    words.push_str(&format!(" A message could not be sent: {problem}"));
                }
                (theme.ok, format!("Connected as @{bot}"), words, code.clone(), candidate.clone(), bot.clone())
            }
            Link::Failed(why) => (theme.err, "Can't connect".to_owned(), why.clone(), None, None, String::new()),
        };
        let line = || div().flex().items_center().gap(px(10.)).px(px(10.)).py(px(6.));
        let stacked = || div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(10.));
        let mut card = div()
            .id("telegram-state")
            .role(Role::Status)
            .aria_label(format!("{heading}. {words}"))
            // A row of the box its switch is in.
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(10.)).rounded_full().flex_shrink_0().bg(dot))
                    .child(div().flex().flex_col().child(div().font_weight(gpui::FontWeight::BOLD).child(heading)).when(!words.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(words)))),
            );
        if let Some(code) = code {
            let (copied, opened) = (code.clone(), format!("https://t.me/{bot}?start={code}"));
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child("Send this code to the bot:")
                    .child(div().font_family(loom_ui::fonts::MONO).font_weight(gpui::FontWeight::BOLD).child(code))
                    .child(small("copy-code", "Copy", theme, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))))
                    .child(small("open-telegram", "Open in Telegram", theme, move |_, cx| cx.open_url(&opened))),
            );
        }
        if let Some((id, name)) = candidate {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(div().flex_1().child(format!("{name} ({id}) sent the code. Link it if this is you.")))
                    .child(small("link-account", "Link this account", theme, move |_, _| Settings::set("telegram_user", json!(id)))),
            );
        }
        let token_set = values["telegram_token_set"].as_bool().unwrap_or(false);
        body.child(card)
            .section("Setup")
            .child(
                stacked()
                    .child("Bot token")
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Make a bot with @BotFather in Telegram (/newbot), copy the token it gives, then paste it here."))
                    .child(line().px_0().child(div().text_size(px(12.)).text_color(if token_set { theme.ok } else { theme.quiet }).child(if token_set { "Set" } else { "Not set" }))
                    .child(small("paste-token", "Paste from clipboard", theme, |_, cx| {
                        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                        let token = text.trim();
                        // Never echoed: what the clipboard holds could be anything of the user's.
                        if looks_like_token(token) {
                            Settings::set("telegram_token", json!(token));
                        } else {
                            conn::tell("The clipboard holds no bot token (one looks like 123456:ABC…).");
                        }
                    }))
                    .when(token_set, |d| d.child(small("clear-token", "Clear", theme, |_, _| Settings::set("telegram_token", json!("")))))
                    .child(small("botfather", "Open BotFather", theme, |_, cx| cx.open_url("https://t.me/BotFather")))),
            )
            .child(
                stacked()
                    .child("Your Telegram account")
                    .child(div().text_size(px(12.)).text_color(theme.quiet).child("Its user ID, linked with the code above or typed here (Enter saves it). The bot ignores everyone else."))
                    .child(div().w_full().child(self.mark("telegram_user", self.telegram_user.clone()))),
            )
            .child(div().px(px(10.)).pt(px(8.)).text_size(px(12.)).text_color(theme.quiet).child("Messages pass through Telegram's servers. “Allow for this session” and ! commands stay in loom."))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_bot_token_is_taken_from_the_clipboard() {
        assert!(super::looks_like_token("123456:ABCdefGHIjklMNOpqrSTUvwx_-yz"));
        assert!(!super::looks_like_token("123456:short"));
        assert!(!super::looks_like_token("my password is hunter2hunter2hunter2"));
        assert!(!super::looks_like_token(":ABCdefGHIjklMNOpqrSTUvwx"));
    }

    #[test]
    fn the_terminal_font_keeps_its_fallbacks_and_size() {
        assert_eq!(super::first_family("JetBrains Mono, Vazirmatn 10"), "JetBrains Mono");
        assert_eq!(super::with_family("JetBrains Mono, Vazirmatn 10", "Iosevka"), "Iosevka, Vazirmatn 10");
        assert_eq!(super::with_family("Fira Code 11", "Iosevka"), "Iosevka 11");
        assert_eq!(super::with_family("Monospace", "Iosevka"), "Iosevka");
        let listed = "JetBrains Mono,JetBrains Mono NL:spacing=100\nDejaVu Sans\nNoto Color Emoji:spacing=100\nFira Code:spacing=90\nJetBrains Mono:spacing=100\n";
        assert_eq!(super::mono_families(listed), ["Fira Code", "JetBrains Mono"]);
    }

    #[test]
    fn a_mark_is_scrolled_just_into_view() {
        use super::revealed;
        use gpui::{Bounds, point, px, size};
        let view = Bounds::new(point(px(0.), px(100.)), size(px(400.), px(300.)));
        let at = |top: f32, h: f32| Bounds::new(point(px(0.), px(top)), size(px(100.), px(h)));
        assert_eq!(revealed(px(0.), view, at(150., 40.)), px(0.), "in view: stays");
        assert_eq!(revealed(px(-200.), view, at(60., 40.)), px(-160.), "above: down by 40");
        assert_eq!(revealed(px(0.), view, at(420., 40.)), px(-60.), "below: up until its bottom shows");
        assert_eq!(revealed(px(0.), view, at(350., 500.)), px(-250.), "taller than the view: its top at the top");
    }

    #[test]
    fn a_pairing_ticket_fits_a_qr_code() {
        // A ticket is a few hundred characters (node, relay, code): it must encode.
        let ticket = "loom1".to_owned() + &"a".repeat(400);
        assert!(qrcode::QrCode::new(ticket.as_bytes()).is_ok());
    }
}

/// The vault's folder from the system's dialog, saved.
fn choose_vault(cx: &mut App) {
    let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use it".into()) });
    cx.spawn(async move |_| {
        if let Ok(Ok(Some(paths))) = paths.await
            && let Some(folder) = paths.into_iter().next()
        {
            Settings::set("notes_vault", json!(folder));
        }
    })
    .detach();
}

    #[test]
    fn font_names_lose_fontconfigs_escapes() {
        assert_eq!(unescape("Vazir Code FD\\-WOL"), "Vazir Code FD-WOL");
        assert_eq!(unescape("Plain"), "Plain");
    }
