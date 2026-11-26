//! The Notes view's right panel (Ctrl+E there): Scribe (what it is doing, its questions, the
//! changes waiting for the user's OK, what it wrote, each to undo) and the vault's topics (a
//! chat about one a click away). loomd's `scribe` and `topics`, as the GTK window's Notes tab.

use std::collections::HashMap;

use gpui::{Context, Entity, EventEmitter, FontWeight, Role, SharedString, Task, Window, div, prelude::*, px};
use loom_core::hub::{RECENT, when};
use loom_core::window::conn;
use loom_core::window::feed::Feed;
use loom_ui::button::small;
use loom_ui::text_input::{Submit, TextInput};
use loom_ui::theme::Theme;
use serde_json::{Value, json};

/// A topic's chat was asked for: its name.
pub struct ChatAbout(pub String);

impl EventEmitter<ChatAbout> for ScribePanel {}

pub struct ScribePanel {
    scribe: Option<Feed>,
    /// The vault's topics (`topics`), as last asked.
    topics: Vec<Value>,
    showing_topics: bool,
    /// Each question's own-answer box, by the question's id.
    answers: HashMap<String, Entity<TextInput>>,
    _follow: Task<()>,
}

fn scribe(method: &str, params: Value) {
    conn::command("loom window", method, params);
}

impl ScribePanel {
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
        let mut panel = ScribePanel { scribe, topics: Vec::new(), showing_topics: false, answers: HashMap::new(), _follow: follow };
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
        // An answer box for each question asked, kept while it is.
        let questions: Vec<String> = self.items().iter().filter(|i| i["list"] == "question").filter_map(|i| i["id"].as_str().map(str::to_owned)).collect();
        self.answers.retain(|id, _| questions.contains(id));
        for id in questions {
            self.answers.entry(id.clone()).or_insert_with(|| {
                let input = cx.new(|cx| TextInput::new("Your own answer", "Or your own answer, then Enter", cx));
                cx.subscribe(&input, move |_, _, Submit(text): &Submit, _| {
                    if !text.trim().is_empty() {
                        scribe("scribe_answer", json!({ "id": id, "answer": text.trim() }));
                    }
                })
                .detach();
                input
            });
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
                    p.topics = topics;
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
        let (questions, pending, recent) = (list("question"), list("proposal"), list("change"));
        let status = items.iter().find(|i| i["id"] == "status").and_then(|s| s["doing"].as_str().filter(|d| !d.is_empty()).map(str::to_owned)).unwrap_or_else(|| "Scribe keeps what you tell your agents in your notes.".to_owned());
        let heading = |text: &'static str| div().pt(px(12.)).pb(px(4.)).text_size(px(12.)).text_color(theme.quiet).child(text);
        let small_text = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let card = || div().flex().flex_col().gap(px(6.)).p(px(10.)).mb(px(8.)).rounded(px(8.)).bg(theme.pane);
        let from = |v: &Value| {
            let title = v["title"].as_str().unwrap_or_default();
            small_text(format!("{}{}", v["topic"].as_str().unwrap_or_default(), if title.is_empty() { String::new() } else { format!(" · from {title}") }))
        };
        let mut body = div().flex().flex_col().child(div().id("scribe-status").role(Role::Status).aria_label(status.clone()).text_size(px(13.)).child(status));
        if questions.is_empty() && pending.is_empty() && recent.is_empty() {
            body = body.child(div().pt(px(24.)).text_size(px(13.)).text_color(theme.quiet).child("Questions Scribe has, changes waiting for your OK, and what it wrote in your notes show up here."));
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
                        .children(self.answers.get(&id).cloned())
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
                        .items_center()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().when(undone || dropped, |d| d.text_color(theme.quiet)).child(proposal.change.note().to_owned())).child(small_text(said.join(" · "))))
                        .when(undoable, |d| d.child(small(SharedString::from(format!("{id}-undo")), "Undo", theme, move |_, _| scribe("scribe_undo", json!({ "id": undo }))))),
                );
            }
        }
        body.into_any_element()
    }

    fn topics_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut body = div().flex().flex_col().gap(px(2.));
        if self.topics.is_empty() {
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
            .w(px(340.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_l_1()
            .border_color(theme.line)
            .child(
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
            )
            .child(div().id("scribe-body").flex_1().min_h_0().overflow_y_scroll().px(px(12.)).pb(px(12.)).child(body))
    }
}
