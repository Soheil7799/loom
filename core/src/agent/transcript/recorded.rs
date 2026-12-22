//! `Recorded`: an agent's view that also keeps its conversation as a `Transcript`, and the
//! account's usage limits it publishes.

use super::*;

/// An agent's view that also keeps its conversation in a `Transcript`: everything else goes on
/// to the view it wraps untouched.
pub struct Recorded {
    pub transcript: Rc<RefCell<Transcript>>,
    /// Its usage as last told: `{used, size}` of its context, `cost` (as "$0.42").
    pub usage: RefCell<Value>,
    /// Its id in the core API's `usage`, once published.
    pub(super) agent: RefCell<Option<String>>,
    /// The buttons of notices that have one, by entry (`press`); a choice's goes once pressed.
    actions: RefCell<std::collections::HashMap<String, (Rc<dyn Fn()>, bool)>>,
    /// Its slash commands as the agent gave them (name, what it does), and the next message
    /// it suggests: for a client's composer (`inputs`).
    pub commands: RefCell<Vec<(String, String)>>,
    pub suggestion: RefCell<Option<String>>,
    /// Bumped each time it opens a job for the user (`jobs_shown`).
    shown: std::cell::Cell<u64>,
    /// What is in its input, not sent yet.
    draft: RefCell<String>,
    /// Pictures of messages taken back (blob ids), for the input to attach again.
    draft_images: RefCell<Vec<String>>,
    /// A new id each time messages are put back in the draft (and for each loomd): a client
    /// that last saw another one has not read them yet.
    draft_returned: RefCell<String>,
}

/// The core API's `usage` resource: the account's limits (`{id: "account", kind: "account",
/// plan, windows: [{kind, utilization, resets_at, seen_at}]}`) and each agent's
/// (`{id: <agent>, kind: "agent", used, size, cost: {amount, currency}, limit: {kind,
/// utilization, resets_at}}`: its context's tokens, what the conversation cost, and the
/// account window Claude Code last reported with it). A share is 0.33 for 33%.
pub(super) const USAGE: &str = "usage";

/// The account's limits (as merged here) as `usage`'s account item.
pub(super) fn account_item(limits: &Value) -> Value {
    let windows: Vec<Value> = limits["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| {
            json!({
                "kind": w["kind"],
                "utilization": w["utilization"],
                "resets_at": w["resetsAt"].as_i64().map_or(Value::Null, crate::api::time),
                "seen_at": w["seenAt"].as_i64().map_or(Value::Null, crate::api::time),
            })
        })
        .collect();
    json!({ "id": "account", "kind": "account", "plan": limits["plan"], "windows": windows })
}

impl Drop for Recorded {
    fn drop(&mut self) {
        if let Some(store) = &self.transcript.borrow().store {
            crate::api::close(store.name());
        }
        if let Some(id) = self.agent.get_mut().take() {
            crate::api::remove_item(USAGE, &id);
        }
    }
}

impl Recorded {
    /// Agent `id`'s: published in the core API, as `conversation/<id>` and in `usage`.
    pub fn publish(&self, id: u32) {
        self.transcript.borrow_mut().publish_to(crate::api::hub().store(&super::super::conversation(id)));
        *self.agent.borrow_mut() = Some(id.to_string());
        // its subagents' list there from the start (empty), to follow before any comes
        crate::api::hub().store(&format!("crew/{id}"));
        crate::api::hub().store(&format!("plan/{id}"));
        crate::api::hub().store(&crate::todo::resource(id));
        crate::api::hub().store(&format!("workflows/{id}"));
        // shared by every agent, there from the first one on
        crate::api::hub().store("mcp");
        crate::api::hub().store("jobs_shown");
        crate::api::hub().store("uris_shown");
        let usage = crate::api::hub().store(USAGE);
        let account = account_limits();
        if !account.is_null() && usage.get("account").is_none() {
            usage.upsert(account_item(&account));
        }
    }

    /// A notice with a button: `button` in its entry, pressed through the API (`press`).
    fn with_button(&self, text: &str, button: &str, action: Rc<dyn Fn()>, once: bool) {
        let mut transcript = self.transcript.borrow_mut();
        let i = transcript.push(json!({ "kind": "notice", "text": text, "class": "", "button": button }));
        let id = transcript.meta[i].id.clone();
        self.actions.borrow_mut().insert(id, (action, once));
    }

    /// Presses the button of notice `entry`; false if it has none (any more). A choice's
    /// button goes from its entry once pressed (as the window's does).
    pub fn press(&self, entry: &str) -> bool {
        let Some((action, once)) = self.actions.borrow().get(entry).cloned() else { return false };
        if once {
            self.actions.borrow_mut().remove(entry);
            let mut transcript = self.transcript.borrow_mut();
            if let Some(i) = transcript.meta.iter().position(|m| m.id == entry) {
                transcript.change(i, |e| e["button"] = Value::Null);
            }
        }
        action();
        true
    }

    /// Its subagents in the core API (`crew/<agent>`), once it is published.
    fn crew(&self) -> Option<Store> {
        self.agent.borrow().as_ref().map(|id| crate::api::hub().store(&format!("crew/{id}")))
    }

    /// A usage report from the agent (`usage_update`): its item in `usage`.
    pub fn usage_update(&self, update: &Value) {
        let Some(id) = self.agent.borrow().clone() else { return };
        let info = &update["_meta"]["_claude/rateLimit"];
        let limit = if info["utilization"].is_number() {
            json!({ "kind": info["rateLimitType"], "utilization": info["utilization"], "resets_at": info["resetsAt"].as_i64().map_or(Value::Null, crate::api::time) })
        } else {
            Value::Null
        };
        let cost = if update["cost"]["amount"].is_number() { json!({ "amount": update["cost"]["amount"], "currency": update["cost"]["currency"].as_str().unwrap_or("USD") }) } else { Value::Null };
        let store = crate::api::hub().store(USAGE);
        // What fills its context, as last told, kept.
        let parts = store.get(&id).map(|old| (old["parts"].clone(), old["compacts_at"].clone())).unwrap_or_default();
        store.upsert(json!({ "id": id, "kind": "agent", "used": update["used"].as_u64().unwrap_or(0), "size": update["size"].as_u64().unwrap_or(0), "cost": cost, "limit": limit, "parts": parts.0, "compacts_at": parts.1 }));
    }

    /// A message is being sent from loom: pictures that follow belong to it, not to the last.
    pub fn message_starts(&self) {
        self.transcript.borrow_mut().said = None;
    }

    pub fn new() -> Recorded {
        let transcript = Transcript { epoch: crate::rt::uuid(), ..Transcript::default() };
        Recorded { transcript: Rc::new(RefCell::new(transcript)), usage: RefCell::new(json!({})), agent: RefCell::default(), actions: RefCell::default(), commands: RefCell::default(), suggestion: RefCell::default(), shown: std::cell::Cell::new(0), draft: RefCell::default(), draft_images: RefCell::default(), draft_returned: RefCell::new(crate::rt::uuid()) }
    }

    /// Messages taken back: before what is in the draft, a blank line between each (as the
    /// window's input has them).
    fn put_back(&self, messages: Vec<(String, Vec<Png>)>) {
        let mut parts: Vec<String> = messages.iter().map(|(t, _)| t).filter(|t| !t.trim().is_empty()).cloned().collect();
        let draft = self.draft.borrow().clone();
        if !draft.trim().is_empty() {
            parts.push(draft);
        }
        *self.draft.borrow_mut() = parts.join("\n\n");
        // their pictures too: kept as blobs, for the input to attach again
        let images = messages.into_iter().flat_map(|(_, images)| images).map(crate::api::blobs::put);
        self.draft_images.borrow_mut().extend(images);
        *self.draft_returned.borrow_mut() = crate::rt::uuid();
    }
}

impl Default for Recorded {
    fn default() -> Recorded {
        Recorded::new()
    }
}

/// A question's card that also settles its entry in the conversation.
struct RecordedCard {
    transcript: Weak<RefCell<Transcript>>,
    entry: String,
}

impl Card for RecordedCard {
    fn resolve(&self, answer: &str) {
        if let Some(transcript) = self.transcript.upgrade() {
            transcript.borrow_mut().settled(&self.entry, answer);
        }
    }
    fn entry(&self) -> Option<String> {
        Some(self.entry.clone())
    }
}

/// A question form, filled in by the API's `answer` (whole) or step by step; its card settles
/// its entry.
struct RecordedForm {
    model: RefCell<FormModel>,
    answer: Rc<dyn Fn(Option<Value>)>,
    card: Rc<dyn Card>,
}

impl Form for RecordedForm {
    fn card(&self) -> Rc<dyn Card> {
        self.card.clone()
    }
    fn content(&self) -> Result<Value, String> {
        self.model.borrow().content()
    }
    fn checked(&self) -> Option<Value> {
        self.content().ok()
    }
    fn summary(&self) -> String {
        self.model.borrow().summary()
    }
    fn choices(&self) -> Vec<(String, Vec<String>, bool, Vec<bool>)> {
        self.model.borrow().choices()
    }
    fn pick_in(&self, field: usize, option: usize) -> bool {
        self.model.borrow_mut().pick_in(field, option).is_some()
    }
    fn writable(&self) -> bool {
        self.model.borrow().writable()
    }
    fn write(&self, text: &str) -> bool {
        self.model.borrow_mut().write(text).is_some()
    }
    fn pick(&self, n: usize) -> bool {
        if !self.pick_in(0, n) {
            return false;
        }
        let Ok(content) = self.content() else { return false };
        (self.answer)(Some(content));
        true
    }
}

thread_local! {
    /// The account's limits as Claude Code last told them (any agent): `{plan, windows}`.
    // shortcut: kept in memory only, so after loomd starts the usage brake holds nothing until an agent's first answer brings them; persist them (with seenAt) if a run starting right after a restart should be held.
    static ACCOUNT: RefCell<Value> = const { RefCell::new(Value::Null) };
}

/// The account's limits as reported so far, `new` on top of `old`: Claude Code reports one
/// window at a time (the one closest to its limit), so each kind keeps its last report, with
/// when it came (`seenAt`), until its reset time passes. The 5-hour window first, then the weekly
/// ones, as reported.
pub fn merge_limits(old: &Value, new: &Value, now: i64) -> Value {
    let mut windows: Vec<Value> = old["windows"].as_array().cloned().unwrap_or_default();
    // When Claude Code said it (an agent resends what it last heard with every update).
    let at = new["at"].as_i64().unwrap_or(now);
    for window in new["windows"].as_array().into_iter().flatten() {
        let mut window = window.clone();
        window["seenAt"] = json!(at);
        match windows.iter().position(|w| w["kind"] == window["kind"]) {
            Some(i) if windows[i]["seenAt"].as_i64().unwrap_or(0) <= at => windows[i] = window,
            Some(_) => {}
            None => windows.push(window),
        }
    }
    windows.retain(|w| w["resetsAt"].as_i64().is_none_or(|at| at > now));
    windows.sort_by_key(|w| match w["kind"].as_str() {
        Some("five_hour") => 0,
        Some("seven_day") => 1,
        _ => 2,
    });
    let plan = if new["plan"].is_null() { old["plan"].clone() } else { new["plan"].clone() };
    if windows.is_empty() && plan.is_null() {
        return Value::Null;
    }
    json!({ "plan": plan, "windows": windows })
}

/// The account's limits (`{plan, windows: [{kind, utilization, resetsAt, seenAt}]}`), null
/// until an agent's answer brought them.
pub fn account_limits() -> Value {
    let now = crate::state::now() as i64;
    ACCOUNT.with_borrow(|account| merge_limits(account, &Value::Null, now))
}

impl View for Recorded {
    fn clear(&self) {
        self.transcript.borrow_mut().clear();
        // the notices are gone, their buttons with them
        self.actions.borrow_mut().clear();
    }
    fn has_messages(&self) -> bool {
        self.transcript.borrow().entries.iter().any(|(_, e)| e["kind"] == "user" || e["kind"] == "agent")
    }
    /// What the agent said since its last tool call in this turn (none yet: None).
    fn last_reply(&self) -> Option<String> {
        let transcript = self.transcript.borrow();
        let mut parts: Vec<&str> = transcript.entries.iter().rev().take_while(|(_, e)| e["kind"] != "tool" && e["kind"] != "user").filter(|(_, e)| e["kind"] == "agent").filter_map(|(_, e)| e["text"].as_str()).collect();
        parts.reverse();
        (!parts.is_empty()).then(|| parts.concat())
    }
    fn user(&self, text: &str) {
        let mut transcript = self.transcript.borrow_mut();
        let i = transcript.push(json!({ "kind": "user", "text": text }));
        transcript.said = Some(i);
        drop(transcript);
    }
    fn user_chunk(&self, text: &str, id: Option<&str>) {
        self.transcript.borrow_mut().chunk("user", text, id);
    }
    fn user_images(&self, pngs: &[Png]) {
        self.transcript.borrow_mut().pictures(pngs.iter().map(|png| crate::api::blobs::put(png.clone())).collect());
    }
    fn user_image_data(&self, base64: &str) {
        let png = Png::from(crate::api::wire::bytes_of(base64.trim()));
        self.transcript.borrow_mut().pictures(vec![crate::api::blobs::put(png)]);
    }
    fn agent_text_with(&self, text: &str, id: Option<&str>) {
        self.transcript.borrow_mut().chunk("agent", text, id);
    }
    fn thought(&self, text: &str) {
        self.transcript.borrow_mut().chunk("thought", text, None);
    }
    fn notice(&self, text: &str, class: &str) {
        self.transcript.borrow_mut().push(json!({ "kind": "notice", "text": text, "class": class }));
    }
    fn notice_opens(&self, text: &str, class: &str, what: &str) {
        self.transcript.borrow_mut().push(json!({ "kind": "notice", "text": text, "class": class, "opens": what }));
    }
    fn notice_action(&self, text: &str, button: &str, action: Rc<dyn Fn()>) {
        self.with_button(text, button, action.clone(), false);
    }
    fn notice_choice(&self, text: &str, button: &str, action: Rc<dyn Fn()>) {
        self.with_button(text, button, action.clone(), true);
    }
    fn tool(&self, update: &Value) {
        self.transcript.borrow_mut().tool(update);
    }
    fn tool_output(&self, id: &str, data: &str) {
        self.transcript.borrow_mut().tool_output(id, data);
    }
    fn tool_exit(&self, id: &str, code: Option<i64>) {
        self.transcript.borrow_mut().tool_exit(id, code);
    }
    fn open_tool(&self, id: &str) {
        self.transcript.borrow_mut().open_tool(id);
    }
    fn set_plan(&self, entries: &Value) {
        if let Some(id) = self.agent.borrow().as_ref() {
            let items = entries.as_array().into_iter().flatten().enumerate().map(|(i, e)| json!({ "id": i.to_string(), "content": e["content"], "status": e["status"], "priority": e["priority"] })).collect();
            crate::api::hub().store(&format!("plan/{id}")).set(items);
        }
    }
    fn turn_done(&self, seconds: u64, files: &[String]) {
        self.transcript.borrow_mut().push(json!({ "kind": "turn", "seconds": seconds, "files": files }));
    }
    fn turn_files(&self, files: &[String]) {
        self.transcript.borrow_mut().turn_files(files);
    }
    fn turn_undo(&self, undo: Rc<dyn Fn()>) {
        // for a client: a notice with its button (`press`), the window's own aside
        self.with_button("This turn changed files.", "Undo its changes to files", undo.clone(), true);
    }
    fn permission(&self, question: &str, detail: Option<&str>, markdown: bool, options: &[(String, String, String)], _choose: Rc<dyn Fn(String)>) -> Rc<dyn Card> {
        let options_json: Vec<Value> = options.iter().map(|(id, name, kind)| json!({ "id": id, "name": name, "kind": kind })).collect();
        let entry = self.transcript.borrow_mut().question(json!({ "kind": "question", "text": question, "detail": detail, "markdown": markdown, "options": options_json }));
        Rc::new(RecordedCard { transcript: Rc::downgrade(&self.transcript), entry })
    }
    fn form(&self, message: &str, schema: &Value, answer: Rc<dyn Fn(Option<Value>)>) -> Rc<dyn Form> {
        let entry = self.transcript.borrow_mut().question(json!({ "kind": "question", "text": message, "form": schema }));
        let card = Rc::new(RecordedCard { transcript: Rc::downgrade(&self.transcript), entry });
        Rc::new(RecordedForm { model: RefCell::new(FormModel::from_schema(schema)), answer, card })
    }
    fn workflow(&self, tool_id: &str, launch: Launch, live: bool, _alive: Box<dyn Fn() -> bool>, _on_stop: Rc<dyn Fn()>) -> Rc<dyn Workflow> {
        let store = self.agent.borrow().as_ref().map(|id| crate::api::hub().store(&format!("workflows/{id}")));
        let progress = Rc::new(RefCell::new(crate::workflow::Progress::new(&launch, live)));
        let recorded = Rc::new(RecordedWorkflow { tool_id: tool_id.to_owned(), progress, store, launch, unanswered: std::cell::Cell::new(0) });
        recorded.publish();
        // followed from its files while it runs, as the window's card is
        let weak = Rc::downgrade(&recorded);
        let _ = crate::rt::every(std::time::Duration::from_secs(2), move || {
            let Some(w) = weak.upgrade() else { return false };
            w.progress.borrow_mut().poll(true);
            w.publish();
            !w.progress.borrow().done()
        });
        recorded
    }

    fn set_commands(&self, commands: Vec<(String, String)>) {
        *self.commands.borrow_mut() = commands.clone();
    }
    fn set_suggestion(&self, text: Option<String>) {
        *self.suggestion.borrow_mut() = text.clone();
    }
    fn set_usage(&self, used: u64, size: u64) {
        {
            let mut usage = self.usage.borrow_mut();
            usage["used"] = json!(used);
            usage["size"] = json!(size);
        }
    }
    fn set_spend(&self, cost: Option<String>, _limit: Option<(String, String)>) {
        self.usage.borrow_mut()["cost"] = json!(cost);
    }
    fn set_limits(&self, limits: Value) {
        let merged = ACCOUNT.with_borrow_mut(|account| {
            *account = merge_limits(account, &limits, crate::state::now() as i64);
            account.clone()
        });
        if !merged.is_null() {
            crate::api::hub().store(USAGE).upsert(account_item(&merged));
        }
    }
    fn set_context_parts(&self, parts: Vec<(String, u64)>, compacts_at: Option<u64>) {
        // In its `usage` item too (a client's context popover).
        if let Some(id) = self.agent.borrow().clone() {
            let store = crate::api::hub().store(USAGE);
            let mut item = store.get(&id).unwrap_or_else(|| json!({ "id": id, "kind": "agent", "used": 0, "size": 0 }));
            item["parts"] = parts.iter().map(|(name, tokens)| json!({ "name": name, "tokens": tokens })).collect();
            item["compacts_at"] = json!(compacts_at);
            store.upsert(item);
        }
    }
    fn context_used(&self) -> u64 {
        self.usage.borrow()["used"].as_u64().unwrap_or(0)
    }
    fn crew_set(&self, entry: Crew) {
        if let Some(store) = self.crew() {
            store.upsert(crew_item(&entry));
        }
    }
    fn crew_remove(&self, key: &str) {
        if let Some(store) = self.crew() {
            store.remove(key);
        }
    }
    fn crew_clear(&self) {
        if let Some(store) = self.crew() {
            store.set(Vec::new());
        }
    }
    fn show_mcp(&self, servers: Option<Vec<(String, String, Option<String>)>>) {
        if let Some(id) = self.agent.borrow().as_ref() {
            let list: Vec<Value> = servers.iter().flatten().map(|(name, status, error)| json!({ "name": name, "status": status, "error": error })).collect();
            crate::api::hub().store("mcp").upsert(json!({ "id": id, "servers": list }));
        }
    }

    fn draft(&self) -> String {
        self.draft.borrow().clone()
    }
    fn set_draft(&self, text: &str) {
        *self.draft.borrow_mut() = text.to_owned();
        // the input took what was put back (its pictures are attached there now)
        self.draft_images.borrow_mut().clear();
    }
    fn draft_images(&self) -> Vec<String> {
        self.draft_images.borrow().clone()
    }
    fn draft_returned(&self) -> String {
        self.draft_returned.borrow().clone()
    }
    fn unqueue(&self, text: &str, images: Vec<Png>) {
        self.put_back(vec![(text.to_owned(), images)]);
    }
    fn restore_unsent(&self, messages: Vec<(String, Vec<Png>)>) {
        self.put_back(messages);
    }

    // A subagent's conversation: published beside its agent's (`subagent/<agent>/<id>`), for
    // a client to read (loomd's window).
    // (closed with their agent: `close_resources`)
    fn sub_view(&self, id: &str) -> Rc<dyn View> {
        let recorded = Recorded::new();
        let Some(agent) = self.agent.borrow().clone() else { return Rc::new(recorded) };
        recorded.transcript.borrow_mut().publish_to(crate::api::hub().store(&format!("subagent/{agent}/{id}")));
        Rc::new(recorded)
    }
    fn open_uri(&self, uri: &str) {
        // a page an MCP server asked to open (accepted by the user): a client opens it
        if let Some(agent) = self.agent.borrow().as_ref() {
            self.shown.set(self.shown.get() + 1);
            crate::api::hub().store("uris_shown").upsert(json!({ "id": agent, "uri": uri, "n": self.shown.get() }));
        }
    }
    fn show_job(&self, id: Id) {
        // the job it opened for the user (a login): a client brings it forward
        if let Some(agent) = self.agent.borrow().as_ref() {
            self.shown.set(self.shown.get() + 1);
            crate::api::hub().store("jobs_shown").upsert(json!({ "id": agent, "job": id.to_string(), "n": self.shown.get() }));
        }
    }
}

/// A subagent as the API's `crew/<agent>` has it: times as RFC 3339.
fn crew_item(c: &Crew) -> Value {
    let when = |at: Instant| crate::api::time(crate::state::now() as i64 - at.elapsed().as_secs() as i64);
    json!({ "id": c.key, "name": c.name, "step": c.step, "state": c.state, "started": when(c.started), "at": when(c.at), "ended": c.ended.map(when), "guessed": c.guessed })
}

/// A workflow as the API has it (`workflows/<agent>`): followed from its files, its end as the
/// agent tells it.
struct RecordedWorkflow {
    tool_id: String,
    progress: Rc<RefCell<crate::workflow::Progress>>,
    store: Option<Store>,
    launch: Launch,
    /// Stops asked of it that went unanswered (each grows it: a client offers Stop again).
    unanswered: std::cell::Cell<u64>,
}

impl RecordedWorkflow {
    fn publish(&self) {
        let Some(store) = &self.store else { return };
        let p = self.progress.borrow();
        let state = match &p.state {
            crate::workflow::State::Running => json!("running"),
            crate::workflow::State::Done(text) => json!(text),
            crate::workflow::State::Failed => json!("failed"),
            crate::workflow::State::Stopped => json!("stopped"),
            crate::workflow::State::Ended => json!("ended"),
        };
        let members: Vec<Value> = p.members.iter().map(|m| json!({ "label": m.label, "phase": m.phase, "done": m.result.is_some() })).collect();
        let (done, all) = p.counts();
        store.upsert(json!({ "id": self.tool_id, "name": self.launch.name, "summary": self.launch.summary, "task": self.launch.task, "dir": self.launch.dir.to_string_lossy(), "running": !p.done(), "state": state, "done": done, "agents": all, "members": members, "unanswered": self.unanswered.get() }));
    }
}

impl Workflow for RecordedWorkflow {
    fn tool_id(&self) -> String {
        self.tool_id.clone()
    }
    fn name(&self) -> String {
        self.launch.name.clone()
    }
    fn task(&self) -> String {
        self.launch.task.clone()
    }
    fn done(&self) -> bool {
        self.progress.borrow().done()
    }
    fn stop_unanswered(&self) {
        if !self.progress.borrow().done() {
            self.unanswered.set(self.unanswered.get() + 1);
            self.publish();
        }
    }
    fn ended(&self, status: &str, output: Option<std::path::PathBuf>) {
        self.progress.borrow_mut().ended(status, output);
        self.publish();
    }
    fn stopped(&self) {
        self.progress.borrow_mut().state = crate::workflow::State::Stopped;
        self.publish();
    }
}
