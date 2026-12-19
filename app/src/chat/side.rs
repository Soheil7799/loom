//! Ctrl+;: a side question about the work, answered beside the conversation and never added
//! to it (Claude Code's /btw), while the agent works too. The answers show in a card above the
//! composer: Esc dismisses it, F carries it on as an agent of its own (a copy of the
//! conversation, told what was asked and answered), Ctrl+; asks another.

use super::*;

/// The asides kept (shown, and given back with the next question as its history).
const KEPT: usize = 5;

/// How long a side question waits for its answer before the card says none came.
const SIDE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// A side chat: its questions and their answers (none while one is asked), and the box for
/// the next question while it is open.
pub(super) struct Side {
    asked: Vec<(String, Option<Result<String, String>>)>,
    input: Option<Entity<Input>>,
    /// The card's own focus: its keys (F, Esc) work there.
    focus: FocusHandle,
}

/// The message an agent carried on from a side chat starts with: what was asked and answered.
fn carry_on(asked: &[(String, Option<Result<String, String>>)]) -> Option<String> {
    let said: Vec<String> = asked.iter().filter_map(|(q, a)| Some(format!("I asked: {q}\n\nYou answered: {}", a.as_ref()?.as_ref().ok()?))).collect();
    (!said.is_empty()).then(|| format!("On the side of our conversation (with no tools):\n\n{}\n\nGo on from there: check or do what that answer could not.", said.join("\n\n")))
}

impl Chat {
    /// Ctrl+;: the side question's box, focused (opened first).
    pub(super) fn open_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.is_none() {
            return;
        }
        let side = self.side.get_or_insert_with(|| Side { asked: Vec::new(), input: None, focus: cx.focus_handle().tab_stop(true) });
        let input = match &side.input {
            Some(input) => input.clone(),
            None => {
                let input = crate::field::make("Side question", "Ask about this conversation (not added to it)", crate::field::Kind { one_line: true, ..Default::default() }, cx);
                cx.subscribe_in(&input, window, |chat, _, e: &InputEvent, window, cx| {
                    if let InputEvent::Submit(text) = e {
                        chat.ask_side(text.to_string(), window, cx);
                    }
                })
                .detach();
                side.input = Some(input.clone());
                input
            }
        };
        input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// `question` asked: the box gives way to the card, which takes the focus.
    fn ask_side(&mut self, question: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(agent), Some(side)) = (self.agent, self.side.as_mut()) else { return };
        if question.trim().is_empty() {
            return;
        }
        let history: Vec<Value> = side.asked.iter().filter_map(|(q, a)| Some(json!({ "question": q, "response": a.as_ref()?.as_ref().ok()? }))).collect();
        side.asked.push((question.clone(), None));
        let drop = side.asked.len().saturating_sub(KEPT);
        side.asked.drain(..drop);
        side.input = None;
        side.focus.focus(window, cx);
        let (answered, answer) = async_channel::bounded::<Result<String, String>>(1);
        conn::command_result("loom window", "side_question", json!({ "agent": agent.to_string(), "question": question, "history": history }), move |result| {
            let _ = answered.try_send(result.and_then(|r| r["answer"].as_str().map(str::to_owned).ok_or_else(|| loom_core::api::Error::Failed("No answer came.".into()))).map_err(|e| e.to_string()));
        });
        // The answer, else after a minute an error in its place (a late one is dropped).
        let timer = cx.background_executor().timer(SIDE_TIMEOUT);
        let late = question.clone();
        cx.spawn(async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update(cx, |chat, cx| chat.side_answered(&question, result, cx)).ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |chat, cx| chat.side_answered(&late, Err(format!("none came within {} s.", SIDE_TIMEOUT.as_secs())), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// `question`'s answer (or why none came) in its card, unless dismissed or answered already.
    fn side_answered(&mut self, question: &str, result: Result<String, String>, cx: &mut Context<Self>) {
        if let Some((_, slot)) = self.side.as_mut().and_then(|s| s.asked.iter_mut().rfind(|(q, a)| q == question && a.is_none())) {
            *slot = Some(result);
            cx.notify();
        }
    }

    /// Whether the side question's box is open (keys are typed there, not acted on).
    pub(super) fn side_typing(&self) -> bool {
        self.side.as_ref().is_some_and(|s| s.input.is_some())
    }

    /// Esc: the side chat dismissed, the composer focused again.
    pub(super) fn close_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.side = None;
        if let Some(composer) = &self.composer {
            composer.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// F: the side chat carried on as an agent of its own (a copy of this conversation, told
    /// what was asked and answered); dismissed here.
    pub(super) fn side_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(agent), Some(side)) = (self.agent, &self.side) else { return };
        let Some(send) = carry_on(&side.asked) else { return };
        let title = self.mine(&self.agents).and_then(|me| me["title"].as_str().map(str::to_owned)).unwrap_or_default();
        conn::command("loom window", "fork", json!({ "agent": agent.to_string(), "send": send, "title": format!("{title} (side question)") }));
        self.close_side(window, cx);
    }

    /// The side chat's card over the composer: its asides (the older dimmed), the box for the
    /// next while it is open, and its two ways out.
    pub(super) fn side_card(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let side = self.side.as_ref()?;
        let last = side.asked.len().saturating_sub(1);
        let answered = carry_on(&side.asked).is_some();
        let this = cx.entity().downgrade();
        let (fork, close) = (this.clone(), this);
        let asides = side.asked.iter().enumerate().map(|(i, (q, a))| {
            let (text, colour) = match a {
                None => ("Thinking…".to_owned(), theme.quiet),
                Some(Ok(answer)) => (answer.trim().to_owned(), theme.fg),
                Some(Err(why)) => (format!("No answer: {why}"), theme.err),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(i < last, |d| d.opacity(0.55))
                .child(div().id(("side-q", i)).role(A11yRole::Paragraph).aria_label(format!("You asked: {q}")).text_color(theme.quiet).child(q.clone()))
                // The newest answer read out as it comes.
                .child(div().id(("side-a", i)).role(if i == last { A11yRole::Status } else { A11yRole::Paragraph }).aria_label(text.clone()).text_color(colour).child(text))
        });
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(6.)).child(
                loom_ui::focus::ring(div(), theme)
                    .id("side-question")
                    .key_context("SideAnswer")
                    .track_focus(&side.focus)
                    .role(A11yRole::Group)
                    .aria_label("Side question, not added to the conversation. F: carry it on as an agent. Esc: dismiss")
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(theme.quiet).child("Side question · not added to the conversation"))
                            .when(answered, |d| {
                                d.child(loom_ui::button::small("side-fork", "Carry on as an agent  F", theme, move |window, cx| {
                                    fork.update(cx, |c, cx| c.side_to_agent(window, cx)).ok();
                                }).aria_label("Carry it on as an agent of its own (F)"))
                            })
                            .child(loom_ui::button::small("side-close", "Dismiss  Esc", theme, move |window, cx| {
                                close.update(cx, |c, cx| c.close_side(window, cx)).ok();
                            }).aria_label("Dismiss the side question (Esc)")),
                    )
                    .child(div().id("side-asides").flex().flex_col().gap(px(8.)).max_h(px(240.)).overflow_y_scroll().children(asides))
                    .children(side.input.clone().map(|input| div().key_context("SideAsk").px(px(4.)).rounded(px(6.)).bg(theme.fg.opacity(0.07)).child(input))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::carry_on;

    #[test]
    fn an_agent_carried_on_is_told_only_what_was_answered() {
        assert_eq!(carry_on(&[("why?".into(), None)]), None, "nothing answered yet");
        let asked = vec![("why?".into(), Some(Err("busy".into()))), ("what changed?".into(), Some(Ok("a.rs".into())))];
        assert_eq!(carry_on(&asked).unwrap(), "On the side of our conversation (with no tools):\n\nI asked: what changed?\n\nYou answered: a.rs\n\nGo on from there: check or do what that answer could not.");
    }
}
