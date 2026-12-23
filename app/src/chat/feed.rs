//! The chat's state from loomd: following an agent or reading a resource, and applying
//! the feed's items to messages and rows, a streaming reply paced in.

use super::*;

impl Chat {
    /// Agent `agent`'s conversation, kept up to date as loomd sends it.
    pub fn follow(agent: u32, window: &mut Window, cx: &mut Context<Self>) -> Chat {
        let composer = crate::field::make("Message", COMPOSER_HINT, crate::field::Kind { bare: true, ..Default::default() }, cx);
        cx.observe(&composer, |chat, composer, cx| chat.complete(&composer, cx)).detach();
        cx.subscribe(&composer, move |chat, _, e: &InputEvent, cx| {
            // A picture pasted (the clipboard had no text): it goes with the next message.
            if let InputEvent::PastePictures(pictures) = e {
                return chat.attach(pictures.iter().cloned().map(std::sync::Arc::new).collect(), cx);
            }
            if let InputEvent::Changed = e {
                return chat.draft_changed(cx);
            }
            let InputEvent::Submit(text) = e else { return };
            // The box is empty by now: loomd forgets the draft before it gets the message.
            let pictures: Vec<_> = std::mem::take(&mut chat.images).into_iter().map(|p| p.image).collect();
            chat.draft_changed(cx);
            chat.keep_draft();
            // Dictation ends with the message sent (its words already in it): what it would
            // still hear must not write the sent text back.
            chat.dictation = None;
            let images: Vec<String> = pictures.iter().map(|image| loom_core::api::wire::base64(&image.bytes)).collect();
            let mut message = serde_json::json!({ "agent": agent.to_string(), "text": text });
            if !images.is_empty() {
                message["images"] = images.into();
            }
            // Refused (loomd gone, the agent closed): what was typed comes back, not lost.
            let (refused, back) = async_channel::bounded::<()>(1);
            conn::command_then("loom window", "send", message, move |result| {
                if result.is_none() {
                    let _ = refused.try_send(());
                }
            });
            let text = text.clone();
            cx.spawn(async move |this, cx| {
                if back.recv().await.is_ok() {
                    this.update(cx, |chat, cx| {
                        if let Some(composer) = chat.composer.clone() {
                            composer.update(cx, |c, cx| {
                                let text = draft::joined(&text, c.text());
                                c.set_text(&text, cx);
                            });
                        }
                        let since = std::mem::take(&mut chat.images).into_iter().map(|p| p.image);
                        chat.attach(pictures.into_iter().chain(since).collect(), cx);
                    })
                    .ok();
                }
            })
            .detach();
            chat.history_at = None;
            // Sending brings the end into view, as typing a message does.
            chat.list.scroll_to_end();
            cx.notify();
        })
        .detach();
        let focus = composer.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        let (wake, woken) = async_channel::bounded::<()>(1);
        let plan_wake = wake.clone();
        let feed = Feed::new(&format!("conversation/{agent}"), move || {
            let _ = wake.try_send(());
        });
        let feed_of = |resource: String, wake: async_channel::Sender<()>| {
            Feed::new(&resource, move || {
                let _ = wake.try_send(());
            })
        };
        let plan = feed_of(format!("plan/{agent}"), plan_wake.clone());
        let crew = feed_of(format!("crew/{agent}"), plan_wake.clone());
        let usage = feed_of("usage".into(), plan_wake.clone());
        let jobs = feed_of("jobs".into(), plan_wake.clone());
        let inputs = feed_of("inputs".into(), plan_wake.clone());
        let agents = feed_of("agents".into(), plan_wake);
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |chat, cx| chat.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Chat::empty(feed, cx);
        chat.composer = Some(composer);
        chat.agent = Some(agent);
        chat.plan = plan;
        chat.crew = crew;
        chat.usage = usage;
        chat.jobs = jobs;
        chat.inputs = inputs;
        chat.agents = agents;
        chat._follow = Some(follow);
        // Closed with a draft not sent yet: sent now.
        cx.on_release(move |_, _| draft::keep(agent)).detach();
        // What came with the feed (Feed::new took it in already): drawn whole.
        if let Some(feed) = chat.feed.take() {
            chat.apply(&feed.items(), 0, cx);
            chat.feed = Some(feed);
        }
        chat.take_draft(cx);
        chat
    }

    /// A conversation followed read-only, from loomd's `resource` (a subagent's,
    /// `subagent/<agent>/<id>`): no composer.
    pub fn reading(resource: &str, cx: &mut Context<Self>) -> Chat {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let feed = Feed::new(resource, move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |chat, cx| chat.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Chat::empty(feed, cx);
        chat._follow = Some(follow);
        if let Some(feed) = chat.feed.take() {
            chat.apply(&feed.items(), 0, cx);
            chat.feed = Some(feed);
        }
        chat
    }

    /// A fixed conversation (debug: a chat fixture, `fixture:` in devhooks), of items as loomd
    /// sends them.
    pub fn fixed(items: Vec<Value>, cx: &mut Context<Self>) -> Chat {
        let mut chat = Chat::empty(None, cx);
        chat.apply(&items, 0, cx);
        chat.fixed = items;
        chat
    }

    /// A fixed view of one text, drawn as a reply (a note read in the Notes view).
    pub fn show_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let items = vec![serde_json::json!({ "id": "note", "kind": "agent", "text": text })];
        self.apply(&items, 0, cx);
        self.fixed = items;
    }

    /// Debug: the fixed conversation's last reply is now `text` (a new one at first), as a
    /// streamed append from loomd would make it; still streaming until `done`.
    pub fn stream_fake(&mut self, text: &str, done: bool, cx: &mut Context<Self>) {
        let mut items = std::mem::take(&mut self.fixed);
        let status = if done { "done" } else { "streaming" };
        match items.last_mut() {
            Some(last) if last["id"] == "fakestream" => {
                last["text"] = text.into();
                last["status"] = status.into();
            }
            _ => items.push(serde_json::json!({ "id": "fakestream", "kind": "agent", "text": text, "status": status })),
        }
        // Only the last item changed, as loomd's append says.
        let from = self.sources.len().saturating_sub(usize::from(self.sources.last().is_some_and(|s| s.id == "fakestream")));
        self.apply(&items, from, cx);
        self.fixed = items;
    }

    pub(super) fn empty(feed: Option<Feed>, cx: &mut Context<Self>) -> Chat {
        // Bottom alignment, following the end: the list opens there and stays there while a
        // reply streams in, until the user scrolls up (and again once they scroll back down).
        let list = ListState::new(0, ListAlignment::Bottom, px(1000.));
        list.set_follow_mode(FollowMode::Tail);
        // Scrolled up from the end or back: drawn again, for the jump-to-latest button (as
        // gpui-kit's message scroller does; only when that changes).
        // (read after the scroll: the list is borrowed while its handler runs)
        // (the list reached through the chat, not held: the handler lives in the list)
        let chat = cx.weak_entity();
        let was_up = Rc::new(std::cell::Cell::new(false));
        list.set_scroll_handler(move |_, _, cx| {
            let (chat, was_up) = (chat.clone(), was_up.clone());
            cx.defer(move |cx| {
                chat.update(cx, |c, cx| {
                    let up = scrolled_up(&c.list);
                    if was_up.replace(up) != up {
                        cx.notify();
                    }
                })
                .ok();
            });
        });
        // The theme changed: the messages' code coloured for the new one.
        cx.observe_global::<Theme>(|c: &mut Chat, cx| c.recolour(cx)).detach();
        Chat { feed, sources: Vec::new(), item_ix: Vec::new(), toggled: HashSet::new(), messages: Rc::default(), index: Rc::default(), list, scale: 1.0, sel: SharedSel::default(), drag: Rc::default(), fixed: Vec::new(), focus_handle: cx.focus_handle(), composer: None, hint_shown: gpui::SharedString::default(), agent: None, forms: Rc::default(), diagrams: Rc::default(), pictures: Rc::default(), form_boxes: Rc::default(), form_of: Default::default(), plan: None, crew: None, usage: None, jobs: None, draft: Default::default(), inputs: None, agents: None, history_at: None, history_draft: String::new(), ticking: None, completion: None, completing: None, completed_at: (String::new(), 0), send_focus: cx.focus_handle().tab_stop(true), jump_focus: cx.focus_handle().tab_stop(true), empty_keyed: None, mic_focus: cx.focus_handle().tab_stop(true), dictation: None, option_menu: None, images: Vec::new(), side: None, why: None, finding: None, found: Vec::new(), found_at: 0, found_query: String::new(), _follow: None, pace: None, stream_cache: Default::default(), settled: 0, visible: false, marked: false, _pacer: None, _copied: None, pressed: Default::default(), waiting_since: None, settle: Default::default(), strips_scroll: Default::default(), given: Rc::default(), stopping: None, opens_links: false, strips: Default::default(), crew_hidden: false, said_aloud: RefCell::default(), coloured_for: rgb(&Theme::of(cx)), found_target: Vec::new() }
    }

    /// Applies what loomd sent: compared from the first message it changed.
    pub(super) fn update(&mut self, cx: &mut Context<Self>) {
        for side in [&self.plan, &self.crew, &self.usage, &self.jobs].into_iter().flatten() {
            if side.update() != Changed::Nothing {
                cx.notify();
            }
        }
        // No subagents left: the next ones show (folding was for those).
        if self.crew_hidden && self.crew.as_ref().is_none_or(|c| c.items().iter().all(|c| !c["ended"].is_null())) {
            self.crew_hidden = false;
        }
        for side in [&self.inputs, &self.agents].into_iter().flatten() {
            if side.update() != Changed::Nothing {
                // What completion offers may have come (Claude's commands, this agent): the word
                // at the caret is looked at again.
                self.completed_at = (String::new(), usize::MAX);
                cx.notify();
            }
        }
        self.take_draft(cx);
        // Its turn stopped.
        if self.stopping.is_some() && self.mine(&self.agents).is_none_or(|me| me["busy"] != true) {
            self.stopping = None;
        }
        // Claude's suggested next prompt: written in the empty composer, Tab takes it.
        let suggestion = self.mine(&self.inputs).and_then(|i| i["suggestion"].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        if let Some(composer) = &self.composer {
            let placeholder: gpui::SharedString = match suggestion {
                Some(s) => format!("{s}   · Tab takes it").into(),
                // Asleep: what sending does (its settings show as it will start).
                None if self.mine(&self.agents).is_some_and(|me| me["status"] == "suspended") => ASLEEP_HINT.into(),
                None => COMPOSER_HINT.into(),
            };
            if self.hint_shown != placeholder {
                self.hint_shown = placeholder.clone();
                composer.update(cx, |c, cx| c.set_placeholder(placeholder, cx));
            }
        }
        let Some(feed) = self.feed.take() else { return };
        let from = match feed.update() {
            Changed::Nothing => None,
            Changed::All => Some(0),
            // Changes come near the end (a streaming reply): the earliest changed item, looked
            // for from the end, and the message covering it.
            Changed::Items(mut ids) => {
                let items = feed.items();
                let mut first = items.len();
                for (ix, item) in items.iter().enumerate().rev() {
                    if ids.is_empty() {
                        break;
                    }
                    let before = ids.len();
                    ids.retain(|id| item["id"].as_str() != Some(id.as_str()));
                    if ids.len() < before {
                        first = ix;
                    }
                }
                // A turn's end (its files counted late): its first group says what it did.
                if items.get(first).is_some_and(|i| i["kind"] == "turn") {
                    first = model::turn_start(&items, first);
                }
                Some(model::first_changed(&self.item_ix, &self.sources, first))
            }
        };
        // A turn ended or began (the agent's status): its groups fold or open (see `apply`).
        let from = from.or_else(|| (self.settled_in(&feed.items()) != self.settled).then_some(self.sources.len()));
        if let Some(from) = from {
            self.apply(&feed.items(), from, cx);
        }
        self.feed = Some(feed);
    }

    /// Where the finished turns of `items` end (model::settled): the turn under way of a
    /// followed agent stays open, and a subagent's conversation read never folds (its
    /// progress is not known here); a fixture's is all finished.
    pub(super) fn settled_in(&self, items: &[Value]) -> usize {
        match self.agent {
            Some(_) => model::settled(items, self.mine(&self.agents).is_some_and(|me| matches!(me["status"].as_str(), Some("working" | "starting" | "blocked")))),
            None if self._follow.is_some() => 0,
            None => items.len(),
        }
    }

    /// Every message made again from its source, its code coloured for the theme now (only
    /// colours change, so the rows stay as they are).
    fn recolour(&mut self, cx: &mut Context<Self>) {
        // The code's colours follow the text colour only: the same one, nothing to make again.
        let fg = rgb(&Theme::of(cx));
        if fg == self.coloured_for {
            return;
        }
        self.coloured_for = fg;
        *self.messages.borrow_mut() = self.sources.iter().map(|s| s.message(fg, &self.toggled)).collect();
        cx.notify();
    }

    /// The conversation's items are now `items`, the same as before up to message `from`:
    /// messages from the first changed one on are made again, and only rows that changed are
    /// laid out again (a streaming reply: the rows from its first changed block).
    pub fn apply(&mut self, items: &[Value], from: usize, cx: &mut Context<Self>) {
        let mut from = from.min(self.sources.len());
        // Where finished turns end moved: made again from the first turn that may fold or open.
        let settled = self.settled_in(items);
        if settled != self.settled {
            let turn = model::turn_start(items, settled.min(self.settled));
            from = from.min(self.item_ix.partition_point(|r| r.end <= turn));
            self.settled = settled;
        }
        let old_count = self.sources.len();
        // The messages from `from` on, made again from their items (compared, then kept where
        // they are the same).
        let (same, mut tail) = model::tail_from(&self.item_ix, &self.sources, items, from, settled);
        self.pace_tail(&mut tail, cx);
        let new_count = from + tail.len();
        // The items each message covers may have moved (thinking taken away): kept current.
        self.item_ix.truncate(from);
        self.item_ix.extend(tail.iter().map(|(range, _)| range.clone()));
        if same == new_count && same == old_count {
            return;
        }
        let tail = &tail[same - from..];
        let sources: Vec<Source> = tail.iter().map(|(_, s)| s.clone()).collect();
        let fg = rgb(&Theme::of(cx));
        let mut messages = self.messages.borrow_mut();
        let mut index = self.index.borrow_mut();
        let old_rows = index.len();
        let streamed = same + 1 == old_count && new_count == old_count;
        // Scrolled up into what changes: the reader stays where they are.
        let first_row = index.first.get(same).copied().unwrap_or(old_rows);
        let place = rows::Place::of(&self.list, first_row, &index, &messages, &self.sources);
        if streamed {
            // The last message changed (a reply streaming): its rows from the first change.
            let new = sources[0].message_cached(fg, &self.toggled, &mut self.stream_cache);
            let (rows, added) = index.replace_last(&messages[same], &new);
            messages[same] = new;
            // (reading before the rows replaced: the list keeps its place itself)
            let place = place.filter(|_| rows.contains(&self.list.logical_scroll_top().item_ix));
            self.list.splice(rows, added);
            if let Some(place) = place {
                place.keep(&self.list, &index, &messages, &self.sources.iter().map(|s| s.id.as_str()).collect::<Vec<_>>());
            }
        } else if same == old_count {
            // Messages added at the end; the old last row loses its bottom padding.
            for source in &sources {
                let message = source.message(fg, &self.toggled);
                index.push(&message);
                messages.push(message);
            }
            self.list.splice(old_rows..old_rows, index.len() - old_rows);
            if old_rows > 0 {
                self.list.remeasure_items(old_rows - 1..old_rows);
            }
        } else {
            // Anything else: made again from the first change; the row before it measured again
            // (its bottom gap may change).
            messages.truncate(same);
            messages.extend(sources.iter().map(|s| s.message(fg, &self.toggled)));
            *index = RowIndex::new(&messages);
            self.list.splice(first_row..old_rows, index.len() - first_row);
            if first_row > 0 {
                self.list.remeasure_items(first_row - 1..first_row);
            }
            if let Some(place) = place {
                place.keep(&self.list, &index, &messages, &self.sources[..same].iter().chain(&sources).map(|s| s.id.as_str()).collect::<Vec<_>>());
            }
        }
        // A form question waiting: its form, to fill in (kept while it waits), and a box for
        // each answer in words.
        let mut wanted_boxes = Vec::new();
        {
            let mut forms = self.forms.borrow_mut();
            forms.retain(|entry, _| messages.iter().any(|m| m.question.as_ref().is_some_and(|q| q.waiting && q.entry == *entry)));
            self.form_of.retain(|entry, _| forms.contains_key(entry));
            // Every waiting one (not only those changed: a question kept from before a restart
            // is checked too).
            for q in messages.iter().filter_map(|m| m.question.as_ref()).filter(|q| q.waiting) {
                if let Some(schema) = &q.form {
                    // A form kept for this entry id but of another question (loomd restarted:
                    // its ids begin again; AskUserQuestion's fields are always question_N) gives
                    // way, with its boxes; the same question keeps what was filled in.
                    let asked = json!({ "text": q.title, "schema": schema });
                    if self.form_of.get(&q.entry).is_some_and(|before| *before != asked) {
                        forms.remove(&q.entry);
                        self.form_boxes.borrow_mut().retain(|(entry, _), _| *entry != q.entry);
                    }
                    self.form_of.insert(q.entry.clone(), asked);
                    let model = forms.entry(q.entry.clone()).or_insert_with(|| loom_core::agent::form::FormModel::from_schema(schema));
                    for (f, field) in model.fields.iter().enumerate() {
                        if let loom_core::agent::form::Kind::Text { text, .. } = &field.kind
                            && !self.form_boxes.borrow().contains_key(&(q.entry.clone(), f))
                        {
                            let optional = !model.requires(&field.key);
                            // Claude Code's per-question "Other" (question_N_custom): named by its question.
                            let other = field.key.strip_suffix("_custom").map(|question| model.fields.iter().find(|q| q.key == question).map_or_else(String::new, |q| q.title.clone()));
                            wanted_boxes.push((q.entry.clone(), f, field.title.clone(), text.clone(), optional, other, field.description.clone()));
                        }
                    }
                }
            }
            self.form_boxes.borrow_mut().retain(|(entry, _), _| forms.contains_key(entry));
        }
        // Its question answered elsewhere (the pill, a bridge): the reason box goes.
        if self.why.as_ref().is_some_and(|(entry, _)| !messages.iter().any(|m| m.question.as_ref().is_some_and(|q| q.waiting && q.entry == *entry))) {
            self.why = None;
        }
        let wanted: std::collections::BTreeSet<String> = messages[same..].iter().flat_map(|m| m.images.iter()).filter(|id| !self.pictures.borrow().contains_key(*id)).cloned().collect();
        drop((messages, index));
        for (entry, field, title, text, optional, other, hint) in wanted_boxes {
            // Claude Code's own hint ("Type your own answer, or add a note to the option you
            // chose above"), else ours.
            let placeholder = match (&other, optional) {
                (Some(_), _) if !hint.is_empty() => format!("Other: {hint}"),
                (Some(_), true) => "Other: your own answer (optional)".to_owned(),
                (Some(_), false) => "Other: your own answer".to_owned(),
                (None, _) => title.clone(),
            };
            let label = match other {
                Some(question) if !question.is_empty() => format!("Your own answer to {question}"),
                Some(_) => "Your own answer".to_owned(),
                None => title,
            };
            let input = crate::field::kept(label, placeholder, cx);
            // Its default shown (it is what would be sent).
            if !text.is_empty() {
                input.update(cx, |i, cx| i.set_text(&text, cx));
            }
            let at = entry.clone();
            // (Enter keeps the text: the form goes with Alt+Enter, once every question has its
            // answer)
            cx.subscribe(&input, move |chat, input, e: &InputEvent, cx| {
                if let InputEvent::Changed = e {
                    let text = input.read(cx).text().to_string();
                    if let Some(model) = chat.forms.borrow_mut().get_mut(&at) {
                        model.set_text(field, &text);
                    }
                }
            })
            .detach();
            self.form_boxes.borrow_mut().insert((entry, field), input);
        }
        for id in wanted {
            self.fetch_picture(id, cx);
        }
        // A search open: its matches follow the conversation (one may be gone).
        if self.finding.is_some() && !self.found_query.is_empty() {
            self.find_again(cx);
        }
        self.sources.truncate(same);
        self.sources.extend(sources);

        // A selection in a message that changed may point past its text: let it go. A reply
        // streaming only grows, so one reaching into it stays (its ends are clamped as drawn).
        let mut sel = self.sel.borrow_mut();
        if !streamed && sel.selection().is_some_and(|s| s.anchor.seg.0 >= same || s.head.seg.0 >= same) {
            sel.set_selection(None);
        }
        cx.notify();
    }

    /// A streaming reply at the end shows only what has been revealed of it so far (deltas
    /// glide in rather than jump); the pacer reveals the rest frame by frame. A finished
    /// reply shows whole, and so does every delta with less motion asked for.
    pub(super) fn pace_tail(&mut self, tail: &mut [(Range<usize>, Source)], cx: &mut Context<Self>) {
        let reduce = cx.reduce_motion();
        let Some((_, last)) = tail.last_mut().filter(|(_, s)| s.kind == "agent" && s.streaming && self.visible && !reduce) else {
            self.pace = None;
            return;
        };
        let shown = match &self.pace {
            Some(p) if p.id == last.id => p.shown,
            // A reply already on screen (the window opened mid-stream) starts from all of it.
            _ => self.sources.iter().rfind(|s| s.id == last.id).map_or(0, |s| s.text.len()),
        };
        // A new reply opens with its first frame's worth, never empty.
        let shown = if shown == 0 { model::pace_step(last.text.len()) } else { shown };
        let shown = last.text.floor_char_boundary(shown.min(last.text.len()));
        self.pace = Some(Pace { id: last.id.clone(), shown, came: last.text.len() });
        if shown >= last.text.len() {
            return;
        }
        last.text.truncate(shown);
        if self._pacer.is_none() {
            self._pacer = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                    let more = this.update(cx, |c, cx| c.pace_frame(cx)).unwrap_or(false);
                    if !more {
                        this.update(cx, |c, _| c._pacer = None).ok();
                        return;
                    }
                }
            }));
        }
    }

    /// One frame of the pacer: more of the reply shown; false once all that came shows.
    pub(super) fn pace_frame(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(p) = &mut self.pace else { return false };
        if p.shown >= p.came {
            return false;
        }
        p.shown += model::pace_step(p.came - p.shown);
        let from = self.sources.len().saturating_sub(1);
        if let Some(feed) = self.feed.take() {
            self.apply(&feed.items(), from, cx);
            self.feed = Some(feed);
        } else {
            let items = std::mem::take(&mut self.fixed);
            self.apply(&items, from, cx);
            self.fixed = items;
        }
        self.pace.as_ref().is_some_and(|p| p.shown < p.came)
    }
}

/// See `Chat::pace`.
pub(super) struct Pace {
    pub(super) id: String,
    pub(super) shown: usize,
    pub(super) came: usize,
}

/// The theme's text colour as RGB bytes (what the code's colours are made for).
fn rgb(theme: &Theme) -> [u8; 3] {
    let fg = theme.fg.to_rgb();
    [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8)
}
