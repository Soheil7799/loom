//! What the agent sends: session updates, tool calls, workflows, and MCP and suggestion toggles.

use super::*;

impl Agent {
    pub(super) fn incoming(self: &Rc<Self>, incoming: Incoming) {
        match incoming {
            Incoming::Exited => {
                if self.conn.borrow().is_some() {
                    self.fail("The agent process ended.");
                }
            }
            Incoming::Call { id, method, params } => match (method.as_str(), id) {
                ("session/update", _) => self.route(&params),
                ("session/request_permission", Some(id)) => self.ask(id, &params),
                ("elicitation/create", Some(id)) => self.elicit(id, &params),
                (_, Some(id)) => {
                    if let Some(conn) = self.conn.borrow().clone() {
                        conn.respond_error(id, -32601, "Method not found");
                    }
                }
                _ => {}
            },
        }
    }

    /// A session update: the main conversation's, or one of its subagents'.
    pub(super) fn route(self: &Rc<Self>, params: &Value) {
        let own = self.session_id();
        match params["sessionId"].as_str() {
            Some(id) if own.as_deref().is_some_and(|own| own != id) => self.sub_update(id, &params["update"]),
            _ => self.update(&params["update"]),
        }
    }

    /// A Workflow tool call's result: the workflow, followed in a card of its own.
    pub(super) fn workflow_launched(self: &Rc<Self>, update: &Value) {
        let Some(tool_id) = update["toolCallId"].as_str() else { return };
        if self.workflows.borrow().iter().any(|w| w.tool_id() == tool_id) {
            return;
        }
        let Some(launch) = crate::workflow::launch_of(update) else { return };
        let weak = Rc::downgrade(self);
        let launched = self.conn.borrow().as_ref().map(Rc::downgrade);
        let alive = Box::new(move || {
            let (Some(agent), Some(launched)) = (weak.upgrade(), launched.as_ref().and_then(|c| c.upgrade())) else { return false };
            agent.conn.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, &launched))
        });
        // Its Stop reaches the card made just below.
        let weak = Rc::downgrade(self);
        let stop_slot: Rc<RefCell<Option<std::rc::Weak<dyn Workflow>>>> = Rc::default();
        let stopping = stop_slot.clone();
        let on_stop = Rc::new(move || {
            if let (Some(agent), Some(run)) = (weak.upgrade(), stopping.borrow().as_ref().and_then(|w| w.upgrade())) {
                agent.stop_workflow(&run);
            }
        });
        let run = self.view.workflow(tool_id, launch, !self.replaying.get(), alive, on_stop);
        *stop_slot.borrow_mut() = Some(Rc::downgrade(&run));
        self.workflows.borrow_mut().push(run);
    }

    /// Stops one of its workflows (its card's Stop): Claude is asked to stop just that task
    /// (its TaskStop tool; its result marks the card). Claude Code's interrupt is no way: it
    /// ends every workflow when it stops a turn, and none when there is no turn.
    pub(super) fn stop_workflow(self: &Rc<Self>, run: &Rc<dyn Workflow>) {
        crate::log::debug!(format!("agent {}", self.id), "stop workflow {}", run.task());
        // The provider stops it itself (no turn of Claude's): its end comes as a task_update.
        if self.tasks.get()
            && let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id())
        {
            let (weak, card) = (Rc::downgrade(self), Rc::downgrade(run));
            conn.request("_session/stop_task", json!({ "sessionId": session, "taskId": run.task() }), move |result| {
                let (Some(agent), Some(run)) = (weak.upgrade(), card.upgrade()) else { return };
                if let Err(err) = result {
                    agent.view.notice(&format!("Could not stop the workflow {}: {}", run.name(), message(&err)), "error");
                    run.stop_unanswered();
                }
            });
            return;
        }
        self.submit_from(format!("Stop the background workflow {} (task {}) with TaskStop. Nothing else.", run.name(), run.task()), Vec::new(), Origin::Loom);
        // Once nothing of that request is left (its turn over, or taken back) and the workflow
        // still runs, Stop is offered again.
        let (weak, card) = (Rc::downgrade(self), Rc::downgrade(run));
        let _ = crate::rt::every(Duration::from_secs(2), move || {
            let (Some(agent), Some(run)) = (weak.upgrade(), card.upgrade()) else { return false };
            if run.done() {
                return false;
            }
            if agent.turn.get() || !agent.queue.borrow().is_empty() || !agent.waiting.borrow().is_empty() {
                return true;
            }
            run.stop_unanswered();
            false
        });
    }

    /// Claude Code's interrupt (Esc during a turn) ends every workflow running in the
    /// background (loom does not ask it to spare them, which only clients that can stop each
    /// one may).
    pub(super) fn workflows_ended_by_cancel(&self) {
        let running: Vec<_> = self.workflows.borrow().iter().filter(|w| !w.done()).cloned().collect();
        running.iter().for_each(|w| w.stopped());
    }

    /// Skills and plugins read again by the session that runs (changed in loom's Claude folder).
    pub fn reload_extensions(&self) {
        if let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) {
            conn.request("_session/reload", json!({ "sessionId": session }), |_| {});
        }
    }

    /// MCP servers: their status (`action` "status"), or one switched on/off or connected
    /// again; the usage popover shows the list after.
    pub fn mcp(self: &Rc<Self>, action: &str, server: &str, enabled: bool) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else {
            self.view.show_mcp(None);
            return;
        };
        // What the user or the agent switches on or off stays so when it starts again.
        if action == "toggle" {
            if enabled {
                self.mcp_on.borrow_mut().insert(server.to_owned());
            } else {
                self.mcp_on.borrow_mut().retain(|s| s != server);
            }
        }
        let weak = Rc::downgrade(self);
        let refresh = action != "status";
        conn.request("_session/mcp", json!({ "sessionId": session, "action": action, "server": server, "enabled": enabled }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            if refresh {
                if let Err(err) = &result {
                    agent.view.notice(&format!("MCP: {}", message(err)), "error");
                }
                agent.mcp("status", "", false);
                return;
            }
            let servers = result.ok().map(|r| {
                r["mcpServers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| Some((s["name"].as_str()?.to_owned(), s["status"].as_str().unwrap_or("").to_owned(), s["error"].as_str().map(str::to_owned))))
                    .collect()
            });
            agent.view.show_mcp(servers);
        });
    }

    /// Claude Code's next-message suggestions switched on or off (Settings), for the session
    /// that runs (a new one is opened with the setting as it is).
    pub fn set_suggestions(&self, on: bool) {
        if let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) {
            conn.request("_session/suggestions", json!({ "sessionId": session, "enabled": on }), |_| {});
        }
        if !on {
            self.view.set_suggestion(None);
        }
    }

    /// Ctrl+B D: what runs in the foreground (a command, a subagent) goes on in the background,
    /// and the turn goes on.
    pub fn background_now(self: &Rc<Self>) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        if !self.turn.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        conn.request("_session/background", json!({ "sessionId": session }), move |result| {
            if let (Err(_), Some(agent)) = (result, weak.upgrade()) {
                agent.view.notice("Sending to the background is not available with this agent program.", "dim");
            }
        });
    }

    /// One of its workflows still runs (its agent must not be suspended meanwhile).
    pub fn workflow_running(&self) -> bool {
        self.workflows.borrow().iter().any(|w| !w.done())
    }

    /// Work of its own runs in the background (a workflow, a command): suspending or closing
    /// it would stop that.
    pub fn background_running(&self) -> bool {
        self.workflow_running() || !self.commands.borrow().is_empty()
    }

    pub(super) fn update(self: &Rc<Self>, update: &Value) {
        self.last_heard.set(phase::now());
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        let lull = self.lull.get().0;
        // Words or a call: the request went through (a retry is over).
        if matches!(kind, "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update") && !self.replaying.get() {
            self.retry.take();
            self.set_lull(match kind {
                "agent_message_chunk" => phase::Lull::Writing,
                "agent_thought_chunk" => phase::Lull::Thinking,
                _ => phase::Lull::Api,
            });
        }
        // Auto mode checking a call: the phase says so while it lasts (it can take a while).
        if kind == "permission_check" && !self.replaying.get() {
            let call = update["toolCallId"].as_str().map(str::to_owned);
            if update["checking"].as_bool() == Some(true) {
                *self.checking.borrow_mut() = call;
            } else if *self.checking.borrow() == call {
                self.checking.take();
            }
        }
        // The call checked went on (it ran, or was refused): its check is over.
        if kind == "tool_call_update" && self.checking.borrow().as_deref() == update["toolCallId"].as_str() {
            self.checking.take();
        }
        // Thinking told only by its size (its words may not stream): thinking all the same.
        if kind == "thinking_tokens" && !self.replaying.get() {
            self.set_lull(phase::Lull::Thinking);
            self.thought.set(update["tokens"].as_u64().unwrap_or(0));
        }
        self.update_kind(kind, update);
        // A streamed piece changes the phase only when it is another kind of piece.
        if !self.replaying.get() && (!matches!(kind, "agent_message_chunk" | "agent_thought_chunk") || self.lull.get().0 != lull) {
            self.phase_check();
        }
    }

    fn update_kind(self: &Rc<Self>, kind: &str, update: &Value) {
        let text = || update["content"]["text"].as_str().unwrap_or("");
        match kind {
            "agent_message_chunk" => {
                self.note_activity();
                if self.turn.get() && !self.replaying.get() {
                    self.reply.borrow_mut().push_str(text());
                }
                self.view.agent_text_with(text(), update["messageId"].as_str());
            }
            "notice" => {
                let line = match update["description"].as_str() {
                    Some(more) => format!("{}: {more}", update["title"].as_str().unwrap_or("Notice")),
                    None => update["title"].as_str().unwrap_or("Notice").to_owned(),
                };
                // (clippy's unwrap_or would pass any severity through, not only these two)
                #[allow(clippy::manual_unwrap_or)]
                let class = match update["severity"].as_str() {
                    Some(severity @ ("error" | "warning")) => severity,
                    _ => "dim",
                };
                self.view.notice(&line, class);
                // An API retry: the phase says it until the request goes through.
                if let Some(said) = update["_meta"]["loom/retry"]["phase"].as_str().filter(|_| !self.replaying.get()) {
                    let until = update["_meta"]["loom/retry"]["delay_ms"].as_i64().map(|ms| phase::now() + (ms + 999) / 1000);
                    *self.retry.borrow_mut() = Some((said.to_owned(), phase::now(), until));
                }
            }
            "compaction_update" => match update["status"].as_str() {
                Some("in_progress") => {
                    if !self.replaying.get() && self.compacting.get().is_none() {
                        self.compacting.set(Some(phase::now()));
                    }
                    self.view.notice("Compacting the conversation…", "dim");
                    self.emit(Event::Compacting);
                }
                Some("completed") => {
                    self.compacting.take();
                    self.view.notice("Compacted: Claude carries on with a summary of what came before.", "dim");
                    self.compactions.set(self.compactions.get() + 1);
                    // Each summary drops detail; by the second one the agent forgets what it was told.
                    if self.compactions.get() >= 2 && !self.replaying.get() {
                        let n = self.compactions.get();
                        self.view.notice(&format!("Compacted {n} times: each summary drops detail. For new work, a new agent with a handoff file remembers better."), "warning");
                    }
                }
                Some("failed") => {
                    self.compacting.take();
                    self.view.notice("Compacting failed.", "error");
                }
                _ => {}
            },
            // The end of a turn Claude started by itself (the CLI's `result` without a prompt).
            "self_turn_ended" => self.end_autonomous(true),
            "agent_thought_chunk" => self.view.thought(text()),
            // Only a replay echoes what was typed; live, the chat already shows it.
            "user_message_chunk" if self.replaying.get() => match update["content"]["type"].as_str() {
                Some("image") => self.view.user_image_data(update["content"]["data"].as_str().unwrap_or("")),
                _ => self.view.user_chunk(text(), update["messageId"].as_str()),
            },
            "tool_call" | "tool_call_update" => {
                self.note_activity();
                self.tool(update);
                if !self.replaying.get() && !self.browsing.get() && crate::provider::uses_browser(update["_meta"]["claudeCode"]["toolName"].as_str().unwrap_or(""), &update["rawInput"]) {
                    self.browsing.set(true);
                    self.emit(Event::Changed);
                }
                self.workflow_launched(update);
                if let Some(task) = crate::workflow::stopped_task(update) {
                    let stopped: Vec<_> = self.workflows.borrow().iter().filter(|w| w.task() == task && !w.done()).cloned().collect();
                    stopped.iter().for_each(|w| w.stopped());
                }
            }
            "plan" => self.view.set_plan(&update["entries"]),
            "subagent_update" => self.subagent_update(update),
            "session_message" => self.session_message(update),
            "available_commands_update" => {
                let commands = update["availableCommands"]
                    .as_array()
                    .map(|all| {
                        all.iter()
                            .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["description"].as_str().unwrap_or("").to_owned())))
                            // Claude Code's own remote control and cloud sessions, which loom never offers.
                            .filter(|(name, _)| !matches!(name.as_str(), "remote-control" | "remote-env"))
                            .collect()
                    })
                    .unwrap_or_default();
                self.view.set_commands(commands);
                self.emit(Event::Changed);
            }
            "current_mode_update" => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    // The session moved by itself (out of plan mode once a plan is approved):
                    // for this session only. A restart goes back to the agent's own mode, so a
                    // move to more (bypass after a plan) never outlives it.
                    *self.mode.borrow_mut() = mode.to_owned();
                }
            }
            "config_option_update" => self.set_config(&update["configOptions"]),
            // What runs in the background: its commands get a row in the strip (each with its
            // Stop) while they run.
            "background_tasks" => {
                let live: Vec<(String, String)> = update["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| t["taskType"] == "local_bash")
                    .filter_map(|t| Some((format!("task:{}:{}", t["taskId"].as_str()?, t["toolCallId"].as_str().unwrap_or("")), t["description"].as_str().unwrap_or("command").to_owned())))
                    .collect();
                // A workflow no longer running there, its end not told yet: stopped (an
                // interrupt), unless a completion is told after all (Progress::ended).
                let running: Vec<&str> = update["tasks"].as_array().into_iter().flatten().filter_map(|t| t["taskId"].as_str()).collect();
                let ended: Vec<_> = self.workflows.borrow().iter().filter(|w| !w.done() && !running.contains(&w.task().as_str())).cloned().collect();
                for run in ended {
                    run.stopped();
                }
                let gone: Vec<String> = self.commands.borrow().keys().filter(|k| !live.iter().any(|(l, _)| l == *k)).cloned().collect();
                for key in gone {
                    self.commands.borrow_mut().remove(&key);
                    self.view.crew_remove(&key);
                }
                for (key, name) in live {
                    let started = *self.commands.borrow_mut().entry(key.clone()).or_insert_with(Instant::now);
                    self.view.crew_set(Crew { key, name, step: "command".to_owned(), at: Instant::now(), started, state: Some("running".to_owned()), ended: None, guessed: false });
                }
                self.emit(Event::Changed);
                self.settle_done(false);
            }
            // A background task ended (done, failed, stopped): a workflow's card says so.
            "task_update" => {
                let task = update["taskId"].as_str().unwrap_or("");
                let ended: Vec<_> = self.workflows.borrow().iter().filter(|w| w.task() == task && !w.done()).cloned().collect();
                let output = update["outputFile"].as_str().filter(|f| !f.is_empty()).map(PathBuf::from);
                for run in ended {
                    run.ended(update["status"].as_str().unwrap_or("completed"), output.clone());
                }
                self.settle_done(false);
            }
            // The provider goes on in a new conversation (a plan carried out in a fresh
            // context): reopened later, that one is read back.
            "session_replaced" => {
                if let Some(id) = update["sessionId"].as_str() {
                    *self.session_id.borrow_mut() = Some(id.to_owned());
                    self.emit(Event::Session);
                }
            }
            "session_info_update" => {
                // The prompt Claude Code predicts next (an empty list: none this turn), shown
                // while suggestions are on.
                if let Some(suggestions) = update["_meta"]["promptSuggestions"]["suggestions"].as_array()
                    && !self.replaying.get()
                    && crate::settings::get().suggest_prompts
                {
                    let text = suggestions.iter().filter_map(|s| s["text"].as_str()).find(|t| !t.trim().is_empty());
                    crate::log::debug!(format!("agent {}", self.id), "prompt suggestion: {text:?}");
                    self.view.set_suggestion(text.map(str::to_owned));
                    self.emit(Event::Changed);
                }
                // A name given by hand stays, but for one given in the agent program (/rename):
                // loom's name is the program's.
                let named_there = update["_meta"]["loom/named"] == true;
                if let Some(title) = update["title"].as_str().filter(|t| !t.is_empty() && (named_there || !self.named.get()) && *t != *self.title.borrow()) {
                    self.named.set(self.named.get() || named_there);
                    *self.title.borrow_mut() = title.to_owned();
                    self.emit(Event::Session);
                    self.emit(Event::Changed);
                }
            }
            "usage_update" => {
                self.recorded.usage_update(update);
                self.view.set_usage(update["used"].as_u64().unwrap_or(0), update["size"].as_u64().unwrap_or(0));
                self.view.set_spend(cost(&update["cost"]), limit(&update["_meta"]["_claude/rateLimit"]));
                if !update["_meta"]["loom/limits"].is_null() {
                    self.view.set_limits(update["_meta"]["loom/limits"].clone());
                }
                let context = &update["_meta"]["loom/context"];
                let parts = context["parts"].as_array().into_iter().flatten().filter_map(|p| Some((p["name"].as_str()?.to_owned(), p["tokens"].as_u64()?))).collect();
                self.view.set_context_parts(parts, context["autoCompactAt"].as_u64());
                // A turn's end says what it used: kept for the usage history.
                if let Some(turn) = update["_meta"]["loom/turn"].as_array()
                    && !self.replaying.get()
                {
                    crate::usage_history::record(&self.project, &self.title(), turn);
                }
            }
            _ => {}
        }
    }

    pub(super) fn tool(self: &Rc<Self>, update: &Value) {
        let hook = self.on_tool.borrow().clone().filter(|_| !self.replaying.get());
        if let Some(hook) = hook {
            hook(update);
        }
        self.view.tool(update);
        let id = update["toolCallId"].as_str().unwrap_or("").to_owned();

        // Where it works: the repos of the files it reads and writes.
        let absolute = |p: &str| {
            let p = Path::new(p);
            if p.is_absolute() { p.to_owned() } else { self.cwd.join(p) }
        };
        for location in update["locations"].as_array().into_iter().flatten() {
            if let Some(path) = location["path"].as_str() {
                self.touched(&absolute(path));
            }
        }
        for item in update["content"].as_array().into_iter().flatten() {
            if let Some(path) = item["path"].as_str() {
                self.touched(&absolute(path));
            }
        }
        // A finished edit or command changes the repo's status.
        if update["status"].as_str() == Some("completed") {
            self.repo_changed();
        }

        // Files: noted from the diffs, kept once the call completes.
        if let Some(content) = update["content"].as_array() {
            let writes: Vec<(PathBuf, Mark)> = content
                .iter()
                .filter(|c| c["type"].as_str() == Some("diff"))
                .filter_map(|c| {
                    let path = Path::new(c["path"].as_str()?);
                    let path = if path.is_absolute() { path.to_owned() } else { self.cwd.join(path) };
                    Some((path, if c["oldText"].is_null() { Mark::Created } else { Mark::Changed }))
                })
                .collect();
            if !writes.is_empty() {
                self.planned.borrow_mut().insert(id.clone(), writes);
            }
        }
        match update["status"].as_str() {
            Some("completed") => {
                if let Some(writes) = self.planned.borrow_mut().remove(&id) {
                    let mut files = self.files.borrow_mut();
                    if !self.replaying.get() {
                        let mut turn = self.turn_files.borrow_mut();
                        for (path, _) in &writes {
                            if !turn.contains(path) {
                                turn.push(path.clone());
                            }
                            crate::aware::edited(self, path);
                        }
                    }
                    for (path, mark) in writes {
                        match files.iter().position(|(p, _)| *p == path) {
                            // Created stays created; the newest change goes on top.
                            Some(i) => {
                                let (p, old) = files.remove(i);
                                files.insert(0, (p, if old == Mark::Created { old } else { mark }));
                            }
                            None => files.insert(0, (path, mark)),
                        }
                    }
                    drop(files);
                    if !self.replaying.get() {
                        self.wrote.set(true);
                        self.emit(Event::Files);
                    }
                }
            }
            Some("failed") => {
                self.planned.borrow_mut().remove(&id);
            }
            _ => {}
        }

        // A command's output stays with its tool call (the tray is for loom_run's jobs, the
        // ones meant to be watched). A replay has none to show.
        if self.replaying.get() {
            return;
        }
        let meta = &update["_meta"];
        if let Some(data) = meta["terminal_output_delta"]["data"].as_str().or_else(|| meta["terminal_output"]["data"].as_str()) {
            self.view.tool_output(&id, data);
        }
        if meta.get("terminal_exit").is_some_and(|e| !e.is_null()) {
            self.view.tool_exit(&id, meta["terminal_exit"]["exit_code"].as_i64());
        }
    }
}
