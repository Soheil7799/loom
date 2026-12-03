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
fn mode_name(id: &str) -> String {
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
                ("attention", "Next message that needs you", "F8", "question waiting"),
                ("attention-back", "Previous message that needs you", "Shift+F8", "question waiting"),
                ("mine-back", "My previous message", "Ctrl+↑", "jump"),
                ("mine", "My next message", "Ctrl+↓", "jump"),
                ("top", "To the conversation's start", "Ctrl+Home", "top first"),
                ("end", "To the latest message", "Ctrl+End", "bottom last"),
                ("input", "Back to the message box", "Ctrl+L", "composer type"),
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
            for (id, label, key) in [("next", "Next change", "J"), ("previous", "Previous change", "K"), ("comment", "Comment on this change", "C"), ("turn", "Every change or the latest turn's", "T"), ("send", "Send the comments to the agent", "Ctrl+Enter"), ("revert", "Revert this change", "R"), ("close", "Close the review", "Esc")] {
                let item = Item::new(format!("review:{id}"), label).group("Review").key(Some(key.into()));
                items.push(if id == "revert" { item.danger() } else { item });
            }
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
        out.push(Item::new(format!("a:close:{id}"), "Close it").group(group).key(Some("Ctrl+W".into())).danger());
        out
    }

    /// What can be done with project `path`.
    fn project_items(&self, path: &str) -> Vec<Item> {
        let collapsed = self.projects().iter().any(|p| p.path.to_string_lossy() == path && p.collapsed);
        let mut items = vec![
            Item::new(format!("new:{path}"), "New agent here"),
            Item::new(format!("wt:{path}"), "New agent in a worktree of its own…").keywords("branch git"),
            Item::new(format!("wt-setup:{path}"), "Worktree setup command…").keywords("install npm cargo branch git"),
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

    /// Does what the palette's `id` names; false when it opened a page instead (the palette
    /// stays).
    fn run_palette(&mut self, id: &str, picker: Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let push = |title: String, items: Vec<Item>, cx: &mut Context<Self>| {
            picker.update(cx, |p, cx| p.push(title, items, cx));
            false
        };
        let (kind, rest) = id.split_once(':').unwrap_or((id, ""));
        match kind {
            "act" => {
                if let Some((_, action)) = rest.parse::<usize>().ok().and_then(|i| PALETTE.get(i)) {
                    // After the palette has closed and the focus is back where it acts.
                    let action = action();
                    window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
                }
            }
            // As Ctrl+Q: it asks first when quitting would lose something.
            "quit" => window.defer(cx, |window, cx| window.dispatch_action(Box::new(crate::Quit), cx)),
            "away-end" => conn::command("loom window", "set_settings", json!({ "changes": { "away_until": 0 } })),
            // Enter goes to it; Ctrl+K opens its page (`more_of`).
            "agent" => {
                if let Ok(agent) = rest.parse::<u32>() {
                    self.focus(agent, window, cx);
                }
            }
            "project" => {
                let name = self.projects().iter().find(|p| p.path.to_string_lossy() == rest).map_or_else(|| rest.to_owned(), |p| p.name.clone());
                return push(name, self.project_items(rest), cx);
            }
            "new" => self.run_then_focus("new_agent", json!({ "folder": rest }), window, cx),
            "wt-setup" => {
                self.close_overlay(window, cx);
                self.worktree_setup(rest.to_owned(), window, cx);
                return false;
            }
            "wt" => {
                self.close_overlay(window, cx);
                self.new_worktree_agent(PathBuf::from(rest), window, cx);
                return false;
            }
            "board" => self.open_board(PathBuf::from(rest), window, cx),
            "split-set" => self.open_set(rest, window, cx),
            "split-save" => {
                self.close_overlay(window, cx);
                let picker = cx.new(|cx| Picker::ask("Save this split as a set", "Its name, then Enter", window, cx));
                cx.subscribe_in(&picker, window, |a, _, Picked(name): &Picked, window, cx| {
                    a.close_overlay(window, cx);
                    let name = name.trim();
                    if !name.is_empty() {
                        a.save_set(name, cx);
                    }
                })
                .detach();
                self.show_overlay(picker, window, cx);
                return false;
            }
            "edit" => {
                self.close_overlay(window, cx);
                self.open_editor(PathBuf::from(rest), window, cx);
                return false;
            }
            "term" => self.show_terminal(PathBuf::from(rest), window, cx),
            "a" => {
                let (verb, agent) = rest.split_once(':').unwrap_or((rest, ""));
                let Ok(agent) = agent.parse::<u32>() else { return true };
                let item = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&agent.to_string())).cloned()).unwrap_or(Value::Null);
                let folder = item["cwd"].as_str().or(item["project_id"].as_str()).unwrap_or_default().to_owned();
                let say = |method: &str, extra: Value| {
                    let mut params = extra;
                    params["agent"] = json!(agent.to_string());
                    conn::command("loom window", method, params);
                };
                match verb {
                    "open" => self.focus(agent, window, cx),
                    "awake" => say("set_awake", json!({ "awake": item["awake"] != true })),
                    "quiet" => say("set_quiet", json!({ "quiet": item["quiet"] != true })),
                    "rename" => {
                        self.close_overlay(window, cx);
                        self.focus(agent, window, cx);
                        self.rename_agent(agent, window, cx);
                        return false;
                    }
                    "recipe" => {
                        self.close_overlay(window, cx);
                        self.choose_recipe(window, cx);
                        return false;
                    }
                    "merge" => self.worktree_git(agent, "worktree_merge", window, cx),
                    "pair" => {
                        // (closed first: the question that follows takes the keys)
                        self.close_overlay(window, cx);
                        self.pair(agent, window, cx);
                        return false;
                    }
                    "unpair" => self.unpair(agent, cx),
                    "memory" => {
                        let home = loom_core::paths::home();
                        let (asked_on, picker_id) = (picker.read(cx).page(), picker.entity_id());
                        let picker = picker.downgrade();
                        // (walked off the window's thread: rules folders can be big)
                        cx.spawn_in(window, async move |this, cx| {
                            let walk_home = home.clone();
                            let files = cx.background_spawn(async move { loom_core::claude_md::files(std::path::Path::new(&folder), &walk_home) }).await;
                            let items = files
                                .into_iter()
                                .map(|path| {
                                    let shown = path.strip_prefix(&home).map_or_else(|_| path.display().to_string(), |rest| format!("~/{}", rest.display()));
                                    Item::new(format!("edit:{}", path.display()), shown)
                                })
                                .collect::<Vec<_>>();
                            if items.is_empty() {
                                this.update_in(cx, |a, window, cx| {
                                    // (only from the list that asked: not one the user went on to since)
                                    if a.overlay.as_ref().is_some_and(|o| o.entity_id() == picker_id) && picker.upgrade().is_some_and(|p| p.read(cx).page() == asked_on) {
                                        a.close_overlay(window, cx);
                                    }
                                    a.show_toast("Claude reads no CLAUDE.md or rules for this folder: /init writes one.".into(), cx);
                                })
                                .ok();
                            } else {
                                // (only on the list that asked: not one the user went on to since)
                                picker.update(cx, |p, cx| if p.page() == asked_on { p.push("Claude's memory files, nearest first", items, cx) }).ok();
                            }
                        })
                        .detach();
                        return false;
                    }
                    "review" => self.review_agent(agent, window, cx),
                    "try" => {
                        let Some(project) = item["project_id"].as_str().map(PathBuf::from) else { return true };
                        self.close_overlay(window, cx);
                        self.try_prompt(project, window, cx);
                        return false;
                    }
                    "summary" => {
                        say("fork", json!({ "summary": true }));
                        self.show_toast("A copy starts and compacts itself: its context will be the summary alone.".into(), cx);
                    }
                    "unworktree" => {
                        // (closed first: the question that follows takes the keys)
                        self.close_overlay(window, cx);
                        self.worktree_git(agent, "worktree_remove", window, cx);
                        return false;
                    }
                    "suspend" => say("suspend", json!({})),
                    "restart" => say("restart", json!({})),
                    "copy" => cx.write_to_clipboard(gpui::ClipboardItem::new_string(folder)),
                    "files" => cx.open_with_system(std::path::Path::new(&folder)),
                    "close" => {
                        self.close_overlay(window, cx);
                        self.close_agent(agent, window, cx);
                        return false;
                    }
                    _ => {}
                }
            }
            "p" => {
                let (verb, path) = rest.split_once(':').unwrap_or((rest, ""));
                let collapsed = self.projects().iter().any(|p| p.path.to_string_lossy() == path && p.collapsed);
                match verb {
                    "files" => cx.open_with_system(std::path::Path::new(path)),
                    "copy" => cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_owned())),
                    "fold" => conn::command("loom window", "set_collapsed", json!({ "project": path, "collapsed": !collapsed })),
                    "up" => conn::command("loom window", "move_project", json!({ "project": path, "by": -1 })),
                    "down" => conn::command("loom window", "move_project", json!({ "project": path, "by": 1 })),
                    "remove" => conn::command("loom window", "remove_project", json!({ "project": path })),
                    "unpair" => {
                        let project = PathBuf::from(path);
                        self.git_toast(move || loom_core::worktrees::unpair(&project), cx);
                    }
                    _ => {}
                }
            }
            "chat" => return self.run_chat(rest, &picker, window, cx),
            "files" => {
                self.close_overlay(window, cx);
                let folder = rest == "new-folder";
                self.files.update(cx, |f, cx| f.new_entry(folder, window, cx));
                return false;
            }
            "notes" => {
                let action: Box<dyn gpui::Action> = match rest {
                    "new" => Box::new(crate::notes::NewChat),
                    "previous" => Box::new(crate::notes::PreviousChat),
                    _ => Box::new(crate::notes::NextChat),
                };
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            }
            "mode" => {
                if let Some(agent) = self.focused() {
                    conn::command("loom window", "set_mode", json!({ "agent": agent.to_string(), "mode": rest }));
                }
            }
            "opt" => {
                let (option, value) = rest.split_once('=').unwrap_or((rest, ""));
                if let Some(agent) = self.focused() {
                    conn::command("loom window", "set_option", json!({ "agent": agent.to_string(), "option": option, "value": value }));
                }
            }
            "slash" => {
                self.close_overlay(window, cx);
                if let Some(chat) = self.shown.clone() {
                    chat.update(cx, |c, cx| c.put_in_composer(&format!("/{rest} "), window, cx));
                }
                return false;
            }
            "ask" => {
                self.close_overlay(window, cx);
                if let Some(chat) = self.shown.clone() {
                    chat.update(cx, |c, cx| c.put_in_composer(rest, window, cx));
                }
                return false;
            }
            // Enter shows its output; Ctrl+K opens its page.
            "job" => self.tray.update(cx, |t, cx| t.toggle_pin(rest, cx)),
            "sched" | "scribe-q" | "scribe-p" => {
                self.more_of(id, picker.clone(), window, cx);
                return false;
            }
            "sc" => {
                let (act, schedule) = rest.split_once(':').unwrap_or((rest, ""));
                conn::command("loom window", "schedule_act", json!({ "id": schedule, "act": act }));
            }
            "scribe" => {
                let (method, params) = rest.split_once('|').unwrap_or((rest, "{}"));
                match method {
                    "topics" | "history" => {
                        if let Some(notes) = self.notes.clone() {
                            self.view = View::Notes;
                            self.notes_panel_open = true;
                            let tool = if method == "topics" { crate::notes::Tool::Topics } else { crate::notes::Tool::History };
                            notes.update(cx, |n, cx| n.pick(tool, window, cx));
                        }
                    }
                    _ => conn::command("loom window", method, serde_json::from_str(params).unwrap_or(json!({}))),
                }
            }
            "sel" => {
                let fg = loom_ui::theme::Theme::of(cx).fg.to_rgb();
                let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                if matches!(rest, "rename" | "trash") {
                    self.close_overlay(window, cx);
                    self.files.update(cx, |f, cx| f.act_on_selected(rest, fg, window, cx));
                    return false;
                }
                self.files.update(cx, |f, cx| f.act_on_selected(rest, fg, window, cx));
            }
            "review" => {
                if let Some(review) = self.page.clone().and_then(|p| p.downcast::<crate::review::ReviewPage>().ok()) {
                    match rest {
                        "next" => review.update(cx, |r, cx| r.step(true, cx)),
                        "previous" => review.update(cx, |r, cx| r.step(false, cx)),
                        "turn" => review.update(cx, |r, cx| r.toggle_turn(cx)),
                        "send" => review.update(cx, |r, cx| r.send_comments(cx)),
                        "comment" => {
                            self.close_overlay(window, cx);
                            review.update(cx, |r, cx| r.comment_on(r.at(), window, cx));
                            return false;
                        }
                        "revert" => {
                            self.close_overlay(window, cx);
                            review.update(cx, |r, cx| r.revert_here(window, cx));
                            return false;
                        }
                        _ => review.update(cx, |r, cx| r.close(cx)),
                    }
                }
            }
            "field" => {
                self.close_overlay(window, cx);
                let name = rest.to_owned();
                let settings = cx.new(|cx| crate::settings::Settings::new(window, cx));
                self.show_overlay(settings.clone(), window, cx);
                settings.update(cx, |s, cx| s.focus_setting(&name, window, cx));
                return false;
            }
            "j" => {
                let (verb, job) = rest.split_once(':').unwrap_or((rest, ""));
                match verb {
                    "show" => self.tray.update(cx, |t, cx| t.toggle_pin(job, cx)),
                    "again" => conn::command("loom window", "restart_job", json!({ "job": job })),
                    "stop" => conn::command("loom window", "stop_job", json!({ "job": job })),
                    "remove" => conn::command("loom window", "remove_job", json!({ "job": job })),
                    "copy" => {
                        let command = self.tray.read(cx).jobs().iter().find(|j| j["id"].as_str() == Some(job)).and_then(|j| j["command"].as_str().map(str::to_owned)).unwrap_or_default();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command));
                    }
                    _ => {}
                }
            }
            "switch" => {
                let on = self.settings()[rest].as_bool().unwrap_or(false);
                crate::settings::Settings::save(rest, json!(!on));
            }
            "theme-mode" => {
                let now = self.settings()["theme_mode"].as_str().unwrap_or("").to_owned();
                let items = [("dark", "Dark"), ("light", "Light"), ("", "System (as the desktop)")].iter().map(|(v, n)| Item::new(format!("set:theme_mode={v}"), *n).checked(now == *v)).collect();
                return push("Dark or light".into(), items, cx);
            }
            "theme" => {
                let now = self.settings()["theme"].as_str().unwrap_or("nocturne").to_owned();
                let items = loom_proto::palette::THEMES.iter().map(|(id, name, ..)| Item::new(format!("set:theme={id}"), *name).checked(now == *id)).collect();
                return push("Theme".into(), items, cx);
            }
            "default-mode" => {
                let now = self.settings()["default_mode"].as_str().unwrap_or("").to_owned();
                let items = crate::settings::MODES.iter().map(|(v, n, d)| Item::new(format!("set:default_mode={v}"), *n).keywords(*d).checked(now == *v)).collect();
                return push("Permission mode for new agents".into(), items, cx);
            }
            "set" => {
                let (name, value) = rest.split_once('=').unwrap_or((rest, ""));
                crate::settings::Settings::save(name, json!(value));
            }
            "page" => {
                self.close_overlay(window, cx);
                let page = rest.to_owned();
                let settings = cx.new(|cx| {
                    let mut s = crate::settings::Settings::new(window, cx);
                    s.show_named(&page, cx);
                    s
                });
                self.show_overlay(settings, window, cx);
                return false;
            }
            _ => {}
        }
        true
    }

    /// Ctrl+K on row `id` (and Enter on the ones with no single action): its page.
    fn more_of(&mut self, id: &str, picker: Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        let (kind, rest) = id.split_once(':').unwrap_or((id, ""));
        let page: Option<(String, Vec<Item>)> = match kind {
            "agent" => rest.parse::<u32>().ok().map(|agent| {
                let title = self.agents().iter().find(|a| a.id == agent).map_or_else(|| "The agent".to_owned(), |a| a.title.clone());
                (title, self.agent_items(agent, false, cx))
            }),
            "project" => {
                let name = self.projects().iter().find(|p| p.path.to_string_lossy() == rest).map_or_else(|| rest.to_owned(), |p| p.name.clone());
                Some((name, self.project_items(rest)))
            }
            "job" => {
                let job = self.tray.read(cx).jobs().iter().find(|j| j["id"].as_str() == Some(rest)).cloned().unwrap_or(Value::Null);
                let running = job["status"] != "exited";
                let mut items = vec![Item::new(format!("j:show:{rest}"), "Show its output under the chat"), Item::new(format!("j:again:{rest}"), "Run again")];
                if running {
                    items.push(Item::new(format!("j:stop:{rest}"), "Stop").keywords("kill"));
                }
                items.push(Item::new(format!("j:copy:{rest}"), "Copy the command"));
                if !running {
                    items.push(Item::new(format!("j:remove:{rest}"), "Remove from the jobs").danger());
                }
                Some((job["name"].as_str().or(job["command"].as_str()).unwrap_or("The job").to_owned(), items))
            }
            "sched" => {
                let s = self.feeds.schedules.as_ref().and_then(|f| f.items().iter().find(|s| s["id"].as_str() == Some(rest)).cloned()).unwrap_or(Value::Null);
                let paused = s["paused"] == true;
                Some((
                    s["prompt"].as_str().unwrap_or("The schedule").lines().next().unwrap_or_default().to_owned(),
                    vec![
                        Item::new(format!("sc:run_now:{rest}"), "Run it now"),
                        Item::new(format!("sc:pause:{rest}"), if paused { "Resume it" } else { "Pause it" }),
                        Item::new(format!("sc:remove:{rest}"), "Remove it").danger(),
                    ],
                ))
            }
            "scribe-q" => {
                let q = self.feeds.scribe.as_ref().and_then(|f| f.items().iter().find(|i| i["id"].as_str() == Some(rest)).cloned()).unwrap_or(Value::Null);
                let mut items: Vec<Item> = q["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str()).map(|o| Item::new(format!("scribe:scribe_answer|{}", json!({ "id": rest, "answer": o })), o)).collect();
                items.push(Item::new(format!("scribe:scribe_drop|{}", json!({ "id": rest })), "Skip it"));
                Some((q["question"].as_str().unwrap_or("Scribe asks").to_owned(), items))
            }
            "scribe-p" => Some((
                "Scribe would write".to_owned(),
                vec![
                    Item::new(format!("scribe:scribe_decide|{}", json!({ "id": rest, "write": true })), "Write it"),
                    Item::new(format!("scribe:scribe_decide|{}", json!({ "id": rest, "write": false })), "Don't"),
                ],
            )),
            _ => None,
        };
        if let Some((title, items)) = page {
            picker.update(cx, |p, cx| p.push(title, items, cx));
        }
    }

    /// The palette's items on the conversation in front.
    fn run_chat(&mut self, what: &str, picker: &Entity<Picker>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(chat) = self.shown.clone() else { return true };
        let (modes, mode, options, commands) = chat.read(cx).palette_facts();
        let push = |title: String, items: Vec<Item>, cx: &mut Context<Self>| {
            picker.update(cx, |p, cx| p.push(title, items, cx));
            false
        };
        let dispatch = |action: Box<dyn gpui::Action>, window: &mut Window, cx: &mut Context<Self>| {
            // To the chat, once the palette is gone and the chat has the focus back.
            window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
        };
        match what {
            "find" => dispatch(Box::new(crate::chat::Find), window, cx),
            "schedule" => {
                let Some(agent) = self.focused() else { return true };
                let title = self.agents().iter().find(|a| a.id == agent).map(|a| a.title.clone()).unwrap_or_default();
                self.close_overlay(window, cx);
                self.open_overview(window, cx);
                if let Some(overview) = self.overview.clone() {
                    overview.update(cx, |o, cx| o.ask_schedule(agent, title, window, cx));
                }
                return false;
            }
            "stop" => dispatch(Box::new(crate::chat::Stop), window, cx),
            "send-now" => dispatch(Box::new(crate::chat::SendNow), window, cx),
            "allow" => dispatch(Box::new(crate::chat::Allow), window, cx),
            "deny" => dispatch(Box::new(crate::chat::Deny), window, cx),
            "attention" => dispatch(Box::new(crate::chat::NextAttention), window, cx),
            "attention-back" => dispatch(Box::new(crate::chat::PreviousAttention), window, cx),
            "mine" => dispatch(Box::new(crate::chat::NextMine), window, cx),
            "mine-back" => dispatch(Box::new(crate::chat::PreviousMine), window, cx),
            "top" => dispatch(Box::new(crate::chat::Top), window, cx),
            "end" => dispatch(Box::new(crate::chat::End), window, cx),
            "input" => dispatch(Box::new(crate::chat::BackToInput), window, cx),
            "mode" => {
                let items = modes.into_iter().map(|(id, name)| {
                    let name = if name == id { mode_name(&id) } else { name };
                    Item::new(format!("mode:{id}"), name).checked(id == mode)
                }).collect();
                return push("Permission mode".into(), items, cx);
            }
            "commands" => {
                let items = commands.into_iter().map(|(name, about)| Item::new(format!("slash:{name}"), format!("/{name}")).keywords(about)).collect();
                return push("Claude's commands".into(), items, cx);
            }
            option if option.starts_with("option:") => {
                let id = &option["option:".len()..];
                let Some(option) = options.iter().find(|o| o["id"].as_str() == Some(id)) else { return true };
                let now = option["currentValue"].as_str().unwrap_or_default();
                let items = crate::chat::Chat::values_of(option).into_iter().map(|(v, n)| Item::new(format!("opt:{id}={v}"), n).checked(v == now)).collect();
                return push(option["name"].as_str().unwrap_or(id).to_owned(), items, cx);
            }
            _ => {}
        }
        true
    }

    /// A prompt asked for, then how many agents try it: a card on `project`'s board made of
    /// it, tried as the board's "Try with agents…" does (each agent in a worktree of its own),
    /// and the board shown, where the tries are compared and one kept.
    fn try_prompt(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("Try a prompt with agents", "What each of them does, then Enter", window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(prompt): &Picked, window, cx| {
            a.close_overlay(window, cx);
            let (title, body) = prompt_card(prompt);
            if title.is_empty() {
                return;
            }
            let items = vec![Item::new("2", "2 agents"), Item::new("3", "3 agents")];
            let count = cx.new(|cx| Picker::new("How many agents try it?", items, window, cx));
            let project = project.clone();
            cx.subscribe_in(&count, window, move |a, _, Picked(n): &Picked, window, cx| {
                a.close_overlay(window, cx);
                let Ok(n) = n.parse::<usize>() else { return };
                let tried = project.clone();
                // (the answers come with no view at hand: a refusal through a channel)
                let (failed, failure) = async_channel::bounded::<String>(2);
                conn::command_result("loom window", "board_add", json!({ "project": project, "title": title, "body": body }), move |answer| {
                    let card = match answer.map(|a| a["card"].as_u64()) {
                        Ok(Some(card)) => card,
                        Ok(None) => {
                            let _ = failed.try_send("The card was added, but loomd didn't say which: its tries didn't start".into());
                            return;
                        }
                        Err(err) => {
                            let _ = failed.try_send(format!("The card couldn't be added: {err}"));
                            return;
                        }
                    };
                    conn::command_result("loom window", "board_tries", json!({ "project": tried, "card": card, "options": vec![json!({}); n] }), move |answer| {
                        if let Err(err) = answer {
                            let _ = failed.try_send(format!("The tries couldn't start: {err}"));
                        }
                    });
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(why) = failure.recv().await {
                        this.update(cx, |a, cx| a.show_error(why, cx)).ok();
                    }
                })
                .detach();
                // (read again every few seconds: the card and its tries show as they come)
                a.open_board(project.clone(), window, cx);
            })
            .detach();
            a.show_overlay(count, window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }
}

/// A prompt as a board card: its first line the title (cut to 60 characters), the whole
/// prompt the body when the title doesn't already say all of it.
fn prompt_card(prompt: &str) -> (String, String) {
    let prompt = prompt.trim();
    let first = prompt.lines().next().unwrap_or_default().trim();
    let mut title: String = first.chars().take(60).collect();
    if title.len() < first.len() {
        title = format!("{}…", title.trim_end());
    }
    let body = if title == prompt { String::new() } else { prompt.to_owned() };
    (title, body)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_prompt_becomes_a_card() {
        assert_eq!(super::prompt_card("  Fix the login bug  "), ("Fix the login bug".to_owned(), String::new()));
        assert_eq!(super::prompt_card("Fix it\nthe form, then the test"), ("Fix it".to_owned(), "Fix it\nthe form, then the test".to_owned()));
        let long = "word ".repeat(20);
        let (title, body) = super::prompt_card(&long);
        assert_eq!(title.chars().count(), 60);
        assert!(title.ends_with('…'));
        assert_eq!(body, long.trim());
        assert_eq!(super::prompt_card("  "), (String::new(), String::new()));
    }
}
