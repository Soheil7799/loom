//! An agent's subagents: their sessions, rows in the strip and cards in the conversation.

use super::*;

impl Agent {
    /// A row's Stop: that subagent alone.
    pub fn stop_crew(&self, key: &str) {
        if let Some(conn) = self.conn.borrow().clone() {
            conn.notify("session/cancel", json!({ "sessionId": key }));
        }
    }

    /// The subagent with session `id` (made the first time it is heard of).
    pub(super) fn sub(self: &Rc<Self>, id: &str) -> Rc<Sub> {
        if let Some(sub) = self.subs.borrow().iter().find(|s| s.id == id) {
            return sub.clone();
        }
        let view = self.view.sub_view(id);
        let sub = Rc::new(Sub {
            id: id.to_owned(),
            title: RefCell::new("Subagent".to_owned()),
            state: RefCell::default(),
            started: Instant::now(),
            since: phase::now(),
            ended: Cell::new(None),
            at: Cell::new(Instant::now()),
            step: RefCell::default(),
            view,
            cards: RefCell::default(),
        });
        self.subs.borrow_mut().push(sub.clone());
        sub
    }

    /// The strip's row for `sub`: live, while the turn runs or the subagent does (a replay
    /// shows none). One that ends outside a turn (a background one, while Claude goes on by
    /// itself) goes from the strip: it would spin on as running.
    pub(super) fn show_sub(&self, sub: &Sub) {
        if self.replaying.get() {
            return;
        }
        if !self.turn.get() && sub.ended.get().is_some() {
            self.view.crew_remove(&sub.id);
            return;
        }
        self.view.crew_set(Crew {
            key: sub.id.clone(),
            name: sub.title.borrow().clone(),
            step: sub.step.borrow().clone(),
            at: sub.at.get(),
            started: sub.started,
            state: sub.state.borrow().clone(),
            ended: sub.ended.get(),
            guessed: false,
        });
    }

    /// Its launch cards in the main conversation: an answer goes to the oldest one waiting for
    /// it; once the subagent has ended, none is left spinning.
    pub(super) fn sub_card(&self, sub: &Sub, answer: Option<&str>) {
        let ended = sub.ended.get().is_some();
        let mut cards = sub.cards.borrow_mut();
        if let Some(answer) = answer
            && let Some(card) = cards.iter_mut().find(|c| !c.2)
        {
            card.2 = true;
            let text = format!("**Asked:** {}\n\n**Answer:** {answer}", card.1);
            self.view.tool(&json!({
                "toolCallId": card.0, "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": text } }]
            }));
        }
        if ended {
            for card in cards.iter() {
                self.view.tool(&json!({ "toolCallId": card.0, "status": "completed" }));
            }
        }
    }

    /// No subagents (the conversation is read back, or cleared): their views go too.
    pub(super) fn forget_subs(&self) {
        self.subs.borrow_mut().clear();
        self.commands.borrow_mut().clear();
        self.view.crew_clear();
    }

    /// `subagent_update` on the main session: a subagent announced, or its state changed.
    pub(super) fn subagent_update(self: &Rc<Self>, update: &Value) {
        let Some(id) = update["sessionId"].as_str() else { return };
        let sub = self.sub(id);
        if let Some(step) = update["step"].as_str().filter(|_| sub.ended.get().is_none()) {
            *sub.step.borrow_mut() = step.to_owned();
            sub.at.set(Instant::now());
        }
        if let Some(title) = update["description"].as_str().or(update["title"].as_str()).filter(|t| !t.is_empty()) {
            *sub.title.borrow_mut() = title.to_owned();
        }
        if let Some(state) = update["state"]["state"].as_str() {
            *sub.state.borrow_mut() = Some(state.to_owned());
            if state == "idle" {
                sub.ended.set(Some(Instant::now()));
                let ended = match (update["state"]["error"].as_str(), update["state"]["stopReason"].as_str()) {
                    (Some(error), _) => format!("failed: {error}"),
                    (None, Some("cancelled")) => "stopped".to_owned(),
                    _ => "done".to_owned(),
                };
                *sub.step.borrow_mut() = ended;
            } else {
                sub.ended.set(None);
            }
            sub.at.set(Instant::now());
            self.sub_card(&sub, None);
        }
        self.show_sub(&sub);
        self.emit(Event::Changed);
        self.settle_done(false);
    }

    /// `session_message` on the main session: a prompt sent to a subagent (its launch), or a
    /// subagent's answer coming back.
    pub(super) fn session_message(self: &Rc<Self>, update: &Value) {
        let own = self.session_id();
        let text: String = update["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        let (from, to) = (update["senderSessionId"].as_str(), update["recipientSessionId"].as_str());
        if let Some(to) = to.filter(|to| own.as_deref() != Some(*to)) {
            let sub = self.sub(to);
            // Its own id, never the subagent's (that keys its row in the strip).
            let n = sub.cards.borrow().len();
            let id = update["messageId"].as_str().map_or_else(|| format!("{to}:launch-{n}"), str::to_owned);
            let known = sub.cards.borrow().iter().any(|c| c.0 == id);
            if !known {
                sub.cards.borrow_mut().push((id.clone(), text.clone(), false));
            }
            self.view.tool(&json!({
                "toolCallId": id, "title": format!("Subagent · {}", sub.title.borrow()), "kind": "think", "status": "in_progress", "subagent": sub.id,
                "content": [{ "type": "content", "content": { "type": "text", "text": format!("**Asked:** {text}") } }]
            }));
        } else if let Some(from) = from {
            let sub = self.sub(from);
            self.sub_card(&sub, Some(&text));
        }
    }

    /// An update of subagent `id`'s own session: into its conversation.
    pub(super) fn sub_update(self: &Rc<Self>, id: &str, update: &Value) {
        let sub = self.sub(id);
        let text = update["content"]["text"].as_str().unwrap_or("");
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => sub.view.agent_text_with(text, update["messageId"].as_str()),
            "agent_thought_chunk" => sub.view.thought(text),
            "tool_call" | "tool_call_update" => {
                let hook = self.on_tool.borrow().clone().filter(|_| !self.replaying.get());
                if let Some(hook) = hook {
                    hook(update);
                }
                sub.view.tool(update);
                // Its edits are the turn's too (they are undone with it): an edit call that
                // completes.
                if let Some(call) = update["toolCallId"].as_str().filter(|_| !self.replaying.get()) {
                    if update["kind"] == "edit" {
                        self.sub_edits.borrow_mut().insert(call.to_owned());
                    }
                    if update["status"] == "completed" && self.sub_edits.borrow_mut().remove(call) {
                        self.wrote.set(true);
                    }
                }
                if let Some(title) = update["title"].as_str() {
                    *sub.step.borrow_mut() = tool_title(title);
                }
                sub.at.set(Instant::now());
                self.show_sub(&sub);
            }
            "plan" => sub.view.set_plan(&update["entries"]),
            "session_message" => {
                let text: String = update["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
                // What it was asked comes in; what it hands back goes out, as its own words.
                if update["recipientSessionId"].as_str() == Some(id) {
                    sub.view.user(&text);
                } else {
                    sub.view.agent_text_with(&text, update["messageId"].as_str());
                }
            }
            _ => {}
        }
    }
}
