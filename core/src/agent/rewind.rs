//! Going back: a conversation rewound or forked, and the files a turn changed put back.

use super::*;

impl Agent {
    /// Rewind to a message: a copy of the conversation up to `at` (the agent's message before
    /// it), with `text` in its input. `before`: Claude said something before, without an id.
    pub fn rewind(self: &Rc<Self>, at: Option<String>, before: bool, text: String) {
        match at {
            Some(at) => self.fork(Some(at), text, None, Vec::new()),
            // Claude said something before, but it can't be pointed at: refuse rather than
            // drop what came before.
            None if before => self.view.notice("Can't rewind to here: the agent gave no id for its message before it. Fork the whole conversation instead (palette).", "dim"),
            // Before Claude said anything: a fresh conversation with it.
            None => {
                let mut saved = Saved::new(self.cwd.clone());
                saved.draft = text;
                saved.dirs = self.dirs.borrow().clone();
                self.emit(Event::Forked(Box::new(saved), Vec::new()));
            }
        }
    }

    /// Rewind to a message, the files Claude changed from there on too.
    pub fn rewind_files_at(self: &Rc<Self>, at: Option<String>, before: bool, text: String) {
        match at {
            Some(at) => self.rewind_with_files(at, text),
            None if before => self.view.notice("Can't rewind to here: the agent gave no id for its message before it.", "dim"),
            None => self.view.notice("Nothing to rewind before the first message: start a new conversation instead.", "dim"),
        }
    }

    /// A copy of this conversation (at `at`, the agent message to end on; None: all of it),
    /// announced as Forked with `draft` in its input.
    /// `title`: the copy's (none: this one's, marked a copy); `send`: messages it is sent once
    /// open, in order.
    pub fn fork(self: &Rc<Self>, at: Option<String>, draft: String, title: Option<String>, send: Vec<(String, Origin)>) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else {
            self.view.notice("Nothing to copy yet: send a message first.", "dim");
            return;
        };
        let mut params = self.session_params();
        params["sessionId"] = session.clone().into();
        if let Some(at) = &at {
            params["_meta"]["jetbrains"] = json!({ "air": { "fork": { "version": 1, "messageId": at } } });
        }
        let weak = Rc::downgrade(self);
        let title = title.unwrap_or_else(|| format!("{} (copy)", self.title()));
        conn.request("session/fork", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(result) => {
                    let Some(id) = result["sessionId"].as_str() else { return };
                    let mut saved = agent.saved();
                    saved.session_id = Some(id.to_owned());
                    saved.title = title.clone();
                    saved.named = true;
                    saved.draft = draft.clone();
                    saved.draft_images.clear();
                    // A copy loom_new_agent made is this one's helper; any other copy stands alone.
                    saved.parent = (send.first().map(|(text, _)| text.as_str()) == Some(crate::workspace::FORK_COMPACT)).then(|| session.clone());
                    // The fork's own process opens it; this one is not needed for it.
                    let _ = conn_close(&agent, id);
                    agent.emit(Event::Forked(Box::new(saved), send.clone()));
                }
                Err(err) => agent.view.notice(&format!("Could not copy the conversation: {}", message(&err)), "error"),
            }
        });
    }

    /// A message sent into the running turn, taken back (back into the input) if Claude has not
    /// taken it yet.
    pub(super) fn take_back(self: &Rc<Self>, message_id: String, (text, images, from, context): (String, Vec<Png>, Vec<Origin>, Vec<String>)) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/take_back", json!({ "sessionId": session, "messageId": message_id }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                // Back in the input (restore_unsent says so), and what went with it.
                Ok(answer) if answer["cancelled"].as_bool() == Some(true) => {
                    let mut kept = context.clone();
                    kept.append(&mut agent.context.borrow_mut());
                    *agent.context.borrow_mut() = kept;
                    agent.restore_unsent(vec![(text.clone(), images.clone(), from.clone())]);
                }
                Ok(_) => agent.view.notice("Too late to take back: Claude has it already.", "dim"),
                Err(err) => agent.view.notice(&format!("Could not take it back: {}", message(&err)), "error"),
            }
        });
    }

    /// "Rewind to here, files too": the files Claude changed from that message on go back as
    /// they were (once the user has seen which), then the conversation is copied from there.
    pub(super) fn rewind_with_files(self: &Rc<Self>, at: String, text: String) {
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("Rewind once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "afterMessageId": at, "dryRun": true }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            let files: Vec<String> = match &result {
                Ok(preview) if preview["canRewind"].as_bool() == Some(true) => preview["filesChanged"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect(),
                Ok(preview) => return agent.view.notice(&format!("Can't put the files back: {}", preview["error"].as_str().unwrap_or("Claude Code has no record of them")), "error"),
                Err(err) => return agent.view.notice(&format!("Can't put the files back: {}", message(err)), "error"),
            };
            if files.is_empty() {
                agent.view.notice("No file Claude changed from there on differs: only the conversation is rewound.", "dim");
                agent.fork(Some(at.clone()), text.clone(), None, Vec::new());
                return;
            }
            let preview = result.unwrap_or_default();
            let what = match files.as_slice() {
                [one] => Path::new(one).file_name().map_or_else(|| one.clone(), |n| n.to_string_lossy().into_owned()),
                more => format!("{} files", more.len()),
            };
            let (plus, minus) = (preview["insertions"].as_u64().unwrap_or(0), preview["deletions"].as_u64().unwrap_or(0));
            let ask = format!("Rewinding here also puts {what} back as it was (+{plus} −{minus} of Claude's changes go). Rewind with the files?");
            let (weak, at, text) = (Rc::downgrade(&agent), at.clone(), text.clone());
            let message_id = preview["userMessageId"].as_str().map(str::to_owned);
            agent.view.notice_choice(&ask, "Rewind", Rc::new(move || {
                let Some(agent) = weak.upgrade() else { return };
                // Claude went back to work since it asked: not under its edits.
                if agent.turn.get() || agent.autonomous.get().is_some() {
                    agent.view.notice("Not rewound: Claude is working. Rewind once this turn is over.", "dim");
                    return;
                }
                let (Some(conn), Some(session)) = (agent.conn.borrow().clone(), agent.session_id()) else { return };
                let request = match &message_id {
                    Some(id) => json!({ "sessionId": session, "userMessageId": id }),
                    None => json!({ "sessionId": session, "afterMessageId": at }),
                };
                let (weak, at, text) = (Rc::downgrade(&agent), at.clone(), text.clone());
                conn.request("_session/rewind_files", request, move |result| {
                    let Some(agent) = weak.upgrade() else { return };
                    match result {
                        Ok(done) if done["canRewind"].as_bool() == Some(true) => {
                            agent.repo_changed();
                            agent.fork(Some(at.clone()), text.clone(), None, Vec::new());
                        }
                        Ok(done) => agent.view.notice(&format!("Could not put the files back: {}", done["error"].as_str().unwrap_or("unknown error")), "error"),
                        Err(err) => agent.view.notice(&format!("Could not put the files back: {}", message(&err)), "error"),
                    }
                });
            }));
        });
    }

    /// Undoes Claude's file changes made from `message` on (that turn's and later ones'), once
    /// the user has seen what would change. The conversation stays as it is.
    pub fn undo_files(self: &Rc<Self>, message_id: String) {
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("File changes can be undone once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "userMessageId": message_id, "dryRun": true }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            let preview = match result {
                Ok(preview) if preview["canRewind"].as_bool() == Some(true) => preview,
                Ok(preview) => return agent.view.notice(&format!("Can't undo these changes: {}", preview["error"].as_str().unwrap_or("Claude Code has no record of them")), "error"),
                Err(err) => return agent.view.notice(&format!("Can't undo these changes: {}", message(&err)), "error"),
            };
            let files: Vec<String> = preview["filesChanged"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
            if files.is_empty() {
                agent.view.notice("Nothing to undo: the files Claude changed from here on are as they were.", "dim");
                return;
            }
            let what = match files.as_slice() {
                [one] => Path::new(one).file_name().map_or_else(|| one.clone(), |n| n.to_string_lossy().into_owned()),
                more => format!("{} files", more.len()),
            };
            let (plus, minus) = (preview["insertions"].as_u64().unwrap_or(0), preview["deletions"].as_u64().unwrap_or(0));
            let text = format!("Undo the changes to {what} (+{plus} −{minus}) Claude made from this message on? The conversation stays as it is.");
            let (weak, message_id) = (Rc::downgrade(&agent), message_id.clone());
            agent.view.notice_choice(&text, "Undo", Rc::new(move || {
                if let Some(agent) = weak.upgrade() {
                    agent.rewind_files(message_id.clone());
                }
            }));
        });
    }

    pub(super) fn rewind_files(self: &Rc<Self>, message_id: String) {
        // Claude went back to work since it asked: not under its edits.
        if self.turn.get() || self.autonomous.get().is_some() {
            self.view.notice("Not undone: Claude is working. Undo once this turn is over.", "dim");
            return;
        }
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id()) else { return };
        let weak = Rc::downgrade(self);
        conn.request("_session/rewind_files", json!({ "sessionId": session, "userMessageId": message_id }), move |result| {
            let Some(agent) = weak.upgrade() else { return };
            match result {
                Ok(done) if done["canRewind"].as_bool() == Some(true) => {
                    agent.view.notice("Undone: the files are back as they were at that message.", "dim");
                    agent.repo_changed();
                }
                Ok(done) => agent.view.notice(&format!("Could not undo: {}", done["error"].as_str().unwrap_or("unknown error")), "error"),
                Err(err) => agent.view.notice(&format!("Could not undo: {}", message(&err)), "error"),
            }
        });
    }
}
