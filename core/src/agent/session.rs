//! Starting an agent: its process, its session (opened, loaded, read back) and its options and modes.

use super::*;

impl Agent {
    /// Starts the process and opens (or resumes) the session. Nothing if already running.
    pub fn start(self: &Rc<Self>) {
        if self.conn.borrow().is_some() {
            return;
        }
        // quiet from now, not since it last spoke before resting (stalled)
        self.last_heard.set(Instant::now());
        crate::log::debug!(format!("agent {}", self.id), "start in {} (session {:?})", self.cwd.display(), self.session_id());
        // A read-back under way is not this start's: its replay mark goes with it (the start
        // sets its own when it replays; one that fails here leaves none behind).
        if self.reading_back.replace(false) {
            self.replaying.set(false);
        }
        // A project whose own settings would run what loom can't turn off: not started
        // until the user trusts it (trust.rs).
        if let Some(crate::trust::Guard::Refuse(why)) = crate::trust::guard(&self.cwd) {
            return self.fail(&why);
        }
        self.readings.set(self.readings.get() + 1);
        let weak = Rc::downgrade(self);
        let conn = match Conn::spawn(&self.cwd, Some(self.id), move |incoming| {
            if let Some(agent) = weak.upgrade() {
                agent.incoming(incoming);
            }
        }) {
            Ok(conn) => conn,
            Err(err) => {
                // Spawning in a folder that is gone fails like a missing program: say which.
                let text = if !self.cwd.is_dir() {
                    format!("Could not start: this agent's folder no longer exists ({}). Its conversation is kept; resume it from the project page in a folder that exists.", self.cwd.display())
                } else {
                    format!("Could not start Claude Code ({}): {err}", provider::program())
                };
                if self.cwd.is_dir() {
                    self.offer_retry(&text);
                } else {
                    self.view.notice(&text, "error");
                }
                self.set_status(Status::Failed);
                return;
            }
        };
        *self.conn.borrow_mut() = Some(conn.clone());
        self.ready.set(false);
        self.status.set(Status::Starting);
        self.emit(Event::Changed);
        let params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
                // Commands' output comes as display terminals (shown in the job tray).
                "_meta": { "terminal_output_delta": true },
                // Retries, warnings and compaction come as their own updates, not as text.
                "session": { "notices": {}, "compaction": {} },
                // Claude Code's questions (AskUserQuestion) and MCP servers' come as forms.
                "elicitation": { "form": {}, "url": {} },
                // Each subagent as a session of its own: its state, its conversation, its stop.
                "subagents": {}
            },
            "clientInfo": { "name": "loom", "version": env!("CARGO_PKG_VERSION") }
        });
        let weak = Rc::downgrade(self);
        conn.request("initialize", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    agent.can_resume.set(!result["agentCapabilities"]["sessionCapabilities"]["resume"].is_null());
                    agent.tasks.set(result["agentCapabilities"]["_meta"]["loom"]["tasks"].as_bool() == Some(true));
                    agent.open_session();
                }
                Err(err) => agent.fail(&format!("The agent did not start: {}", message(&err))),
            }
        });
    }

    /// The session's parameters: folder, loom's MCP server, the extra folders.
    pub(super) fn session_params(&self) -> Value {
        // loom's own Claude folder (skills, agents, commands, hooks for its agents only).
        // Claude Code's own compaction of an idle session is off: loom compacts only when it
        // suspends an agent, never one the user keeps awake or has open (Settings → Agents).
        let mut params = json!({
            "cwd": self.cwd.to_string_lossy(),
            "mcpServers": self.mcp_servers(),
            "_meta": { "claudeCode": { "options": {
                "plugins": crate::plugin::session_plugins(),
                "settings": { "idleCompaction": false },
                // Claude Code's guess of the next message, only when it is to be shown.
                "promptSuggestions": crate::settings::get().suggest_prompts,
            } } },
        });
        if let Some(extra) = self.extra_options.borrow().as_object() {
            for (key, value) in extra {
                params["_meta"]["claudeCode"]["options"][key] = value.clone();
            }
        }
        // A project nobody trusted: what its own settings would run turned off (trust.rs),
        // said once to whoever reads this conversation.
        if let Some(crate::trust::Guard::Off(off, said)) = crate::trust::guard(&self.cwd) {
            let options = &mut params["_meta"]["claudeCode"]["options"];
            if !options["settings"].is_object() {
                options["settings"] = json!({});
            }
            if let Some(settings) = options["settings"].as_object_mut() {
                // merged into what is there (an env or permissions of its own stays)
                for (key, value) in off {
                    match (settings.get_mut(&key).and_then(Value::as_object_mut), value) {
                        (Some(mine), Value::Object(more)) => mine.extend(more),
                        (_, value) => {
                            settings.insert(key, value);
                        }
                    }
                }
            }
            if !self.trust_said.replace(true) {
                self.view.notice(&said, "warning");
            }
        }
        // The session starts in its mode (--permission-mode), not in Claude Code's own config's
        // to be switched a moment later (a message sent meanwhile would run in that one).
        let mode = self.start_mode();
        if !mode.is_empty() {
            params["_meta"]["claudeCode"]["options"]["permissionMode"] = json!(mode);
        }
        let dirs = self.dirs.borrow();
        if !dirs.is_empty() {
            params["additionalDirectories"] = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>().into();
        }
        params
    }

    pub(super) fn open_session(self: &Rc<Self>) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let session = self.session_id.borrow().clone();
        let weak = Rc::downgrade(self);
        // Woken from an idle suspend, the view still holds the conversation: resume it as it
        // is (no replay, nothing cleared).
        if let Some(session) = session.clone().filter(|_| self.can_resume.get() && self.view.has_messages() && self.whole.get()) {
            let mut params = self.session_params();
            params["sessionId"] = session.into();
            conn.request("session/resume", params, move |result| {
                let Some(agent) = weak.upgrade() else { return };
                match result {
                    Ok(result) => agent.session_ready(&result),
                    Err(_) => {
                        agent.can_resume.set(false);
                        agent.open_session();
                    }
                }
            });
            return;
        }
        if let Some(session) = session {
            // The conversation comes back as updates; start from an empty view.
            self.empty_view();
            self.replaying.set(true);
            // A compacted conversation is replayed from its summary on: what came before is
            // read from Claude Code's own file of it and shown first (off the main thread).
            let (weak, id, asked) = (Rc::downgrade(self), session.clone(), Rc::downgrade(&conn));
            crate::rt::spawn_local(async move {
                let earlier = crate::rt::spawn_blocking(move || crate::compacted::earlier(&id, EARLIER)).await.unwrap_or_default();
                let Some(agent) = weak.upgrade() else { return };
                // Restarted meanwhile, or another conversation opened: not this one's any more.
                let same = asked.upgrade().is_some_and(|c| agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &c)));
                if !same || agent.session_id().as_deref() != Some(session.as_str()) {
                    return;
                }
                agent.show_earlier(earlier);
                agent.load_session(session);
            });
            return;
        }
        self.replaying.set(false);
        conn.request("session/new", self.session_params(), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    agent.whole.set(true);
                    *agent.session_id.borrow_mut() = result["sessionId"].as_str().map(str::to_owned);
                    agent.emit(Event::Session);
                    agent.session_ready(&result);
                }
                Err(err) => agent.fail(&format!("Could not open a session: {}", message(&err))),
            }
        });
    }

    /// What a compacted conversation said before (it is not in its replay).
    pub(super) fn show_earlier(&self, (earlier, left_out): (Vec<crate::compacted::Said>, usize)) {
        use crate::compacted::Said;
        if earlier.is_empty() {
            return;
        }
        if left_out > 0 {
            self.view.notice(&format!("{left_out} earlier messages are not shown (they are kept in Claude Code's own file of this conversation)."), "dim");
        }
        for said in earlier {
            match said {
                Said::User(text) => self.view.user(&text),
                Said::Agent(text) => self.view.agent_text_with(&text, None),
                Said::Compacted(when) => self.view.notice(&format!("Compacted here{}.", when_said(&when)), "dim"),
            }
        }
        self.view.notice("Compacted: Claude carries on with a summary of the above (it does not see the above itself).", "dim");
    }

    /// Its conversation read back into its view (and so into the API) without starting it: a
    /// client following a resting agent sees what was said (loomd; the window replays when an
    /// agent starts). Nothing if it runs, has no conversation, or shows it already. Started
    /// later, it resumes over what was read back.
    pub fn read_back(self: &Rc<Self>) {
        if self.conn.borrow().is_some() || self.replaying.get() || self.view.has_messages() {
            return;
        }
        let Some(session) = self.session_id() else { return };
        self.replaying.set(true);
        self.reading_back.set(true);
        let reading = self.readings.get() + 1;
        self.readings.set(reading);
        let (weak, cwd) = (Rc::downgrade(self), self.cwd.clone());
        crate::rt::spawn_local(async move {
            let read = session.clone();
            let back = crate::rt::spawn_blocking(move || {
                let back = (crate::compacted::earlier(&read, EARLIER), provider::read_back(&read, &cwd));
                // Reading a long conversation's file peaks at hundreds of MB; glibc keeps what
                // was freed unless asked to give it back.
                #[cfg(target_env = "gnu")]
                // SAFETY: malloc_trim only returns free memory to the system.
                unsafe {
                    libc::malloc_trim(0);
                }
                back
            })
            .await;
            let Some(agent) = weak.upgrade() else { return };
            // Started meanwhile (even if stopped since), or read back again: not this one's.
            if agent.readings.get() != reading || agent.conn.borrow().is_some() {
                return;
            }
            agent.reading_back.set(false);
            let Ok((earlier, Some(updates))) = back else {
                agent.replaying.set(false);
                return;
            };
            // Fed in as a replay (nothing in it is news: no unseen mark, no notification).
            agent.show_earlier(earlier);
            for update in updates {
                agent.route(&json!({ "sessionId": session, "update": update }));
            }
            agent.replaying.set(false);
            agent.whole.set(true);
            // What was streaming when it was said is whole now.
            agent.recorded.transcript.borrow_mut().settle();
            agent.emit(Event::Files);
        });
    }

    /// Reads its conversation back whenever a client follows it while it rests (`read_back`).
    pub fn read_back_when_followed(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        crate::api::hub().store(&conversation(self.id)).on_subscribe(move |_| {
            if let Some(agent) = weak.upgrade() {
                crate::rt::idle_once(move || agent.read_back());
            }
        });
    }

    pub(super) fn load_session(self: &Rc<Self>, session: String) {
        let Some(conn) = self.conn.borrow().clone() else { return };
        let (weak, asked) = (Rc::downgrade(self), Rc::downgrade(&conn));
        {
            let mut params = self.session_params();
            params["sessionId"] = session.into();
            conn.request("session/load", params, move |result| {
                let Some(agent) = weak.upgrade() else { return };
                // Stopped meanwhile (or its process ended): that already dealt with the view.
                if !asked.upgrade().is_some_and(|c| agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &c))) {
                    return;
                }
                let result = match result {
                    // A session that never got a prompt is never saved: nothing was lost.
                    Err(err) if !message(&err).contains("not found") => {
                        // Anything else keeps the session, to try again later (fail drops what
                        // was read back, so that start reads it back whole).
                        agent.fail(&format!("Could not resume this conversation: {}", message(&err)));
                        return;
                    }
                    other => other,
                };
                agent.replaying.set(false);
                agent.whole.set(true);
                agent.emit(Event::Files);
                // The view was cleared for the replay: what was typed meanwhile goes back.
                for (text, images) in agent.queue.borrow().iter() {
                    agent.view.user(text);
                    agent.view.user_images(images);
                }
                match result {
                    Ok(result) => agent.session_ready(&result),
                    Err(_) => {
                        *agent.session_id.borrow_mut() = None;
                        agent.open_session();
                    }
                }
            });
        }
    }

    /// loom's own MCP server (`loom mcp`), told how to reach this app and which agent it
    /// serves: its tools run jobs in the tray, open files for the user, notify.
    /// With Settings' DevTools choice, also Chrome's DevTools MCP, for the project's browser
    /// (browser.rs: it connects when first used, once loom_browser started it).
    pub(super) fn mcp_servers(&self) -> Value {
        let (Some(socket), Some(exe)) = (crate::control::current(), crate::paths::loom_program()) else { return json!([]) };
        let mut servers = vec![json!({
            "name": "loom",
            "command": exe.to_string_lossy(),
            "args": ["mcp"],
            "env": [
                { "name": "LOOM_SOCKET", "value": socket.to_string_lossy() },
                { "name": "LOOM_AGENT", "value": self.id.to_string() }
            ]
        })];
        if crate::settings::get().browser_devtools {
            let url = format!("http://127.0.0.1:{}", crate::browser::port_of(&self.project));
            // Pinned (what runs is what was checked), and nothing sent to Google.
            servers.push(json!({ "name": "loom-browser", "command": "npx", "args": ["-y", "chrome-devtools-mcp@1.13.0", "--browser-url", url, "--no-usage-statistics", "--no-performance-crux"], "env": [] }));
            servers[0]["env"].as_array_mut().expect("env").push(json!({ "name": "LOOM_BROWSER_DEVTOOLS", "value": "1" }));
        }
        json!(servers)
    }

    /// Shows the session's settings (model, effort…) as pickers in the header.
    pub(super) fn set_config(self: &Rc<Self>, options: &Value) {
        if !options.is_array() {
            return;
        }
        *self.config.borrow_mut() = options.clone();
        self.emit(Event::Changed);
    }

    /// The session's settings (configOptions: model, effort…): as the agent gave them while
    /// it runs; resting, as it will start (`as_it_starts`), so what shows is what it gets.
    pub fn options(&self) -> Value {
        let config = self.config.borrow().clone();
        if self.ready.get() { config } else { as_it_starts(config, &self.chosen.borrow(), &crate::settings::get().default_options) }
    }

    /// The messages waiting for the turn's end (`unqueue` takes one back).
    pub fn queued(&self) -> Vec<String> {
        self.waiting.borrow().iter().map(|(t, _)| t.clone()).collect()
    }

    /// A turn under way that has said nothing for `quiet` (a tool running is not quiet).
    pub fn stalled(&self, quiet: Duration) -> bool {
        self.is_busy() && self.last_heard.get().elapsed() >= quiet && !crate::api::hub().store(&conversation(self.id)).items().iter().any(|e| e["kind"] == "tool" && matches!(e["status"].as_str(), Some("pending" | "streaming")))
    }

    /// The user's choice of a session setting: kept as this agent's own (back at the settings'
    /// default, it follows the default again), and applied now if it runs, else when it starts.
    pub fn set_option(self: &Rc<Self>, id: &str, value: &str) {
        let default = crate::settings::get().default_options.get(id).cloned();
        {
            let mut chosen = self.chosen.borrow_mut();
            if !chosen.is_object() {
                *chosen = json!({});
            }
            if default.as_deref() == Some(value) {
                chosen.as_object_mut().map(|c| c.remove(id));
            } else {
                chosen[id] = json!(value);
            }
        }
        let running = self.ready.get() && self.conn.borrow().is_some();
        if running {
            self.apply_option(id, value);
        } else {
            // Resting: the setting shown as chosen now; the session gets it as it starts.
            let mut config = self.config.borrow().clone();
            for option in config.as_array_mut().into_iter().flatten() {
                if option["id"] == id {
                    option["currentValue"] = json!(value);
                }
            }
            self.set_config(&config);
        }
    }

    /// Its own choices (or else the settings' defaults) given to the session that just
    /// started, where they differ from what it has and it offers them.
    pub(super) fn apply_chosen(self: &Rc<Self>) {
        let defaults = crate::settings::get().default_options;
        let chosen = self.chosen.borrow().clone();
        let config = self.config.borrow().clone();
        for option in config.as_array().into_iter().flatten() {
            // (the mode goes by set_mode, as session_ready asks it)
            let Some(id) = option["id"].as_str().filter(|id| *id != "mode") else { continue };
            let wanted = chosen[id].as_str().map(str::to_owned).or_else(|| defaults.get(id).cloned());
            let Some(wanted) = wanted.filter(|w| option["currentValue"].as_str() != Some(w)) else { continue };
            if option_values(option).contains(&wanted) {
                self.apply_option(id, &wanted);
            }
        }
    }

    /// The ids of the settings it has a choice of its own for.
    pub fn chosen_options(&self) -> Vec<String> {
        self.chosen.borrow().as_object().map(|c| c.keys().cloned().collect()).unwrap_or_default()
    }

    pub(super) fn apply_option(self: &Rc<Self>, id: &str, value: &str) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else { return };
        let weak = Rc::downgrade(self);
        let name = id.to_owned();
        conn.request("session/set_config_option", json!({ "sessionId": session, "configId": id, "value": value }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => agent.set_config(&result["configOptions"]),
                Err(err) => agent.view.notice(&format!("Could not change {name}: {}", message(&err)), "error"),
            }
        });
    }

    pub(super) fn session_ready(self: &Rc<Self>, result: &Value) {
        self.set_config(&result["configOptions"]);
        self.apply_chosen();
        if let Some(modes) = result.get("modes").filter(|m| !m.is_null()) {
            *self.modes.borrow_mut() = modes["availableModes"]
                .as_array()
                .map(|all| all.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            if let Some(current) = modes["currentModeId"].as_str() {
                *self.mode.borrow_mut() = current.to_owned();
            }
        }
        self.ready.set(true);
        self.refresh_status();
        // Every start (new, woken, retried): its own mode, else Settings' default (given at
        // launch too; asked again here should the session not have taken it).
        let wanted = self.start_mode();
        if !wanted.is_empty() && *self.mode.borrow() != wanted && self.modes.borrow().contains(&wanted) {
            self.set_mode(&wanted);
        }
        self.mcp_start_off();
        self.send_next();
    }

    /// The user's own tool servers (set for every project) switched off for this agent, but
    /// those it wants: each agent runs only what it needs (Settings: mcp_on_demand). Claude
    /// Code keeps "off" for the folder, so later sessions there don't start them at all.
    pub(super) fn mcp_start_off(self: &Rc<Self>) {
        if !crate::settings::get().mcp_on_demand {
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let optional = crate::provider::user_mcp_servers();
        if optional.is_empty() {
            return;
        }
        let wanted = self.mcp_on.borrow().clone();
        let asker = conn.clone();
        conn.request("_session/mcp", json!({ "sessionId": session, "action": "status" }), move |result| {
            let Ok(status) = result else { return };
            for server in status["mcpServers"].as_array().into_iter().flatten() {
                let Some(name) = server["name"].as_str().filter(|n| optional.iter().any(|o| o == n)) else { continue };
                let on = server["status"].as_str() != Some("disabled");
                let want = wanted.contains(name);
                if on != want {
                    asker.request("_session/mcp", json!({ "sessionId": session, "action": "toggle", "server": name, "enabled": want }), |_| {});
                }
            }
        });
    }

    /// One of the user's own tool servers switched on for this agent (it asked: loom_mcp_on),
    /// kept on when it starts again.
    pub fn mcp_wanted(self: &Rc<Self>, server: &str) -> Result<(), String> {
        let optional = crate::provider::user_mcp_servers();
        if !optional.iter().any(|s| s == server) {
            return Err(format!("no tool server named {server} (the user's are: {})", optional.join(", ")));
        }
        self.mcp("toggle", server, true);
        Ok(())
    }

    /// Switches the session's mode (the agent's own is kept by `choose_mode`, not here).
    pub(super) fn set_mode(self: &Rc<Self>, mode: &str) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else { return };
        let weak = Rc::downgrade(self);
        let next = mode.to_owned();
        conn.request("session/set_mode", json!({ "sessionId": session, "modeId": next }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(_) => {
                    // Its options say so too (session/set_mode answers with none).
                    let mut config = agent.config.borrow().clone();
                    for option in config.as_array_mut().into_iter().flatten().filter(|o| o["id"] == "mode") {
                        option["currentValue"] = json!(next);
                    }
                    *agent.config.borrow_mut() = config;
                    *agent.mode.borrow_mut() = next.clone();
                    // In `agents` too.
                    agent.emit(Event::Changed);
                }
                Err(err) => agent.view.notice(&format!("Could not change mode: {}", message(&err)), "error"),
            }
        });
    }
}
