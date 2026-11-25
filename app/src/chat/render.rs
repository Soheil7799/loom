//! A conversation's rows drawn: text lines, code boxes, tables, rules, tool lines, each row's
//! text a selectable segment (select.rs) and its screen-reader node. From the toolkit bench,
//! where it was measured against loom's GTK chat.

use std::cell::Cell;

use gpui::{
    AnyElement, Font, FontFallbacks, FontStyle, FontWeight, Hsla, Role as A11yRole, SharedString,
    StrikethroughStyle, TextRun, UnderlineStyle, div, hsla, prelude::*, px, relative,
};
use loom_proto::blocks::{Block, Line, LineKind, Span};
use loom_ui::fonts::{MONO, PERSIAN, SANS, by_script};
use loom_ui::theme::Theme;

use super::model::{Message, Role};
use super::rows::{self, Part};
use super::select::{SelText, SharedSel};

/// The chat's sizes (loom's style.css): 11 pt text, line height 1.4, the column at most 800 px
/// wide, padding 20 top, 28 sides and bottom, messages 16 px apart.
pub const FONT_PX: f32 = 14.67;
pub const LINE_HEIGHT: f32 = 1.4;
const CODE_LINE_HEIGHT: f32 = 1.35;
pub const CHAT_PADDING: [f32; 4] = [20.0, 28.0, 28.0, 28.0];
pub const MESSAGE_GAP: f32 = 16.0;
pub const COLUMN_MAX: f32 = 800.0;
/// Shades of the text colour over the window, as the GTK chat draws them.
const AGENT_ALPHA: f32 = 0.94;
const USER_BG_ALPHA: f32 = 0.055;
const CODE_BG_ALPHA: f32 = 0.07;
const TABLE_BG_ALPHA: f32 = 0.03;
const TABLE_HEAD_ALPHA: f32 = 0.06;
const TABLE_BORDER_ALPHA: f32 = 0.14;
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

fn theme() -> Theme {
    THEME.get().expect("chat::render::set_theme before drawing rows")
}

fn fg(alpha: f32) -> Hsla {
    theme().fg.opacity(alpha)
}

fn quiet() -> Hsla {
    theme().quiet
}

fn accent(alpha: f32) -> Hsla {
    theme().accent.opacity(alpha)
}

/// Inline code's background: grey #888 at 22 % (as the GTK chat's markup).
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
pub fn styled(spans: &[Span], text_color: Hsla) -> (SharedString, Vec<TextRun>) {
    let mut text = String::new();
    let mut runs = Vec::with_capacity(spans.len());
    for s in spans {
        text.push_str(&s.text);
        let st = &s.style;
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
    (text.into(), runs)
}

/// Numbers a message's text segments in reading order as they are built (see select.rs).
/// `segment_texts` must list the same segments in the same order.
pub struct Segs {
    pub msg: usize,
    pub next: usize,
    pub shared: SharedSel,
}

impl Segs {
    fn text(&mut self, (text, runs): (SharedString, Vec<TextRun>)) -> SelText {
        let key = (self.msg, self.next);
        self.next += 1;
        SelText::new(text, runs, key, self.shared.clone(), accent(0.35))
    }

    /// A segment with no element (a blank line): copied as an empty line.
    fn skip(&mut self) {
        self.next += 1;
    }
}

pub fn tool_text(m: &Message) -> String {
    m.blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text(l) => Some(l),
            _ => None,
        })
        .flatten()
        .flat_map(|l| &l.spans)
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A message's segment texts, in the order its rows number them (rows.rs).
pub fn segment_texts(m: &Message) -> Vec<String> {
    if m.role == Role::Tool {
        return vec![tool_text(m)];
    }
    let mut out = Vec::new();
    for p in rows::parts(m) {
        rows::part_texts(m, &p, &mut out);
    }
    out
}


fn text_line(line: &Line, text_color: Hsla, segs: &mut Segs) -> AnyElement {
    let base = FONT_PX;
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

/// One chunk of a code box (`part`): the header on the first, the box's rounding split
/// between the first and last, so the chunks draw as one box.
fn code_block(
    lang: &str,
    lines: &[Vec<loom_proto::blocks::Run>],
    part: &Part,
    segs: &mut Segs,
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
        .when(last, |d| d.mb(px(14.0)))
        .flex()
        .flex_col()
        .when(first, |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .pb(px(4.0))
                    .text_size(px(FONT_PX * 0.85))
                    .text_color(quiet)
                    .child(lang.to_owned())
                    .child("Copy"),
            )
        })
        .child(
            div()
                .bg(fg(CODE_BG_ALPHA))
                .when(first, |d| d.rounded_t(px(8.0)).pt(px(8.0)))
                .when(last, |d| d.rounded_b(px(8.0)).pb(px(8.0)))
                .px(px(12.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(MONO)
                .text_size(px(FONT_PX * 0.92))
                .line_height(relative(CODE_LINE_HEIGHT))
                .child(segs.text((text.into(), runs))),
        )
        .into_any_element()
}

/// One chunk of a table (`part`): its rows, the header only in the first, the border and
/// rounding split between the first and last chunk.
fn table(
    rows: &[Vec<Vec<Span>>],
    part: &Part,
    label: SharedString,
    text_color: Hsla,
    segs: &mut Segs,
) -> AnyElement {
    let rtl = rows
        .iter()
        .flatten()
        .flatten()
        .next()
        .is_some_and(|s| loom_proto::blocks::first_strong_rtl(&s.text));
    let (first, last) = (part.first_chunk(), part.last_chunk());
    let mut boxed = div()
        .id("table")
        .role(A11yRole::Table)
        .aria_label(label)
        .flex()
        .flex_col()
        .bg(fg(TABLE_BG_ALPHA))
        .border_l_1()
        .border_r_1()
        .when(first, |d| d.mt(px(4.0)).border_t_1().rounded_t(px(8.0)))
        .when(last, |d| d.mb(px(4.0)).border_b_1().rounded_b(px(8.0)))
        .border_color(fg(TABLE_BORDER_ALPHA))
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
                .text_size(px(FONT_PX * 0.9))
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
            // shortcut: equal-width columns (flex_1), not GTK's natural widths; a grid would need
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
    };
    let prefix = if first { format!("{who}: ") } else { String::new() };
    if m.role == Role::Tool {
        return (Some(A11yRole::Label), None, prefix + &tool_text(m));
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

pub fn row_body(m: &Message, part: &Part, first: bool, last: bool, segs: &mut Segs) -> AnyElement {
    match m.role {
        Role::Tool => {
            let text = tool_text(m);
            let runs = vec![TextRun {
                len: text.len(),
                font: font_for(MONO, false, false),
                color: fg(TOOL_ALPHA),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            div()
                .px(px(8.0))
                .py(px(2.0))
                .font_family(MONO)
                .text_size(px(FONT_PX * 0.92))
                .text_color(fg(TOOL_ALPHA))
                .truncate()
                .child(segs.text((text.into(), runs)))
                .into_any_element()
        }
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
                Some(Block::Code { lang, lines, .. }) => {
                    code_block(lang, &lines[part.range.clone()], part, segs)
                }
                Some(Block::Table { rows }) => {
                    let label = if part.first_chunk() { "Table" } else { "Table, continued" };
                    table(rows, part, label.into(), text_color, segs)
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
            col.when(m.role == Role::User, |col| {
                col.bg(fg(USER_BG_ALPHA))
                    .px(px(16.0))
                    .when(first, |d| d.rounded_t(px(8.0)).pt(px(12.0)))
                    .when(last, |d| d.rounded_b(px(8.0)).pb(px(12.0)))
            })
            .into_any_element()
        }
    }
}

/// A code colour from the highlighter (opaque sRGB).
fn rgb([r, g, b]: [u8; 3]) -> Hsla {
    gpui::Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }.into()
}
