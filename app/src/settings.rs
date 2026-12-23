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

mod claude;
mod controls;
mod fonts;
mod remote;
mod speech;
mod telegram;

use claude::ClaudePage;
use controls::{Sheet, brake_row, control_row, nav_heading, segmented, switch_row};
use fonts::{first_family, mono_families, with_family};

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
const PAGES: &[&str] = &["General", "Appearance", "Agents", "Claude", "Advanced", "Notes", "Telegram", "Remote", "Speech to text"];
/// Each page's icon, in `PAGES`' order.
const PAGE_ICONS: &[&str] = &[crate::icons::GEAR, crate::icons::PALETTE, crate::icons::WORKSHOP, crate::icons::CLAUDE, crate::icons::SLIDERS, crate::icons::NOTES, crate::icons::SEND, crate::icons::PHONE, crate::icons::MIC];
/// Where the add-ons' own pages start in `PAGES` (under a heading of their own, as
/// Obsidian's plugins).
const ADDON_PAGES: usize = 5;

/// The settings with a control of their own to focus (a choice, a slider, a dropdown).
const CONTROLS: &[&str] = &["theme", "theme_mode", "text_scale", "terminal_font", "default_mode", "compact_tokens", "idle_minutes", "rest_compact_tokens", "scribe_model", "scribe_effort", "embed_model", "stt_local"];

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
    ("bypassPermissions", "Run everything", "Runs everything without asking."),
];

/// The theme cards' columns.
const COLUMNS: usize = 3;

/// A choice in a dropdown: the value saved, what it reads, and a line on what it does ("").
type Choice = (String, String, &'static str);

/// A setting shown as a switch: its name in `settings`, and what it says.
type Switch = (&'static str, &'static str);

const GENERAL: &[(&str, &[Switch])] = &[
    ("Notifications", &[("notify_questions", "When an agent asks for permission"), ("notify_done", "When an agent finishes a turn"), ("needs_you_pill", "A pill on top of other windows while an agent waits on you")]),
    ("Sidebar", &[("sort_by_urgency", "Waiting agents first"), ("show_running", "Open section shown"), ("cycle_running", "Ctrl+Tab skips resting agents")]),
    ("Starting and closing", &[("start_on_overview", "Start on Home"), ("keep_working", "Keep agents working when the window closes"), ("confirm_quit", "Ask before quitting while agents work")]),
    ("Editor and terminal", &[("scratch_autohide", "Hide the scratch terminal when it loses focus")]),
    ("Keys", &[("hint_bar", "Show the keys for where you are, at the window's foot")]),
    ("Calm mode", &[("calm", "One agent in view; the others show only when they need you (Ctrl+B .)")]),
];

const AGENTS: &[(&str, &[Switch])] = &[
    ("Defaults", &[("mcp_on_demand", "Your tool servers on demand"), ("agent_messages", "Agents of a project can message each other")]),
    ("Conversation", &[("show_thinking", "Show thinking"), ("suggest_prompts", "Suggest your next message"), ("compact_alert", "Remind me to compact")]),
    ("Background", &[("rest_compact", "Compact before resting"), ("continue_after_limit", "Continue when the usage limit resets")]),
];

/// Each add-on off until switched on at the top of its own page: (page, setting, what it says).
const ADDONS: &[(&str, &str, &str)] = &[
    ("Notes", "notes_enabled", "Use Notes"),
    ("Telegram", "telegram_enabled", "Reach your agents from Telegram"),
    ("Remote", "remote_enabled", "Reach your agents from your other devices"),
    ("Speech to text", "stt_enabled", "Use speech to text"),
];

/// Meaning search's models (embed.rs words each family's questions its own way): (Ollama's
/// name, what it reads, a line on it).
const EMBED_MODELS: &[(&str, &str, &str)] = &[
    ("embeddinggemma-2:270m-q8_0-text", "EmbeddingGemma 2", "Google's, 300 MB, 100+ languages. Recommended"),
    ("embeddinggemma", "EmbeddingGemma", "Its first version, 620 MB"),
    ("qwen3-embedding:0.6b", "Qwen3 Embedding 0.6B", "640 MB, 100+ languages"),
    ("nomic-embed-text", "Nomic Embed Text", "270 MB, English"),
];
/// Context sizes offered for the compact thresholds, in tokens.
const TOKENS: &[u64] = &[50_000, 100_000, 150_000, 200_000, 300_000, 500_000];
/// Minutes offered before an idle agent rests (0: never).
const IDLE: &[u64] = &[0, 15, 30, 45, 60, 120, 240];

fn tokens(n: u64) -> String {
    format!("{}k tokens", n / 1000)
}

fn minutes(n: u64) -> String {
    match n {
        0 => "Never".to_owned(),
        60 => "1 hour".to_owned(),
        n if n % 60 == 0 => format!("{} hours", n / 60),
        n => format!("{n} minutes"),
    }
}

const ADVANCED: &[(&str, &[Switch])] = &[
    ("Code search", &[]),
    ("Meaning search", &[("embed_code", "Search code by meaning"), ("embed_notes", "Search notes by meaning")]),
    ("Agent tools", &[("browser_devtools", "Use Chrome DevTools MCP"), ("strict_sandbox", "Strict sandbox"), ("claude_telemetry_off", "Turn off Claude Code telemetry for agents (its feature flags too)")]),
    ("Troubleshooting", &[("debug_log", "Debug log")]),
];

/// A line under a switch whose label alone doesn't say what it does: (setting, the line).
const SWITCH_NOTES: &[(&str, &str)] = &[
    ("sort_by_urgency", "One that needs you moves up in its project, and its project moves up, until you answer. Open keeps its order."),
    ("mcp_on_demand", "The tool servers (MCP) you set up for every project start off. An agent switches one on when it needs it, so the rest cost no tokens."),
    ("compact_alert", "Compacting replaces a long conversation with a summary of it: each message then re-reads less, and uses less of your plan."),
    ("browser_devtools", "Agents drive their browser with Chrome's DevTools MCP, run by npx. Off, they use agent-browser, which costs fewer tokens."),
    ("strict_sandbox", "Agents and their jobs reach only loom's, SSH's and GPG's sockets: no sudo, systemctl --user, notify-send or podman for them."),
];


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
    /// The model downloaded last: which, how far it got (or why it stopped), still going.
    stt_fetch: Option<(String, String, bool)>,
    /// The Claude page, as read when it was opened (or after a change made on it).
    claude: Option<ClaudePage>,
    /// A question asked before a change that loses something (Restore).
    confirming: Option<Entity<loom_ui::dialog::Dialog>>,
    /// Its "New skill / agent / command" names (Enter makes one).
    new_names: Vec<(Kind, Entity<Input>)>,
    /// A folder name to leave out of code search in every project (Enter adds it).
    skip_name: Entity<Input>,
    /// A widget of the user's own being added: its title, its command and how often (Enter in
    /// any adds it).
    new_widget: [Entity<Input>; 3],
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
        let telegram_user = crate::field::kept("Your Telegram account", "Your user ID, a number", cx);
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
            field("editor", "Program that opens files", "empty: the system's default app", window, cx),
            field("browser", "Browser for agents", "empty: the first one found", window, cx),
            field("embed_url", "Meaning search: Ollama's address", "http://127.0.0.1:11434", window, cx),
        ];
        let new_names = Kind::ALL
            .iter()
            .map(|kind| {
                let kind = *kind;
                let input = crate::field::new(format!("New {}: its name", kind.one()), "Its name", cx);
                cx.subscribe(&input, move |s, _, e: &InputEvent, cx| {
                    if let InputEvent::Submit(name) = e {
                        s.create(kind, name.trim(), cx);
                    }
                })
                .detach();
                (kind, input)
            })
            .collect();
        let skip_name = crate::field::new("Folder name to leave out in every project", "research, then Enter", cx);
        cx.subscribe(&skip_name, |s, input, e: &InputEvent, cx| {
            if let InputEvent::Submit(name) = e {
                let name = name.trim().trim_end_matches('/');
                if name.is_empty() {
                    return;
                }
                let mut list: Vec<String> = s.values()["not_indexed"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
                if !list.iter().any(|f| f == name) {
                    list.push(name.to_owned());
                }
                Settings::set("not_indexed", json!(list));
                input.update(cx, |t, cx| t.set_text("", cx));
            }
        })
        .detach();
        let new_widget = [
            crate::field::kept("Your widget: its title", "Disk", cx),
            crate::field::kept("Your widget: its command", "df -h / | tail -1  (its first line is the value)", cx),
            crate::field::kept("Your widget: every so many minutes", "15", cx),
        ];
        for input in &new_widget {
            cx.subscribe(input, |s, _, e: &InputEvent, cx| {
                if let InputEvent::Submit(_) = e {
                    s.add_widget(cx);
                }
            })
            .detach();
        }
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
        Settings { rules_open: false, user_themes: crate::themes::user_themes(), feed, bridges, pairing, claude: None, confirming: None, new_names, skip_name, new_widget, telegram_user, telegram_user_saved: String::new(), fields, stt_test: None, stt_fetch: None, controls, menu: None, menu_of: "", fonts: Vec::new(), page: 0, cursor: 0, page_scroll: gpui::ScrollHandle::new(), marks: Rc::default(), reveal: None, tabs: PAGES.iter().map(|_| cx.focus_handle().tab_stop(true)).collect(), focus_handle, _follow: follow }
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
        // Nothing from loomd yet: the theme read at start stays.
        if s.is_object() && theme != Theme::of(cx) {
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
        [("General", GENERAL), ("Agents", AGENTS), ("Advanced", ADVANCED)]
            .into_iter()
            .flat_map(|(page, groups)| groups.iter().flat_map(move |(_, switches)| switches.iter().map(move |(name, label)| (page, *name, *label))))
            .chain(ADDONS.iter().copied())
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
            ("Appearance", "text_scale", "Text size"),
            ("Appearance", "terminal_font", "Terminal font"),
            ("General", "editor", "Program that opens files"),
            ("General", "deck_order", "Home's widgets: their order, sizes, and those hidden"),
            ("General", "command_widgets", "Your widgets on Home: commands"),
            ("Agents", "default_mode", "Permission mode for agents with none of their own"),
            ("Agents", "compact_tokens", "Remind me to compact at"),
            ("Agents", "idle_minutes", "Rest idle agents after"),
            ("Agents", "rest_compact_tokens", "Compact before resting at"),
            ("Advanced", "not_indexed", "Folders code search leaves out"),
            ("Advanced", "browser", "Browser for agents"),
            ("Advanced", "embed_model", "Meaning search: model"),
            ("Advanced", "embed_url", "Meaning search: Ollama's address"),
            ("Notes", "scribe_model", "Scribe's model"),
            ("Notes", "scribe_effort", "Scribe's effort"),
            ("Speech to text", "stt_local", "Speech to text: engine"),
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

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_marked(window, cx);
        let theme = Theme::of(cx);
        let values = self.values();
        let on = |name: &str| values[name].as_bool().unwrap_or(false);
        // One column, as wide as reads well: the switches line up at its right edge.
        let mut body = Sheet::new(&theme);
        // Each group's switches, then the rows `extra` has for that group.
        let switches_and = |body: Sheet, groups: &[(&'static str, &[Switch])], extra: &mut Vec<(&'static str, gpui::AnyElement)>| {
            let mut body = body;
            for (title, rows) in groups {
                body = body.section(*title);
                for (name, label) in rows.iter() {
                    body = body.child(switch_row(name, label, on(name), &theme));
                }
                for (_, row) in extra.extract_if(.., |(group, _)| group == title) {
                    body = body.child(row);
                }
            }
            body
        };
        // A number setting's dropdown: `options` read by `say`, the value saved shown even when
        // it is none of them (set in the file).
        let number = |s: &Self, name: &'static str, label: &'static str, options: &[u64], say: fn(u64) -> String, cx: &mut Context<Self>| {
            let current = values[name].as_u64().unwrap_or_default();
            let choices: Vec<Choice> = options.iter().map(|n| (n.to_string(), say(*n), "")).collect();
            s.dropdown(name, label, choices, &current.to_string(), Some(say(current)), &theme, cx).into_any_element()
        };
        // An add-on page's own on switch, at its top.
        let addon_switch = |page: &str| {
            let (_, name, label) = ADDONS.iter().find(|(p, ..)| *p == page).copied().unwrap_or(ADDONS[0]);
            switch_row(name, label, on(name), &theme)
        };
        match PAGES[self.page] {
            "General" => {
                let editor = div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(6.)).child("Program that opens files").child(div().text_size(px(12.)).text_color(theme.quiet).child("Ctrl+Shift+O opens the file in it: its command, as you'd type it. Empty: the system's default app. Enter saves it.")).child(self.field("editor"));
                body = switches_and(body, GENERAL, &mut vec![("Editor and terminal", editor.into_any_element())]);
                // Home's widgets, as Arrange… under Home's deck shows them.
                let strings = |key: &str| values[key].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_owned)).collect::<Vec<_>>();
                body = body.section("Home").child(self.mark("deck_order", crate::overview::arrange_rows(&strings("deck_order"), &strings("deck_hidden"), &values["deck_sizes"], &theme)));
                body = self.your_widgets(body, &values, &theme, cx);
            }
            "Appearance" => {
                let dark = crate::themes::is_dark(values["theme_mode"].as_str().unwrap_or(""), cx);
                // A saved theme that is none of these ("system", offered once) is drawn, and marked, as Nocturne: the first.
                let mut themes: Vec<(String, String, Theme)> = THEMES.iter().map(|(id, name, ..)| ((*id).to_owned(), (*name).to_owned(), Theme::named(id, dark))).collect();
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
                        "Text size",
                        "Everything in loom's windows grows with it. Ctrl+= and Ctrl+- change it too.",
                        self.mark("text_scale", Slider::new("text_scale", "Text size", self.control("text_scale"), SCALES.len(), stop, |i, _, _| Settings::set("text_scale", json!(SCALES[i]))).value(scale, format!("{:.0}%", scale * 100.)).range(SCALES[0], SCALES[SCALES.len() - 1])),
                        &theme,
                    ))
                    .child(control_row("Terminal font", "The scratch terminal and the Jobs panel's terminals.", self.dropdown("terminal_font", "Terminal font", fonts, &font, Some(first), &theme, cx), &theme));
            }
            "Agents" => {
                let modes: Vec<Choice> = MODES.iter().map(|(v, l, d)| ((*v).to_owned(), (*l).to_owned(), *d)).collect();
                let mode = values["default_mode"].as_str().unwrap_or("").to_owned();
                // The mode joins the first group (Defaults) rather than a heading of its own.
                body = body.section(AGENTS[0].0).child(control_row("Permission mode", "What agents may do before asking you, unless you picked a mode for one.", self.dropdown("default_mode", "Permission mode", modes, &mode, None, &theme, cx), &theme));
                for (name, label) in AGENTS[0].1 {
                    body = body.child(switch_row(name, label, on(name), &theme));
                }
                let mut extra = vec![("Background", control_row("Rest idle agents after", "Agents you haven't looked at, done with their turn.", number(self, "idle_minutes", "Rest idle agents after", IDLE, minutes, cx), &theme).into_any_element())];
                if on("compact_alert") {
                    extra.push(("Conversation", control_row("Remind me at", "The Compact button shows by the context meter from this size.", number(self, "compact_tokens", "Remind me to compact at", TOKENS, tokens, cx), &theme).into_any_element()));
                }
                if on("rest_compact") {
                    extra.push(("Background", control_row("Compact from", "Only a conversation this big is compacted before the agent rests.", number(self, "rest_compact_tokens", "Compact before resting at", TOKENS, tokens, cx), &theme).into_any_element()));
                }
                body = switches_and(body, &AGENTS[1..], &mut extra)
                    .section("Usage brake")
                    .child(div().px(px(10.)).py(px(6.)).text_size(px(12.)).text_color(theme.quiet).child("Unattended runs and scheduled prompts wait while this much of your plan is used. What you start yourself is never held."))
                    .child(brake_row("brake_five_hour", "5-hour window", values["brake_five_hour"].as_u64().unwrap_or(80), &theme))
                    .child(brake_row("brake_weekly", "Weekly window", values["brake_weekly"].as_u64().unwrap_or(90), &theme));
            }
            "Notes" => {
                let vault = values["notes_vault"].as_str().unwrap_or_default().to_owned();
                body = body
                    .child(addon_switch("Notes"))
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
                let model = values["embed_model"].as_str().unwrap_or_default().to_owned();
                let models: Vec<Choice> = EMBED_MODELS.iter().map(|(v, n, d)| ((*v).to_owned(), (*n).to_owned(), *d)).collect();
                let mut extra = vec![
                    ("Meaning search", control_row("Model", "Changing it reads all code and notes again once; loom downloads it if it is missing.", self.dropdown("embed_model", "Meaning search model", models, &model, None, &theme, cx), &theme).into_any_element()),
                    ("Meaning search", div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(6.)).child("Ollama's address").child(div().text_size(px(12.)).text_color(theme.quiet).child("Where Ollama answers on this computer. Enter saves it.")).child(self.field("embed_url")).into_any_element()),
                    ("Agent tools", div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(6.)).child("Browser for agents").child(div().text_size(px(12.)).text_color(theme.quiet).child("A Chromium-based browser: its command or its full path. Empty: the first one found on this computer. Enter saves it.")).child(self.field("browser")).into_any_element()),
                ];
                // The folders code search leaves out, each with its Remove, under the Choose button.
                let skipped: Vec<String> = values["not_indexed"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
                let all = skipped.clone();
                extra.push(("Code search", control_row("Folders left out", "loom_find skips the code in them (others' code beside yours). A name leaves out every folder so named, in every project. Quick open still lists their files.", small("not-indexed-add", "Choose…", &theme, move |_, cx| choose_not_indexed(all.clone(), cx)).aria_label("Choose a folder to leave out of code search"), &theme).into_any_element()));
                extra.push(("Code search", div().px(px(10.)).py(px(6.)).child(self.skip_name.clone()).into_any_element()));
                for (i, folder) in skipped.iter().enumerate() {
                    let kept: Vec<String> = skipped.iter().filter(|f| *f != folder).cloned().collect();
                    extra.push((
                        "Code search",
                        div()
                            .id(("not-indexed", i))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .py(px(6.))
                            .child(div().flex_1().min_w_0().truncate().font_family(loom_ui::fonts::MONO).text_size(px(13.)).child(folder.clone()))
                            .child(small(("not-indexed-remove", i), "Remove", &theme, move |_, _| Settings::set("not_indexed", json!(kept))).aria_label(format!("Search {folder} again")))
                            .into_any_element(),
                    ));
                }
                body = switches_and(body, ADVANCED, &mut extra);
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
            "Speech to text" => body = self.speech(body.child(addon_switch("Speech to text")), &values, &theme, cx),
            "Claude" => body = self.claude_page(body, &theme, cx),
            "Remote" => body = self.remote(body.child(addon_switch("Remote")), &values, &theme),
            "Telegram" => body = self.telegram(body.child(addon_switch("Telegram")), &values, &theme),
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
                .when(!selected, |d| d.hover(|d| d.bg(theme.hover()).text_color(theme.fg)))
                .on_click(cx.listener(move |s, _, _, cx| s.show_page(i, cx)))
                .child(crate::icons::icon(PAGE_ICONS[i], if selected { theme.fg } else { theme.quiet }, loom_ui::scale::ICON))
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
                .hover(|d| d.bg(theme.hover()))
                .on_click(cx.listener(|s, _, _, cx| s.close(cx)))
                .child(crate::icons::icon(crate::icons::CLOSE, theme.quiet, loom_ui::scale::ICON)),
            &theme,
        );
        // The key that closes it, as a keycap beside the cross: loom is run from the keyboard.
        let esc = div().px(px(6.)).rounded(px(4.)).border_1().border_color(theme.fg.opacity(0.12)).font_family(loom_ui::fonts::MONO).text_size(px(11.)).text_color(theme.quiet).child("Esc");
        // The window's overlay holds this, its scrim the window's one: fill it and centre the
        // sheet in what is left.
        div().absolute().inset_0().flex().items_center().justify_center().child(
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
                        .child(div().id("settings-title").role(Role::Heading).aria_label("Settings").aria_level(1).px(px(10.)).pb(px(16.)).text_size(px(loom_ui::scale::TEXT_MD)).text_color(theme.quiet).font_weight(FontWeight::MEDIUM).child("Settings"))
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
                                .pb(px(12.))
                                // A divider once the page has scrolled up under the title.
                                .border_b_1()
                                .border_color(if self.page_scroll.offset().y < px(0.) { theme.line } else { gpui::transparent_black() })
                                .child(div().id("settings-page-title").flex_1().min_w_0().pt(px(8.)).role(Role::Heading).aria_label(PAGES[page]).aria_level(2).text_size(px(17.)).font_weight(FontWeight::MEDIUM).child(PAGES[page]))
                                .child(esc)
                                .child(close),
                        )
                        // One scroll place, set back to the top when another page is shown (show_page).
                        .child(div().id(("settings-page", page)).flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.page_scroll).px(px(32.)).pb(px(32.)).child(body.finish())),
                )
                .children(self.menu.as_ref().map(|(menu, at)| loom_ui::popover::place(*at, menu.clone())))
                .children(self.confirming.clone()),
        )
    }
}


impl Settings {
    /// Your widgets: each command with how often it runs and its Remove, then the boxes that
    /// add one.
    fn your_widgets(&self, body: Sheet, values: &Value, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let all: Vec<Value> = values["command_widgets"].as_array().cloned().unwrap_or_default();
        let mut body = body
            .section("Your widgets")
            .child(self.mark("command_widgets", div().px(px(10.)).py(px(6.)).text_size(px(12.)).text_color(theme.quiet).child("Cards on Home from your own commands: loom runs each with sh in your home folder, at most every so many minutes, and stops it after 20 seconds. Its first line is the card's value, the next ones its lines.")));
        for (i, w) in all.iter().enumerate() {
            let title = w["title"].as_str().unwrap_or_default().to_owned();
            let kept: Vec<Value> = all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| w.clone()).collect();
            body = body.child(
                div()
                    .id(("command-widget", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(div().flex_shrink_0().max_w(px(160.)).truncate().child(title.clone()))
                    .child(div().flex_1().min_w_0().truncate().font_family(loom_ui::fonts::MONO).text_size(px(13.)).text_color(theme.quiet).child(w["command"].as_str().unwrap_or_default().to_owned()))
                    .child(div().flex_shrink_0().text_size(px(12.)).text_color(theme.quiet).child(format!("every {}", minutes(w["every_minutes"].as_u64().unwrap_or(15)))))
                    .child(small(("command-widget-remove", i), "Remove", theme, move |_, _| Settings::set("command_widgets", json!(kept))).aria_label(format!("Remove your widget {title}"))),
            );
        }
        let [title, command, every] = &self.new_widget;
        let this = cx.entity().downgrade();
        body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .child(title.clone())
                .child(command.clone())
                .child(div().flex().gap(px(6.)).items_center().child(div().flex_1().child(every.clone())).child(small("command-widget-add", "Add", theme, move |_, cx| {
                    this.update(cx, |s, cx| s.add_widget(cx)).ok();
                }).aria_label("Add this widget to Home"))),
        )
    }

    /// The widget typed in the boxes, added (a title and a command needed; a title once).
    fn add_widget(&mut self, cx: &mut Context<Self>) {
        let [title, command, every] = self.new_widget.clone();
        let (name, run, minutes) = (title.read(cx).text().trim().to_owned(), command.read(cx).text().trim().to_owned(), every.read(cx).text().trim().to_owned());
        if name.is_empty() || run.is_empty() {
            conn::tell("A widget needs a title and a command.");
            return;
        }
        let every_minutes = match minutes.parse::<u64>() {
            _ if minutes.is_empty() => 15,
            Ok(n) if n > 0 => n,
            _ => {
                conn::tell("How often is a number of minutes, such as 15 (or leave it empty).");
                return;
            }
        };
        let mut all: Vec<Value> = self.values()["command_widgets"].as_array().cloned().unwrap_or_default();
        if all.iter().any(|w| w["title"].as_str() == Some(name.as_str())) {
            conn::tell(&format!("You have a widget called {name} already."));
            return;
        }
        all.push(json!({ "title": name, "command": run, "every_minutes": every_minutes }));
        Settings::set("command_widgets", json!(all));
        for input in [title, command, every] {
            input.update(cx, |t, cx| t.set_text("", cx));
        }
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
}

/// The vault's folder from the system's dialog, saved.
/// A folder picked, added to the ones code search leaves out (`kept`, as saved).
fn choose_not_indexed(kept: Vec<String>, cx: &mut App) {
    let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Leave it out".into()) });
    cx.spawn(async move |_| {
        if let Some(paths) = crate::picker::chosen(paths, crate::picker::NO_FILE_PICKER).await
            && let Some(folder) = paths.into_iter().next()
        {
            let folder = folder.to_string_lossy().into_owned();
            let mut list = kept;
            if !list.contains(&folder) {
                list.push(folder);
            }
            Settings::set("not_indexed", json!(list));
        }
    })
    .detach();
}

fn choose_vault(cx: &mut App) {
    let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use it".into()) });
    cx.spawn(async move |_| {
        if let Some(paths) = crate::picker::chosen(paths, crate::picker::NO_FILE_PICKER).await
            && let Some(folder) = paths.into_iter().next()
        {
            Settings::set("notes_vault", json!(folder));
        }
    })
    .detach();
}
