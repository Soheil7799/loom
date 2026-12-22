//! A conversation's rows drawn: text lines, code boxes, tables, rules, tool lines, each row's
//! text a selectable segment (select.rs) and its screen-reader node.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Font, FontFallbacks, FontStyle, FontWeight, Hsla, Role as A11yRole, SharedString,
    StrikethroughStyle, TextRun, UnderlineStyle, Window, div, hsla, prelude::*, px, relative,
};
use loom_proto::blocks::{Block, Line, LineKind, Span};
use loom_ui::fonts::{MONO, PERSIAN, SANS, by_script};
use loom_ui::theme::Theme;

use super::diagram::{Diagrams, diagram_key, diagram_row, drawable};
use super::model::{self, Detail, Message, Question, Role, Tool, question_line, tool_line};
use super::rows::{self, Part};
use super::select::{Links, SelText, SharedSel};

/// The chat's sizes: 11 pt text, line height 1.55 (more air: 2026-11-30), the column at most 800 px
/// wide, padding 20 top, 28 sides and bottom, messages 16 px apart.
pub const FONT_PX: f32 = 14.67;
pub const LINE_HEIGHT: f32 = 1.55;
const CODE_LINE_HEIGHT: f32 = 1.35;
pub const CHAT_PADDING: [f32; 4] = [20.0, 28.0, 28.0, 28.0];
pub const MESSAGE_GAP: f32 = 16.0;
pub const COLUMN_MAX: f32 = 800.0;
/// Shades of the text colour over the window.
const AGENT_ALPHA: f32 = 0.94;
const CODE_BG_ALPHA: f32 = 0.07;
const TABLE_BG_ALPHA: f32 = 0.03;
const TABLE_HEAD_ALPHA: f32 = 0.06;
const TABLE_ROW_LINE_ALPHA: f32 = 0.10;
const QUOTE_BAR_ALPHA: f32 = 0.35;
const RULE_ALPHA: f32 = 0.20;
const TOOL_ALPHA: f32 = 0.85;

thread_local! {
    /// The theme of the chat being drawn, set by its `render` (rows are built in the list's
    /// callback, which gets no App to read it from).
    static THEME: Cell<Option<Theme>> = const { Cell::new(None) };
}

pub fn set_theme(theme: Theme) {
    THEME.set(Some(theme));
}

thread_local! {
    /// The text zoom (Ctrl+= / Ctrl+-, the `text_scale` setting), set as the theme is.
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

thread_local! {
    /// What was just copied, in which chat (a reply's `reply:n`, or a code box's text): its
    /// Copy reads Copied for a moment; and the chat whose rows are being drawn.
    static COPIED: std::cell::RefCell<Option<(gpui::EntityId, String)>> = const { std::cell::RefCell::new(None) };
    static DRAWING: Cell<Option<gpui::EntityId>> = const { Cell::new(None) };
}

/// `key` was just copied in `chat`, or the moment is over (`chat`'s own only).
pub fn set_copied(chat: gpui::EntityId, key: Option<String>) {
    COPIED.with_borrow_mut(|c| match key {
        Some(key) => *c = Some((chat, key)),
        None if c.as_ref().is_some_and(|(id, _)| *id == chat) => *c = None,
        None => {}
    });
}

/// The rows drawn from now on are `chat`'s (each row says so as it is drawn).
pub fn drawing(chat: gpui::EntityId) {
    DRAWING.set(Some(chat));
}

fn copied(key: &str) -> bool {
    COPIED.with_borrow(|c| c.as_ref().is_some_and(|(chat, k)| Some(*chat) == DRAWING.get() && k == key))
}

pub fn set_scale(scale: f32) {
    SCALE.set(scale);
}

/// The text's size, zoomed.
pub fn font_px() -> f32 {
    FONT_PX * SCALE.get()
}

pub fn theme() -> Theme {
    THEME.get().expect("chat::render::set_theme before drawing rows")
}

pub(super) fn fg(alpha: f32) -> Hsla {
    theme().fg.opacity(alpha)
}

pub(super) fn quiet() -> Hsla {
    theme().quiet
}

fn accent(alpha: f32) -> Hsla {
    theme().accent.opacity(alpha)
}

/// Inline code's background: grey #888 at 22 %.
fn code_inline_bg() -> Hsla {
    hsla(0., 0., 0.533, 0.22)
}

fn font_for(family: &'static str, bold: bool, italic: bool) -> Font {
    Font {
        family: family.into(),
        features: Default::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![PERSIAN.into()])),
        weight: if bold { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if italic { FontStyle::Italic } else { FontStyle::Normal },
    }
}

/// Spans as one StyledText: a TextRun per span (font, colour, inline-code background, link
/// underline, strike). shortcut: inline code keeps the line's size (GPUI runs can't change
/// size), so it is mono at 1.0, not 0.92.
pub fn styled(spans: &[Span], text_color: Hsla) -> (SharedString, Vec<TextRun>, Links) {
    let mut text = String::new();
    let mut runs = Vec::with_capacity(spans.len());
    let mut links = Links::new();
    for s in spans {
        let start = text.len();
        text.push_str(&s.text);
        let st = &s.style;
        if let Some(link) = &st.link {
            links.push((start..text.len(), link.clone()));
        }
        // Persian pieces get Vazirmatn by name: GPUI's fallback would take Onest's weight and
        // never be bold.
        for (len, persian) in by_script(&s.text) {
            let family = if persian {
                PERSIAN
            } else if st.mono {
                MONO
            } else {
                SANS
            };
            runs.push(TextRun {
                len,
                font: font_for(family, st.bold, st.italic),
                color: if st.link.is_some() && !st.code {
                    accent(1.0)
                } else {
                    text_color
                },
                background_color: st.code.then(code_inline_bg),
                underline: st.link.is_some().then(|| UnderlineStyle {
                    color: None,
                    thickness: px(1.0),
                    wavy: false,
                }),
                strikethrough: st.strike.then(|| StrikethroughStyle {
                    color: None,
                    thickness: px(1.0),
                }),
            });
        }
    }
    (text.into(), runs, links)
}

/// Numbers a message's text segments in reading order as they are built (see select.rs).
/// `segment_texts` must list the same segments in the same order.
pub struct Segs {
    pub msg: usize,
    pub next: usize,
    pub shared: SharedSel,
}

impl Segs {
    fn text(&mut self, (text, runs, links): (SharedString, Vec<TextRun>, Links)) -> SelText {
        let key = (self.msg, self.next);
        self.next += 1;
        SelText::new(text, runs, links, key, self.shared.clone(), accent(0.35))
    }

    /// A segment with no element (a blank line): copied as an empty line.
    pub(super) fn skip(&mut self) {
        self.next += 1;
    }
}

/// A message's segment texts, in the order its rows number them (rows.rs).
pub fn segment_texts(m: &Message) -> Vec<String> {
    let mut out = Vec::new();
    for p in rows::parts(m) {
        rows::part_texts(m, &p, &mut out);
    }
    out
}


fn text_line(line: &Line, text_color: Hsla, segs: &mut Segs) -> AnyElement {
    let base = font_px();
    let row = div().w_full();
    let row = if line.rtl { row.text_right() } else { row };
    match &line.kind {
        LineKind::Blank => {
            segs.skip();
            div().h(px(base * LINE_HEIGHT)).into_any_element()
        }
        LineKind::Heading(level) => {
            let (scale, above) = match level {
                1 => (1.35, 10.0),
                2 => (1.18, 8.0),
                _ => (1.05, 6.0),
            };
            row.pt(px(above))
                .text_size(px(base * scale))
                .child(segs.text(styled(&line.spans, text_color)))
                .into_any_element()
        }
        LineKind::Quote => {
            let bar = div()
                .w(px(3.0))
                .flex_shrink_0()
                .bg(fg(QUOTE_BAR_ALPHA));
            let body = row
                .text_size(px(16.0))
                .child(segs.text(styled(&line.spans, text_color)));
            let r = div().flex().gap(px(10.0)).w_full();
            if line.rtl {
                r.flex_row_reverse()
            } else {
                r.flex_row()
            }
            .child(bar)
            .child(body)
            .into_any_element()
        }
        LineKind::Item { marker, depth } => {
            // 4 spaces' width per level (Onest's space is about 0.25 em).
            let indent = px(*depth as f32 * 4.0 * 0.25 * base);
            let r = div().flex().w_full().gap(px(6.0));
            let r = if line.rtl {
                r.flex_row_reverse().pr(indent)
            } else {
                r.flex_row().pl(indent)
            };
            r.child(div().flex_shrink_0().min_w(px(10.0)).child(marker.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(line.rtl, |d| d.text_right())
                        .child(segs.text(styled(&line.spans, text_color))),
                )
                .into_any_element()
        }
        LineKind::Plain => row
            .child(segs.text(styled(&line.spans, text_color)))
            .into_any_element(),
    }
}

/// One chunk of a code box (`part`): the header (language, Copy for the whole `code`) on the
/// first, the box's rounding split between the first and last, so the chunks draw as one box.
pub(super) fn code_block(
    lang: &str,
    code: &str,
    lines: &[Vec<loom_proto::blocks::Run>],
    part: &Part,
    segs: &mut Segs,
    act: &Do,
) -> AnyElement {
    let mut text = String::new();
    let mut runs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            text.push('\n');
            runs.push(TextRun {
                len: 1,
                font: font_for(MONO, false, false),
                color: fg(1.0),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        for r in line {
            text.push_str(&r.text);
            runs.push(TextRun {
                len: r.text.len(),
                font: font_for(MONO, r.bold, r.italic),
                color: rgb(r.rgb),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }
    let quiet = quiet();
    let (first, last) = (part.first_chunk(), part.last_chunk());
    div()
        .when(first, |d| d.mt(px(12.0)))
        .when(last, |d| d.mb(px(12.0)))
        .flex()
        .flex_col()
        // A darker inset with a hairline: the code stands apart from the reply around it.
        .bg(theme().sidebar)
        .border_l_1()
        .border_r_1()
        .border_color(fg(0.08))
        .when(first, |d| d.border_t_1())
        .when(last, |d| d.border_b_1())
        .when(first, |d| {
            // The language and Copy sit inside the box, at its top right.
            let (on_click, code) = (act.clone(), code.to_owned());
            let theme = theme();
            d.rounded_t(px(8.0)).child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .pt(px(6.0))
                    .text_size(px(font_px() * 0.85))
                    .text_color(quiet)
                    .child(lang.to_owned())
                    .child(
                        loom_ui::focus::ring(div(), &theme)
                            .id(SharedString::from(format!("copy-code-{}-{}", part.block, part.seg0)))
                            .role(A11yRole::Button)
                            .aria_label(if copied(&code) { "Copied" } else { "Copy this code" })
                            .tab_index(0)
                            .px(px(4.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|s| s.text_color(fg(1.0)).bg(fg(0.06)))
                            .active(|s| s.bg(theme.pressed()))
                            .when(copied(&code), |d| d.text_color(theme.ok))
                            // As wide as "Copied" either way (a hidden line holds it), so the
                            // language beside it doesn't move.
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(if copied(&code) { "Copied" } else { "Copy" })
                            .child(div().h_0().overflow_hidden().child("Copied"))
                            .on_click(move |_, window, cx| on_click(Act::CopyText(code.clone()), window, cx)),
                    ),
            )
        })
        .when(last, |d| d.rounded_b(px(8.0)))
        .child(
            div()
                .when(first, |d| d.pt(px(2.0)))
                .when(last, |d| d.pb(px(8.0)))
                .px(px(12.0))
                // A long line scrolls sideways (the wheel's up and down stay the chat's).
                .id(SharedString::from(format!("code-{}-{}", part.block, part.chunk)))
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .whitespace_nowrap()
                // Code reads left to right, even a line that starts with a Persian comment.
                .text_direction(gpui::TextDirection::Ltr)
                .font_family(MONO)
                .text_size(px(font_px() * 0.92))
                .line_height(relative(CODE_LINE_HEIGHT))
                .child(segs.text((text.into(), runs, Links::new()))),
        )
        .into_any_element()
}

/// One chunk of a table (`part`): its rows, the header only in the first, the border and
/// rounding split between the first and last chunk.
fn table(
    rows: &[Vec<Vec<Span>>],
    rtl: bool,
    part: &Part,
    label: SharedString,
    text_color: Hsla,
    segs: &mut Segs,
) -> AnyElement {
    let (first, last) = (part.first_chunk(), part.last_chunk());
    let mut boxed = div()
        .id("table")
        .role(A11yRole::Table)
        .aria_label(label)
        .flex()
        .flex_col()
        .bg(fg(TABLE_BG_ALPHA))
        .when(first, |d| d.mt(px(8.0)).rounded_t(px(8.0)))
        .when(last, |d| d.mb(px(12.0)).rounded_b(px(8.0)))
        .overflow_hidden();
    for (i, row) in rows.iter().enumerate().skip(part.range.start).take(part.range.len()) {
        let head = i == 0;
        let mut r = div().id(i).role(A11yRole::Row).flex().w_full();
        r = if rtl {
            r.flex_row_reverse()
        } else {
            r.flex_row()
        };
        if head {
            r = r
                .bg(fg(TABLE_HEAD_ALPHA))
                .text_size(px(font_px() * 0.9))
                .font_weight(FontWeight::BOLD);
        } else {
            r = r.border_t_1().border_color(fg(TABLE_ROW_LINE_ALPHA));
        }
        let cell_color = if head {
            quiet()
        } else {
            text_color
        };
        for (c, cell) in row.iter().enumerate() {
            let cell_text: String = cell.iter().map(|s| s.text.as_str()).collect();
            let spans: Vec<Span> = if head {
                cell.iter()
                    .map(|s| Span {
                        text: s.text.clone(),
                        style: loom_proto::blocks::Style {
                            bold: true,
                            ..s.style.clone()
                        },
                    })
                    .collect()
            } else {
                cell.clone()
            };
            // shortcut: equal-width columns (flex_1), not natural widths; a grid would need
            // measuring every cell first.
            r = r.child(
                div()
                    .id(c)
                    .role(A11yRole::Cell)
                    .aria_label(cell_text)
                    .flex_1()
                    .min_w_0()
                    .py(px(5.0))
                    .px(px(12.0))
                    .when(rtl, |d| d.text_right())
                    .child(segs.text(styled(&spans, cell_color))),
            );
        }
        boxed = boxed.child(r);
    }
    boxed.into_any_element()
}

/// One list row of message `m`: the part `part` of it, `first`/`last` when it is the
/// message's first/last row (the user bubble's rounding and padding).
/// What a screen reader gets for a list row: its role, heading level, and its plain text as
/// the label, the writer named on the message's first row. Tables get their own nodes (table,
/// rows, cells) instead; a rule gets none.
pub fn row_a11y(m: &Message, part: &Part, first: bool) -> (Option<A11yRole>, Option<usize>, String) {
    let who = match m.role {
        Role::User => "You",
        Role::Agent => "Agent",
        Role::Tool => "Tool",
        Role::Question => "Question",
    };
    let prefix = if first { format!("{who}: ") } else { String::new() };
    if m.role == Role::Tool {
        return (Some(A11yRole::Group), None, prefix + &tool_line(m, part.block));
    }
    if let Some(q) = &m.question {
        return (Some(A11yRole::Group), None, prefix + &model::question_texts(q).join("\n"));
    }
    let mut texts = Vec::new();
    rows::part_texts(m, part, &mut texts);
    texts.retain(|t| !t.is_empty());
    let text = prefix + &texts.join("\n");
    match m.blocks.get(part.block) {
        Some(Block::Text(lines)) => {
            let shown: Vec<_> = lines[part.range.clone()]
                .iter()
                .filter(|l| l.kind != LineKind::Blank)
                .collect();
            match shown[..] {
                [Line { kind: LineKind::Heading(level), .. }] => {
                    (Some(A11yRole::Heading), Some(*level as usize), text)
                }
                _ => (Some(A11yRole::Paragraph), None, text),
            }
        }
        Some(Block::Code { .. }) => (Some(A11yRole::Code), None, text),
        Some(Block::Table { .. }) => (None, None, text),
        _ => (None, None, text),
    }
}

/// What a row asks the chat to do.
pub enum Act {
    /// Open or close the group or tool call of this id.
    Toggle(String),
    /// Answer permission question `entry` with option `option`.
    Answer { entry: String, option: String },
    /// Pick option `option` of field `field` in form question `entry`.
    Pick { entry: String, field: usize, option: usize },
    /// Tick or untick yes/no field `field` of form question `entry`.
    Flag { entry: String, field: usize },
    /// Send form question `entry` as filled in, or skip it.
    Send { entry: String, skip: bool },
    /// Show file `path` (a call worked on it) in the files panel.
    OpenFile(String),
    /// Copy message `n`'s text (an agent's reply, as markdown).
    CopyMessage(usize),
    /// Copy this text (a code box's code).
    CopyText(String),
    /// Edit message `n` (one of the user's): the conversation copied from before it.
    Rewind(usize),
    /// Message `n`'s right-click menu, at this point of the window.
    Menu(usize, gpui::Point<gpui::Pixels>),
    /// Scroll message `n` into view (its mark on the rail clicked).
    Reveal(usize),
    /// Press notice `entry`'s button.
    Press(String),
    /// Ask whether to trust the agent's project.
    Trust,
    /// Open a link (a file's `path:line`, as a chat link).
    Link(String),
    /// Send findings card `entry`'s checked findings to the agent.
    FixFindings(String),
    /// Deny permission question `entry`, saying why: its reason box opened.
    DenyWhy(String),
}

/// How a row reaches the chat.
pub type Do = Rc<dyn Fn(Act, &mut Window, &mut App)>;

/// The pictures messages were sent with, by blob id: None while fetched (or gone from loomd).
pub type Pictures = Rc<std::cell::RefCell<std::collections::HashMap<String, Option<std::sync::Arc<gpui::Image>>>>>;

/// The forms being filled in, by question entry.
pub type Forms = Rc<std::cell::RefCell<std::collections::HashMap<String, loom_core::agent::form::FormModel>>>;

/// The text boxes of the forms waiting, by (question entry, field).
pub type FormBoxes = Rc<std::cell::RefCell<std::collections::HashMap<(String, usize), gpui::Entity<crate::field::Input>>>>;

/// Where a call's line says it failed, in order: its `✗`, and its " · exit N" (`exit`).
fn failure_spans(text: &str, exit: Option<i64>) -> Vec<std::ops::Range<usize>> {
    let mark = text.starts_with('✗').then(|| 0..'✗'.len_utf8());
    let code = exit.filter(|c| *c != 0).and_then(|c| {
        let said = format!(" · exit {c}");
        text.rfind(&said).map(|at| at..at + said.len())
    });
    mark.into_iter().chain(code).collect()
}

/// A tool message's row: the folded group's line, a call (its detail under it when open), or a
/// plain quiet line.
fn tool_row(m: &Message, part: &Part, segs: &mut Segs, act: &Do) -> AnyElement {
    let text = tool_line(m, part.block);
    let run = |len: usize, color: Hsla| TextRun { len, font: font_for(MONO, false, false), color, background_color: None, underline: None, strikethrough: None };
    // A failed call's ✗ and exit code in the error colour; the rest quiet.
    let (mut runs, mut at) = (Vec::new(), 0);
    for red in failure_spans(&text, m.tools.get(part.block).and_then(|t| t.exit)) {
        if red.start > at {
            runs.push(run(red.start - at, fg(TOOL_ALPHA)));
        }
        runs.push(run(red.len(), theme().err));
        at = red.end;
    }
    if at < text.len() || runs.is_empty() {
        runs.push(run(text.len() - at, fg(TOOL_ALPHA)));
    }
    segs.next = part.seg0;
    let line = div().px(px(8.0)).py(px(2.0)).font_family(MONO).text_size(px(font_px() * 0.92)).text_color(fg(TOOL_ALPHA)).when(!m.tools.is_empty(), |d| d.truncate()).child(segs.text((text.clone().into(), runs, Links::new())));
    let (id, open) = match (m.folded, m.tools.get(part.block)) {
        _ if m.tools.is_empty() => return notice_row(m, line, act),
        (true, _) => (m.id.clone(), false),
        (false, Some(tool)) => (tool.id.clone(), tool.open),
        (false, None) => return line.into_any_element(),
    };
    let on_click = act.clone();
    let click_id = id.clone();
    let button = div()
        .id(SharedString::from(format!("tool-{id}")))
        .role(A11yRole::Button)
        .aria_label(text)
        .aria_expanded(if m.folded { false } else { open })
        .tab_index(0)
        .rounded(px(6.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(accent(1.0)))
        .hover(|s| s.bg(theme().hover()))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_click(Act::Toggle(click_id.clone()), window, cx))
        .child(line);
    let call = if m.folded { None } else { m.tools.get(part.block) };
    // The file a call worked on: opened in the files panel.
    let open_file = call.and_then(|t| t.path.clone()).map(|path| {
        let (on_open, name) = (act.clone(), path.rsplit('/').next().unwrap_or(&path).to_owned());
        div()
            .id(SharedString::from(format!("open-{id}")))
            .role(A11yRole::Button)
            .aria_label(format!("Open {name}"))
            .tab_index(0)
            .flex_shrink_0()
            .px(px(6.0))
            .rounded(px(4.0))
            .text_size(px(font_px() * 0.8))
            .text_color(quiet())
            .cursor_pointer()
            .hover(|s| s.text_color(fg(1.0)).bg(fg(0.06)))
            .focus_visible(|s| s.text_color(fg(1.0)))
            .on_click(move |_, window, cx| on_open(Act::OpenFile(path.clone()), window, cx))
            .flex()
            .items_center()
            .gap(px(3.0))
            .child("Open")
            .child(crate::icons::icon(crate::icons::EXTERNAL, quiet(), 12.))
    });
    // (a finished turn's line opens the turn's calls, not a detail of its own)
    let tool = call.filter(|t| t.open && (t.command.is_some() || !t.detail.is_empty()));
    // A call under way a while: how long so far (beside its line, not in its text: selections
    // and the reader keep the line as it is; the chat redraws it each second, mod.rs).
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let so_far = super::model::running_for(m, part.block, now).map(|ms| div().flex_shrink_0().font(loom_ui::fonts::digits(FontWeight::NORMAL)).text_size(px(font_px() * 0.8)).text_color(quiet()).child(super::model::running_label(ms)));
    div()
        .flex()
        .flex_col()
        .child(div().flex().items_center().gap(px(4.0)).child(button.flex_1().min_w_0()).children(so_far).children(open_file))
        .children(tool.map(detail_view))
        .into_any_element()
}

/// A notice's line, with its button if it has one ("Undo its changes to files").
fn notice_row(m: &Message, line: gpui::Div, act: &Do) -> AnyElement {
    let Some(label) = m.button.clone() else { return line.into_any_element() };
    let entry = m.id.clone();
    let button = card_button(format!("press-{entry}").into(), label, false, act, move || if entry.is_empty() { Act::Trust } else { Act::Press(entry.clone()) });
    div().flex().items_center().gap(px(8.0)).child(line.min_w_0()).child(div().flex_shrink_0().child(button)).into_any_element()
}

/// An open call's detail: its diffs (removed and added lines) and what it printed or said.
fn detail_view(tool: &Tool) -> AnyElement {
    let mono = |text: String, color: Hsla| div().font_family(MONO).text_size(px(font_px() * 0.85)).text_color(color).child(text);
    let mut out = div().flex().flex_col().gap(px(4.0)).ml(px(18.0)).mb(px(6.0)).px(px(10.0)).py(px(6.0)).rounded(px(6.0)).bg(fg(CODE_BG_ALPHA));
    // A command: what ran, and how it ended.
    if let Some(command) = &tool.command {
        let mut end = Vec::new();
        if let Some(code) = tool.exit {
            end.push(format!("exit {code}"));
        }
        if let Some(ms) = tool.ran_ms.filter(|ms| *ms >= 1000) {
            end.push(super::model::ran(ms));
        }
        out = out.child(mono(format!("$ {command}"), fg(1.0))).when(!end.is_empty(), |d| {
            d.child(mono(end.join(" · "), if tool.exit.is_some_and(|c| c != 0) { theme().err } else { quiet() }))
        });
    }
    for d in &tool.detail {
        out = out.child(match d {
            Detail::Diff { path, hunks } => {
                let (added, removed) = loom_proto::diff::counts(hunks);
                let theme = theme();
                div()
                    .flex()
                    .flex_col()
                    .child(mono(format!("{path}  +{added} −{removed}"), quiet()))
                    .children(crate::diffview::rows(hunks).into_iter().map(|(h, l)| crate::diffview::row(&hunks[h], l, &theme, font_px() * 0.85)))
                    .into_any_element()
            }
            Detail::Text(text) => mono(text.trim_end().to_owned(), fg(TOOL_ALPHA)).into_any_element(),
        });
    }
    out.into_any_element()
}

/// Under a finished reply: Copy, its whole text as markdown.
pub fn copy_button(msg: usize, act: &Do) -> AnyElement {
    under_button(msg, "Copy", "Copy this reply", Act::CopyMessage, act)
}

/// Under one of the user's messages: Edit from here (the conversation copied from before it).
pub fn rewind_button(msg: usize, act: &Do) -> AnyElement {
    under_button(msg, "Edit from here", "Edit this message: the conversation copied from before it", Act::Rewind, act)
}

/// A quiet button under message `msg`, right-aligned, doing `what(msg)`.
fn under_button(msg: usize, label: &'static str, spoken: &'static str, what: fn(usize) -> Act, act: &Do) -> AnyElement {
    let on_click = act.clone();
    let done = label == "Copy" && copied(&format!("reply:{msg}"));
    div()
        .flex()
        .justify_end()
        .child(
            div()
                .id(SharedString::from(format!("{label}-{msg}")))
                .role(A11yRole::Button)
                .aria_label(if done { "Copied" } else { spoken })
                .tab_index(0)
                .px(px(6.0))
                .rounded(px(4.0))
                .text_size(px(font_px() * 0.8))
                .text_color(quiet())
                .cursor_pointer()
                // Shown while the pointer is over its row (or it has the keyboard).
                .opacity(0.)
                .group_hover("chat-row", |s| s.opacity(1.))
                .hover(|s| s.text_color(fg(1.0)).bg(fg(0.06)))
                .focus_visible(|s| s.text_color(fg(1.0)).opacity(1.))
                .active(|s| s.bg(theme().pressed()))
                // Just copied: it says so, in the done colour, still shown.
                .when(done, |d| d.opacity(1.).text_color(theme().ok))
                .on_click(move |_, window, cx| on_click(what(msg), window, cx))
                .child(if done { "Copied" } else { label }),
        )
        .into_any_element()
}

/// A small button in a question card: `label`, running `act`'s `what` on a click (GPUI's: Enter or Space too).
/// `primary`, the card's main action (Send): filled, so it never reads as the focus ring.
fn card_button(id: SharedString, label: String, primary: bool, act: &Do, what: impl Fn() -> Act + 'static) -> gpui::Stateful<gpui::Div> {
    let on_click = act.clone();
    let what = Rc::new(what);
    let theme = theme();
    loom_ui::focus::ring_filled(div(), primary, &theme)
        .id(id)
        .role(A11yRole::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .max_w_full()
        .px(px(9.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .when(primary, |d| d.bg(theme.accent).text_color(theme.on_accent).hover(|s| s.bg(Theme::filled_hover(theme.accent, theme.on_accent))))
        .when(!primary, |d| d.border_color(fg(0.3)).text_color(fg(1.0)).hover(|s| s.bg(theme.hover())))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_click(what(), window, cx))
        .child(label)
}

/// A question's row: waiting, its card (options, or the form's choices; `given`: answered here,
/// what was); answered, one line.
fn question_row(q: &Question, act: &Do, forms: &Forms, boxes: &FormBoxes, cwd: Option<&std::path::Path>, given: Option<&'static str>) -> AnyElement {
    if let Some(findings) = &q.findings {
        return findings_card(q, findings, cwd, act);
    }
    if !q.waiting {
        return div().px(px(8.0)).py(px(2.0)).font_family(MONO).text_size(px(font_px() * 0.92)).text_color(fg(TOOL_ALPHA)).child(question_line(q)).into_any_element();
    }
    let mut card = div()
        .id(SharedString::from(format!("question-{}", q.entry)))
        .role(A11yRole::Alert)
        .aria_label(format!("Question: {}", q.title))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(theme().pane)
        .border_1()
        .border_color(theme().wait)
        .child(div().font_weight(FontWeight::BOLD).child(q.title.clone()))
        .when(!q.detail.is_empty(), |c| c.child(div().text_color(quiet()).child(q.detail.clone())))
        // Answered: said over the title's end, so the card keeps its height.
        .relative()
        .children(given.map(|said| {
            let colour = if said == "Allowed" { theme().ok } else { quiet() };
            div().id("answered").role(A11yRole::Status).aria_label(said).absolute().top(px(12.0)).right(px(12.0)).pl(px(8.0)).bg(theme().pane).text_color(colour).child(said)
        }));
    // Its buttons, off once it is answered.
    let buttons = || div().flex().gap(px(6.0)).when(given.is_some(), |d| d.opacity(0.5));
    if !q.options.is_empty() {
        // Keys by kind, not by place: Alt+Y allows once, Alt+N denies, a lasting allow is clicked.
        let keys = [(q.keyed(true), "Alt+Y"), (q.keyed(false), "Alt+N")];
        let row = buttons().flex_wrap().children(q.options.iter().enumerate().map(|(i, (id, name, _))| {
            let (entry, option) = (q.entry.clone(), id.clone());
            let key = keys.iter().find(|(at, _)| *at == Some(i)).map(|(_, key)| *key);
            let label = key.map_or_else(|| name.clone(), |key| format!("{name}  {key}"));
            // The key shown on its button, and said as its shortcut rather than in its name.
            card_button(format!("option-{}-{i}", q.entry).into(), label, false, act, move || Act::Answer { entry: entry.clone(), option: option.clone() })
                .aria_label(name.clone())
                .when_some(key, |b, key| b.aria_keyshortcuts(key))
        }));
        // A deny can say why (Claude is told): its box opens over the message box.
        let row = row.when(q.keyed(false).is_some(), |row| {
            let entry = q.entry.clone();
            row.child(
                card_button(format!("deny-why-{}", q.entry).into(), "Deny, saying why…  Alt+Shift+N".into(), false, act, move || Act::DenyWhy(entry.clone()))
                    .aria_label("Deny, saying why")
                    .aria_keyshortcuts("Alt+Shift+N"),
            )
        });
        card = card.child(row);
    } else if q.form.is_some() {
        let forms = forms.borrow();
        if let Some(model) = forms.get(&q.entry) {
            use loom_core::agent::form::Kind;
            let mut numbered = false;
            let boxes = boxes.borrow();
            // Claude Code's per-question "Other" box (question_N_custom) sits under its
            // options, no heading; nor has a flag (its name is its row).
            let headed = |field: &loom_core::agent::form::Field| !matches!(field.kind, Kind::Flag { .. }) && !(matches!(field.kind, Kind::Text { .. }) && field.key.ends_with("_custom"));
            let alone = model.fields.iter().filter(|f| headed(f)).count() == 1;
            for (f, field) in model.fields.iter().enumerate() {
                if headed(field) {
                    let heading = if field.description.is_empty() { field.title.clone() } else if field.title == field.key { field.description.clone() } else { format!("{} · {}", field.title, field.description) };
                    // The one question of the form, its heading already in the title: said once.
                    if !(alone && said_in(&q.title, &heading)) {
                        card = card.child(div().pt(px(4.0)).font_weight(FontWeight::MEDIUM).child(heading));
                    }
                }
                match &field.kind {
                    // Each option a row: its mark (a dot for one of them, a box for any), name,
                    // what it means, and how it would look (Claude Code's previews).
                    Kind::Choice { multi, options, picked } => {
                        let number = !numbered;
                        numbered = true;
                        card = card.child(div().flex().flex_col().gap(px(2.0)).children(options.iter().zip(picked).enumerate().map(|(i, (choice, on))| {
                            let entry = q.entry.clone();
                            let label = if number && i < 9 { format!("{}  {}", i + 1, choice.name) } else { choice.name.clone() };
                            option_row(format!("pick-{}-{f}-{i}", q.entry).into(), label, &choice.about, &choice.preview, *on, *multi, act, move || Act::Pick { entry: entry.clone(), field: f, option: i })
                        })));
                    }
                    Kind::Flag { on } => {
                        let entry = q.entry.clone();
                        card = card.child(option_row(format!("flag-{}-{f}", q.entry).into(), field.title.clone(), &field.description, "", *on, true, act, move || Act::Flag { entry: entry.clone(), field: f }));
                    }
                    Kind::Text { .. } => {
                        if let Some(input) = boxes.get(&(q.entry.clone(), f)) {
                            card = card.child(input.clone());
                        }
                    }
                }
            }
        }
        let (skip, send) = (q.entry.clone(), q.entry.clone());
        card = card.child(
            buttons()
                .child(card_button(format!("skip-{}", q.entry).into(), "Skip".into(), false, act, move || Act::Send { entry: skip.clone(), skip: true }))
                .child(card_button(format!("send-{}", q.entry).into(), "Send".into(), true, act, move || Act::Send { entry: send.clone(), skip: false }).aria_label("Send, Alt+Enter").map(|d| crate::tips::tip(d, "Send the answers", Some("Alt+Enter")))),
        );
    }
    card.into_any_element()
}

/// A review's findings card: grouped by severity, each with its file:line (shown from the
/// agent's folder `cwd`, opening the file there) and a Fix box; "Fix the checked ones" sends
/// the checked ones once. Sent, the boxes and the button are plain text.
fn findings_card(q: &Question, findings: &[model::Finding], cwd: Option<&std::path::Path>, act: &Do) -> AnyElement {
    let sent = !q.answer.is_empty();
    let mut card = div()
        .id(SharedString::from(format!("findings-{}", q.entry)))
        .role(A11yRole::Group)
        .aria_label(q.title.clone())
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(theme().pane)
        .border_1()
        .border_color(fg(0.18))
        .child(div().font_weight(FontWeight::BOLD).child(q.title.clone()));
    for (severity, heading, color) in [("important", "Important", theme().err), ("nit", "Nits", theme().quiet), ("pre-existing", "Pre-existing", theme().wait)] {
        let group: Vec<(usize, &model::Finding)> = findings.iter().enumerate().filter(|(_, f)| f.severity == severity).collect();
        if group.is_empty() {
            continue;
        }
        card = card.child(div().pt(px(4.0)).font_weight(FontWeight::MEDIUM).text_color(color).child(format!("{heading} · {}", group.len())));
        for (n, f) in group {
            let link = model::at(f);
            // Shown from the project (shorter); opened by what the agent wrote.
            let shown = cwd.and_then(|c| std::path::Path::new(&link).strip_prefix(c).ok()).map_or_else(|| link.clone(), |rest| rest.to_string_lossy().into_owned());
            let label = format!("{shown}: {}", f.summary);
            let fix = if sent {
                fix_box(f.fix).into_any_element()
            } else {
                let key = model::fix_key(&q.entry, n);
                let on_click = act.clone();
                fix_box(f.fix)
                    .id(SharedString::from(format!("fix-{n}-{}", q.entry)))
                    .role(A11yRole::CheckBox)
                    .aria_label(format!("Fix {label}"))
                    .aria_toggled(if f.fix { gpui::Toggled::True } else { gpui::Toggled::False })
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|d| d.bg(theme().hover()))
                    .focus_visible(|d| d.border_color(accent(0.7)))
                    .on_click(move |_, window, cx| on_click(Act::Toggle(key.clone()), window, cx))
                    .into_any_element()
            };
            let on_open = act.clone();
            let file = div()
                .id(SharedString::from(format!("finding-file-{n}-{}", q.entry)))
                .role(A11yRole::Link)
                .aria_label(format!("Open {shown}"))
                .tab_index(0)
                .font_family(MONO)
                .text_size(px(font_px() * 0.88))
                .text_color(accent(1.0))
                .cursor_pointer()
                .hover(|d| d.underline())
                .focus_visible(|d| d.underline())
                .on_click(move |_, window, cx| on_open(Act::Link(link.clone()), window, cx))
                .child(shown);
            card = card.child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .items_start()
                    .child(fix)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(file)
                            .child(div().child(f.summary.clone()))
                            .when(!f.detail.is_empty(), |d| d.child(div().text_size(px(font_px() * 0.88)).text_color(quiet()).child(f.detail.clone()))),
                    ),
            );
        }
    }
    let button = if sent {
        div().text_color(quiet()).child("Sent").into_any_element()
    } else {
        let entry = q.entry.clone();
        card_button(format!("fix-send-{}", q.entry).into(), "Fix the checked ones".into(), true, act, move || Act::FixFindings(entry.clone())).into_any_element()
    };
    card.child(div().pt(px(4.0)).flex().child(button)).into_any_element()
}

/// A finding's Fix box: its mark (ticked: Fix; empty: Skip) and "Fix".
fn fix_box(on: bool) -> gpui::Div {
    let mark = div()
        .flex_shrink_0()
        .size(px(14.0))
        .rounded(px(loom_ui::scale::RADIUS_XS))
        .border_1()
        .border_color(if on { accent(1.0) } else { fg(0.35) })
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.child(div().size(px(8.0)).rounded(px(1.0)).bg(accent(1.0))));
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .child(mark)
        .child("Fix")
}

/// Whether `heading` says nothing `title` doesn't: the same words, or a part of them
/// ("Cache" in "Which cache?"), whatever the case.
fn said_in(title: &str, heading: &str) -> bool {
    let heading = heading.trim().to_lowercase();
    !heading.is_empty() && title.to_lowercase().contains(&heading)
}

/// Row `block` of message `msg`: a call still under way whose question card comes right after
/// it and says its title (Claude's AskUserQuestion), so the card alone says it.
pub fn asked_below(messages: &[Message], msg: usize, block: usize) -> bool {
    let (Some(m), Some(q)) = (messages.get(msg), messages.get(msg + 1).and_then(|n| n.question.as_ref()).filter(|q| q.waiting)) else { return false };
    m.role == Role::Tool && !m.folded && block + 1 == m.tools.len() && m.tools.get(block).is_some_and(|t| !matches!(t.status.as_str(), "done" | "failed" | "cancelled") && said_in(&q.title, &t.title))
}

/// One option of a form's question: its mark (a dot for one of them, a box for any of them),
/// its name, what it means and how it would look; a click or Enter picks it.
#[allow(clippy::too_many_arguments)]
fn option_row(id: SharedString, name: String, about: &str, preview: &str, on: bool, multi: bool, act: &Do, what: impl Fn() -> Act + 'static) -> AnyElement {
    let on_click = act.clone();
    let mark = div()
        .flex_shrink_0()
        .mt(px(3.0))
        .size(px(14.0))
        .border_1()
        .border_color(if on { accent(1.0) } else { fg(0.35) })
        .when(multi, |d| d.rounded(px(loom_ui::scale::RADIUS_XS)))
        .when(!multi, |d| d.rounded_full())
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.child(div().size(px(8.0)).bg(accent(1.0)).when(multi, |d| d.rounded(px(1.0))).when(!multi, |d| d.rounded_full())));
    loom_ui::focus::ring(div(), &theme())
        .id(id)
        .role(if multi { A11yRole::CheckBox } else { A11yRole::RadioButton })
        .aria_label(name.clone())
        .when(!about.is_empty(), |d| d.aria_description(about.to_owned()))
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .tab_index(0)
        .flex()
        .gap(px(10.0))
        .px(px(7.0))
        .py(px(5.0))
        .rounded(px(6.0))
        // Picked: the window's selected fill; the border is the focus ring's alone.
        .when(on, |d| d.bg(theme().selected()))
        .when(!on, |d| d.hover(|d| d.bg(theme().hover())))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_click(what(), window, cx))
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().child(name))
                .when(!about.is_empty(), |d| d.child(div().text_size(px(font_px() * 0.88)).text_color(if on { theme().on_selected_quiet() } else { quiet() }).child(about.to_owned())))
                .when(!preview.is_empty(), |d| {
                    d.child(div().mt(px(4.0)).px(px(10.0)).py(px(6.0)).rounded(px(6.0)).bg(fg(CODE_BG_ALPHA)).font_family(MONO).text_size(px(font_px() * 0.85)).whitespace_normal().child(preview.to_owned()))
                }),
        )
        .into_any_element()
}

/// What draws a row needs of the chat besides its message.
pub struct Ctx<'a> {
    pub act: &'a Do,
    pub forms: &'a Forms,
    pub diagrams: &'a Diagrams,
    pub pictures: &'a Pictures,
    pub form_boxes: &'a FormBoxes,
    /// The message's place in the conversation (its pictures' element ids).
    pub msg: usize,
    /// Groups, calls and diagrams the user flipped.
    pub toggled: &'a std::collections::HashSet<String>,
    /// The agent's folder (paths shown from it).
    pub cwd: Option<&'a std::path::Path>,
    /// The questions answered here, loomd's word still to come: what the answer was.
    pub given: &'a std::cell::RefCell<std::collections::HashMap<String, &'static str>>,
}

pub fn row_body(m: &Message, part: &Part, first: bool, last: bool, segs: &mut Segs, ctx: &Ctx) -> AnyElement {
    let (act, forms) = (ctx.act, ctx.forms);
    match m.role {
        Role::Tool => tool_row(m, part, segs, act),
        Role::Question => match &m.question {
            Some(q) => question_row(q, act, forms, ctx.form_boxes, ctx.cwd, ctx.given.borrow().get(&q.entry).copied()),
            None => div().into_any_element(),
        },
        Role::User | Role::Agent => {
            let text_color = if m.role == Role::User {
                fg(1.0)
            } else {
                fg(AGENT_ALPHA)
            };
            let col = div().flex().flex_col().w_full().text_color(text_color);
            segs.next = part.seg0;
            let col = col.child(match m.blocks.get(part.block) {
                Some(Block::Text(lines)) => div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .children(
                        lines[part.range.clone()]
                            .iter()
                            .map(|l| text_line(l, text_color, segs))
                            .collect::<Vec<_>>(),
                    )
                    .into_any_element(),
                Some(Block::Code { lang, code, lines }) if drawable(lang, code) => {
                    let key = format!("diagram-{:x}", diagram_key(lang, code));
                    // Not while the reply is still being written: a half diagram is nothing.
                    let show_code = m.streaming || ctx.toggled.contains(&key);
                    diagram_row(lang, code, lines, part, segs, act, ctx.diagrams, show_code)
                }
                Some(Block::Code { lang, code, lines }) => {
                    code_block(lang, code, &lines[part.range.clone()], part, segs, act)
                }
                Some(Block::Table { rows, rtl }) => {
                    let label = if part.first_chunk() { "Table" } else { "Table, continued" };
                    table(rows, *rtl, part, label.into(), text_color, segs)
                }
                Some(Block::Rule) => div()
                    .my(px(8.0))
                    .h(px(1.0))
                    .w_full()
                    .bg(fg(RULE_ALPHA))
                    .into_any_element(),
                None => div().into_any_element(),
            });
            // loom's bubble shadow (0 1 3 black 32 %) left out: GPUI's box shadow on 8,176
            // rows is extra work the other apps don't all do. The bubble's rows touch, so its
            // background runs on unbroken; rounding and padding go on its first and last row.
            // The pictures it was sent with, under its text (as squares; one not fetched yet
            // keeps its place).
            let col = col.when(m.role == Role::User && last && !m.images.is_empty(), |col| {
                let shown = ctx.pictures.borrow();
                col.child(div().flex().flex_wrap().gap(px(8.0)).pt(px(8.0)).children(m.images.iter().enumerate().map(|(i, id)| match shown.get(id).cloned().flatten() {
                    Some(image) => picture_square(gpui::img(image).id(SharedString::from(format!("sent-{}-{i}-{id}", ctx.msg))).aria_label(format!("Picture {} sent", i + 1)), 96.0, fg(0.18)),
                    None => div().size(px(96.0)).rounded(px(8.0)).bg(fg(0.06)).into_any_element(),
                })))
            });
            col.when(m.role == Role::User, |col| {
                col.bg(theme().bubble)
                    .px(px(16.0))
                    .when(first, |d| d.rounded_t(px(8.0)).pt(px(12.0)))
                    .when(last, |d| d.rounded_b(px(8.0)).pb(px(12.0)))
            })
            .into_any_element()
        }
    }
}

/// A picture as a `side`-px square, cropped to fill it. Cover scales it past the square and
/// GPUI paints all of it, so the square clips it (else a tall one runs over what is around).
pub fn picture_square(img: gpui::Stateful<gpui::Img>, side: f32, edge: Hsla) -> AnyElement {
    div()
        .size(px(side))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(edge)
        .child(img.role(A11yRole::Image).size_full().object_fit(gpui::ObjectFit::Cover))
        .into_any_element()
}

/// A code colour from the highlighter (opaque sRGB).
fn rgb([r, g, b]: [u8; 3]) -> Hsla {
    gpui::Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }.into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_call_marks_its_cross_and_exit_code() {
        let text = "✗ cargo build · exit 101 · 3.2 s";
        let spans = super::failure_spans(text, Some(101));
        assert_eq!(spans.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(), ["✗", " · exit 101"]);
        assert!(super::failure_spans("✓ cargo test · 2 min 06 s", Some(0)).is_empty());
        assert!(super::failure_spans("✓ 3 tool calls", None).is_empty());
    }

    #[test]
    fn a_heading_the_title_says_already_is_not_repeated() {
        assert!(super::said_in("Which cache?", "Cache"));
        assert!(super::said_in("Run the tests?", "run the tests?"));
        assert!(!super::said_in("Which cache?", "Cache · where results are kept"));
        assert!(!super::said_in("Which cache?", " "));
    }

    #[test]
    fn a_call_its_waiting_card_says_is_drawn_once() {
        use super::{Message, Question, Role, Tool, asked_below};
        let call = |status: &str| Tool { id: "t".into(), title: "Which cache?".into(), status: status.into(), detail: Vec::new(), open: false, command: None, exit: None, ran_ms: None, started: None, path: None };
        let ask = |waiting: bool| {
            let question = Question { entry: "e".into(), title: "Which cache?".into(), detail: String::new(), options: Vec::new(), form: None, waiting, answer: String::new(), findings: None };
            Message { question: Some(question), ..Message::new(Role::Question, Vec::new()) }
        };
        let tools = |status: &str| Message { tools: vec![call("done"), call(status)], ..Message::new(Role::Tool, Vec::new()) };
        assert!(asked_below(&[tools("pending"), ask(true)], 0, 1), "its card waits below");
        assert!(!asked_below(&[tools("pending"), ask(true)], 0, 0), "an earlier call of the group stays");
        assert!(!asked_below(&[tools("pending"), ask(false)], 0, 1), "answered: the line is back");
        assert!(!asked_below(&[tools("done"), ask(true)], 0, 1), "a finished call stays");
        assert!(!asked_below(&[tools("pending")], 0, 1), "no card after it");
    }
}
