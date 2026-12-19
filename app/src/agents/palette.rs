//! Ctrl+Shift+P: everything loom does, by name. loom's actions with their keys; the agent in
//! front (keep awake, suspend, restart, its mode, model and effort, Claude's commands, find,
//! stop); each project and each agent (a page of what can be done with it); the jobs; every
//! setting (a switch toggled in place, a choice on a page of its own); and, with something
//! typed that matches nothing, "Ask the agent". Fuzzy, the recently used first (picker.rs).

use std::path::PathBuf;

use gpui::{AppContext, Context, Entity, Window};
use loom_core::window::conn;
use serde_json::{Value, json};

use super::keys::PALETTE;
use super::{Agents, View};
use crate::picker::{Item, MoreOf, Picked, Picker, Prefix};

mod run;

/// The palette's first characters: each narrows it to some groups.
const PREFIXES: &[Prefix] = &[
    Prefix { mark: ">", what: "loom's commands, and the agent's and conversation's in front", groups: &["This agent", "This conversation", "loom", "Files", "Selected file", "Notes", "Review"] },
    Prefix { mark: "@", what: "agents", groups: &["Agents"] },
    Prefix { mark: "#", what: "projects", groups: &["Projects"] },
    Prefix { mark: "/", what: "Claude's commands, to send the agent in front", groups: &["Claude's commands"] },
    Prefix { mark: ",", what: "settings", groups: &["Settings"] },
    Prefix { mark: "!", what: "jobs, scheduled prompts and Scribe", groups: &["Jobs", "Scheduled", "Scribe"] },
];

/// The permission modes' names when an agent gives only ids.
pub(crate) fn mode_name(id: &str) -> String {
    crate::settings::MODES.iter().find(|(v, ..)| *v == id).map_or_else(|| id.to_owned(), |(_, name, _)| (*name).to_owned())
}

impl Agents {
    pub(super) fn palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items: Vec<Item> = Vec::new();
        // The agent in front first: what is done most is done to it.
        if let Some(agent) = self.focused() {
            items.extend(self.agent_items(agent, true, cx));
        }
        if let Some(chat) = &self.shown {
            let (modes, mode, options, commands) = chat.read(cx).palette_facts();
            let group = "This conversation";
            items.push(Item::new("chat:find", "Find in the conversation").group(group).keywords("search").key(Some("Ctrl+F".into())));
            items.push(Item::new("chat:side", "Ask a side question (not added to the conversation)").group(group).keywords("btw aside quick question").key(Some("Ctrl+;".into())));
            items.push(Item::new("chat:stop", "Stop the agent's turn").group(group).keywords("kill cancel interrupt").key(Some("Esc".into())));
            items.push(Item::new("chat:send-now", "Send now (into the running turn)").group(group).key(Some("Ctrl+Enter".into())));
            if !modes.is_empty() {
                items.push(Item::new("chat:mode", format!("Permission mode… ({})", mode_name(&mode))).group(group).keywords("plan accept edits bypass ask").key(Some("Shift+Tab cycles".into())));
            }
            for option in &options {
                let name = option["name"].as_str().unwrap_or_default();
                let now = option["currentValue"].as_str().unwrap_or_default();
                let now = crate::chat::Chat::values_of(option).into_iter().find(|(v, _)| v == now).map_or(now.to_owned(), |(_, n)| n);
                items.push(Item::new(format!("chat:option:{}", option["id"].as_str().unwrap_or_default()), format!("{name}… ({now})")).group(group).keywords("model effort thinking"));
            }
            if !commands.is_empty() {
                items.push(Item::new("chat:commands", "Claude's commands…").group(group).keywords("slash compact init review"));
            }
            for (name, about) in &commands {
                items.push(Item::new(format!("slash:{name}"), format!("/{name}")).group("Claude's commands").keywords(about.clone()));
            }
            items.push(Item::new("chat:schedule", "Schedule a prompt for this agent…").group(group).keywords("later timer every cron remind"));
            // Answering and moving about, as its keys do.
            for (id, label, key, words) in [
                ("allow", "Allow what it asks", "Alt+Y", "yes permission approve"),
                ("deny", "Deny what it asks", "Alt+N", "no permission refuse"),
                ("deny-why", "Deny what it asks, saying why", "Alt+Shift+N", "no permission refuse reason because tell"),
                ("attention", "Next message that needs you", "F8", "question waiting"),
                ("attention-back", "Previous message that needs you", "Shift+F8", "question waiting"),
                ("mine-back", "My previous message", "Ctrl+↑", "jump"),
                ("mine", "My next message", "Ctrl+↓", "jump"),
                ("top", "To the conversation's start", "Ctrl+Home", "top first"),
                ("end", "To the latest message", "Ctrl+End", "bottom last"),
                ("input", "Back to the message box", "Ctrl+L", "composer type"),
                ("every-tool", "Show or fold finished turns' tool calls", "Alt+O", "verbose collapse expand calls"),
            ] {
                items.push(Item::new(format!("chat:{id}"), label).group(group).keywords(words).key(Some(key.into())));
            }
        }
        if let Some((path, dir)) = self.files.read(cx).selected() {
            let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            let group = "Selected file";
            let verbs: &[(&str, &str)] = if dir {
                &[("open", "Fold or unfold"), ("app", "Open in the file manager")]
            } else {
                &[("open", "Open"), ("edit", "Edit"), ("app", "Open in its app"), ("reveal", "Show in the file manager")]
            };
            for (verb, label) in verbs.iter().chain(&[("mention", "Mention in the chat"), ("copy", "Copy its path"), ("copy-rel", "Copy its path in the project"), ("rename", "Rename…")]) {
                items.push(Item::new(format!("sel:{verb}"), format!("{label}: {name}")).group(group));
            }
            items.push(Item::new("sel:trash", format!("Move to the trash: {name}")).group(group).danger());
        }
        if self.page.as_ref().is_some_and(|p| p.clone().downcast::<crate::review::ReviewPage>().is_ok()) {
            for (id, label, key) in [("next", "Next change", "J"), ("previous", "Previous change", "K"), ("comment", "Comment on this change", "C"), ("turn", "Every change or the latest turn's", "T"), ("send", "Send the comments to the agent", "Ctrl+Enter"), ("revert", "Revert this change", "R"), ("unrevert", "Undo the last revert", "Ctrl+Z"), ("stage", "Stage or unstage this file", "A"), ("commit", "Commit what is staged…", "Ctrl+Shift+Enter"), ("close", "Close the review", "Esc")] {
                let item = Item::new(format!("review:{id}"), label).group("Review").key(Some(key.into()));
                items.push(if id == "revert" { item.danger() } else { item });
            }
        }
        if self.page.as_ref().is_some_and(|p| p.clone().downcast::<crate::browser::BrowserView>().is_ok()) {
            items.push(Item::new("browser:pick", "Select an element for the agent").group("Browser").keywords("pick inspect page").key(Some("Ctrl+Shift+S".into())));
        }
        // Kept subscribed by the window (a feed made here would still be empty).
        if let Some(scribe) = self.feeds.scribe.as_ref() {
            scribe.update();
            for q in scribe.items().iter().filter(|i| i["list"] == "question") {
                items.push(Item::new(format!("scribe-q:{}", q["id"].as_str().unwrap_or_default()), format!("Scribe asks: {}…", q["question"].as_str().unwrap_or_default())).group("Scribe").more());
            }
            for p in scribe.items().iter().filter(|i| i["list"] == "proposal") {
                let what = p["note"].as_str().or(p["path"].as_str()).or(p["topic"].as_str()).unwrap_or("a note");
                items.push(Item::new(format!("scribe-p:{}", p["id"].as_str().unwrap_or_default()), format!("Scribe would write {what}…")).group("Scribe").more());
            }
        }
        if self.notes.is_some() {
            items.push(Item::new("scribe:topics", "Scribe: topics").group("Scribe"));
            items.push(Item::new("scribe:history", "Scribe: full history").group("Scribe"));
        }
        if let Some(schedules) = self.feeds.schedules.as_ref() {
            schedules.update();
            for s in schedules.items().iter() {
                let when = loom_core::schedule::Schedule::from_item(s).map(|s| s.describe()).unwrap_or_default();
                let prompt: String = s["prompt"].as_str().unwrap_or_default().lines().next().unwrap_or_default().chars().take(60).collect();
                items.push(Item::new(format!("sched:{}", s["id"].as_str().unwrap_or_default()), format!("{prompt} ({when})…")).group("Scheduled").keywords("schedule timer").more());
            }
        }
        items.push(Item::new("files:new-file", "New file…").group("Files").keywords("create touch"));
        items.push(Item::new("files:new-folder", "New folder…").group("Files").keywords("create mkdir directory"));
        if self.notes.is_some() {
            for (id, label, key) in [("notes:new", "New notes chat", "Ctrl+N"), ("notes:previous", "Previous notes chat", "Alt+↑"), ("notes:next", "Next notes chat", "Alt+↓")] {
                items.push(Item::new(id, label).group("Notes").key(Some(key.into())));
            }
        }
        // loom's own actions, each with its key as bound now.
        for (i, (label, make)) in PALETTE.iter().enumerate() {
            let key = loom_ui::kbd::binding_for(&*make(), window);
            let name = match &key {
                Some(_) => label.rsplit_once(" (").filter(|_| label.ends_with(')')).map_or(*label, |(name, _)| name),
                None => label,
            };
            items.push(Item::new(format!("act:{i}"), name).group("loom").key(key));
        }
        items.push(Item::new("quit", "Quit loom").group("loom").keywords("exit close").key(Some("Ctrl+Q".into())));
        // (calm freezes the layout: no split saved or opened meanwhile)
        let calm = self.calm();
        if !self.panes.is_empty() && !calm {
            items.push(Item::new("split-save", "Save this split as a set…").group("loom").keywords("split panes layout name keep"));
        }
        for name in self.sets.iter().filter(|_| !calm).filter_map(|s| s["name"].as_str()) {
            items.push(Item::new(format!("split-set:{name}"), format!("Open set: {name}")).group("loom").keywords("split panes layout"));
        }
        if self.settings()["away_until"].as_u64().unwrap_or(0) > loom_core::state::now() {
            items.push(Item::new("away-end", "End away mode (agents ask you again)").group("loom"));
        }
        let held = self.settings()["notices_held_until"].as_u64().unwrap_or(0);
        if held > loom_core::state::now() {
            items.push(Item::new("hold-end", format!("Let notices through again (held until {})", loom_core::settings::clock(held))).group("loom").keywords("notifications"));
        }
        // Each project and each agent: a page of what can be done with it.
        for p in self.projects().iter() {
            let path = p.path.to_string_lossy();
            items.push(Item::new(format!("project:{path}"), format!("{}…", p.name)).group("Projects").keywords("project folder").more());
            items.push(Item::new(format!("new:{path}"), format!("New agent in {}", p.name)).group("Projects"));
            items.push(Item::new(format!("wt:{path}"), format!("New agent in a worktree of {}…", p.name)).group("Projects").keywords("branch git"));
            items.push(Item::new(format!("board:{path}"), format!("{}: board and past conversations", p.name)).group("Projects").keywords("kanban cards resume history"));
        }
        for a in self.agents().iter() {
            items.push(Item::new(format!("agent:{}", a.id), format!("{} · {}", a.title, a.project_name)).group("Agents").keywords("go to switch").more());
        }
        // The project's jobs.
        for job in self.tray.read(cx).jobs() {
            let (id, name) = (job["id"].as_str().unwrap_or_default(), job["name"].as_str().or(job["command"].as_str()).unwrap_or("job"));
            let state = if job["status"] == "exited" { "finished" } else { "running" };
            items.push(Item::new(format!("job:{id}"), format!("{name} ({state})")).group("Jobs").keywords("tray command terminal").more());
        }
        // Every setting: switches toggle here; choices and pages open.
        let values = self.settings();
        for (page, name, label) in crate::settings::Settings::switches() {
            items.push(Item::new(format!("switch:{name}"), label).group("Settings").keywords(format!("settings {page} toggle")).checked(values[name].as_bool().unwrap_or(false)));
        }
        let mode = values["theme_mode"].as_str().unwrap_or("");
        items.push(Item::new("theme-mode", format!("Dark or light… ({})", match mode { "dark" => "Dark", "light" => "Light", _ => "System" })).group("Settings").keywords("theme appearance"));
        items.push(Item::new("theme", "Theme…").group("Settings").keywords("colours palette appearance"));
        items.push(Item::new("default-mode", "Permission mode for new agents…").group("Settings").keywords("default plan accept"));
        for (_, name, label) in crate::settings::Settings::fields() {
            items.push(Item::new(format!("field:{name}"), format!("Setting: {label}")).group("Settings").keywords("change edit"));
        }
        for page in crate::settings::Settings::pages() {
            items.push(Item::new(format!("page:{page}"), format!("Settings: {page}")).group("Settings").keywords("preferences options"));
        }
        let picker = cx.new(|cx| {
            let mut p = Picker::new("Every action", items, window, cx).remembering("palette").fallback("Ask the agent").prefixes(PREFIXES);
            p.set_placeholder("Find anything · ? for prefixes", cx);
            p
        });
        cx.subscribe_in(&picker, window, |a, picker, Picked(id): &Picked, window, cx| {
            if a.run_palette(id, picker.clone(), window, cx) {
                a.close_overlay(window, cx);
            }
        })
        .detach();
        // Ctrl+K on a row: its page of what else can be done with it.
        cx.subscribe_in(&picker, window, |a, picker, MoreOf(id): &MoreOf, window, cx| {
            a.more_of(id, picker.clone(), window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// What can be done with agent `id` (`here`: the one in front, its items named so).
    fn agent_items(&self, id: u32, here: bool, cx: &gpui::App) -> Vec<Item> {
        let Some(item) = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).cloned()) else { return Vec::new() };
        let _ = cx;
        let group = if here { "This agent" } else { "" };
        let (busy, awake) = (item["busy"] == true, item["awake"] == true);
        let mut out = Vec::new();
        if !here {
            out.push(Item::new(format!("a:open:{id}"), "Go to it").group(group));
        }
        out.push(Item::new(format!("a:awake:{id}"), "Keep awake").group(group).keywords("suspend idle").checked(awake));
        out.push(Item::new(format!("a:quiet:{id}"), "Mute its desktop notices").group(group).keywords("notifications silence quiet").checked(item["quiet"] == true));
        out.push(Item::new(format!("a:rename:{id}"), "Rename…").group(group).key(Some("F2".into())));
        if item["status"] != "suspended" && !busy {
            out.push(Item::new(format!("a:suspend:{id}"), "Suspend (free its memory)").group(group).keywords("sleep rest"));
        }
        if !busy {
            out.push(Item::new(format!("a:restart:{id}"), "Restart").group(group).keywords("reload"));
        }
        if here {
            out.push(Item::new(format!("a:recipe:{id}"), "Run a recipe…").group(group).keywords("steps prompts chain review fix"));
            // (with no conversation yet, loomd says there is nothing to copy)
            out.push(Item::new(format!("a:summary:{id}"), "New agent from a summary of this conversation").group(group).keywords("fresh compact handoff continue copy fork"));
            out.push(Item::new(format!("a:try:{id}"), "Try this prompt with N agents…").group(group).keywords("tries worktrees compare board parallel best"));
        }
        if here {
            out.push(Item::new(format!("a:memory:{id}"), "Claude's memory files for this agent…").group(group).keywords("CLAUDE.md rules instructions edit"));
        }
        out.push(Item::new(format!("a:review:{id}"), "Review with a fresh read-only agent").group(group).keywords("check diff changes bugs plan second opinion"));
        if let Some(project) = loom_core::worktrees::made_from(std::path::Path::new(item["cwd"].as_str().unwrap_or_default())) {
            // (while pairing, merging or removing is refused: stop pairing first)
            let paired = loom_core::worktrees::paired_from(&project).is_some();
            if !paired {
                out.push(Item::new(format!("a:merge:{id}"), "Merge its branch back").group(group).keywords("worktree git"));
            }
            out.push(Item::new(format!("a:pair:{id}"), "Pair: check out its branch here…").group(group).keywords("worktree git try run switch detach"));
            if paired {
                out.push(Item::new(format!("a:unpair:{id}"), "Stop pairing (the project back on its branch)").group(group).keywords("worktree git switch"));
            }
            if !busy && !paired {
                out.push(Item::new(format!("a:unworktree:{id}"), "Remove its worktree (closes it)").group(group).keywords("worktree git delete").danger());
            }
        }
        out.push(Item::new(format!("a:copy:{id}"), "Copy its folder's path").group(group));
        out.push(Item::new(format!("a:files:{id}"), "Open its folder in the file manager").group(group));
        if self.running.contains(&id) && super::working::refusal(&item, true).is_none() {
            out.push(Item::new(format!("a:rest:{id}"), "Rest: suspended, out of Open").group(group).keywords("close suspend sleep").key(Some("Ctrl+W".into())));
        }
        out.push(Item::new(format!("a:close:{id}"), "Remove: stopped, out of its project").group(group).keywords("close delete").key(Some("Ctrl+Shift+W".into())).danger());
        out
    }

    /// What can be done with project `path`.
    fn project_items(&self, path: &str) -> Vec<Item> {
        let collapsed = self.projects().iter().any(|p| p.path.to_string_lossy() == path && p.collapsed);
        let mut items = vec![
            Item::new(format!("new:{path}"), "New agent here"),
            Item::new(format!("wt:{path}"), "New agent in a worktree of its own…").keywords("branch git"),
            Item::new(format!("wt-setup:{path}"), "Worktree setup command…").keywords("install npm cargo branch git"),
            Item::new(format!("wt-list:{path}"), "Worktrees of this project…").keywords("stale merged remove clean branch git"),
            Item::new(format!("board:{path}"), "Board and past conversations"),
            Item::new(format!("term:{path}"), "Scratch terminal here"),
            Item::new(format!("p:files:{path}"), "Open in the file manager"),
            Item::new(format!("p:copy:{path}"), "Copy its path"),
            Item::new(format!("p:fold:{path}"), if collapsed { "Show its agents" } else { "Hide its agents" }),
            Item::new(format!("p:up:{path}"), "Move up in the sidebar"),
            Item::new(format!("p:down:{path}"), "Move down in the sidebar"),
            Item::new(format!("p:remove:{path}"), "Remove from the sidebar").danger(),
        ];
        if loom_core::worktrees::paired_from(std::path::Path::new(path)).is_some() {
            items.insert(1, Item::new(format!("p:unpair:{path}"), "Stop pairing (back on its branch)").keywords("worktree git switch"));
        }
        items
    }
}
