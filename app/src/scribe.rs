//! The Notes view's right panel (Ctrl+E there): Scribe (what it is doing, its questions, the
//! changes waiting for the user's OK, what it wrote, each to undo) and the vault's topics (a
//! chat about one a click away). loomd's `scribe` and `topics`.

use std::collections::HashMap;

use gpui::{Context, Entity, EventEmitter, FontWeight, Role, SharedString, Task, Window, div, prelude::*, px};
use loom_core::hub::{RECENT, when};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::button::small;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// A topic's chat was asked for: its name.
pub struct ChatAbout(pub String);

impl EventEmitter<ChatAbout> for ScribePanel {}

pub struct ScribePanel {
    /// Fills where it is put (the files panel's Notes tab), no width, colour or edge of its own.
    pub fill: bool,
    scribe: Option<Feed>,
    /// The vault's topics (`topics`), as last asked.
    topics: Vec<Value>,
    /// The topics came (until then, none isn't "no topics").
    topics_read: bool,
    showing_topics: bool,
    /// Its own Scribe / Topics tabs drawn (off when the window's strip picks them).
    pub tabs: bool,
    /// The boxes typed in, by what they are for and their item's id ("answer:question:3",
    /// "why:teach:2", "rule:teach:2", "fix:change:5"): Enter sends what is in them.
    boxes: HashMap<String, Entity<Input>>,
    /// Itself, for what its buttons ask of it.
    this: gpui::WeakEntity<ScribePanel>,
    _follow: Task<()>,
}

fn scribe(method: &str, params: Value) {
    conn::command("loom window", method, params);
}

impl ScribePanel {
    /// Scribe's own items, or the vault's topics (read again when they show).
    pub fn show_topics(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !self.showing_topics {
            self.read_topics(cx);
        }
        self.showing_topics = on;
        cx.notify();
    }

    pub fn new(cx: &mut Context<Self>) -> ScribePanel {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let scribe = Feed::new("scribe", move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |p, cx| p.update(cx)).is_err() {
                    break;
                }
            }
        });
        let mut panel = ScribePanel { fill: false, tabs: true, scribe, topics: Vec::new(), topics_read: false, showing_topics: false, boxes: HashMap::new(), this: cx.entity().downgrade(), _follow: follow };
        panel.read_topics(cx);
        panel
    }

    fn items(&self) -> Vec<Value> {
        self.scribe.as_ref().map(|f| f.items().clone()).unwrap_or_default()
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = &self.scribe {
            feed.update();
        }
        // A box for each thing that takes words, kept while its item is there.
        let mut wanted: Vec<(String, &'static str, &'static str, &'static str, &'static str, String)> = Vec::new();
        for i in self.items() {
            let Some(id) = i["id"].as_str().map(str::to_owned) else { continue };
            match (i["list"].as_str(), i["stage"].as_str()) {
                (Some("question"), _) => wanted.push((format!("answer:{id}"), "Your own answer", "Or your own answer, then Enter", "scribe_answer", "answer", String::new())),
                (Some("teach"), Some("drafting")) => {}
                (Some("teach"), Some("draft")) => wanted.push((format!("rule:{id}"), "The rule", "The rule, then Enter to keep it", "scribe_keep_rule", "rule", i["draft"].as_str().unwrap_or_default().to_owned())),
                (Some("teach"), _) => wanted.push((format!("why:{id}"), "Why not", "Why not? Then Enter (optional)", "scribe_teach", "said", String::new())),
                (Some("change"), _) if i["undone"] != true && i["kind"] != "dropped" => wanted.push((format!("fix:{id}"), "Ask Scribe to change it", "Ask Scribe to change it… Enter", "scribe_fix", "said", String::new())),
                _ => {}
            }
        }
        self.boxes.retain(|key, _| wanted.iter().any(|w| w.0 == *key));
        for (key, label, placeholder, method, field, text) in wanted {
            if self.boxes.contains_key(&key) {
                continue;
            }
            let id = key.split_once(':').map(|(_, id)| id.to_owned()).unwrap_or_default();
            let input = crate::field::new(label, placeholder, cx);
            input.update(cx, |i, cx| i.set_text(&text, cx));
            cx.subscribe(&input, move |_, _, e: &InputEvent, _| {
                let InputEvent::Submit(said) = e else { return };
                if !said.trim().is_empty() {
                    scribe(method, json!({ "id": id, field: said.trim() }));
                }
            })
            .detach();
            self.boxes.insert(key, input);
        }
        cx.notify();
    }

    /// The vault's topics asked for again.
    fn read_topics(&mut self, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "topics", json!({}), move |result| {
            let _ = done.try_send(result.and_then(|r| r["topics"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |this, cx| {
            if let Ok(topics) = answer.recv().await {
                this.update(cx, |p, cx| {
                    (p.topics, p.topics_read) = (topics, true);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn scribe_tab(&self, theme: &Theme) -> gpui::AnyElement {
        let items = self.items();
        let list = |name: &str| items.iter().filter(|i| i["list"] == name).cloned().collect::<Vec<_>>();
        let (questions, pending, recent, teach) = (list("question"), list("proposal"), list("change"), list("teach"));
        let status = items.iter().find(|i| i["id"] == "status").and_then(|s| s["doing"].as_str().filter(|d| !d.is_empty()).map(str::to_owned)).unwrap_or_else(|| "Scribe keeps what you tell your agents in your notes.".to_owned());
        let heading = |text: &'static str| div().pt(px(12.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(text);
        let small_text = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let card = || div().flex().flex_col().gap(px(6.)).p(px(10.)).mb(px(8.)).rounded(px(8.)).bg(theme.pane);
        let from = |v: &Value| {
            let title = v["title"].as_str().unwrap_or_default();
            small_text(format!("{}{}", v["topic"].as_str().unwrap_or_default(), if title.is_empty() { String::new() } else { format!(" · from {title}") }))
        };
        let mut body = div().flex().flex_col().child(div().id("scribe-status").role(Role::Status).aria_label(status.clone()).text_size(px(13.)).child(status));
        if questions.is_empty() && pending.is_empty() && recent.is_empty() && teach.is_empty() {
            body = body.child(div().pt(px(24.)).text_size(px(13.)).text_color(theme.quiet).child("Questions Scribe has, changes waiting for your OK, and what it wrote in your notes show up here."));
        }
        // A change said no to, or an answer that could become a rule: why, then a rule to keep.
        if !teach.is_empty() {
            body = body.child(heading("Why not?"));
            for t in &teach {
                let id = t["id"].as_str().unwrap_or_default().to_owned();
                let topic = t["topic"].as_str().unwrap_or_default().to_owned();
                let answered = t["kind"] == "answer";
                let mut c = card().child(from(t));
                match (answered, loom_core::scribe::proposal_from(t)) {
                    (false, Some(proposal)) => {
                        c = c.child(div().font_weight(FontWeight::BOLD).truncate().child(format!("{} · {}", proposal.change.note(), proposal.change.summary()))).child(div().font_family(loom_ui::fonts::MONO).text_size(px(12.)).child(proposal.change.diff()));
                    }
                    (true, _) => {
                        c = c.child(div().font_weight(FontWeight::BOLD).child(t["question"].as_str().unwrap_or_default().to_owned())).child(small_text(format!("You answered: {}", t["answer"].as_str().unwrap_or_default())));
                    }
                    (false, None) => continue,
                }
                let stage = t["stage"].as_str().unwrap_or_default();
                let forget = id.clone();
                c = match stage {
                    "drafting" => c.child(small_text("Drafting a rule…".into())),
                    "draft" => {
                        let says = if answered { format!("Keep it as a rule for {topic}, so Scribe doesn't ask this again (change it as you like):") } else { format!("A rule for {topic}, kept in its topic file (change it as you like):") };
                        c.child(small_text(says)).children(self.boxes.get(&format!("rule:{id}")).cloned())
                    }
                    _ => c.child(small_text(format!("Tell Scribe why, and it keeps it as a rule for {topic} (and as a test it must pass). Optional."))).children(self.boxes.get(&format!("why:{id}")).cloned()),
                };
                if stage != "drafting" {
                    c = c.child(small(SharedString::from(format!("{id}-forget")), if stage == "draft" { "Drop" } else { "Skip" }, theme, move |_, _| scribe("scribe_forget", json!({ "id": forget }))));
                }
                body = body.child(c);
            }
        }
        if !questions.is_empty() {
            body = body.child(heading("Questions"));
            for q in &questions {
                let id = q["id"].as_str().unwrap_or_default().to_owned();
                let options: Vec<String> = q["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_owned)).collect();
                let skip = id.clone();
                body = body.child(
                    card()
                        .child(from(q))
                        .child(div().font_weight(FontWeight::BOLD).child(q["question"].as_str().unwrap_or_default().to_owned()))
                        .children(options.into_iter().enumerate().map(|(i, option)| {
                            let (id, answer) = (id.clone(), option.clone());
                            small(SharedString::from(format!("{id}-option-{i}")), option, theme, move |_, _| scribe("scribe_answer", json!({ "id": id, "answer": answer })))
                        }))
                        .children(self.boxes.get(&format!("answer:{id}")).cloned())
                        .child(small(SharedString::from(format!("{id}-skip")), "Skip", theme, move |_, _| scribe("scribe_drop", json!({ "id": skip })))),
                );
            }
        }
        if !pending.is_empty() {
            body = body.child(heading("Waiting for your OK"));
            for p in &pending {
                let Some(proposal) = loom_core::scribe::proposal_from(p) else { continue };
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                let (yes, no) = (id.clone(), id.clone());
                body = body.child(
                    card()
                        .child(from(p))
                        .child(div().font_weight(FontWeight::BOLD).truncate().child(proposal.change.note().to_owned()))
                        .when(!proposal.reason.is_empty(), |d| d.child(div().text_size(px(13.)).child(proposal.reason.clone())))
                        .child(div().font_family(loom_ui::fonts::MONO).text_size(px(12.)).child(proposal.change.diff()))
                        .children(p["why"].as_str().filter(|w| !w.is_empty()).map(|why| div().text_size(px(12.)).text_color(if p["failed"] == true { theme.err } else { theme.quiet }).child(why.to_owned())))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(small(SharedString::from(format!("{id}-write")), "Write it", theme, move |_, _| scribe("scribe_decide", json!({ "id": yes, "write": true }))))
                                .child(small(SharedString::from(format!("{id}-dont")), "Don't", theme, move |_, _| scribe("scribe_decide", json!({ "id": no, "write": false })))),
                        ),
                );
            }
        }
        body = body.child(div().pt(px(10.)).flex().child(small("full-history", "Full history", theme, {
            let this = self.this.clone();
            move |_, cx| {
                this.update(cx, |_, cx| cx.emit(ShowHistory)).ok();
            }
        })));
        if !recent.is_empty() {
            body = body.child(heading("Written"));
            for v in recent.iter().take(RECENT) {
                let Some(proposal) = loom_core::scribe::proposal_from(v) else { continue };
                let id = v["id"].as_str().unwrap_or_default().to_owned();
                let (undone, dropped) = (v["undone"] == true, v["kind"] == "dropped");
                let mut said = vec![proposal.change.summary()];
                if dropped {
                    said.push("not written".to_owned());
                } else if undone {
                    said.push("undone".to_owned());
                }
                said.push(when(v["at"].as_u64().unwrap_or(0)));
                // Undo: only a change written, not undone yet, and kept with what it did.
                let undoable = !undone && !dropped && (v["after"].is_string() || v["undoable"] == true);
                let undo = id.clone();
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().when(undone || dropped, |d| d.text_color(theme.quiet)).child(proposal.change.note().to_owned())).child(small_text(said.join(" · "))))
                                .when(undoable, |d| d.child(small(SharedString::from(format!("{id}-undo")), "Undo", theme, move |_, _| scribe("scribe_undo", json!({ "id": undo }))))),
                        )
                        // A comment on it: Scribe changes the note as the user says.
                        .when(undoable, |d| d.children(self.boxes.get(&format!("fix:{id}")).cloned())),
                );
            }
        }
        body.into_any_element()
    }

    fn topics_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut body = div().flex().flex_col().gap(px(2.));
        if !self.topics_read {
            body = body.child(crate::files::loading("topics-loading", theme));
        } else if self.topics.is_empty() {
            body = body.child(div().text_size(px(13.)).text_color(theme.quiet).child("No topics yet: Settings → Add-ons → Notes makes them."));
        }
        for (i, t) in self.topics.iter().enumerate() {
            let name = t["name"].as_str().unwrap_or_default().to_owned();
            let about = name.clone();
            let this = cx.entity().downgrade();
            body = body.child(
                div()
                    .id(("topic", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().when(t["enabled"] == false, |d| d.text_color(theme.quiet)).child(name.clone()))
                            .child(div().text_size(px(12.)).text_color(theme.quiet).truncate().child(t["listens_for"].as_str().unwrap_or_default().to_owned())),
                    )
                    .child(
                        small(("topic-chat", i), "Chat", theme, move |_, cx| {
                            this.update(cx, |_, cx| cx.emit(ChatAbout(about.clone()))).ok();
                        })
                        .aria_label(format!("A chat about {name}")),
                    ),
            );
        }
        body.into_any_element()
    }
}

impl Render for ScribePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let tab = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(on)
                .tab_index(0)
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme.bubble))
                .hover(|d| d.bg(theme.pane))
                .focus_visible(|d| d.bg(theme.pane))
                .child(label)
        };
        let body = if self.showing_topics { self.topics_tab(&theme, cx) } else { self.scribe_tab(&theme) };
        div()
            .id("scribe-panel")
            .role(Role::Region)
            .aria_label("Scribe and topics")
            .when(!self.fill, |d| d.w(px(340.)).flex_shrink_0().bg(theme.sidebar))
            .when(self.fill, |d| d.size_full())
            .h_full()
            .flex()
            .flex_col()
            .when(self.tabs, |d| d.child(
                div()
                    .id("scribe-tabs")
                    .role(Role::TabList)
                    .flex()
                    .gap(px(4.))
                    .p(px(8.))
                    .child(tab("scribe-tab", "Scribe", !self.showing_topics).on_click(cx.listener(|p, _, _, cx| {
                        p.showing_topics = false;
                        cx.notify();
                    })))
                    .child(tab("topics-tab", "Topics", self.showing_topics).on_click(cx.listener(|p, _, _, cx| {
                        p.showing_topics = true;
                        p.read_topics(cx);
                        cx.notify();
                    }))),
            ))
            .child(div().id("scribe-body").flex_1().min_h_0().overflow_y_scroll().px(px(12.)).pb(px(12.)).when(!self.tabs, |d| d.pt(px(12.))).child(body))
    }
}

/// The panel asked for the full history page.
pub struct ShowHistory;

impl EventEmitter<ShowHistory> for ScribePanel {}

/// The history page was left.
pub struct CloseHistory;

/// Everything Scribe wrote or was told no, newest first, by day (`scribe_history`): searched,
/// filtered by topic, what wasn't written shown or not; each written change to undo.
pub struct HistoryPage {
    changes: Vec<Value>,
    search: Entity<Input>,
    topic: String,
    dropped: bool,
}

impl EventEmitter<CloseHistory> for HistoryPage {}

impl HistoryPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> HistoryPage {
        let search = crate::field::new("Search the history", "Search the notes, reasons and lines", cx);
        // Filtered again on a new query only (the box also notifies as its caret blinks).
        cx.subscribe(&search, |_, _, event: &crate::field::InputEvent, cx| {
            if matches!(event, crate::field::InputEvent::Changed) {
                cx.notify();
            }
        })
        .detach();
        search.read(cx).focus_handle(cx).focus(window, cx);
        let page = HistoryPage { changes: Vec::new(), search, topic: String::new(), dropped: false };
        page.read(cx);
        page
    }

    fn read(&self, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "scribe_history", json!({ "limit": loom_core::hub::PAGE }), move |result| {
            let _ = done.try_send(result.and_then(|r| r["changes"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |this, cx| {
            if let Ok(changes) = answer.recv().await {
                this.update(cx, |p, cx| {
                    p.changes = changes;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

impl Render for HistoryPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let search = self.search.read(cx).text().to_lowercase();
        let mut topics: Vec<String> = self.changes.iter().filter_map(|v| v["topic"].as_str().map(str::to_owned)).collect();
        topics.sort();
        topics.dedup();
        let this = cx.entity().downgrade();
        let chip = |id: SharedString, label: String, on: bool, pick: Box<dyn Fn(&mut HistoryPage)>| {
            let this = this.clone();
            small(id, label, &theme, move |_, cx| {
                this.update(cx, |p, cx| {
                    pick(p);
                    cx.notify();
                })
                .ok();
            })
            .when(on, |d| d.border_color(theme.accent).text_color(theme.accent))
        };
        let mut filters = div().flex().flex_wrap().gap(px(6.)).child(chip("topic-all".into(), "All topics".into(), self.topic.is_empty(), Box::new(|p| p.topic.clear())));
        for (i, t) in topics.iter().enumerate() {
            let name = t.clone();
            filters = filters.child(chip(SharedString::from(format!("topic-{i}")), t.clone(), self.topic == *t, Box::new(move |p| p.topic = name.clone())));
        }
        filters = filters.child(chip("show-dropped".into(), if self.dropped { "Not written: shown".into() } else { "Not written: hidden".into() }, self.dropped, Box::new(|p| p.dropped = !p.dropped)));
        let mut list = div().flex().flex_col();
        let (mut day, mut shown) = (String::new(), 0);
        for v in &self.changes {
            let dropped = v["kind"] == "dropped";
            if (dropped && !self.dropped) || (!self.topic.is_empty() && v["topic"].as_str() != Some(self.topic.as_str())) {
                continue;
            }
            let Some(p) = loom_core::scribe::proposal_from(v) else { continue };
            if !search.is_empty() && !format!("{} {} {} {}", p.change.note(), p.reason, p.change.diff(), v["title"].as_str().unwrap_or("")).to_lowercase().contains(&search) {
                continue;
            }
            let at = v["at"].as_u64().unwrap_or(0);
            if loom_core::hub::day_of(at) != day {
                day = loom_core::hub::day_of(at);
                list = list.child(div().pt(px(14.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(loom_core::hub::day_heading(at)));
            }
            let undone = v["undone"] == true;
            let id = v["id"].as_str().unwrap_or_default().to_owned();
            let mut said = vec![p.change.summary()];
            if dropped {
                said.push("not written".to_owned());
            } else if undone {
                said.push("undone".to_owned());
            }
            said.push(loom_core::hub::clock(at));
            let undo = id.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().when(undone || dropped, |d| d.text_color(theme.quiet)).child(format!("{} · {}", v["topic"].as_str().unwrap_or_default(), p.change.note())))
                            .child(div().text_size(px(12.)).text_color(theme.quiet).child(said.join(" · ")))
                            .when(!p.reason.is_empty(), |d| d.child(div().text_size(px(12.)).child(p.reason.clone()))),
                    )
                    .when(!dropped && !undone && !id.is_empty(), |d| d.child(small(SharedString::from(format!("{id}-history-undo")), "Undo", &theme, move |_, _| scribe("scribe_undo", json!({ "id": undo }))))),
            );
            shown += 1;
        }
        if shown == 0 {
            list = list.child(div().pt(px(12.)).text_color(theme.quiet).child(if self.changes.is_empty() { "Nothing written yet." } else { "No change matches." }));
        }
        div()
            .id("notes-history")
            .role(Role::Region)
            .aria_label("Scribe's history")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(format!("What Scribe wrote, the latest {}", loom_core::hub::PAGE)))
                    .child(small("history-refresh", "Refresh", &theme, {
                        let this = cx.entity().downgrade();
                        move |_, cx| {
                            this.update(cx, |p, cx| p.read(cx)).ok();
                        }
                    }))
                    .child(small("history-back", "Back to the chat", &theme, {
                        let this = cx.entity().downgrade();
                        move |_, cx| {
                            this.update(cx, |_, cx| cx.emit(CloseHistory)).ok();
                        }
                    })),
            )
            .child(self.search.clone())
            .child(filters)
            .child(div().id("history-list").flex_1().min_h_0().overflow_y_scroll().child(list))
    }
}
