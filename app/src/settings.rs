//! Settings (Ctrl+,): loomd's `settings`, page by page, each change saved at once
//! (`set_settings`). Esc closes. The theme follows a change live.

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, KeyBinding, Role, SharedString, Task,
    Window, actions, div, prelude::*, px,
};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_proto::palette::THEMES;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(settings, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Settings"))]);
}

/// The pages, as the GTK window's; those not drawn here yet say where to change them.
const PAGES: &[&str] = &["General", "Appearance", "Agents", "Claude", "Add-ons", "Notes", "Telegram", "Remote", "Speech to text", "Advanced"];

/// A setting shown as a switch: its name in `settings`, and what it says.
type Switch = (&'static str, &'static str);

const GENERAL: &[(&str, &[Switch])] = &[
    ("Notifications", &[("notify_questions", "When an agent asks for permission"), ("notify_done", "When an agent finishes a turn")]),
    ("Sidebar", &[("sort_by_urgency", "Waiting agents first"), ("show_running", "Running section open"), ("cycle_running", "Ctrl+Tab skips suspended agents")]),
    ("Starting and closing", &[("start_on_overview", "Start on the overview"), ("keep_working", "Keep agents working when the window closes"), ("confirm_quit", "Ask before quitting while agents work")]),
    ("Editor and terminal", &[("scratch_autohide", "Hide the scratch terminal when it loses focus")]),
];

const AGENTS: &[(&str, &[Switch])] = &[
    ("Defaults", &[("mcp_on_demand", "Your tool servers on demand")]),
    ("Conversation", &[("show_thinking", "Show thinking"), ("suggest_prompts", "Suggest your next message"), ("compact_alert", "Remind me to compact")]),
    ("Background", &[("rest_compact", "Compact before suspending")]),
];

/// Each add-on off until switched on here (setting them up: their own pages).
const ADDONS: &[(&str, &[Switch])] = &[("Add-ons", &[("notes_enabled", "Notes"), ("telegram_enabled", "Telegram"), ("remote_enabled", "Remote"), ("stt_enabled", "Speech to text")])];

const ADVANCED: &[(&str, &[Switch])] = &[
    ("Meaning search", &[("embed_code", "Search code by meaning"), ("embed_notes", "Search notes by meaning")]),
    ("Agent tools", &[("browser_devtools", "Use Chrome DevTools MCP"), ("strict_sandbox", "Strict sandbox")]),
    ("Troubleshooting", &[("debug_log", "Debug log")]),
];

pub struct Settings {
    feed: Option<Feed>,
    page: usize,
    focus_handle: FocusHandle,
    _follow: Task<()>,
}

impl EventEmitter<DismissEvent> for Settings {}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Settings {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = Feed::new("settings", move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |s, cx| s.update(cx)).is_err() {
                    break;
                }
            }
        });
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Settings { feed, page: 0, focus_handle, _follow: follow }
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = &self.feed {
            feed.update();
        }
        // The theme follows the settings live.
        let s = self.values();
        let theme = Theme::named(s["theme"].as_str().unwrap_or("nocturne"), s["theme_mode"].as_str() != Some("light"));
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

    fn set(name: &str, value: Value) {
        conn::command("loom window", "set_settings", json!({ "changes": { name: value } }));
    }
}

/// A row with a switch for setting `name`.
fn switch_row(name: &'static str, label: &'static str, on: bool, theme: &Theme) -> impl IntoElement {
    div()
        .id(name)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|d| d.bg(theme.pane))
        .focus_visible(|d| d.bg(theme.pane))
        .on_click(move |_, _, _| Settings::set(name, json!(!on)))
        .on_key_down(move |e, _, cx| {
            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                Settings::set(name, json!(!on));
                cx.stop_propagation();
            }
        })
        .child(div().flex_1().child(label))
        .child(
            div()
                .w(px(34.))
                .h(px(18.))
                .rounded_full()
                .p(px(2.))
                .flex()
                .when(on, |d| d.justify_end())
                .bg(if on { theme.accent } else { theme.line })
                .child(div().size(px(14.)).rounded_full().bg(if on { theme.on_accent } else { theme.quiet })),
        )
}

/// A row of choices for setting `name`: (value, label) each, the current one marked.
fn choice_row(name: &'static str, label: &'static str, choices: Vec<(String, String)>, current: &str, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(10.))
        .py(px(6.))
        .child(label)
        .child(div().id(name).role(Role::RadioGroup).aria_label(label).flex().flex_wrap().gap(px(6.)).children(choices.into_iter().enumerate().map(|(i, (value, text))| {
            let chosen = value == current;
            let (click, key) = (value.clone(), value);
            div()
                .id(SharedString::from(format!("{name}-{i}")))
                .role(Role::RadioButton)
                .aria_label(text.clone())
                .aria_toggled(if chosen { gpui::Toggled::True } else { gpui::Toggled::False })
                .tab_index(0)
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(if chosen { theme.accent } else { theme.line })
                .text_color(if chosen { theme.accent } else { theme.fg })
                .cursor_pointer()
                .focus_visible(|d| d.border_color(theme.fg))
                .on_click(move |_, _, _| Settings::set(name, json!(click)))
                .on_key_down(move |e, _, cx| {
                    if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                        Settings::set(name, json!(key));
                        cx.stop_propagation();
                    }
                })
                .child(text)
        })))
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let values = self.values();
        let on = |name: &str| values[name].as_bool().unwrap_or(false);
        let group = |title: &'static str| div().px(px(10.)).pt(px(14.)).pb(px(2.)).text_size(px(12.)).text_color(theme.quiet).child(title);
        let mut body = div().id("settings-page").flex_1().min_w_0().h_full().overflow_y_scroll().p(px(14.)).flex().flex_col();
        let switches = |body: gpui::Stateful<gpui::Div>, groups: &[(&'static str, &[Switch])]| {
            let mut body = body;
            for (title, rows) in groups {
                body = body.child(group(title));
                for (name, label) in rows.iter() {
                    body = body.child(switch_row(name, label, on(name), &theme));
                }
            }
            body
        };
        match PAGES[self.page] {
            "General" => body = switches(body, GENERAL),
            "Appearance" => {
                let mut themes = vec![("system".to_owned(), "System (your GTK theme)".to_owned())];
                themes.extend(THEMES.iter().map(|(id, name, ..)| ((*id).to_owned(), if *id == "nocturne" { "Nocturne (loom's own)".to_owned() } else { (*name).to_owned() })));
                body = body
                    .child(group("Colours"))
                    .child(choice_row("theme", "Theme", themes, values["theme"].as_str().unwrap_or("nocturne"), &theme))
                    .child(choice_row(
                        "theme_mode",
                        "Dark or light",
                        vec![("".into(), "As the desktop".into()), ("dark".into(), "Dark".into()), ("light".into(), "Light".into())],
                        values["theme_mode"].as_str().unwrap_or(""),
                        &theme,
                    ));
            }
            "Agents" => {
                let modes = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"].map(|m| (m.to_owned(), m.to_owned())).to_vec();
                body = body.child(group("Permission mode")).child(choice_row("default_mode", "Permission mode", modes, values["default_mode"].as_str().unwrap_or("default"), &theme));
                body = switches(body, AGENTS);
            }
            "Add-ons" => body = switches(body, ADDONS),
            "Notes" => {
                let vault = values["notes_vault"].as_str().unwrap_or_default().to_owned();
                body = body
                    .child(group("Vault"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .py(px(6.))
                            .child(div().flex_1().truncate().text_color(if vault.is_empty() { theme.quiet } else { theme.fg }).child(if vault.is_empty() { "None chosen".to_owned() } else { vault }))
                            .child(
                                div()
                                    .id("choose-vault")
                                    .role(Role::Button)
                                    .aria_label("Choose the vault's folder")
                                    .tab_index(0)
                                    .px(px(10.))
                                    .py(px(3.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.line)
                                    .cursor_pointer()
                                    .focus_visible(|d| d.border_color(theme.fg))
                                    .on_click(cx.listener(|_, _, window, cx| choose_vault(window, cx)))
                                    .child("Choose…"),
                            ),
                    )
                    .child(group("Scribe"))
                    .child(choice_row("scribe_model", "Model", vec![("haiku".into(), "Haiku".into()), ("sonnet".into(), "Sonnet".into())], values["scribe_model"].as_str().unwrap_or("haiku"), &theme))
                    .child(choice_row(
                        "scribe_effort",
                        "Effort",
                        [("", "Default"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("max", "Max")].map(|(v, n)| (v.to_owned(), n.to_owned())).to_vec(),
                        values["scribe_effort"].as_str().unwrap_or(""),
                        &theme,
                    ));
            }
            "Advanced" => body = switches(body, ADVANCED),
            page => body = body.child(div().p(px(10.)).text_color(theme.quiet).child(format!("{page} isn't in the GPUI window yet: change it in the GTK window's settings (Ctrl+,)."))),
        }
        div()
            .id("settings")
            .role(Role::Dialog)
            .aria_label("Settings")
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .w(px(820.))
            .h(px(600.))
            .flex()
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .overflow_hidden()
            .child(
                div().id("settings-pages").role(Role::TabList).aria_label("Pages").w(px(180.)).h_full().p(px(8.)).bg(theme.sidebar).flex().flex_col().gap(px(2.)).children(PAGES.iter().enumerate().map(|(i, page)| {
                    div()
                        .id(("page", i))
                        .role(Role::Tab)
                        .aria_label(*page)
                        .aria_selected(i == self.page)
                        .tab_index(0)
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(i == self.page, |d| d.bg(theme.bubble))
                        .hover(|d| d.bg(theme.pane))
                        .focus_visible(|d| d.bg(theme.pane))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.page = i;
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(move |s, e: &gpui::KeyDownEvent, _, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                s.page = i;
                                cx.notify();
                            }
                        }))
                        .child(*page)
                })),
            )
            .child(body)
    }
}

/// The vault's folder from the system's dialog, saved.
fn choose_vault(window: &mut Window, cx: &mut Context<Settings>) {
    let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use it".into()) });
    cx.spawn_in(window, async move |_, _| {
        if let Ok(Ok(Some(paths))) = paths.await
            && let Some(folder) = paths.into_iter().next()
        {
            Settings::set("notes_vault", json!(folder));
        }
    })
    .detach();
}
