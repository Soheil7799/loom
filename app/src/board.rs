//! A project's page: its board (`.loom/board.md`, lanes of cards) and its past conversations to
//! pick up again. A focused card moves to the next or previous lane with Alt+→/←; "+ Add" adds
//! one to a lane. The board is read again every few seconds while shown (an agent, the GTK
//! window or a text editor may change the file).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Entity, FontWeight, KeyBinding, Role, SharedString, Task, Window, actions, div,
    prelude::*, px,
};
use loom_core::window::conn;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

actions!(board, [CardLeft, CardRight]);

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
    cx.bind_keys([KeyBinding::new("alt-left", CardLeft, Some("Card")), KeyBinding::new("alt-right", CardRight, Some("Card"))]);
}

/// How often the board is read again while shown.
// shortcut: polled, not watched; watch the file (as the GTK window does) if this ever costs.
const REREAD: Duration = Duration::from_secs(3);

/// A project page wants an agent: a past conversation resumed (session, folder, title).
pub struct Resume(pub String, pub String, pub String);

impl gpui::EventEmitter<Resume> for Board {}

pub struct Board {
    project: PathBuf,
    name: String,
    lanes: Vec<Value>,
    past: Vec<Value>,
    /// The lane a card is being added to, and the box its title is typed in.
    adding: Option<(String, Entity<Input>)>,
    /// Each card's focus, kept by its id: moved to another lane it keeps the focus, so
    /// Alt+→ twice moves it twice (an element-path focus would be lost with its old lane).
    card_focus: std::collections::HashMap<i64, gpui::FocusHandle>,
    _reread: Task<()>,
}

impl Board {
    /// The project the page is of.
    pub fn project(&self) -> &std::path::Path {
        &self.project
    }

    pub fn new(project: PathBuf, name: String, cx: &mut Context<Self>) -> Board {
        let reread = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |b, cx| b.read(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(REREAD).await;
            }
        });
        let board = Board { project, name, lanes: Vec::new(), past: Vec::new(), adding: None, card_focus: Default::default(), _reread: reread };
        board.read_past(cx);
        board
    }

    /// The board as the file has it now.
    fn read(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
        conn::command_then("loom window", "board", json!({ "project": self.project }), move |result| {
            let _ = done.try_send(result.and_then(|r| r["lanes"].as_array().cloned()).unwrap_or_default());
        });
        cx.spawn(async move |_, cx| {
            if let Ok(lanes) = answer.recv().await {
                this.update(cx, |b, cx| {
                    if b.lanes != lanes {
                        b.lanes = lanes;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let lanes = self.lanes.clone();
        let adding = self.adding.clone();
        let ids: Vec<i64> = lanes.iter().flat_map(|l| l["cards"].as_array().into_iter().flatten()).filter_map(|c| c["id"].as_i64()).collect();
        self.card_focus.retain(|id, _| ids.contains(id));
        for id in ids {
            self.card_focus.entry(id).or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let card_focus = self.card_focus.clone();
        div()
            .id("project-page")
            .role(Role::Region)
            .aria_label(format!("{}: board and past conversations", self.name))
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{} · board", self.name)))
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
                        .w(px(260.))
                        .flex_shrink_0()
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
                            div()
                                .id(SharedString::from(format!("card-{id}")))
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
                                .child(div().when(done, |d| d.text_color(theme.quiet)).child(format!("{}{card_title}", if done { "✓ " } else { "" })))
                                .when(!body.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).truncate().child(body)))
                        }))
                        .child(match adding_here {
                            Some(input) => div().child(input).into_any_element(),
                            None => div()
                                .id(SharedString::from(format!("add-{l}")))
                                .role(Role::Button)
                                .aria_label(format!("Add a card to {title}"))
                                .tab_index(0)
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .text_color(theme.quiet)
                                .cursor_pointer()
                                .hover(|d| d.bg(theme.pane))
                                .focus_visible(|d| d.bg(theme.pane))
                                .on_click(cx.listener(move |b, _, window, cx| b.start_adding(add_lane.clone(), window, cx)))
                                .child("+ Add")
                                .into_any_element(),
                        })
                })),
            )
            .child(div().text_size(px(12.)).text_color(theme.quiet).child(format!("Past conversations · {}", self.past.len())))
            .child(
                div().id("past").role(Role::List).aria_label("Past conversations").flex().flex_col().max_h(px(200.)).overflow_y_scroll().children(self.past.iter().take(100).enumerate().map(|(i, c)| {
                    let (session, folder) = (c["session"].as_str().unwrap_or_default().to_owned(), c["folder"].as_str().unwrap_or_default().to_owned());
                    let title = c["title"].as_str().unwrap_or("A past conversation").to_owned();
                    let resume = (session, folder, title.clone());
                    div()
                        .id(("past-item", i))
                        .role(Role::Button)
                        .aria_label(format!("Resume {title}"))
                        .tab_index(0)
                        .flex()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.pane))
                        .focus_visible(|d| d.bg(theme.pane))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Resume(resume.0.clone(), resume.1.clone(), resume.2.clone()))))
                        .child(div().flex_1().truncate().child(title))
                        .child(div().text_size(px(12.)).text_color(theme.quiet).child(c["updated"].as_str().unwrap_or_default().chars().take(10).collect::<String>()))
                })),
            )
    }
}
