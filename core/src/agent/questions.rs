//! An agent's questions to the user: permission asks, forms (Claude's AskUserQuestion, an MCP
//! server's) and their answers.

use super::*;

impl Agent {
    /// Permission questions waiting, oldest first: (serial, title, option names and kinds).
    pub fn questions(&self) -> Vec<(u64, String, Vec<(String, String)>)> {
        self.pending
            .borrow()
            .iter()
            .map(|p| (p.serial, p.title.clone(), p.options.iter().map(|(_, name, kind)| (name.clone(), kind.clone())).collect()))
            .collect()
    }

    /// Answers the question numbered `serial` (if still open) with option `option`.
    pub fn answer_serial(self: &Rc<Self>, serial: u64, option: usize) -> bool {
        if self.is_form(serial) {
            return false;
        }
        let index = self.pending.borrow().iter().position(|p| p.serial == serial);
        index.is_some_and(|index| self.answer(index, option))
    }

    /// Answers question `index` with option `option` (in a form: picks it). False if there
    /// is no such question or option.
    pub fn answer(self: &Rc<Self>, index: usize, option: usize) -> bool {
        let id = {
            let pending = self.pending.borrow();
            let Some(question) = pending.get(index) else { return false };
            if let Some(form) = &question.form {
                return form.pick(option);
            }
            let Some((id, _, _)) = question.options.get(option) else { return false };
            id.clone()
        };
        self.choose(index, &id, None);
        true
    }

    /// Alt+Enter: sends the oldest question form as filled in (or shows what it lacks).
    pub fn send_form(self: &Rc<Self>) -> bool {
        let found = self.pending.borrow().iter().find_map(|q| q.form.as_ref().map(|f| (q.serial, f.checked())));
        let Some((serial, content)) = found else { return false };
        if let Some(content) = content {
            self.reply_form(serial, Some(content));
        }
        true
    }

    /// Question `serial` as told elsewhere (the Telegram bot), if still open.
    pub fn asking(&self, serial: u64) -> Option<Asking> {
        let pending = self.pending.borrow();
        let question = pending.iter().find(|q| q.serial == serial)?;
        Some(Asking {
            title: question.title.clone(),
            detail: question.detail.clone(),
            options: question.options.iter().map(|(_, name, kind)| (name.clone(), kind.clone())).collect(),
            fields: question.form.as_ref().map(|f| f.choices()).unwrap_or_default(),
            is_form: question.form.is_some(),
            writable: question.form.as_ref().is_some_and(|f| f.writable()),
            summary: question.form.as_ref().map(|f| f.summary()).unwrap_or_default(),
            blank: question.form.as_ref().is_some_and(|f| f.content().is_ok_and(|c| c.as_object().is_none_or(|o| o.is_empty()))),
        })
    }

    /// The open questions' serials, oldest first.
    /// Its questions waiting, as a client answers them: `{entry, title, options: [{id, name,
    /// kind}], form}` (a form is answered in its conversation).
    pub fn questions_json(&self) -> Vec<Value> {
        self.pending
            .borrow()
            .iter()
            .map(|q| {
                let options: Vec<Value> = q.options.iter().map(|(id, name, kind)| json!({ "id": id, "name": name, "kind": kind })).collect();
                json!({ "entry": q.card.entry(), "title": q.title, "options": options, "form": q.form.is_some() })
            })
            .collect()
    }

    pub fn open_questions(&self) -> Vec<u64> {
        self.pending.borrow().iter().map(|q| q.serial).collect()
    }

    /// In form `serial`: option `option` of choice `field` picked (or toggled).
    pub fn pick_in_form(&self, serial: u64, field: usize, option: usize) -> bool {
        let pending = self.pending.borrow();
        pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.as_ref()).is_some_and(|f| f.pick_in(field, option))
    }

    /// In form `serial`: `text` written in its first text field (an "Other" answer).
    pub fn write_in_form(&self, serial: u64, text: &str) -> bool {
        let pending = self.pending.borrow();
        pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.as_ref()).is_some_and(|f| f.write(text))
    }

    /// Question entry `entry` (its id in the core API's conversation), if it still waits:
    /// its serial, its options (id, name, kind) and whether it is a form.
    pub fn question_entry(&self, entry: &str) -> Option<(u64, Choices, bool)> {
        let pending = self.pending.borrow();
        let question = pending.iter().find(|q| q.card.entry().as_deref() == Some(entry))?;
        Some((question.serial, question.options.clone(), question.form.is_some()))
    }

    /// Permission question `serial` answered with option `option_id` (if still open); a
    /// deny's `reason` told to Claude with it.
    pub fn choose_serial(self: &Rc<Self>, serial: u64, option_id: &str, reason: Option<&str>) {
        let index = self.pending.borrow().iter().position(|p| p.serial == serial);
        if let Some(index) = index {
            self.choose(index, option_id, reason);
        }
    }

    /// Form `serial` answered with `content` (None: skipped).
    pub fn answer_form(self: &Rc<Self>, serial: u64, content: Option<Value>) {
        self.reply_form(serial, content);
    }

    /// Skips form `serial` (Claude goes on without an answer).
    pub fn skip_form(self: &Rc<Self>, serial: u64) -> Result<(), String> {
        if !self.is_form(serial) {
            return Err("Already answered.".to_owned());
        }
        self.reply_form(serial, None);
        Ok(())
    }

    /// Sends form `serial` as filled in; else what it still lacks.
    pub fn send_form_serial(self: &Rc<Self>, serial: u64) -> Result<(), String> {
        let content = {
            let pending = self.pending.borrow();
            let form = pending.iter().find(|q| q.serial == serial).and_then(|q| q.form.clone()).ok_or("Already answered.")?;
            form.content()?
        };
        self.reply_form(serial, Some(content));
        Ok(())
    }

    /// Whether question `serial` is a form (answered in the chat, not from the inbox).
    pub fn is_form(&self, serial: u64) -> bool {
        self.pending.borrow().iter().any(|q| q.serial == serial && q.form.is_some())
    }

    /// A form answered (None: skipped).
    pub(super) fn reply_form(self: &Rc<Self>, serial: u64, content: Option<Value>) {
        let question = {
            let mut pending = self.pending.borrow_mut();
            let Some(index) = pending.iter().position(|p| p.serial == serial) else { return };
            pending.remove(index)
        };
        let summary = match (&content, &question.form) {
            (Some(_), Some(form)) => form.summary(),
            _ => "→ Skipped".to_owned(),
        };
        if let Some(conn) = self.conn.borrow().clone() {
            let answer = match content {
                Some(content) => json!({ "action": "accept", "content": content }),
                None => json!({ "action": "decline" }),
            };
            conn.respond(question.rpc, answer);
        }
        question.card.resolve(&summary);
        self.last_active.set(Instant::now());
        self.refresh_status();
        self.emit(Event::Changed);
    }

    /// Claude (or an MCP server) asks something: a form in the chat.
    pub(super) fn elicit(self: &Rc<Self>, rpc: Value, params: &Value) {
        // A step in the browser (an MCP server's sign-in): opened only when the user says so.
        if params["mode"].as_str() == Some("url") {
            let url = params["url"].as_str().unwrap_or("").to_owned();
            let message = params["message"].as_str().unwrap_or("A step in the browser").to_owned();
            // (anything else would start whatever program the desktop has for it)
            if !web_address(&url) {
                if let Some(conn) = self.conn.borrow().clone() {
                    conn.respond(rpc, json!({ "action": "decline" }));
                }
                self.view.notice(&format!("Declined: an MCP server asked to open what isn't a web address: {}", crate::log::cut(&url)), "warning");
                return;
            }
            let options = vec![
                ("open".to_owned(), "Open in the browser".to_owned(), "allow_once".to_owned()),
                ("decline".to_owned(), "Decline".to_owned(), "reject_once".to_owned()),
            ];
            let serial = self.asked.get() + 1;
            self.asked.set(serial);
            let weak = Rc::downgrade(self);
            let choose: Rc<dyn Fn(String)> = Rc::new(move |id: String| {
                let Some(agent) = weak.upgrade() else { return };
                let index = agent.pending.borrow().iter().position(|p| p.serial == serial);
                if let Some(index) = index {
                    agent.choose(index, &id, None);
                }
            });
            let card = self.view.permission(&message, Some(&url), false, &options, choose);
            self.pending.borrow_mut().push(Pending { serial, rpc, options, card, title: message.clone(), detail: Some(url.clone()), form: None, url: Some(url) });
            self.refresh_status();
            self.emit(Event::Asked(message));
            return;
        }
        // No mode means a form (older MCP servers leave it out).
        if !matches!(params["mode"].as_str(), None | Some("form")) {
            if let Some(conn) = self.conn.borrow().clone() {
                conn.respond(rpc, json!({ "action": "decline" }));
            }
            return;
        }
        let message = params["message"].as_str().unwrap_or("Claude asks").to_owned();
        let serial = self.asked.get() + 1;
        self.asked.set(serial);
        let weak = Rc::downgrade(self);
        let answer: Rc<dyn Fn(Option<Value>)> = Rc::new(move |content| {
            if let Some(agent) = weak.upgrade() {
                agent.reply_form(serial, content);
            }
        });
        let form = self.view.form(&message, &params["requestedSchema"], answer);
        let card = form.card();
        // Away: Claude's own questions (AskUserQuestion's form: question_N fields) are
        // answered "decide yourself", the card saying so. Never a permission, never an MCP
        // server's form.
        let fields = params["requestedSchema"]["properties"].as_object();
        if let (Some(text), Some(fields)) = (crate::settings::away_answer(), fields.filter(|f| f.contains_key("question_0_custom"))) {
            let content: serde_json::Map<String, Value> = fields.keys().filter(|k| k.ends_with("_custom")).map(|k| (k.clone(), json!(text))).collect();
            if let Some(conn) = self.conn.borrow().clone() {
                conn.respond(rpc, json!({ "action": "accept", "content": content }));
            }
            card.resolve("→ You're away: Claude was told to decide itself and note it on the board");
            crate::settings::AWAY_ANSWERED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.last_active.set(Instant::now());
            return;
        }
        self.pending.borrow_mut().push(Pending { serial, rpc, options: Vec::new(), card, title: message.clone(), detail: None, form: Some(form), url: None });
        self.refresh_status();
        self.emit(Event::Asked(message));
    }

    pub(super) fn choose(self: &Rc<Self>, index: usize, option_id: &str, reason: Option<&str>) {
        let question = {
            let mut pending = self.pending.borrow_mut();
            if index >= pending.len() {
                return;
            }
            pending.remove(index)
        };
        let chosen = question.options.iter().find(|(id, _, _)| id == option_id);
        let name = chosen.map(|(_, name, _)| name.clone()).unwrap_or_default();
        if chosen.is_some_and(|(_, _, kind)| kind == "allow_always") {
            self.granted.set(true);
        }
        if let Some(conn) = self.conn.borrow().clone() {
            let answer = match &question.url {
                Some(url) if option_id == "open" => {
                    self.view.open_uri(url);
                    if let Err(why) = open_page(url) {
                        self.view.notice(&format!("The page didn't open ({why}). Open it yourself: {url}"), "error");
                    }
                    json!({ "action": "accept" })
                }
                Some(_) => json!({ "action": "decline" }),
                None => json!({ "outcome": { "outcome": "selected", "optionId": option_id, "reason": reason } }),
            };
            conn.respond(question.rpc, answer);
        }
        question.card.resolve(&match reason {
            Some(reason) => format!("→ {name}: {reason}"),
            None => format!("→ {name}"),
        });
        self.last_active.set(Instant::now());
        self.refresh_status();
        // Still blocked on another question: the status did not change, the inbox did.
        self.emit(Event::Changed);
    }

    pub(super) fn ask(self: &Rc<Self>, rpc: Value, params: &Value) {
        let tool = &params["toolCall"];
        let title = tool["title"].as_str().unwrap_or("this tool").replace('`', "");
        let input = &tool["rawInput"];
        let is_plan = input["plan"].is_string() && input["command"].is_null() && input["file_path"].is_null();
        let detail = input["command"]
            .as_str()
            .or_else(|| input["file_path"].as_str())
            .or_else(|| input["url"].as_str())
            .or_else(|| input["plan"].as_str())
            .map(str::to_owned);
        let options: Choices = params["options"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .filter_map(|o| {
                        Some((o["optionId"].as_str()?.to_owned(), o["name"].as_str()?.to_owned(), o["kind"].as_str().unwrap_or("").to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let serial = self.asked.get() + 1;
        self.asked.set(serial);
        let weak = Rc::downgrade(self);
        let choose: Rc<dyn Fn(String)> = Rc::new(move |id: String| {
            let Some(agent) = weak.upgrade() else { return };
            let index = agent.pending.borrow().iter().position(|p| p.serial == serial);
            if let Some(index) = index {
                agent.choose(index, &id, None);
            }
        });
        let asker = params["sessionId"].as_str().and_then(|id| self.subs.borrow().iter().find(|s| s.id == id).map(|s| s.title.borrow().clone()));
        let question = match &asker {
            Some(sub) => format!("Allow {title}? (asked by the subagent {sub})"),
            None => format!("Allow {title}?"),
        };
        let card = self.view.permission(&question, detail.as_deref(), is_plan, &options, choose);
        self.pending.borrow_mut().push(Pending { serial, rpc, options, card, title: title.clone(), detail, form: None, url: None });
        self.refresh_status();
        self.emit(Event::Asked(title));
    }

    pub(super) fn drop_questions(&self, why: &str) {
        for question in self.pending.borrow_mut().drain(..) {
            question.card.resolve(why);
        }
    }
}

/// Whether `url` is a page of the web and nothing else: http or https, one word.
fn web_address(url: &str) -> bool {
    let host = url.split_once("://").filter(|(scheme, _)| ["http", "https"].iter().any(|s| scheme.eq_ignore_ascii_case(s))).map(|(_, rest)| rest);
    host.is_some_and(|h| h.starts_with(|c: char| c.is_alphanumeric() || c == '[')) && !url.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// `url` in the user's browser (never from a test).
fn open_page(url: &str) -> Result<(), String> {
    if cfg!(test) || crate::api::test_instance() {
        return Ok(());
    }
    let opener = crate::paths::find_program("xdg-open").ok_or("xdg-open isn't installed")?;
    // In a scope of its own: a browser this starts isn't loomd's to end when it restarts.
    let words = crate::scope::apart(&[opener.to_string_lossy().into_owned(), url.to_owned()]);
    let mut command = std::process::Command::new(&words[0]);
    command.args(&words[1..]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    // Waited for, off this thread (no zombie left).
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_web_address_is_opened() {
        for page in ["https://example.com/login?x=$HOME", "HTTP://127.0.0.1:8080/cb", "http://[::1]/"] {
            assert!(super::web_address(page), "{page}");
        }
        for other in ["", "file:///etc/passwd", "vscode://x", "https://", "https:///x", "http:// x", "https://a.b/\n--x", "--help", "javascript://https://a.b"] {
            assert!(!super::web_address(other), "{other}");
        }
    }
}
