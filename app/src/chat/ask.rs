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

    /// The waiting question (the last one, if it waits).
    pub(super) fn waiting(&self) -> Option<model::Question> {
        self.messages.borrow().iter().rev().find_map(|m| m.question.clone()).filter(|q| q.waiting)
    }

    /// Option `n` (from 1) of the waiting question: a permission's option, or a choice in the
    /// form's first list of choices.
    pub(super) fn pick(&mut self, n: usize, cx: &mut Context<Self>) -> bool {
        let Some(q) = self.waiting() else { return false };
        if let Some((id, ..)) = q.options.get(n - 1) {
            self.answer(&q.entry, json!({ "option": id }));
            return true;
        }
        let field = self.forms.borrow().get(&q.entry).and_then(|m| m.fields.iter().position(|f| matches!(f.kind, loom_core::agent::form::Kind::Choice { .. })));
        match field {
            Some(field) => {
                self.act(render::Act::Pick { entry: q.entry, field, option: n - 1 }, cx);
                true
            }
            None => false,
        }
    }

    /// Alt+Y / Alt+N: the waiting permission question's first option allowing, or denying.
    pub(super) fn allow(&mut self, allow: bool) {
        let Some(q) = self.waiting() else { return };
        let wanted = if allow { "allow" } else { "reject" };
        if let Some((id, ..)) = q.options.iter().find(|(_, _, kind)| kind.starts_with(wanted)) {
            self.answer(&q.entry, json!({ "option": id }));
        }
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
