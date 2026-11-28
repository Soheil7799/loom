//! Ctrl+Shift+P: everything loom does, by name. loom's actions with their keys; the agent in
//! front (keep awake, suspend, restart, its mode, model and effort, Claude's commands, find,
//! stop); each project and each agent (a page of what can be done with it); the jobs; every
//! setting (a switch toggled in place, a choice on a page of its own); and, with something
//! typed that matches nothing, "Ask the agent". Fuzzy, the recently used first (picker.rs).

use std::path::PathBuf;

use gpui::{AppContext, Context, Entity, Window};
use loom_core::window::conn;
use serde_json::{Value, json};

use super::{Agents, PALETTE};
use crate::picker::{Item, Picked, Picker};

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
        if self.settings()["away_until"].as_u64().unwrap_or(0) > super::Agents::now() {
            items.push(Item::new("away-end", "End away mode (agents ask you again)").group("loom"));
        }
        // Each project and each agent: a page of what can be done with it.
        for p in self.projects().iter() {
            let path = p.path.to_string_lossy();
            items.push(Item::new(format!("project:{path}"), format!("{}…", p.name)).group("Projects").keywords("project folder"));
            items.push(Item::new(format!("new:{path}"), format!("New agent in {}", p.name)).group("Projects"));
            items.push(Item::new(format!("board:{path}"), format!("{}: board and past conversations", p.name)).group("Projects").keywords("kanban cards resume history"));
        }
        for a in self.agents().iter() {
            items.push(Item::new(format!("agent:{}", a.id), format!("{} · {}", a.title, a.project_name)).group("Agents").keywords("go to switch"));
        }
        // The project's jobs.
        for job in self.tray.read(cx).jobs() {
            let (id, name) = (job["id"].as_str().unwrap_or_default(), job["name"].as_str().or(job["command"].as_str()).unwrap_or("job"));
            let state = if job["status"] == "exited" { "finished" } else { "running" };
            items.push(Item::new(format!("job:{id}"), format!("{name} ({state})…")).group("Jobs").keywords("tray command terminal"));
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
        for page in crate::settings::Settings::pages() {
            items.push(Item::new(format!("page:{page}"), format!("Settings: {page}")).group("Settings").keywords("preferences options"));
        }
        let picker = cx.new(|cx| Picker::new("Every action", items, window, cx).remembering("palette").fallback("Ask the agent"));
        cx.subscribe_in(&picker, window, |a, picker, Picked(id): &Picked, window, cx| {
            if a.run_palette(id, picker.clone(), window, cx) {
                a.close_overlay(window, cx);
            }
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
        out.push(Item::new(format!("a:rename:{id}"), "Rename…").group(group).key(Some("F2".into())));
        if item["status"] != "suspended" && !busy {
            out.push(Item::new(format!("a:suspend:{id}"), "Suspend (free its memory)").group(group).keywords("sleep rest"));
        }
        if !busy {
            out.push(Item::new(format!("a:restart:{id}"), "Restart").group(group).keywords("reload"));
        }
        out.push(Item::new(format!("a:copy:{id}"), "Copy its folder's path").group(group));
        out.push(Item::new(format!("a:files:{id}"), "Open its folder in the file manager").group(group));
        out.push(Item::new(format!("a:close:{id}"), "Close it").group(group).key(Some("Ctrl+W".into())).danger());
        out
    }

    /// What can be done with project `path`.
    fn project_items(&self, path: &str) -> Vec<Item> {
        let collapsed = self.projects().iter().any(|p| p.path.to_string_lossy() == path && p.collapsed);
        vec![
            Item::new(format!("new:{path}"), "New agent here"),
            Item::new(format!("board:{path}"), "Board and past conversations"),
            Item::new(format!("term:{path}"), "Scratch terminal here"),
            Item::new(format!("p:files:{path}"), "Open in the file manager"),
            Item::new(format!("p:copy:{path}"), "Copy its path"),
            Item::new(format!("p:fold:{path}"), if collapsed { "Show its agents" } else { "Hide its agents" }),
            Item::new(format!("p:up:{path}"), "Move up in the sidebar"),
            Item::new(format!("p:down:{path}"), "Move down in the sidebar"),
            Item::new(format!("p:remove:{path}"), "Remove from the sidebar").danger(),
        ]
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
            "quit" => cx.quit(),
            "away-end" => conn::command("loom window", "set_settings", json!({ "changes": { "away_until": 0 } })),
            "agent" => {
                let Ok(agent) = rest.parse::<u32>() else { return true };
                let title = self.agents().iter().find(|a| a.id == agent).map_or_else(|| "The agent".to_owned(), |a| a.title.clone());
                return push(title, self.agent_items(agent, false, cx), cx);
            }
            "project" => {
                let name = self.projects().iter().find(|p| p.path.to_string_lossy() == rest).map_or_else(|| rest.to_owned(), |p| p.name.clone());
                return push(name, self.project_items(rest), cx);
            }
            "new" => conn::command("loom window", "new_agent", json!({ "folder": rest })),
            "board" => self.open_board(PathBuf::from(rest), window, cx),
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
                    "rename" => {
                        self.close_overlay(window, cx);
                        self.focus(agent, window, cx);
                        self.rename_agent(agent, window, cx);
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
                return push(job["name"].as_str().or(job["command"].as_str()).unwrap_or("The job").to_owned(), items, cx);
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
}
