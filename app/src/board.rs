//! A project's page: its board (`.loom/board.md`, lanes of cards) and its past conversations to
//! pick up again. A focused card moves to the next or previous lane with Alt+→/←; "+ Add" adds
//! one to a lane. The board is read again every few seconds while shown (an agent or a text
//! editor may change the file).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Entity, FontWeight, KeyBinding, Role, SharedString, Task, Window, actions, div,
    prelude::*, px,
};
use loom_core::window::conn;
use crate::field::{Input, InputEvent};
use loom_ui::button::small;
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(board, [CardLeft, CardRight, CloseBoard]);

/// A card being dragged to another lane: its id, and its title (drawn under the pointer).
#[derive(Clone)]
struct DraggedCard {
    id: i64,
    title: String,
}

impl Render for DraggedCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div().w(px(240.)).p(px(8.)).rounded(px(8.)).bg(theme.pane).border_1().border_color(theme.accent).text_color(theme.fg).opacity(0.9).child(self.title.clone())
    }
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("alt-left", CardLeft, Some("Card")), KeyBinding::new("alt-right", CardRight, Some("Card")), KeyBinding::new("escape", CloseBoard, Some("Board"))]);
}

/// How often the board is read again while shown.
// shortcut: polled, not watched; watch the file if this ever costs.
const REREAD: Duration = Duration::from_secs(3);
/// How often the tries are compared again at most: git reads every open try's worktree.
const RECOMPARE: Duration = Duration::from_secs(10);

/// A project page wants an agent: a past conversation resumed (session, folder, title).
pub struct Resume(pub String, pub String, pub String);

impl gpui::EventEmitter<Resume> for Board {}

/// A try kept (its branch merged back: `worktree_merge`) or dropped (`worktree_remove`, asked
/// first): the agent's id and which.
pub struct KeepTry(pub u32, pub &'static str);

impl gpui::EventEmitter<KeepTry> for Board {}

/// Back to the chat.
pub struct Close;

impl gpui::EventEmitter<Close> for Board {}

pub struct Board {
    /// The page's own focus (Esc closes it at once).
    pub focus_handle: gpui::FocusHandle,
    project: PathBuf,
    name: String,
    lanes: Vec<Value>,
    past: Vec<Value>,
    /// Every project's decisions (`decisions`), read with the board: this project's listed.
    decisions: Option<loom_core::window::feed::Feed>,
    _follow: Task<()>,
    /// The lane a card is being added to, and the box its title is typed in.
    adding: Option<(String, Entity<Input>)>,
    /// Each card's focus, kept by its id: moved to another lane it keeps the focus, so
    /// Alt+→ twice moves it twice (an element-path focus would be lost with its old lane).
    card_focus: std::collections::HashMap<i64, gpui::FocusHandle>,
    /// The session settings an agent of loom's offers (model, effort…): the tries' choices.
    options: Value,
    /// The card whose tries are being set up, and its "Check with" box.
    trying: Option<(i64, Entity<Input>)>,
    /// The open tries of its cards, compared (`board_compare`).
    tries: Vec<Value>,
    /// When the tries were last compared.
    compared: Option<std::time::Instant>,
    /// The project's checkout is pairing (read with the lanes, not each frame).
    paired: bool,
    _reread: Task<()>,
}

impl Board {
    /// The project the page is of.
    pub fn project(&self) -> &std::path::Path {
        &self.project
    }

    pub fn new(project: PathBuf, name: String, options: Value, cx: &mut Context<Self>) -> Board {
        let reread = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |b, cx| b.reread(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(REREAD).await;
            }
        });
        let paired = loom_core::worktrees::paired_from(&project).is_some();
        let (wake, woken) = async_channel::bounded::<()>(1);
        let decisions = loom_core::window::feed::Feed::new("decisions", move || {
            let _ = wake.try_send(());
        });
        let follow = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                let changed = |b: &mut Board| b.decisions.as_ref().is_some_and(|f| f.update() != loom_core::window::feed::Changed::Nothing);
                if this.update(cx, |b, cx| if changed(b) { cx.notify() }).is_err() {
                    break;
                }
            }
        });
        let board = Board { focus_handle: cx.focus_handle(), project, name, lanes: Vec::new(), past: Vec::new(), decisions, _follow: follow, adding: None, card_focus: Default::default(), options, trying: None, tries: Vec::new(), compared: None, paired, _reread: reread };
        board.read_past(cx);
        board
    }

    /// Esc: what is being typed is put away first, then the page.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.adding.take().is_none() & self.trying.take().is_none() {
            return cx.emit(Close);
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// The board read again as it is polled: a failure is dropped silently (no toast every
    /// few seconds, e.g. from an older loomd), the tries compared at most every RECOMPARE.
    fn reread(&mut self, cx: &mut Context<Self>) {
        let due = self.compared.is_none_or(|at| at.elapsed() >= RECOMPARE);
        self.read_lanes(cx);
        if due {
            self.read_tries(cx);
        }
    }

    /// The board as the file has it now, and its tries compared again (after the user acted).
    fn read(&mut self, cx: &mut Context<Self>) {
        self.read_lanes(cx);
        self.read_tries(cx);
    }

    fn read_lanes(&self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        // (lanes None on a failure: the last good lanes stay; pairing read either way)
        let (done, answer) = async_channel::bounded::<(Option<Vec<Value>>, bool)>(1);
        let project = self.project.clone();
        conn::command_result("loom window", "board", json!({ "project": self.project }), move |result| {
            let lanes = result.ok().and_then(|r| r["lanes"].as_array().cloned());
            let _ = done.try_send((lanes, loom_core::worktrees::paired_from(&project).is_some()));
        });
        cx.spawn(async move |_, cx| {
            if let Ok((lanes, paired)) = answer.recv().await {
                this.update(cx, |b, cx| {
                    let lanes = lanes.unwrap_or_else(|| b.lanes.clone());
                    if b.lanes != lanes || b.paired != paired {
                        b.lanes = lanes;
                        b.paired = paired;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Pairing started or stopped: said at once, not at the next poll.
    pub fn reread_paired(&mut self, cx: &mut Context<Self>) {
        self.paired = loom_core::worktrees::paired_from(&self.project).is_some();
        cx.notify();
    }

    /// The tries of its cards, compared again (git reads them in loomd).
    // shortcut: git runs for each open try at every reread; ask only for cards in view if many
    // tries stay open.
    fn read_tries(&mut self, cx: &mut Context<Self>) {
        self.compared = Some(std::time::Instant::now());
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Option<Vec<Value>>>(1);
        conn::command_result("loom window", "board_compare", json!({ "project": self.project }), move |result| {
            let _ = done.try_send(result.ok().and_then(|r| r["tries"].as_array().cloned()));
        });
        cx.spawn(async move |_, cx| {
            if let Ok(Some(tries)) = answer.recv().await {
                this.update(cx, |b, cx| {
                    if b.tries != tries {
                        b.tries = tries;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Card `card`'s tries set up: what to check them with asked, the ways to try it offered.
    fn start_trying(&mut self, card: i64, window: &mut Window, cx: &mut Context<Self>) {
        let verify = crate::field::kept("Check with", "Optional: a command each try runs when it's done, e.g. cargo test (exit 0 passes)", cx);
        verify.read(cx).focus_handle(cx).focus(window, cx);
        self.trying = Some((card, verify));
        cx.notify();
    }

    /// Card `card` tried by new agents, each with its settings in `each`.
    fn start_tries(&mut self, card: i64, each: Vec<Value>, cx: &mut Context<Self>) {
        let verify = self.trying.as_ref().map(|(_, v)| v.read(cx).text().trim().to_owned()).filter(|v| !v.is_empty());
        conn::command("loom window", "board_tries", json!({ "project": self.project, "card": card, "options": each, "verify": verify }));
        self.trying = None;
        self.read(cx);
    }

    fn read_past(&self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "past_conversations", json!({ "folder": self.project }), move |result| {
            let _ = done.try_send(result.and_then(|r| r["conversations"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |_, cx| {
            if let Ok(past) = answer.recv().await {
                this.update(cx, |b, cx| {
                    b.past = past;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Card `card` to the lane `by` lanes away from `lane`.
    fn move_card(&mut self, card: i64, lane: usize, by: isize, cx: &mut Context<Self>) {
        let to = lane as isize + by;
        let Some(target) = (to >= 0).then(|| self.lanes.get(to as usize)).flatten().and_then(|l| l["title"].as_str()) else { return };
        conn::command("loom window", "board_move", json!({ "project": self.project, "card": card, "lane": target }));
        self.read(cx);
    }

    fn start_adding(&mut self, lane: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = crate::field::new("New card", "A card's title, then Enter", cx);
        let target = lane.clone();
        cx.subscribe(&input, move |b, _, e: &InputEvent, cx| {
            let InputEvent::Submit(title) = e else { return };
            conn::command("loom window", "board_add", json!({ "project": b.project, "title": title.trim(), "lane": target }));
            b.adding = None;
            b.read(cx);
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.adding = Some((lane, input));
        cx.notify();
    }
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let lanes = self.lanes.clone();
        let adding = self.adding.clone();
        let ids: Vec<i64> = lanes.iter().flat_map(|l| l["cards"].as_array().into_iter().flatten()).filter_map(|c| c["id"].as_i64()).collect();
        self.card_focus.retain(|id, _| ids.contains(id));
        for id in ids {
            self.card_focus.entry(id).or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let card_focus = self.card_focus.clone();
        let (tries, trying, presets, this) = (self.tries.clone(), self.trying.clone(), try_presets(&self.options), cx.entity().downgrade());
        // (while pairing, Keep and Drop are refused: stop pairing first)
        let paired = self.paired;
        div()
            .id("project-page")
            .role(Role::Region)
            .aria_label(format!("{}: board and past conversations", self.name))
            .key_context("Board")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|b, _: &CloseBoard, window, cx| b.escape(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .child(div().flex().items_center().gap(px(8.)).child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(format!("{} · board", self.name))).child(small("board-close", "Close", &theme, {
                let this = this.clone();
                move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(Close)).ok();
                }
            })))
            .child(
                div().id("lanes").flex().gap(px(12.)).flex_1().min_h_0().overflow_x_scroll().children(lanes.iter().enumerate().map(|(l, lane)| {
                    let title = lane["title"].as_str().unwrap_or_default().to_owned();
                    let cards = lane["cards"].as_array().cloned().unwrap_or_default();
                    let add_lane = title.clone();
                    let adding_here = adding.as_ref().filter(|(lane, _)| *lane == title).map(|(_, input)| input.clone());
                    div()
                        .id(SharedString::from(format!("lane-{l}")))
                        .role(Role::List)
                        .aria_label(format!("{title}, {} cards", cards.len()))
                        // They share the width, down to 200 px each; then they scroll.
                        .flex_1()
                        .min_w(px(200.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(10.))
                        .bg(theme.sidebar)
                        .overflow_y_scroll()
                        // A card dragged here moves to this lane (shown while it is over it).
                        .drag_over::<DraggedCard>(move |style, _, _, _| style.bg(theme.bubble))
                        .on_drop(cx.listener({
                            let lane = title.clone();
                            move |b, card: &DraggedCard, _, cx| {
                                conn::command("loom window", "board_move", json!({ "project": b.project, "card": card.id, "lane": lane }));
                                b.read(cx);
                            }
                        }))
                        .child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("{title} · {}", cards.len())))
                        .children(cards.into_iter().map(|card| {
                            let id = card["id"].as_i64().unwrap_or_default();
                            let card_title = card["title"].as_str().unwrap_or_default().to_owned();
                            let body = card["body"].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned();
                            let done = card["done"].as_bool().unwrap_or(false);
                            // Its Try button shows on hover, or while the card (or the button) has the keyboard.
                            let focused = card_focus.get(&id).is_some_and(|f| f.contains_focused(window, cx));
                            div()
                                .id(SharedString::from(format!("card-{id}")))
                                .group("board-card")
                                .role(Role::ListItem)
                                .aria_label(format!("{card_title}{}", if done { ", done" } else { "" }))
                                .aria_description("Alt+← or Alt+→ moves it to another lane (or drag it)")
                                .cursor_grab()
                                .on_drag(DraggedCard { id, title: card_title.clone() }, |card, _, _, cx| cx.new(|_| card.clone()))
                                .key_context("Card")
                                .when_some(card_focus.get(&id), |d, f| d.track_focus(f))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .p(px(8.))
                                .rounded(px(8.))
                                .bg(theme.pane)
                                .border_1()
                                .border_color(theme.line)
                                .focus_visible(|d| d.border_color(theme.accent))
                                .on_action(cx.listener(move |b, _: &CardLeft, _, cx| b.move_card(id, l, -1, cx)))
                                .on_action(cx.listener(move |b, _: &CardRight, _, cx| b.move_card(id, l, 1, cx)))
                                .child(div().flex().gap(px(6.)).when(done, |d| d.text_color(theme.quiet).child(div().pt(px(4.)).child(crate::icons::icon(crate::icons::MARK_CHECK, theme.quiet, 12.)))).child(div().flex_1().min_w_0().child(card_title.clone())))
                                .when(!body.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).truncate().child(body)))
                                .children(tries.iter().filter(|t| t["card"].as_i64() == Some(id)).map(|t| try_row(t, paired, &theme, &this)))
                                .child(match trying.as_ref().filter(|(card, _)| *card == id) {
                                    Some((_, verify)) => div()
                                        .id(SharedString::from(format!("trying-{id}")))
                                        .role(Role::Group)
                                        .aria_label(format!("Try {card_title} with agents: each way starts them"))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(verify.clone())
                                        .child(div().flex().flex_wrap().gap(px(4.)).children(presets.iter().enumerate().map(|(i, (label, each))| {
                                            let (this, each) = (this.clone(), each.clone());
                                            small(SharedString::from(format!("try-{id}-{i}")), label.clone(), &theme, move |_, cx| {
                                                this.update(cx, |b, cx| b.start_tries(id, each.clone(), cx)).ok();
                                            })
                                        })).child(small(SharedString::from(format!("try-{id}-cancel")), "Cancel", &theme, {
                                            let this = this.clone();
                                            move |_, cx| {
                                                this.update(cx, |b, cx| {
                                                    b.trying = None;
                                                    cx.notify();
                                                })
                                                .ok();
                                            }
                                        })))
                                        .into_any_element(),
                                    None if done => div().into_any_element(),
                                    None => small(SharedString::from(format!("try-{id}")), "Try with agents…", &theme, {
                                        let this = this.clone();
                                        move |window, cx| {
                                            this.update(cx, |b, cx| b.start_trying(id, window, cx)).ok();
                                        }
                                    })
                                    .text_size(px(12.))
                                    .when(!focused, |b| b.opacity(0.).group_hover("board-card", |s| s.opacity(1.)))
                                    .into_any_element(),
                                })
                        }))
                        .child(match adding_here {
                            Some(input) => div().child(input).into_any_element(),
                            None => loom_ui::focus::ring(div(), &theme)
                                .id(SharedString::from(format!("add-{l}")))
                                .role(Role::Button)
                                .aria_label(format!("Add a card to {title}"))
                                .tab_index(0)
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .text_color(theme.quiet)
                                .cursor_pointer()
                                .hover(|d| d.bg(theme.pane))
                                .on_click(cx.listener(move |b, _, window, cx| b.start_adding(add_lane.clone(), window, cx)))
                                .child("+ Add")
                                .into_any_element(),
                        })
                })),
            )
            .children({
                // The project's decisions, newest first (as the feed has them).
                let here = self.project.to_string_lossy();
                let decisions: Vec<gpui::AnyElement> = self.decisions.as_ref().map(|f| f.items().iter().filter(|d| d["project"].as_str() == Some(here.as_ref())).map(|d| crate::widgets::decision_row(d, true, &theme)).collect()).unwrap_or_default();
                (!decisions.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("Decisions · {}", decisions.len())))
                        .child(div().id("board-decisions").role(Role::List).aria_label("Decisions").flex().flex_col().gap(px(6.)).max_h(px(240.)).overflow_y_scroll().children(decisions))
                })
            })
            .child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("Past conversations · {}", self.past.len())))
            .child(
                div().id("past").role(Role::List).aria_label("Past conversations").flex().flex_col().max_h(px(200.)).overflow_y_scroll().children(self.past.iter().take(100).enumerate().map(|(i, c)| {
                    let (session, folder) = (c["session"].as_str().unwrap_or_default().to_owned(), c["folder"].as_str().unwrap_or_default().to_owned());
                    let title = c["title"].as_str().unwrap_or("A past conversation").to_owned();
                    let resume = (session, folder, title.clone());
                    loom_ui::focus::ring(div(), &theme)
                        .id(("past-item", i))
                        .role(Role::Button)
                        .aria_label(format!("Resume {title}"))
                        .tab_index(0)
                        .flex()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.pane))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Resume(resume.0.clone(), resume.1.clone(), resume.2.clone()))))
                        .child(div().flex_1().truncate().child(title))
                        .child(div().text_size(px(12.)).text_color(theme.quiet).child(c["updated"].as_str().unwrap_or_default().chars().take(10).collect::<String>()))
                })),
            )
    }
}

/// A try under its card: what it changed and whether its check passed, then Keep (its
/// branch merged back) and Drop (its worktree removed), not while the project is `paired`.
fn try_row(t: &Value, paired: bool, theme: &Theme, board: &gpui::WeakEntity<Board>) -> impl IntoElement + use<> {
    let agent: u32 = t["agent"].as_str().and_then(|a| a.parse().ok()).unwrap_or_default();
    let title = format!("Try {}: {}", t["try"], t["title"].as_str().unwrap_or_default());
    let summary = try_summary(t);
    let action = |label: &'static str, method: &'static str| {
        let board = board.clone();
        small(SharedString::from(format!("{method}-{agent}")), label, theme, move |_, cx| {
            board.update(cx, |_, cx| cx.emit(KeepTry(agent, method))).ok();
        })
        .text_size(px(12.))
    };
    div()
        .id(SharedString::from(format!("try-row-{agent}")))
        .role(Role::Group)
        .aria_label(format!("{title}: {summary}"))
        .flex()
        .flex_col()
        .gap(px(2.))
        .pt(px(4.))
        .border_t_1()
        .border_color(theme.line)
        .child(div().text_size(px(12.)).truncate().child(title))
        .child(div().text_size(px(12.)).text_color(theme.quiet).child(summary))
        .when(!paired, |d| d.child(div().flex().gap(px(4.)).child(action("Keep", "worktree_merge")).child(action("Drop", "worktree_remove"))))
        .when(paired, |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child("Pairing: stop pairing to keep or drop a try")))
}

/// What a try changed and how its check went, in a line ("3 files, +40 −2 · not committed ·
/// check passed").
fn try_summary(t: &Value) -> String {
    if let Some(why) = t["error"].as_str() {
        return why.to_owned();
    }
    let files = t["files"].as_u64().unwrap_or(0);
    let mut line = format!("{files} file{}, +{} −{}", if files == 1 { "" } else { "s" }, t["added"].as_u64().unwrap_or(0), t["removed"].as_u64().unwrap_or(0));
    if t["committed"] == false {
        line.push_str(" · not committed");
    }
    match t["checked"].as_bool() {
        Some(true) => line.push_str(" · check passed"),
        Some(false) => line.push_str(" · check failed"),
        None => {}
    }
    line
}

/// The ways to try a card the session settings offer, each a label and its tries' settings:
/// the same ×2 and ×3, each model once and each pair of them (three at most), and the same
/// model at each effort.
fn try_presets(options: &Value) -> Vec<(String, Vec<Value>)> {
    // An option's values and names, flat or in groups; "default" is what "Same" already is.
    let values = |id: &str| -> Vec<(String, String)> {
        let option = options.as_array().into_iter().flatten().find(|o| o["id"] == id);
        let entries = option.and_then(|o| o["options"].as_array()).into_iter().flatten();
        let flat = entries.flat_map(|e| e["options"].as_array().cloned().unwrap_or_else(|| vec![e.clone()]));
        flat.filter_map(|v| {
            let value = v["value"].as_str().filter(|v| *v != "default")?.to_owned();
            Some((value.clone(), v["name"].as_str().map_or(value, str::to_owned)))
        })
        .take(3)
        .collect()
    };
    let mut presets = vec![("Same model ×2".to_owned(), vec![json!({}); 2]), ("Same model ×3".to_owned(), vec![json!({}); 3])];
    let models = values("model");
    let mut sets: Vec<Vec<&(String, String)>> = Vec::new();
    if models.len() == 3 {
        sets.push(models.iter().collect());
    }
    for (i, a) in models.iter().enumerate() {
        sets.extend(models[i + 1..].iter().map(|b| vec![a, b]));
    }
    for set in sets {
        let label = set.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
        presets.push((label, set.iter().map(|(value, _)| json!({ "model": value })).collect()));
    }
    let efforts = values("effort");
    if efforts.len() >= 2 {
        let label = format!("Efforts: {}", efforts.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", "));
        presets.push((label, efforts.iter().map(|(value, _)| json!({ "effort": value })).collect()));
    }
    presets
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_card_is_tried_with_each_model_the_sessions_offer() {
        let options = json!([
            { "id": "mode", "options": [{ "value": "plan" }, { "value": "default" }] },
            { "id": "model", "options": [{ "value": "default", "name": "Default" }, { "value": "opus", "name": "Opus" }, { "value": "sonnet", "name": "Sonnet" }, { "value": "haiku", "name": "Haiku" }] },
            { "id": "effort", "options": [{ "value": "default" }, { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] },
        ]);
        let presets = super::try_presets(&options);
        let labels: Vec<&str> = presets.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["Same model ×2", "Same model ×3", "Opus, Sonnet, Haiku", "Opus, Sonnet", "Opus, Haiku", "Sonnet, Haiku", "Efforts: Low, High"]);
        assert_eq!(presets[1].1, vec![json!({}); 3]);
        assert_eq!(presets[2].1, [json!({ "model": "opus" }), json!({ "model": "sonnet" }), json!({ "model": "haiku" })]);
        assert_eq!(presets[6].1, [json!({ "effort": "low" }), json!({ "effort": "high" })]);
        // nothing known of the sessions yet: the same settings only
        assert_eq!(super::try_presets(&json!(null)).len(), 2);
    }

    #[test]
    fn a_try_says_what_it_changed_and_how_its_check_went() {
        let t = json!({ "files": 3, "added": 40, "removed": 2, "committed": false, "checked": true });
        assert_eq!(super::try_summary(&t), "3 files, +40 −2 · not committed · check passed");
        assert_eq!(super::try_summary(&json!({ "files": 1, "added": 1, "removed": 0, "committed": true, "checked": null })), "1 file, +1 −0");
        assert_eq!(super::try_summary(&json!({ "error": "not a worktree" })), "not a worktree");
    }
}
