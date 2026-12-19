//! Answering the agent's question: the waiting question, an option picked, a form sent,
//! a permission allowed or denied.

use super::*;

impl Chat {
    /// Sends `answer` (its `option`, `content` or `skip`) for question `entry`: to loomd, or
    /// printed for a fixture (`ANSWER {…}`).
    pub(super) fn answer(&self, entry: &str, mut answer: Value) {
        answer["entry"] = entry.into();
        match self.agent {
            Some(agent) => {
                answer["agent"] = agent.to_string().into();
                conn::command("loom window", "answer", answer);
            }
            None => println!("ANSWER {answer}"),
        }
    }

    pub(super) fn send_form(&self, entry: &str, skip: bool) {
        if skip {
            return self.answer(entry, json!({ "skip": true }));
        }
        let content = self.forms.borrow().get(entry).map(|m| m.content());
        match content {
            Some(Ok(content)) => self.answer(entry, json!({ "content": content })),
            Some(Err(why)) => conn::tell(&why),
            None => {}
        }
    }

    /// Findings card `entry`'s checked findings sent to the agent as one message of the user's
    /// (printed for a fixture: `SEND …`), once: the card says Sent when loomd took it (and for
    /// good once the message is in the conversation); refused, it stays as it was.
    pub(super) fn fix_findings(&mut self, entry: &str, cx: &mut Context<Self>) {
        let key = model::sent_key(entry);
        // On its way: a second press sends nothing more.
        if self.pressed.get(&key).is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(10)) {
            return;
        }
        let text = {
            let messages = self.messages.borrow();
            let Some(q) = messages.iter().find(|m| m.id == entry).and_then(|m| m.question.as_ref()) else { return };
            if !q.answer.is_empty() {
                return;
            }
            model::fix_message(q.findings.as_deref().unwrap_or_default())
        };
        let Some(text) = text else { return conn::tell("No finding is set to Fix") };
        let Some(agent) = self.agent else {
            println!("SEND {}", json!(text));
            return self.toggle(&key, cx);
        };
        self.pressed.insert(key.clone(), std::time::Instant::now());
        // Refused: command_then has told the user why; the card stays to send again.
        let (done, came) = async_channel::bounded::<bool>(1);
        conn::command_then("loom window", "send", json!({ "agent": agent.to_string(), "text": text }), move |result| {
            let _ = done.try_send(result.is_some());
        });
        cx.spawn(async move |this, cx| {
            let Ok(sent) = came.recv().await else { return };
            this.update(cx, |chat, cx| {
                chat.pressed.remove(&key);
                if sent && !chat.toggled.contains(&key) {
                    chat.toggle(&key, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The waiting question (the last one waiting: a findings card after it doesn't hide it).
    pub(super) fn waiting(&self) -> Option<model::Question> {
        self.messages.borrow().iter().rev().filter_map(|m| m.question.as_ref()).find(|q| q.waiting).cloned()
    }

    /// Option `n` (from 1) of the waiting question: a choice in the form's first list of
    /// choices. Never a permission's (Alt+Y / Alt+N): its buttons' order differs by prompt.
    pub(super) fn pick(&mut self, n: usize, cx: &mut Context<Self>) -> bool {
        let Some(q) = self.waiting() else { return false };
        let field = self.forms.borrow().get(&q.entry).and_then(|m| m.fields.iter().position(|f| matches!(f.kind, loom_core::agent::form::Kind::Choice { .. })));
        match field {
            Some(field) => {
                self.act(render::Act::Pick { entry: q.entry, field, option: n - 1 }, cx);
                true
            }
            None => false,
        }
    }

    /// Alt+Y / Alt+N: the waiting permission question's option allowing once, or denying.
    pub(super) fn allow(&mut self, allow: bool) {
        let Some(q) = self.waiting() else { return };
        if let Some((id, ..)) = q.keyed(allow).and_then(|i| q.options.get(i)) {
            self.answer(&q.entry, json!({ "option": id }));
        }
    }

    /// Alt+Shift+N (or the card's "Deny, saying why…"): the box for why permission question
    /// `entry` (None: the waiting one) is denied, focused over the message box. Enter denies
    /// with it, Esc goes back without answering; Alt+N still denies plainly.
    pub(super) fn deny_why(&mut self, entry: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let question = match entry {
            Some(entry) => self.messages.borrow().iter().filter_map(|m| m.question.as_ref()).find(|q| q.waiting && q.entry == entry).cloned(),
            None => self.waiting(),
        };
        let Some(q) = question.filter(|q| q.keyed(false).is_some()) else { return };
        let input = match &self.why {
            Some((entry, input)) if *entry == q.entry => input.clone(),
            _ => {
                let input = crate::field::make("Why you deny it", "Why not? Claude is told. Enter denies, Esc goes back", crate::field::Kind { one_line: true, ..Default::default() }, cx);
                cx.subscribe_in(&input, window, |chat, _, e: &InputEvent, window, cx| {
                    if let InputEvent::Submit(reason) = e {
                        chat.deny_with(reason.to_string(), window, cx);
                    }
                })
                .detach();
                self.why = Some((q.entry.clone(), input.clone()));
                input
            }
        };
        input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The question of the reason box denied with `reason`; the message box focused again.
    fn deny_with(&mut self, reason: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((entry, _)) = &self.why else { return };
        let deny = self.messages.borrow().iter().filter_map(|m| m.question.as_ref()).find(|q| q.waiting && q.entry == *entry).and_then(|q| Some(q.options.get(q.keyed(false)?)?.0.clone()));
        if let Some(option) = deny {
            self.answer(&entry.clone(), json!({ "option": option, "reason": reason }));
        }
        self.close_why(window, cx);
    }

    /// Esc in the reason box: closed, nothing answered, the message box focused again.
    pub(super) fn close_why(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.why = None;
        // (no message box, a fixture's chat: its own focus, so its keys still work)
        match &self.composer {
            Some(composer) => composer.read(cx).focus_handle(cx).focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// The reason box's card over the message box, saying what it denies.
    pub(super) fn why_card(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (entry, input) = self.why.as_ref()?;
        let title = self.messages.borrow().iter().filter_map(|m| m.question.as_ref()).find(|q| q.entry == *entry).map(|q| q.title.clone()).unwrap_or_default();
        let close = cx.entity().downgrade();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(6.)).child(
                div()
                    .id("deny-why")
                    .key_context("DenyWhy")
                    .role(A11yRole::Group)
                    .aria_label(format!("{title} Deny, saying why. Enter: deny. Esc: go back"))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.wait)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(theme.quiet).child(format!("{title} · Deny, saying why (Claude is told)")))
                            .child(loom_ui::button::small("deny-why-close", "Back  Esc", theme, move |window, cx| {
                                close.update(cx, |c, cx| c.close_why(window, cx)).ok();
                            }).aria_label("Back, without answering (Esc)")),
                    )
                    .child(div().px(px(4.)).rounded(px(6.)).bg(theme.fg.opacity(0.07)).child(input.clone())),
            ),
        )
    }

    /// Question `entry`'s row drawn again (its form changed).
    pub(super) fn redraw_question(&mut self, entry: &str, cx: &mut Context<Self>) {
        let at = self.messages.borrow().iter().position(|m| m.id == entry);
        if let Some(at) = at {
            let row = self.index.borrow().first[at];
            self.list.remeasure_items(row..row + 1);
            cx.notify();
        }
    }
}
