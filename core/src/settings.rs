//! The user's settings: kept in ~/.config/loom/settings.json, read once, written on change,
//! and announced to whoever listens (the window restyles, terminals refont…).

/// The terminals' font unless the user picks another.
pub const TERMINAL_FONT: &str = "JetBrains Mono, Vazirmatn 10";

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Idle agents nobody looks at stop after this many minutes (0: never).
    pub idle_minutes: u64,
    /// The user's own tool servers (MCP, set for every project) start off for each agent;
    /// an agent (loom_mcp_on) or the user switches one on for it.
    pub mcp_on_demand: bool,
    /// Away until then (unix seconds; 0: here): Claude's own questions are answered "decide
    /// yourself" (never a permission). Ended by loomd when the time comes.
    pub away_until: u64,
    /// Desktop notices held until then (unix seconds; 0: shown): none pops, and loomd says
    /// in one notice what came meanwhile once the time is past.
    pub notices_held_until: u64,
    pub notify_questions: bool,
    pub notify_done: bool,
    /// A small pill on top of every window while an agent waits on the user and loom's
    /// window isn't in front (pill.rs): who asks, and Allow/Deny or Open.
    pub needs_you_pill: bool,
    /// Ask before quitting while agents work.
    pub confirm_quit: bool,
    /// loomd's agents keep working when loom's window closes (off: closing it stops loomd).
    pub keep_working: bool,
    /// Agents and their jobs under Landlock: no Unix socket but loom's, SSH's and GPG's
    /// (sandbox.rs). Off by default: it costs them sudo, systemctl --user, notify-send…
    pub strict_sandbox: bool,
    /// Permission mode new agents start in (empty: Claude Code's own default).
    pub default_mode: String,
    /// The session settings every agent starts with, new or woken (option id → value: the
    /// model, the effort…), unless it has a choice of its own; none: Claude Code's.
    pub default_options: std::collections::BTreeMap<String, String>,
    /// A shell command run in each new worktree of a project (its folder → the command), as a
    /// job of the new agent's: installing what the checkout needs. Set in loom only (a file in
    /// the project would run the project's own code unasked).
    pub worktree_setup: std::collections::BTreeMap<String, String>,
    /// Projects (their repository's folder) whose own Claude settings may run commands for
    /// loom's agents: hooks, env, .mcp.json servers (trust.rs). Trusted in loom's window only.
    pub trusted_projects: Vec<String>,
    /// Folders code search (loom_find, by words and by meaning) leaves out: others' code kept
    /// beside a project's own. A full path leaves out that folder; a bare name (`research`)
    /// every folder so named, in every project. Quick open still lists their files.
    pub not_indexed: Vec<String>,
    pub show_thinking: bool,
    /// Chat text size, as a factor of the normal one.
    /// The look: "system" (the desktop's colours) or one of loom's ("nocturne", loom/default…).
    pub theme: String,
    /// "dark", "light", or empty: as the desktop prefers.
    pub theme_mode: String,
    pub text_scale: f64,
    pub terminal_font: String,
    /// Close the scratch terminal when focus leaves it.
    pub scratch_autohide: bool,
    /// The sidebar puts agents that need you first (else in the order they started).
    pub sort_by_urgency: bool,
    /// A slim bar at the window's foot shows the keys that matter where the focus is.
    pub hint_bar: bool,
    /// Calm mode (Ctrl+B .): the window shows one agent, the rest only when they need the
    /// user; the layout stays as it was (no split, panel or zoom changes) until it ends.
    pub calm: bool,
    /// After a turn, show Claude Code's suggestion of the next message.
    pub suggest_prompts: bool,
    /// Launched, loom shows the overview (no agent resumed until one is opened).
    pub start_on_overview: bool,
    /// The sidebar's Open section unfolded (folded, its header still counts who needs you).
    pub show_running: bool,
    /// The sidebar's Projects section open (folded, it is a header at the bottom).
    pub projects_open: bool,
    /// Ctrl+Tab cycles the running agents only (none is woken by passing it).
    pub cycle_running: bool,
    /// The Telegram bot: off unless switched on, and obeys only `telegram_user`.
    pub telegram_enabled: bool,
    pub telegram_token: String,
    /// The one Telegram account the bot answers (0: none yet).
    pub telegram_user: i64,
    /// The remote bridge (your agents on your other devices, over iroh): off unless switched
    /// on. Its endpoint key (hex, made when first switched on), the relay (empty: n0 public
    /// ones) and the devices paired, as (endpoint id, name).
    pub remote_enabled: bool,
    pub remote_key: String,
    pub remote_relay: String,
    pub remote_devices: Vec<(String, String)>,
    /// Everything loom does, written to the debug log.
    pub debug_log: bool,
    /// Speech to text: on; the model on this computer (asr.rs; empty: a service instead); the
    /// service's endpoint (OpenAI-style), its key and model; the language.
    pub stt_enabled: bool,
    pub stt_local: String,
    pub stt_url: String,
    pub stt_key: String,
    pub stt_model: String,
    pub stt_language: String,
    /// Ctrl+Shift+O opens the file in this program (empty: the system's default app).
    pub editor: String,
    /// The browser agents drive (browser.rs): a Chromium-based program (empty: the first found).
    pub browser: String,
    /// Agents drive it with Chrome's DevTools MCP instead of agent-browser (which costs fewer tokens).
    pub browser_devtools: bool,
    /// The Notes add-on: on, and the vault it keeps notes in (empty: none chosen).
    pub notes_enabled: bool,
    pub notes_vault: String,
    /// At most this many note checks (calls to Claude) a day.
    pub notes_daily_calls: u64,
    /// The model Scribe's calls use ("haiku", "sonnet", "opus"), and their effort (empty:
    /// Claude Code's default). A topic's own `model:` is used over this one.
    pub scribe_model: String,
    pub scribe_effort: String,
    /// A Compact button by the context meter once the context holds at least this many
    /// tokens (each message re-reads all of them, so cost grows with it, whatever the window).
    pub compact_alert: bool,
    pub compact_tokens: u64,
    /// An idle agent about to be suspended first compacts its conversation, if it holds at
    /// least this many tokens.
    pub rest_compact: bool,
    pub rest_compact_tokens: u64,
    /// A turn the plan's usage limit stopped goes on by itself once the limit resets.
    pub continue_after_limit: bool,
    /// Unattended runs and scheduled prompts wait while the plan's 5-hour window, or its
    /// weekly one, is used to at least this percent (0: no brake).
    pub brake_five_hour: u64,
    pub brake_weekly: u64,
    /// Agents of one project may send each other short messages (loom_tell).
    pub agent_messages: bool,
    /// Claude Code's usage metrics, error reports and feedback survey off for the Claude Code
    /// loom runs (provider::TELEMETRY_OFF); off by default, as Claude Code has it.
    pub claude_telemetry_off: bool,
    /// Meaning search (embed.rs) for loom_find and for the note search, off by default; the
    /// model and where Ollama answers.
    pub embed_code: bool,
    pub embed_notes: bool,
    pub embed_model: String,
    pub embed_url: String,
    /// Home's widgets (`DECK`'s keys) in the user's order (empty: loom's), and those hidden.
    pub deck_order: Vec<String>,
    pub deck_hidden: Vec<String>,
    /// The size the user gave a widget on Home, by key ("s", "m", "l" or "w"; none: its own).
    pub deck_sizes: std::collections::BTreeMap<String, String>,
    /// The user's own widgets on Home: commands loomd runs (command_widgets.rs).
    pub command_widgets: Vec<CommandWidget>,
}

/// A widget of the user's own on Home: `command`'s output, run at most every `every_minutes`.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandWidget {
    pub title: String,
    pub command: String,
    pub every_minutes: u64,
}

/// The most widgets of the user's own.
const COMMAND_WIDGETS: usize = 8;

/// Home's widgets, in loom's order: (key, name).
pub const DECK: &[(&str, &str)] = &[
    ("clock", "Clock"),
    ("limits", "Plan limits"),
    ("needs", "Needs you"),
    ("agents", "Agents"),
    ("today", "Today"),
    ("jobs", "Jobs"),
    ("done", "Done today"),
    ("tokens", "Tokens, last 7 days"),
    ("repos", "Repos"),
    ("who", "Who's on what"),
    ("outside", "Outside loom"),
    ("yours", "Your widgets"),
    ("cards", "Agents' cards"),
    ("digest", "While you were away"),
    ("todo", "Todo"),
    ("decisions", "Decisions"),
];

/// Home's widgets that start hidden (in the catalog): shown once the user shows them, which
/// saves them in the order.
const OFF: &[&str] = &["digest", "todo", "decisions"];

/// Home's widgets in the order `order` gives (unknown keys dropped), each with whether it is
/// `hidden` (or one of `OFF` that `order` doesn't name). A widget `order` doesn't name (new since
/// it was saved) comes after the one before it in loom's order.
pub fn deck(order: &[String], hidden: &[String]) -> Vec<(&'static str, bool)> {
    let mut keys: Vec<&'static str> = Vec::new();
    for key in order {
        if let Some((known, _)) = DECK.iter().find(|(k, _)| *k == key.as_str())
            && !keys.contains(known)
        {
            keys.push(*known);
        }
    }
    for (i, (key, _)) in DECK.iter().enumerate() {
        if !keys.contains(key) {
            let at = i.checked_sub(1).and_then(|before| keys.iter().position(|k| *k == DECK[before].0)).map_or(0, |p| p + 1);
            keys.insert(at, *key);
        }
    }
    keys.into_iter().map(|k| (k, hidden.iter().any(|h| h == k) || OFF.contains(&k) && !order.iter().any(|o| o == k))).collect()
}

/// `deck` with widget `key` moved `by` places (−1 earlier, 1 later) or its `hidden` flipped:
/// the new (order, hidden), as saved.
pub fn deck_change(order: &[String], hidden: &[String], key: &str, by: isize, flip: bool) -> (Vec<String>, Vec<String>) {
    let mut deck = deck(order, hidden);
    if let Some(at) = deck.iter().position(|(k, _)| *k == key) {
        if flip {
            deck[at].1 = !deck[at].1;
        }
        let to = at as isize + by;
        if (0..deck.len() as isize).contains(&to) {
            deck.swap(at, to as usize);
        }
    }
    (deck.iter().map(|(k, _)| (*k).to_owned()).collect(), deck.iter().filter(|(_, h)| *h).map(|(k, _)| (*k).to_owned()).collect())
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            idle_minutes: 45,
            mcp_on_demand: true,
            away_until: 0,
            notices_held_until: 0,
            notify_questions: true,
            notify_done: true,
            needs_you_pill: true,
            confirm_quit: true,
            keep_working: false,
            strict_sandbox: false,
            default_mode: String::new(),
            default_options: Default::default(),
            worktree_setup: Default::default(),
            trusted_projects: Vec::new(),
            not_indexed: Vec::new(),
            show_thinking: true,
            theme: "nocturne".to_owned(),
            theme_mode: String::new(),
            text_scale: 1.0,
            terminal_font: TERMINAL_FONT.to_owned(),
            scratch_autohide: false,
            sort_by_urgency: true,
            hint_bar: true,
            calm: false,
            suggest_prompts: true,
            start_on_overview: true,
            show_running: true,
            projects_open: true,
            cycle_running: true,
            telegram_enabled: false,
            telegram_token: String::new(),
            telegram_user: 0,
            remote_enabled: false,
            remote_key: String::new(),
            remote_relay: String::new(),
            remote_devices: Vec::new(),
            debug_log: false,
            stt_enabled: false,
            stt_local: String::new(),
            stt_url: String::new(),
            stt_key: String::new(),
            stt_model: String::new(),
            stt_language: String::new(),
            editor: String::new(),
            browser: String::new(),
            browser_devtools: false,
            notes_enabled: false,
            notes_vault: String::new(),
            notes_daily_calls: 300,
            scribe_model: "haiku".to_owned(),
            scribe_effort: String::new(),
            compact_alert: true,
            compact_tokens: 150_000,
            rest_compact: true,
            rest_compact_tokens: 100_000,
            continue_after_limit: true,
            brake_five_hour: 80,
            brake_weekly: 90,
            agent_messages: true,
            claude_telemetry_off: false,
            embed_code: false,
            embed_notes: false,
            embed_model: "embeddinggemma-2:270m-q8_0-text".to_owned(),
            embed_url: "http://127.0.0.1:11434".to_owned(),
            deck_order: Vec::new(),
            deck_hidden: Vec::new(),
            deck_sizes: Default::default(),
            command_widgets: Vec::new(),
        }
    }
}

/// Told of a change; answers false once done listening.
type Listener = Rc<dyn Fn(&Settings) -> bool>;

thread_local! {
    static CURRENT: RefCell<Option<Settings>> = const { RefCell::new(None) };
    static FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// Told of each change; one that answers false is done listening.
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

/// The strict sandbox's switch for every thread: a job restarted from its waiting thread
/// (where `get` gives the defaults) must still be held to it.
static STRICT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether agents run in the strict sandbox (any thread).
pub fn strict_sandbox() -> bool {
    STRICT.load(std::sync::atomic::Ordering::SeqCst)
}

/// Reads the settings for `app_id` (a test instance keeps its own file).
pub fn init(app_id: &str) {
    let name = match app_id.rsplit('.').next() {
        Some("Loom") | None => "settings.json".to_owned(),
        Some(suffix) => format!("settings-{suffix}.json"),
    };
    let file = crate::paths::config_dir().join("loom").join(name);
    let settings = std::fs::read_to_string(&file).map(|t| parse(&t)).unwrap_or_default();
    FILE.with(|f| *f.borrow_mut() = Some(file));
    crate::scribe::choose(&settings.scribe_model, &settings.scribe_effort);
    publish(&settings);
    STRICT.store(settings.strict_sandbox, std::sync::atomic::Ordering::SeqCst);
    CURRENT.with(|c| *c.borrow_mut() = Some(settings));
    crate::api::hub().handle("set_settings", |who, params| {
        if !matches!(who, crate::api::Principal::Window | crate::api::Principal::Cli) {
            return Err(crate::api::Error::Forbidden("settings, but from loom's window or the CLI".into()));
        }
        // What sends anything off this machine, or decides what agents may do, is changed in
        // loom's window only (a loose agent passes for the CLI).
        if *who != crate::api::Principal::Window
            && let Some(name) = params["changes"].as_object().into_iter().flatten().map(|(name, _)| name).find(|name| WINDOW_ONLY.iter().any(|w| snake(w) == **name))
        {
            return Err(crate::api::Error::Forbidden(format!("{name}, but in loom's window")));
        }
        let changed = with_changes(&get(), &params["changes"]).map_err(crate::api::Error::Invalid)?;
        update(|settings| *settings = changed);
        Ok(json!({}))
    });
}

/// Settings written but never read through the core API (only whether they are set).
const SECRETS: &[&str] = &["telegramToken", "remoteKey", "sttKey"];
/// Settings only loom's window changes: the bridges and pairing (what may leave this
/// machine), speech to text (audio sent to a service), what agents run as and may do, the
/// editor loom runs, the notes vault (what Scribe reads and sends), and whether agents may
/// message each other.
const WINDOW_ONLY: &[&str] = &[
    "telegramEnabled",
    "telegramToken",
    "telegramUser",
    "remoteEnabled",
    "remoteRelay",
    "remoteDevices",
    "sttEnabled",
    "sttLocal",
    "sttUrl",
    "sttKey",
    "defaultMode",
    // what agents may reach: never turned off by one
    "strictSandbox",
    // A program loom runs; what Scribe reads and sends.
    "editor",
    "worktreeSetup",
    // what a project's own files may run
    "trustedProjects",
    "browser",
    "browserDevtools",
    "notesEnabled",
    "notesVault",
    // answers agents' questions for the user: never turned on by one
    "awayUntil",
    // keeps the user from hearing of agents: never turned on by one
    "noticesHeldUntil",
    // how loom's window shows the agents: the window's own
    "calm",
    // agents messaging each other: never turned back on by one
    "agentMessages",
    // what Claude Code sends home
    "claudeTelemetryOff",
    // meaning search: where code and notes are sent to be read, and which
    "embedUrl",
    "embedModel",
    "embedCode",
    "embedNotes",
    // Home's widgets: never Needs you hidden by an agent
    "deckOrder",
    "deckHidden",
    "deckSizes",
    // commands loomd runs: never one an agent adds
    "commandWidgets",
];

/// Questions answered for the user while away (said when it ends: loomd).
pub static AWAY_ANSWERED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// While away (`away_until` still to come): the answer Claude's own questions get.
pub fn away_answer() -> Option<String> {
    let until = get().away_until;
    (until as i64 > jiff::Timestamp::now().as_second()).then(|| {
        format!(
            "I'm away until {} and can't answer now. Decide yourself: take the option you would recommend and carry on. Note the decision and why on the project's board (loom_board_add; if there is no board, in your final message), so I can check it when I'm back.",
            clock(until)
        )
    })
}

/// Desktop notices held now (`notices_held_until` still to come).
pub fn notices_held() -> bool {
    get().notices_held_until > crate::state::now()
}

/// The next `hour`:00 to come, local time (tomorrow's once today's is past), unix seconds.
pub fn next_clock(hour: i8) -> Option<u64> {
    let now = jiff::Timestamp::now();
    let today = now.to_zoned(jiff::tz::TimeZone::system()).with().hour(hour).minute(0).second(0).subsec_nanosecond(0).build().ok()?;
    let at = if today.timestamp() > now { today } else { today.tomorrow().ok()? };
    u64::try_from(at.timestamp().as_second()).ok()
}

/// "05:00": unix seconds `at`, in local time.
pub fn clock(at: u64) -> String {
    jiff::Timestamp::from_second(at as i64).map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()).unwrap_or_default()
}
/// Settings the API never changes (made by loom itself).
const MADE: &[&str] = &["remoteKey"];

/// `name` (camelCase, as in the file) as the API names it (snake_case).
fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `params` with each secret setting's value (by either name, at any depth) blanked: what the
/// audit log keeps of a command (`set_settings` carries the bot token in clear).
pub(crate) fn redacted(params: &Value) -> Value {
    match params {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(name, value)| {
                    let secret = SECRETS.iter().any(|s| s == name || snake(s) == *name);
                    (name.clone(), if secret { json!("…") } else { redacted(value) })
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redacted).collect()),
        other => other.clone(),
    }
}

/// The core API's `settings`: one item (`id: "settings"`) with every setting under its
/// snake_case name, but the secrets: for those, only whether they are set (`telegram_token_set`…).
pub fn item(settings: &Settings) -> Value {
    let all: Value = serde_json::from_str(&render(settings)).unwrap_or_default();
    let mut item = serde_json::Map::new();
    item.insert("id".into(), json!("settings"));
    for (name, value) in all.as_object().into_iter().flatten() {
        if SECRETS.contains(&name.as_str()) {
            item.insert(format!("{}_set", snake(name)), json!(value.as_str().is_some_and(|v| !v.is_empty())));
        } else {
            item.insert(snake(name), value.clone());
        }
    }
    Value::Object(item)
}

fn publish(settings: &Settings) {
    crate::api::hub().store("settings").upsert(item(settings));
}

/// `settings` with `changes` (snake_case names, as the API gives them) made; Err names what
/// can't be changed so.
pub fn with_changes(settings: &Settings, changes: &Value) -> Result<Settings, String> {
    let changes = changes.as_object().ok_or("changes must be an object")?;
    let mut all: Value = serde_json::from_str(&render(settings)).unwrap_or_default();
    for (name, value) in changes {
        let Some(key) = all.as_object().and_then(|a| a.keys().find(|k| snake(k) == *name)).cloned() else {
            return Err(format!("no setting {name}"));
        };
        if MADE.contains(&key.as_str()) {
            return Err(format!("{name} is made by loom"));
        }
        if std::mem::discriminant(&all[&key]) != std::mem::discriminant(value) && !(all[&key].is_number() && value.is_number()) {
            return Err(format!("{name}: not a {}", kind(&all[&key])));
        }
        // A brake is a percent: more than 100 would be read back as the default, unsaid.
        if ["brakeFiveHour", "brakeWeekly"].contains(&key.as_str()) && !value.as_u64().is_some_and(|p| p <= 100) {
            return Err(format!("{name}: a percent, 0 (off) to 100"));
        }
        all[&key] = value.clone();
    }
    Ok(parse(&all.to_string()))
}

/// The settings as the API's `settings` item has them, with the secrets (which it never has)
/// taken from `secrets`.
pub fn from_item(item: &Value, secrets: &Settings) -> Settings {
    let named = render(&Settings::default());
    let defaults: Value = serde_json::from_str(&named).unwrap_or_default();
    let mut all = serde_json::Map::new();
    for (key, default) in defaults.as_object().into_iter().flatten() {
        all.insert(key.clone(), item.get(snake(key)).cloned().unwrap_or_else(|| default.clone()));
    }
    let mut settings = parse(&Value::Object(all).to_string());
    settings.telegram_token = secrets.telegram_token.clone();
    settings.remote_key = secrets.remote_key.clone();
    settings.stt_key = secrets.stt_key.clone();
    settings
}

/// What differs from `old` in `new`, as `set_settings`' changes (snake_case names; secrets as
/// they are: they can be written, never read).
pub fn changes(old: &Settings, new: &Settings) -> Value {
    let (old, new): (Value, Value) = (serde_json::from_str(&render(old)).unwrap_or_default(), serde_json::from_str(&render(new)).unwrap_or_default());
    let mut changed = serde_json::Map::new();
    for (key, value) in new.as_object().into_iter().flatten() {
        if old.get(key) != Some(value) {
            changed.insert(snake(key), value.clone());
        }
    }
    Value::Object(changed)
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "true or false",
        Value::Number(_) => "number",
        Value::String(_) => "text",
        Value::Array(_) => "list",
        _ => "value of its kind",
    }
}

pub fn get() -> Settings {
    CURRENT.with(|c| c.borrow().clone().unwrap_or_default())
}

/// Changes the settings, saves them and tells the listeners.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut settings = get();
    let before = settings.clone();
    change(&mut settings);
    if settings == before {
        return;
    }
    set(settings, true);
}

/// The settings loomd has (a change it made, or another client's), taken by this window as
/// its own: its listeners told, nothing written (loomd keeps the file).
pub fn adopt(settings: Settings) {
    if settings != get() {
        set(settings, false);
    }
}

fn set(settings: Settings, save: bool) {
    STRICT.store(settings.strict_sandbox, std::sync::atomic::Ordering::SeqCst);
    CURRENT.with(|c| *c.borrow_mut() = Some(settings.clone()));
    crate::scribe::choose(&settings.scribe_model, &settings.scribe_effort);
    publish(&settings);
    crate::log::debug!("settings", "changed: {}", {
        let text = render(&settings).replace('\n', " ");
        let text = if settings.telegram_token.is_empty() { text } else { text.replace(&settings.telegram_token, "…") };
        let text = if settings.remote_key.is_empty() { text } else { text.replace(&settings.remote_key, "…") };
        if settings.stt_key.is_empty() { text } else { text.replace(&settings.stt_key, "…") }
    });
    if let Some(file) = FILE.with(|f| f.borrow().clone()).filter(|_| save) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let temporary = file.with_extension("json.tmp");
        // It may hold the bot token and the remote key: readable by its owner only.
        // A left-over one could be readable by others: made anew.
        let _ = std::fs::remove_file(&temporary);
        let written = {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&temporary)
                .and_then(|mut f| f.write_all(render(&settings).as_bytes()))
        };
        // Not silent: a new token or key that isn't on disk is gone after a restart.
        if let Err(e) = written.and_then(|()| std::fs::rename(&temporary, &file)) {
            eprintln!("loom: settings could not be saved to {}: {e}", file.display());
        }
    }
    let listeners = LISTENERS.with(|l| l.borrow().clone());
    let done: Vec<_> = listeners.into_iter().filter(|listener| !listener(&settings)).collect();
    if !done.is_empty() {
        LISTENERS.with(|l| l.borrow_mut().retain(|kept| !done.iter().any(|d| Rc::ptr_eq(d, kept))));
    }
}

pub fn on_change(f: impl Fn(&Settings) + 'static) {
    on_change_while(move |s| {
        f(s);
        true
    });
}

/// Told of each change for as long as `f` answers true (one for something that can go).
pub fn on_change_while(f: impl Fn(&Settings) -> bool + 'static) {
    LISTENERS.with(|l| l.borrow_mut().push(Rc::new(f)));
}

fn parse(text: &str) -> Settings {
    let d = Settings::default();
    let Ok(v) = serde_json::from_str::<Value>(text) else { return d };
    let string = |key: &str, default: &str| v[key].as_str().unwrap_or(default).to_owned();
    let flag = |key: &str, default: bool| v[key].as_bool().unwrap_or(default);
    let strings = |key: &str| v[key].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    Settings {
        idle_minutes: v["idleMinutes"].as_u64().unwrap_or(d.idle_minutes),
        mcp_on_demand: v["mcpOnDemand"].as_bool().unwrap_or(d.mcp_on_demand),
        away_until: v["awayUntil"].as_u64().unwrap_or(d.away_until),
        notices_held_until: v["noticesHeldUntil"].as_u64().unwrap_or(d.notices_held_until),
        notify_questions: flag("notifyQuestions", d.notify_questions),
        notify_done: flag("notifyDone", d.notify_done),
        needs_you_pill: flag("needsYouPill", d.needs_you_pill),
        confirm_quit: flag("confirmQuit", d.confirm_quit),
        keep_working: flag("keepWorking", d.keep_working),
        strict_sandbox: flag("strictSandbox", d.strict_sandbox),
        default_mode: string("defaultMode", &d.default_mode),
        default_options: v["defaultOptions"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()).unwrap_or_else(|| d.default_options.clone()),
        trusted_projects: v["trustedProjects"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        not_indexed: v["notIndexed"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        worktree_setup: v["worktreeSetup"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.trim().to_owned())).filter(|(_, c)| !c.is_empty())).collect()).unwrap_or_default(),
        show_thinking: flag("showThinking", d.show_thinking),
        theme: string("theme", &d.theme),
        theme_mode: string("themeMode", &d.theme_mode),
        text_scale: v["textScale"].as_f64().filter(|s| (0.7..=1.6).contains(s)).unwrap_or(d.text_scale),
        terminal_font: string("terminalFont", &d.terminal_font),
        scratch_autohide: flag("scratchAutohide", d.scratch_autohide),
        sort_by_urgency: flag("sortByUrgency", d.sort_by_urgency),
        hint_bar: flag("hintBar", d.hint_bar),
        calm: flag("calm", d.calm),
        suggest_prompts: flag("suggestPrompts", d.suggest_prompts),
        start_on_overview: flag("startOnOverview", d.start_on_overview),
        show_running: flag("showRunning", d.show_running),
        projects_open: flag("projectsOpen", d.projects_open),
        cycle_running: flag("cycleRunning", d.cycle_running),
        telegram_enabled: flag("telegramEnabled", d.telegram_enabled),
        telegram_token: string("telegramToken", &d.telegram_token),
        telegram_user: v["telegramUser"].as_i64().unwrap_or(d.telegram_user),
        remote_enabled: flag("remoteEnabled", d.remote_enabled),
        remote_key: string("remoteKey", &d.remote_key),
        remote_relay: string("remoteRelay", &d.remote_relay),
        remote_devices: v["remoteDevices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| Some((d["id"].as_str()?.to_owned(), d["name"].as_str().unwrap_or("").to_owned())))
            .collect(),
        debug_log: flag("debugLog", d.debug_log),
        stt_enabled: flag("sttEnabled", d.stt_enabled),
        stt_local: string("sttLocal", &d.stt_local),
        stt_url: string("sttUrl", &d.stt_url),
        stt_key: string("sttKey", &d.stt_key),
        stt_model: string("sttModel", &d.stt_model),
        stt_language: string("sttLanguage", &d.stt_language),
        editor: string("editor", &d.editor),
        browser: string("browser", &d.browser),
        browser_devtools: flag("browserDevtools", d.browser_devtools),
        notes_enabled: flag("notesEnabled", d.notes_enabled),
        notes_vault: string("notesVault", &d.notes_vault),
        notes_daily_calls: v["notesDailyCalls"].as_u64().unwrap_or(d.notes_daily_calls),
        scribe_model: string("scribeModel", &d.scribe_model),
        scribe_effort: string("scribeEffort", &d.scribe_effort),
        compact_alert: flag("compactAlert", d.compact_alert),
        compact_tokens: v["compactTokens"].as_u64().unwrap_or(d.compact_tokens).clamp(20_000, 2_000_000),
        rest_compact: flag("restCompact", d.rest_compact),
        rest_compact_tokens: v["restCompactTokens"].as_u64().unwrap_or(d.rest_compact_tokens),
        continue_after_limit: flag("continueAfterLimit", d.continue_after_limit),
        brake_five_hour: v["brakeFiveHour"].as_u64().filter(|p| *p <= 100).unwrap_or(d.brake_five_hour),
        brake_weekly: v["brakeWeekly"].as_u64().filter(|p| *p <= 100).unwrap_or(d.brake_weekly),
        agent_messages: flag("agentMessages", d.agent_messages),
        claude_telemetry_off: flag("claudeTelemetryOff", d.claude_telemetry_off),
        embed_code: flag("embedCode", d.embed_code),
        embed_notes: flag("embedNotes", d.embed_notes),
        embed_model: string("embedModel", &d.embed_model),
        embed_url: string("embedUrl", &d.embed_url),
        deck_order: strings("deckOrder"),
        deck_hidden: strings("deckHidden"),
        deck_sizes: v["deckSizes"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()).unwrap_or_default(),
        command_widgets: v["commandWidgets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| {
                let (title, command) = (w["title"].as_str()?.trim(), w["command"].as_str()?.trim());
                (!title.is_empty() && !command.is_empty()).then(|| CommandWidget { title: title.to_owned(), command: command.to_owned(), every_minutes: w["every_minutes"].as_u64().unwrap_or(15).max(1) })
            })
            .take(COMMAND_WIDGETS)
            .collect(),
    }
}

fn render(s: &Settings) -> String {
    serde_json::to_string_pretty(&json!({
        "idleMinutes": s.idle_minutes,
        "mcpOnDemand": s.mcp_on_demand,
        "awayUntil": s.away_until,
        "noticesHeldUntil": s.notices_held_until,
        "notifyQuestions": s.notify_questions,
        "notifyDone": s.notify_done,
        "needsYouPill": s.needs_you_pill,
        "confirmQuit": s.confirm_quit,
        "keepWorking": s.keep_working,
        "strictSandbox": s.strict_sandbox,
        "defaultMode": s.default_mode,
        "defaultOptions": s.default_options,
        "worktreeSetup": s.worktree_setup,
        "trustedProjects": s.trusted_projects,
        "notIndexed": s.not_indexed,
        "showThinking": s.show_thinking,
        "theme": s.theme,
        "themeMode": s.theme_mode,
        "textScale": s.text_scale,
        "terminalFont": s.terminal_font,
        "scratchAutohide": s.scratch_autohide,
        "sortByUrgency": s.sort_by_urgency,
        "hintBar": s.hint_bar,
        "calm": s.calm,
        "suggestPrompts": s.suggest_prompts,
        "startOnOverview": s.start_on_overview,
        "showRunning": s.show_running,
        "projectsOpen": s.projects_open,
        "cycleRunning": s.cycle_running,
        "telegramEnabled": s.telegram_enabled,
        "telegramToken": s.telegram_token,
        "telegramUser": s.telegram_user,
        "remoteEnabled": s.remote_enabled,
        "remoteKey": s.remote_key,
        "remoteRelay": s.remote_relay,
        "remoteDevices": s.remote_devices.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        "debugLog": s.debug_log,
        "sttEnabled": s.stt_enabled,
        "sttLocal": s.stt_local,
        "sttUrl": s.stt_url,
        "sttKey": s.stt_key,
        "sttModel": s.stt_model,
        "sttLanguage": s.stt_language,
        "editor": s.editor,
        "browser": s.browser,
        "browserDevtools": s.browser_devtools,
        "notesEnabled": s.notes_enabled,
        "notesVault": s.notes_vault,
        "notesDailyCalls": s.notes_daily_calls,
        "scribeModel": s.scribe_model,
        "scribeEffort": s.scribe_effort,
        "compactAlert": s.compact_alert,
        "compactTokens": s.compact_tokens,
        "restCompact": s.rest_compact,
        "restCompactTokens": s.rest_compact_tokens,
        "continueAfterLimit": s.continue_after_limit,
        "brakeFiveHour": s.brake_five_hour,
        "brakeWeekly": s.brake_weekly,
        "agentMessages": s.agent_messages,
        "claudeTelemetryOff": s.claude_telemetry_off,
        "embedCode": s.embed_code,
        "embedNotes": s.embed_notes,
        "embedModel": s.embed_model,
        "embedUrl": s.embed_url,
        "deckOrder": s.deck_order,
        "deckHidden": s.deck_hidden,
        "deckSizes": s.deck_sizes,
        "commandWidgets": s.command_widgets.iter().map(|w| json!({ "title": w.title, "command": w.command, "every_minutes": w.every_minutes })).collect::<Vec<_>>(),
    }))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_settings_file_makes_it_panic() {
        // (an agent can write the file loomd reads when it starts)
        let file: serde_json::Value = serde_json::from_str(&super::render(&super::Settings::default())).unwrap();
        for v in crate::fuzz::values(&[file], 400) {
            let settings = super::parse(&v.to_string());
            let _ = super::with_changes(&settings, &v);
            let _ = super::from_item(&v, &settings);
        }
        for text in crate::fuzz::strings(&[r#"{"idleMinutes":30,"textScale":1.1,"defaultOptions":{"a":"b"}}"#], 600) {
            super::parse(&text);
        }
    }

    #[test]
    fn a_worktree_setup_is_kept_per_project_and_blank_ones_dropped() {
        let changed = super::with_changes(&super::Settings::default(), &serde_json::json!({ "worktree_setup": { "/p": " npm ci ", "/q": "  " } })).unwrap();
        assert_eq!(changed.worktree_setup.get("/p").map(String::as_str), Some("npm ci"));
        assert!(!changed.worktree_setup.contains_key("/q"));
        assert_eq!(super::parse(&super::render(&changed)).worktree_setup, changed.worktree_setup);
        assert!(super::WINDOW_ONLY.contains(&"worktreeSetup"));
    }

    use super::*;

    #[test]
    fn settings_read_back() {
        let s = Settings {
            idle_minutes: 3,
            notify_done: false,
            calm: true,
            text_scale: 1.2,
            theme: "peony".into(),
            theme_mode: "light".into(),
            telegram_enabled: true,
            telegram_token: "1:abc".into(),
            telegram_user: 42,
            remote_enabled: true,
            remote_relay: "http://localhost:3340".into(),
            remote_devices: vec![("ab12".into(), "Phone".into())],
            ..Settings::default()
        };
        assert_eq!(parse(&render(&s)), s);
    }

    #[test]
    fn the_api_sees_settings_but_never_secrets_and_changes_them_by_name() {
        let s = Settings { telegram_token: "1:abc".into(), remote_key: "k".into(), idle_minutes: 30, ..Settings::default() };
        let item = item(&s);
        assert_eq!((item["id"].as_str(), item["idle_minutes"].as_u64()), (Some("settings"), Some(30)));
        assert_eq!((item["telegram_token_set"].as_bool(), item["stt_key_set"].as_bool()), (Some(true), Some(false)));
        assert!(!item.to_string().contains("1:abc") && item.get("telegram_token").is_none() && item.get("remote_key").is_none());
        let changed = with_changes(&s, &json!({ "idle_minutes": 5, "show_thinking": false, "stt_key": "secret" })).unwrap();
        assert_eq!((changed.idle_minutes, changed.show_thinking, changed.stt_key.as_str()), (5, false, "secret"));
        assert_eq!(changed.telegram_token, "1:abc", "what isn't named stays");
        assert!(with_changes(&s, &json!({ "remote_key": "mine" })).is_err());
        assert!(with_changes(&s, &json!({ "idle_minutes": "soon" })).is_err());
        assert!(with_changes(&s, &json!({ "weather": 1 })).is_err());
        assert_eq!(with_changes(&s, &json!({ "brake_five_hour": 0, "brake_weekly": 100 })).map(|c| (c.brake_five_hour, c.brake_weekly)), Ok((0, 100)));
        assert!(with_changes(&s, &json!({ "brake_weekly": 101 })).is_err(), "a brake past 100% is refused");
        assert!(with_changes(&s, &json!({ "brake_five_hour": -5 })).is_err());
        assert!(with_changes(&s, &json!({ "brake_five_hour": 50.5 })).is_err());
        // Read back from the item (secrets from elsewhere), changed by name: the same settings.
        assert_eq!(from_item(&item, &s), s);
        let mut new = s.clone();
        new.idle_minutes = 9;
        new.telegram_token = "2:xyz".into();
        assert_eq!(changes(&s, &new), json!({ "idle_minutes": 9, "telegram_token": "2:xyz" }));
        assert_eq!(with_changes(&s, &changes(&s, &new)).unwrap(), new);
    }

    #[test]
    fn away_mode_answers_only_until_its_time() {
        assert!(WINDOW_ONLY.contains(&"awayUntil"), "an agent never turns it on");
        let now = jiff::Timestamp::now().as_second() as u64;
        CURRENT.with(|c| *c.borrow_mut() = Some(Settings { away_until: now + 600, ..Settings::default() }));
        assert!(away_answer().is_some_and(|a| a.contains(&clock(now + 600)) && a.contains("Decide yourself")));
        CURRENT.with(|c| *c.borrow_mut() = Some(Settings { away_until: now - 1, ..Settings::default() }));
        assert!(away_answer().is_none());
        assert!(WINDOW_ONLY.contains(&"noticesHeldUntil"), "an agent never silences the user");
        CURRENT.with(|c| *c.borrow_mut() = Some(Settings { notices_held_until: now + 600, ..Settings::default() }));
        assert!(notices_held());
        CURRENT.with(|c| *c.borrow_mut() = Some(Settings { notices_held_until: now - 1, ..Settings::default() }));
        assert!(!notices_held());
        let seven = next_clock(7).unwrap();
        assert!(seven > now && seven <= now + 24 * 3600 + 3600 && clock(seven) == "07:00");
        CURRENT.with(|c| *c.borrow_mut() = None);
    }

    #[test]
    fn the_deck_keeps_the_users_order_and_fits_new_widgets_in_after_their_neighbour() {
        let keys = |d: Vec<(&'static str, bool)>| d.into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(keys(deck(&[], &[])), DECK.iter().map(|(k, _)| *k).collect::<Vec<_>>(), "none saved: loom's order");
        let order: Vec<String> = ["who", "clock", "weather", "who"].map(str::to_owned).to_vec();
        let d = deck(&order, &["clock".to_owned()]);
        let at = |key: &str| keys(d.clone()).iter().position(|k| *k == key);
        assert_eq!((at("who"), at("weather")), (Some(0), None), "unknown and twice-named dropped");
        assert_eq!(at("limits"), at("clock").map(|c| c + 1), "one not saved comes after the one before it in loom's order");
        assert_eq!(d.len(), DECK.len());
        assert_eq!(d.iter().filter(|(_, h)| *h).map(|(k, _)| *k).collect::<Vec<_>>(), ["digest", "todo", "decisions", "clock"], "and those that start hidden (placed after who)");
        let (order, hidden) = deck_change(&[], &[], "limits", -1, false);
        assert_eq!(&order[..2], ["limits", "clock"]);
        assert_eq!(hidden, OFF, "saved hidden with the order");
        let (shown, still) = deck_change(&order, &hidden, "todo", 0, true);
        assert!(deck(&shown, &still).contains(&("todo", false)) && !still.contains(&"todo".to_owned()), "shown, it stays shown");
        let (order2, hidden) = deck_change(&order, &hidden, "limits", -1, true);
        assert_eq!((&order2[..2], hidden), (&order[..2], ["limits", "digest", "todo", "decisions"].map(str::to_owned).to_vec()), "first stays first; hidden flips");
        assert!(WINDOW_ONLY.contains(&"deckHidden"), "an agent never hides Needs you");
        let sized = parse(r#"{ "deckSizes": { "jobs": "l", "tokens": 3 } }"#);
        assert_eq!(sized.deck_sizes.into_iter().collect::<Vec<_>>(), [("jobs".to_owned(), "l".to_owned())], "only sizes said as words kept");
        let saved = with_changes(&Settings::default(), &json!({ "deck_sizes": { "repos": "m" } })).unwrap();
        assert_eq!(parse(&render(&saved)).deck_sizes.get("repos").map(String::as_str), Some("m"), "saved as the order is");
    }

    #[test]
    fn the_users_widgets_need_a_title_and_a_command_and_run_at_most_each_minute() {
        let s = parse(r#"{ "commandWidgets": [{ "title": " Disk ", "command": "df -h", "every_minutes": 0 }, { "title": "No command" }, { "title": "CI", "command": "gh run list", "every_minutes": 10 }, { "title": "", "command": "x" }, 3] }"#);
        assert_eq!(s.command_widgets, vec![CommandWidget { title: "Disk".into(), command: "df -h".into(), every_minutes: 1 }, CommandWidget { title: "CI".into(), command: "gh run list".into(), every_minutes: 10 }]);
        assert_eq!(parse(&render(&s)).command_widgets, s.command_widgets);
        assert!(WINDOW_ONLY.contains(&"commandWidgets"), "an agent never adds a command");
        let cli = Settings { command_widgets: s.command_widgets.clone(), ..Settings::default() };
        assert!(changes(&Settings::default(), &cli).get("command_widgets").is_some());
    }

    #[test]
    fn missing_or_wrong_values_take_the_defaults() {
        let s = parse(r#"{ "idleMinutes": "soon", "textScale": 9 }"#);
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn a_window_takes_loomds_settings_as_its_own_and_tells_its_listeners() {
        let told = Rc::new(std::cell::Cell::new(0));
        on_change({
            let told = told.clone();
            move |_| told.set(told.get() + 1)
        });
        let mut theirs = get();
        theirs.embed_code = !theirs.embed_code;
        adopt(theirs.clone());
        assert_eq!((get().embed_code, told.get()), (theirs.embed_code, 1));
        // the same again changes nothing
        adopt(theirs);
        assert_eq!(told.get(), 1);
    }
}
